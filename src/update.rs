//! Looks for newer releases on GitHub, and on Windows installs them.

use std::{
    env, fs,
    io::Write as _,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

use anyhow::{Context as _, Result, anyhow, ensure};
use serde::Deserialize;
use sha2::{Digest as _, Sha256};

use crate::config;

pub const CURRENT: &str = env!("CARGO_PKG_VERSION");
/// Drafts and test versions are never the latest one.
const LATEST: &str = "https://api.github.com/repos/muleyo/Vitrine/releases/latest";
const RELEASES: &str = "https://github.com/muleyo/Vitrine/releases";
const SILENCE: Duration = Duration::from_secs(30);
/// Tells the new program which one it replaces.
const REPLACES: &str = "--replaces";

/// How this copy got onto the computer, new ones come the same way.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Install {
    AppImage,
    Archive,
    Setup,
    Portable,
}

impl Install {
    /// `None` for own builds and packages of a system, those are updated elsewhere.
    pub fn of_this_app() -> Option<Self> {
        let program = env::current_exe().ok()?;
        let folder = program.parent()?;
        // Cargo leaves this next to everything it builds.
        if folder.join(".cargo-lock").exists() {
            return None;
        }
        if cfg!(windows) {
            return Some(if folder.join("unins000.exe").exists() { Self::Setup } else { Self::Portable });
        }
        // Programs started from another AppImage inherit its variables.
        if env::var_os("APPDIR").is_some_and(|dir| program.starts_with(dir)) {
            return Some(Self::AppImage);
        }
        let unpacked = folder.join("install.sh").exists() || dirs::executable_dir().as_deref() == Some(folder);
        unpacked.then_some(Self::Archive)
    }

    fn file(self, version: &str) -> String {
        let arch = env::consts::ARCH;
        match self {
            Self::AppImage => format!("Vitrine-{version}-{arch}.AppImage"),
            Self::Archive => format!("vitrine-{version}-linux-{arch}.tar.gz"),
            Self::Setup => format!("Vitrine-{version}-setup.exe"),
            Self::Portable => format!("Vitrine-{version}-portable.exe"),
        }
    }

    pub fn updates_itself(self) -> bool {
        matches!(self, Self::Setup | Self::Portable)
    }

    pub fn advice(self) -> &'static str {
        match self {
            Self::AppImage => "Get the new AppImage the same way you got this one.",
            Self::Archive => "Unpack the new archive and run its install.sh again.",
            Self::Setup | Self::Portable => "Vitrine downloads it and starts again. The music stops for a moment.",
        }
    }
}

/// A newer version with a file for this kind of install.
#[derive(Clone, Debug, PartialEq)]
pub struct Release {
    pub version: String,
    install: Install,
    file: Asset,
}

impl Release {
    pub fn page(&self) -> String {
        format!("{RELEASES}/tag/v{}", self.version)
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
struct Asset {
    name: String,
    size: u64,
    state: String,
    digest: Option<String>,
    browser_download_url: String,
}

#[derive(Deserialize)]
struct Latest {
    tag_name: String,
    assets: Vec<Asset>,
}

impl Latest {
    fn release_for(self, install: Install, current: &str) -> Option<Release> {
        let version = self.tag_name.strip_prefix('v')?.to_owned();
        if numbers(&version)? <= numbers(current)? {
            return None;
        }
        let name = install.file(&version);
        // A file is listed from the moment its upload starts.
        let file = self.assets.into_iter().find(|a| a.name == name && a.state == "uploaded" && a.size > 0)?;
        let is_ours = file.browser_download_url.starts_with(&format!("{RELEASES}/download/"));
        is_ours.then_some(Release { version, install, file })
    }
}

fn numbers(version: &str) -> Option<[u64; 3]> {
    let parts: Vec<_> = version.split('.').map(|part| part.parse().ok()).collect::<Option<_>>()?;
    parts.try_into().ok()
}

fn http() -> Result<reqwest::Client> {
    // GitHub turns away anyone who does not say who they are.
    let name = format!("Vitrine/{CURRENT}");
    Ok(reqwest::Client::builder().user_agent(name).connect_timeout(SILENCE).read_timeout(SILENCE).build()?)
}

pub async fn find(install: Install) -> Result<Option<Release>> {
    let answer = http()?.get(LATEST).send().await.map_err(|_| anyhow!("GitHub cannot be reached"))?;
    ensure!(answer.status().is_success(), "GitHub did not answer ({})", answer.status());
    let latest: Latest = serde_json::from_slice(&answer.bytes().await?)?;
    Ok(latest.release_for(install, CURRENT))
}

/// Afterwards Vitrine has to quit, the new version is waiting for that.
pub async fn install(release: &Release, progress: impl Fn(u8)) -> Result<()> {
    match release.install {
        Install::Setup => {
            let folder = download_folder();
            fs::create_dir_all(&folder)?;
            let setup = folder.join(&release.file.name);
            fetch(&release.file, &setup, progress).await?;
            // The last one is ours, the installer then starts Vitrine again.
            Command::new(setup)
                .args(["/SILENT", "/SUPPRESSMSGBOXES", "/NORESTART", "/update=yes"])
                .spawn()
                .context("Could not start the installer")?;
        }
        Install::Portable => {
            let program = env::current_exe()?;
            // Next to the program, only there it can take its place in one step.
            let fresh = program.with_extension("new");
            fetch(&release.file, &fresh, progress).await?;
            replace(&program, &fresh)?;
            Command::new(program)
                .args([REPLACES, &std::process::id().to_string()])
                .spawn()
                .context("Could not start the new version")?;
        }
        Install::AppImage | Install::Archive => {}
    }
    Ok(())
}

fn download_folder() -> PathBuf {
    config::cache_dir().join("update")
}

async fn fetch(file: &Asset, to: &Path, progress: impl Fn(u8)) -> Result<()> {
    let fetched = fetch_checked(file, to, progress).await;
    if fetched.is_err() {
        let _ = fs::remove_file(to);
    }
    fetched
}

async fn fetch_checked(file: &Asset, to: &Path, progress: impl Fn(u8)) -> Result<()> {
    let wanted = file.digest.as_deref().and_then(|digest| digest.strip_prefix("sha256:"));
    let wanted = wanted.context("GitHub has no checksum for this file")?;
    let mut answer = http()?.get(&file.browser_download_url).send().await.map_err(reqwest::Error::without_url)?;
    ensure!(answer.status().is_success(), "GitHub did not send the file ({})", answer.status());
    let mut target = fs::File::create(to).context("Vitrine may not write to its folder")?;
    let (mut hash, mut done, mut shown) = (Sha256::new(), 0, 0);
    while let Some(part) = answer.chunk().await.map_err(|_| anyhow!("The download was interrupted"))? {
        target.write_all(&part)?;
        hash.update(&part);
        done += part.len() as u64;
        let percent = (done * 100 / file.size.max(1)).min(100) as u8;
        if percent != shown {
            shown = percent;
            progress(percent);
        }
    }
    ensure!(format!("{:x}", hash.finalize()) == wanted, "The download is damaged");
    Ok(())
}

/// Windows allows moving a running program away, but not writing over it.
fn replace(program: &Path, fresh: &Path) -> Result<()> {
    let old = program.with_extension("old");
    let _ = fs::remove_file(&old);
    fs::rename(program, &old).context("Vitrine may not replace its own file")?;
    if let Err(e) = fs::rename(fresh, program) {
        fs::rename(&old, program)?;
        return Err(e.into());
    }
    Ok(())
}

/// First thing after a start: lets the replaced version end, then clears its remains away.
#[cfg(windows)]
pub fn finish() {
    let mut arguments = env::args().skip_while(|argument| argument != REPLACES).skip(1);
    if let Some(id) = arguments.next().and_then(|id| id.parse().ok()) {
        wait_for_end(id);
    }
    if let Ok(program) = env::current_exe() {
        let _ = fs::remove_file(program.with_extension("old"));
    }
    let _ = fs::remove_dir_all(download_folder());
}

#[cfg(windows)]
fn wait_for_end(id: u32) {
    use windows_sys::Win32::{
        Foundation::CloseHandle,
        System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject},
    };
    // SAFETY: the handle is checked and closed, one that ended already gives none.
    unsafe {
        let process = OpenProcess(PROCESS_SYNCHRONIZE, 0, id);
        if !process.is_null() {
            WaitForSingleObject(process, 15_000);
            CloseHandle(process);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn latest(tag: &str, files: &[(&str, &str, u64)]) -> Latest {
        let asset = |(name, state, size): &(&str, &str, u64)| Asset {
            name: name.to_string(),
            size: *size,
            state: state.to_string(),
            digest: None,
            browser_download_url: format!("{RELEASES}/download/{tag}/{name}"),
        };
        Latest { tag_name: tag.into(), assets: files.iter().map(asset).collect() }
    }

    #[test]
    fn only_a_finished_file_for_this_install_counts() {
        let files = [("Vitrine-0.2.0-setup.exe", "uploaded", 9), ("Vitrine-0.2.0-portable.exe", "starter", 9), ("SHA256SUMS", "uploaded", 9)];
        let found = |install| latest("v0.2.0", &files).release_for(install, "0.1.4");
        assert_eq!(found(Install::Setup).unwrap().version, "0.2.0");
        assert_eq!(found(Install::Portable), None);
        assert_eq!(found(Install::AppImage), None);
        assert_eq!(latest("v0.2.0", &[]).release_for(Install::Setup, "0.1.4"), None);
        assert_eq!(latest("v0.2.0", &[("Vitrine-0.2.0-setup.exe", "uploaded", 0)]).release_for(Install::Setup, "0.1.4"), None);
    }

    #[test]
    fn versions_are_compared_as_numbers() {
        let found = |tag: &str, current| {
            let name = format!("Vitrine-{}-setup.exe", tag.trim_start_matches('v'));
            latest(tag, &[(&name, "uploaded", 9)]).release_for(Install::Setup, current).is_some()
        };
        assert!(found("v0.1.10", "0.1.9") && found("v1.0.0", "0.9.9"));
        assert!(!found("v0.1.4", "0.1.4") && !found("v0.1.3", "0.1.4"));
        assert!(!found("nightly", "0.1.4") && !found("v0.2.0-beta", "0.1.4"));
    }

    #[test]
    fn a_file_from_elsewhere_is_refused() {
        let mut latest = latest("v0.2.0", &[("Vitrine-0.2.0-setup.exe", "uploaded", 9)]);
        latest.assets[0].browser_download_url = "https://example.com/Vitrine-0.2.0-setup.exe".into();
        assert_eq!(latest.release_for(Install::Setup, "0.1.4"), None);
    }
}
