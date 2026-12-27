//! Gets Soloist onto this computer, signed in and up to date.

use std::{
    io::Write as _,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use anyhow::{Context as _, Result, anyhow, bail, ensure};
use librespot_core::session::Session;

use crate::{child, config, pairing, soloist};

/// Where Spotify hands out the key, everyone needs their own.
pub const KEY_PAGE: &str = "https://developer.spotify.com/dashboard/soloist";
/// Spotify does not allow passing Soloist on, so everyone gets it from there directly.
const DOWNLOADS: &str = "https://soloist-builds.spotifycdn.com";
const DAY: u64 = 24 * 60 * 60;
/// Spotify ends every build this long after it was made.
const LIFETIME_DAYS: u64 = 90;
const RENEW_BEFORE_DAYS: u64 = 30;
const READY_TIMEOUT: Duration = Duration::from_secs(15);
const LOGIN_TIMEOUT: Duration = Duration::from_secs(40);

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Missing {
    Program,
    Key,
    Pairing,
}

pub fn missing() -> Option<Missing> {
    if !soloist::is_installed() {
        return Some(Missing::Program);
    }
    if !has_key() {
        return Some(Missing::Key);
    }
    // Soloist keeps a folder per account it was signed in with.
    let paired = std::fs::read_dir(soloist::data_dir().join("settings/Users")).is_ok_and(|mut users| users.next().is_some());
    (!paired).then_some(Missing::Pairing)
}

pub fn has_key() -> bool {
    soloist::data_dir().join("credentials/api_key").exists()
}

/// Certain enough to use a copied key without asking.
pub fn is_key(text: &str) -> bool {
    let secret = text.strip_prefix("spak_").unwrap_or_default();
    secret.len() >= 16 && secret.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
}

fn archive() -> Result<&'static str> {
    Ok(match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => "soloist_release_x86_64.tar.gz",
        ("linux", "aarch64") => "soloist_release_arm64.tar.gz",
        ("windows", "x86_64") => "soloist_release_windows_x86_64.zip",
        (os, arch) => bail!("Spotify offers no Soloist for {os} on {arch}"),
    })
}

/// Downloads the current build. Without `force` only when Spotify has another one than last time.
pub async fn install(force: bool) -> Result<()> {
    let folder = soloist::own_folder();
    std::fs::create_dir_all(&folder)?;
    let (archive, tag_file) = (archive()?, folder.join("version-tag"));
    let http = reqwest::Client::builder().timeout(Duration::from_secs(600)).build()?;
    let mut request = http.get(format!("{DOWNLOADS}/{archive}"));
    if !force && let Ok(tag) = std::fs::read_to_string(&tag_file) {
        request = request.header("if-none-match", tag);
    }
    let answer = request.send().await.map_err(reqwest::Error::without_url).context("Could not reach Spotify")?;
    if answer.status() == reqwest::StatusCode::NOT_MODIFIED {
        return Ok(());
    }
    ensure!(answer.status().is_success(), "Spotify did not send Soloist ({})", answer.status());
    let tag = answer.headers().get("etag").and_then(|t| t.to_str().ok()).map(str::to_owned);
    let bytes = answer.bytes().await.context("The download was interrupted")?;
    tokio::task::spawn_blocking(move || unpack(&folder, archive, &bytes)).await??;
    if let Some(tag) = tag {
        std::fs::write(tag_file, tag)?;
    }
    Ok(())
}

fn unpack(folder: &Path, archive: &str, bytes: &[u8]) -> Result<()> {
    let fresh = folder.join("new");
    let _ = std::fs::remove_dir_all(&fresh);
    std::fs::create_dir_all(&fresh)?;
    let packed = fresh.join(archive);
    std::fs::write(&packed, bytes)?;
    // Part of every Linux and of Windows 10 and later, where it also reads zip files.
    let done = quiet("tar").arg("-xf").arg(&packed).arg("-C").arg(&fresh).status();
    ensure!(done.is_ok_and(|s| s.success()), "Could not unpack Soloist");
    let unpacked = fresh.join(soloist::FILE_NAME);
    // Tried before it replaces a working one.
    ensure!(build_time(&unpacked).is_some(), "The downloaded Soloist does not start");
    let target = folder.join(soloist::FILE_NAME);
    if target.exists() {
        // Windows allows moving a running program away, but not writing over it.
        std::fs::rename(&target, folder.join("previous"))?;
    }
    std::fs::rename(&unpacked, &target)?;
    // Fails on Windows while it still runs, the next renewal then clears it away.
    let _ = std::fs::remove_file(folder.join("previous"));
    let _ = std::fs::remove_dir_all(&fresh);
    Ok(())
}

fn quiet(program: impl AsRef<std::ffi::OsStr>) -> Command {
    let mut command = Command::new(program);
    command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
    }
    command
}

fn build_time(program: &Path) -> Option<u64> {
    let output = quiet(program).arg("--version").stdout(Stdio::piped()).output().ok()?;
    build_in(&String::from_utf8_lossy(&output.stdout))
}

fn build_in(version: &str) -> Option<u64> {
    let mut words = version.split_whitespace();
    words.find(|word| *word == "build")?;
    words.next()?.parse().ok()
}

fn days_left(build: u64, now: u64) -> u64 {
    (build + LIFETIME_DAYS * DAY).saturating_sub(now) / DAY
}

/// Days until the installed build stops working.
pub fn installed_days_left() -> Option<u64> {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
    Some(days_left(build_time(&soloist::program())?, now))
}

/// Replaces the build long before it ends. The new one is used from the next start on.
pub async fn renew() -> Result<()> {
    let left = tokio::task::spawn_blocking(installed_days_left).await?;
    if left.is_some_and(|days| days < RENEW_BEFORE_DAYS) {
        install(false).await?;
    }
    Ok(())
}

pub fn save_key(key: &str) -> Result<()> {
    let key = key.trim();
    ensure!(!key.is_empty() && key.chars().all(|c| c.is_ascii_graphic()), "That does not look like a key");
    let mut setup = quiet(soloist::program());
    let mut setup = setup.arg("setup-api-key").stdin(Stdio::piped()).spawn()?;
    // Through a pipe, arguments would be readable for other programs.
    setup.stdin.take().context("no input")?.write_all(format!("{key}\n").as_bytes())?;
    ensure!(setup.wait()?.success(), "Soloist could not save the key");
    Ok(())
}

/// Starts Soloist in its pairing mode and signs it in to our account.
pub async fn pair(session: &Session) -> Result<()> {
    std::fs::create_dir_all(config::cache_dir())?;
    let log = config::cache_dir().join("pairing.log");
    let output = std::fs::File::create(&log)?;
    let mut command = Command::new(soloist::program());
    command
        .args(["--device-name", &soloist::device_name(), "--integrator-name", "vitrine", "--pair", "--verbose"])
        .stdin(Stdio::null())
        .stdout(output.try_clone()?)
        .stderr(output);
    let mut running = child::spawn(&mut command).context("Could not start Soloist")?;
    let result = pair_with(&mut running, &log, session).await;
    if !matches!(running.try_wait(), Ok(Some(_))) {
        let _ = running.kill();
        let _ = running.wait();
    }
    let _ = std::fs::remove_file(log);
    result
}

async fn pair_with(running: &mut std::process::Child, log: &PathBuf, session: &Session) -> Result<()> {
    let ended = |log: &PathBuf| {
        let text = std::fs::read_to_string(log).unwrap_or_default();
        soloist::complaint_in(&text).map_or_else(|| anyhow!("Soloist stopped, the key may be wrong"), |e| anyhow!(e))
    };
    let port = tokio::time::timeout(READY_TIMEOUT, async {
        loop {
            if let Some(port) = std::fs::read_to_string(log).ok().and_then(|text| pairing_port(&text)) {
                return Ok(port);
            }
            if running.try_wait()?.is_some() {
                return Err(ended(log));
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    });
    let port = port.await.map_err(|_| anyhow!("Soloist did not get ready for pairing"))??;
    pairing::pair(port, session).await?;
    let finished = tokio::time::timeout(LOGIN_TIMEOUT, async {
        let mut asked = false;
        loop {
            if let Some(status) = running.try_wait()? {
                return if status.success() || asked { Ok(()) } else { Err(ended(log)) };
            }
            // It would stay another ten seconds. Windows has no gentle way to ask, so there it may.
            if cfg!(unix) && !asked && std::fs::read_to_string(log).is_ok_and(|text| text.contains("credentials stored")) {
                child::ask_to_end(running);
                asked = true;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    });
    finished.await.map_err(|_| anyhow!("Spotify did not accept the login, check that the key is right"))?
}

fn pairing_port(log: &str) -> Option<u16> {
    let after = log.split("ZeroConf service on port ").nth(1)?;
    after.split(|c: char| !c.is_ascii_digit()).next()?.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_build_date_decides_when_to_renew() {
        let version = "soloist 2.1.1.16 build 1798221707 (20261225) (gf827bc67b2) (linux/x86_64)";
        let build = build_in(version).unwrap();
        assert_eq!(build, 1798221707);
        assert_eq!(days_left(build, build), 90);
        assert_eq!(days_left(build, build + 61 * DAY), 29);
        assert_eq!(days_left(build, build + 200 * DAY), 0);
    }

    #[test]
    fn only_a_real_key_is_used_without_asking() {
        assert!(is_key("spak_0123456789abcdefABCDEF0123456789"));
        for text in ["", "spak_", "spak_short", "my-Passw0rd-is-long-enough", "about spak_0123456789abcdef0123456789", "spak_0123456789 abcdef0123456789"] {
            assert!(!is_key(text), "{text}");
        }
    }

    #[test]
    fn the_pairing_port_is_found_in_the_log() {
        let log = "ready\nI [f:52  ] Started ZeroConf service on port 53565 path /zc\n";
        assert_eq!(pairing_port(log), Some(53565));
        assert_eq!(pairing_port("Starting discovery server"), None);
    }
}
