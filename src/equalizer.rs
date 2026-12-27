use std::{
    fmt::Write as _,
    process::{Child, Command, Stdio},
    time::Duration,
};

use anyhow::{Context as _, Result, anyhow};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{child, config};

/// It is built on PipeWire, which only Linux has.
pub const SUPPORTED: bool = cfg!(target_os = "linux");
pub const SINK: &str = "vitrine_eq";
pub const BANDS: [u32; 10] = [32, 64, 125, 250, 500, 1000, 2000, 4000, 8000, 16000];
/// Decibels in both directions.
pub const RANGE: f32 = 12.0;

pub type Gains = [f32; 10];

pub const PRESETS: [(&str, Gains); 6] = [
    ("Flat", [0.0; 10]),
    ("Bass", [6.0, 5.0, 4.0, 2.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]),
    ("Treble", [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.5, 3.0, 4.5, 5.5]),
    ("Voice", [-3.0, -2.0, -1.0, 1.0, 3.0, 3.5, 3.0, 1.5, 0.0, -1.0]),
    ("Club", [4.5, 4.0, 2.0, 0.0, -1.0, 0.0, 1.0, 2.0, 3.0, 3.0]),
    ("Late night", [-4.0, -3.0, -1.0, 0.0, 1.0, 1.5, 1.0, 0.0, -1.5, -3.0]),
];

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub on: bool,
    pub gains: Gains,
}

impl Settings {
    /// Switched off means flat, the sound may still pass through.
    fn effective(&self) -> Gains {
        if self.on { self.gains.map(|g| g.clamp(-RANGE, RANGE)) } else { [0.0; 10] }
    }
}

/// A PipeWire filter that only Soloist plays into.
#[derive(Default)]
pub struct Equalizer {
    child: Option<Child>,
}

impl Equalizer {
    pub async fn apply(&mut self, settings: &Settings) -> Result<()> {
        if !self.is_running() {
            if !settings.on {
                return Ok(());
            }
            self.start(settings).await?;
        } else {
            let node = node_id(&dump().await?).context("the equalizer is gone")?;
            run("pw-cli", &["set-param", &node.to_string(), "Props", &params(&settings.effective())]).await?;
        }
        if settings.on { route().await } else { Ok(()) }
    }

    pub fn is_running(&mut self) -> bool {
        self.child.as_mut().is_some_and(|c| matches!(c.try_wait(), Ok(None)))
    }

    async fn start(&mut self, settings: &Settings) -> Result<()> {
        let path = config::cache_dir().join("equalizer.conf");
        std::fs::create_dir_all(config::cache_dir())?;
        std::fs::write(&path, graph(&settings.effective()))?;
        let mut command = Command::new("pipewire");
        command.arg("-c").arg(&path).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        self.child =
            Some(child::spawn(&mut command).map_err(|e| anyhow!("Could not start the equalizer: {e}"))?);
        for _ in 0..20 {
            tokio::time::sleep(Duration::from_millis(100)).await;
            if node_id(&dump().await?).is_some() {
                return Ok(());
            }
        }
        self.stop();
        Err(anyhow!("The equalizer did not start"))
    }

    pub fn stop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// Moves Soloist's running streams into the filter, new ones are not covered.
pub async fn route() -> Result<()> {
    for stream in soloist_streams(&dump().await?) {
        run("pw-metadata", &[&stream.to_string(), "target.object", SINK]).await?;
    }
    Ok(())
}

async fn run(program: &'static str, args: &[&str]) -> Result<Vec<u8>> {
    let args: Vec<_> = args.iter().map(|a| a.to_string()).collect();
    let output =
        tokio::task::spawn_blocking(move || Command::new(program).args(args).output()).await?;
    Ok(output.with_context(|| format!("{program} is missing"))?.stdout)
}

async fn dump() -> Result<Value> {
    Ok(serde_json::from_slice(&run("pw-dump", &[]).await?)?)
}

fn props(object: &Value) -> &Value {
    &object["info"]["props"]
}

fn node_id(dump: &Value) -> Option<u64> {
    dump.as_array()?.iter().find(|o| props(o)["node.name"] == SINK)?["id"].as_u64()
}

/// The program name is only certain on the client, the official app names its streams the same.
fn soloist_streams(dump: &Value) -> Vec<u64> {
    let objects = dump.as_array().map(Vec::as_slice).unwrap_or_default();
    let clients: Vec<_> = objects
        .iter()
        .filter(|o| props(o)["application.process.binary"] == "soloist")
        .filter_map(|o| o["id"].as_u64())
        .collect();
    objects
        .iter()
        .filter(|o| props(o)["media.class"] == "Stream/Output/Audio")
        .filter(|o| props(o)["client.id"].as_u64().is_some_and(|id| clients.contains(&id)))
        .filter_map(|o| o["id"].as_u64())
        .collect()
}

/// Turns everything down by the largest boost, so nothing clips.
fn headroom(gains: &Gains) -> f32 {
    let boost = gains.iter().copied().fold(0.0, f32::max);
    10f32.powf(-boost / 20.0)
}

fn params(gains: &Gains) -> String {
    let mut text = format!("{{ params = [ \"pre:Mult\" {:.4}", headroom(gains));
    for (ix, gain) in gains.iter().enumerate() {
        let _ = write!(text, " \"band{ix}:Gain\" {gain:.2}");
    }
    text + " ] }"
}

fn graph(gains: &Gains) -> String {
    let mut nodes = format!(
        "{{ type = builtin name = pre label = linear control = {{ \"Mult\" = {:.4} \"Add\" = 0.0 }} }}\n",
        headroom(gains)
    );
    let mut links = String::from("{ output = \"pre:Out\" input = \"band0:In\" }\n");
    for (ix, (frequency, gain)) in BANDS.iter().zip(gains).enumerate() {
        let kind = match ix {
            0 => "bq_lowshelf",
            9 => "bq_highshelf",
            _ => "bq_peaking",
        };
        let _ = writeln!(
            nodes,
            "{{ type = builtin name = band{ix} label = {kind} control = {{ \"Freq\" = {frequency}.0 \"Q\" = 1.41 \"Gain\" = {gain:.2} }} }}"
        );
        if ix > 0 {
            let _ = writeln!(links, "{{ output = \"band{}:Out\" input = \"band{ix}:In\" }}", ix - 1);
        }
    }
    format!(
        r#"context.properties = {{ log.level = 0 }}
context.spa-libs = {{ audio.convert.* = audioconvert/libspa-audioconvert support.* = support/libspa-support }}
context.modules = [
  {{ name = libpipewire-module-rt args = {{ }} flags = [ ifexists nofail ] }}
  {{ name = libpipewire-module-protocol-native }}
  {{ name = libpipewire-module-client-node }}
  {{ name = libpipewire-module-adapter }}
  {{ name = libpipewire-module-filter-chain args = {{
    node.description = "Vitrine equalizer"
    filter.graph = {{ nodes = [
{nodes}] links = [
{links}] }}
    audio.channels = 2
    audio.position = [ FL FR ]
    capture.props = {{ node.name = "{SINK}" media.class = Audio/Sink node.virtual = true priority.session = 0 priority.driver = 0 }}
    playback.props = {{ node.name = "{SINK}_out" node.passive = true }}
  }} }}
]
"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn boosts_are_balanced_so_nothing_clips() {
        assert_eq!(headroom(&[0.0; 10]), 1.0);
        assert_eq!(headroom(&[-6.0; 10]), 1.0);
        let mut gains = [0.0; 10];
        gains[3] = 6.0;
        assert!((headroom(&gains) - 0.501).abs() < 0.001);
    }

    #[test]
    fn switched_off_is_flat_and_wild_values_are_limited() {
        let mut settings = Settings { on: true, gains: [40.0; 10] };
        assert_eq!(settings.effective(), [RANGE; 10]);
        settings.on = false;
        assert_eq!(settings.effective(), [0.0; 10]);
    }

    #[test]
    fn every_band_is_linked_once() {
        let graph = graph(&PRESETS[1].1);
        assert_eq!(graph.matches("{ output =").count(), BANDS.len());
        assert_eq!(graph.matches('{').count(), graph.matches('}').count());
    }

    #[test]
    fn only_soloist_is_moved() {
        let stream = |id: u64, client: u64| {
            json!({ "id": id, "info": { "props": {
                "node.name": "spotify", "media.class": "Stream/Output/Audio", "client.id": client,
            } } })
        };
        let client = |id: u64, binary: &str| {
            json!({ "id": id, "info": { "props": { "application.process.binary": binary } } })
        };
        let dump = json!([client(1, "soloist"), client(2, "spotify"), stream(10, 1), stream(11, 2)]);
        assert_eq!(soloist_streams(&dump), [10]);
    }
}
