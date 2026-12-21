//! Updates: checks GitHub Releases for a newer version and runs the installer
//! (`install.sh`) again — the same procedure as the first installation. The
//! installer replaces `~/.medusa/bin/medusa` and restarts the service; the
//! configuration and the projects are not touched.

use std::process::{Command, Stdio};

use anyhow::{Context, Result, anyhow, bail};
use serde::Serialize;
use serde_json::Value;

use crate::paths::MedusaHome;
use crate::service;

const REPO: &str = "mpetersen/medusa";

/// The "latest release" page, which redirects to the release's tag
/// (`…/releases/tag/v0.1.20`). Unlike the API, it is not rate limited (the
/// API allows 60 requests an hour per IP address, which a shared office
/// network uses up). `MEDUSA_RELEASES_PAGE_URL` overrides it (tests).
fn releases_page_url() -> String {
    std::env::var("MEDUSA_RELEASES_PAGE_URL")
        .ok()
        .filter(|u| !u.trim().is_empty())
        .unwrap_or_else(|| format!("https://github.com/{REPO}/releases/latest"))
}

/// The latest release (JSON, API); `MEDUSA_RELEASES_URL` overrides it (tests).
fn releases_url() -> String {
    std::env::var("MEDUSA_RELEASES_URL")
        .ok()
        .filter(|u| !u.trim().is_empty())
        .unwrap_or_else(|| format!("https://api.github.com/repos/{REPO}/releases/latest"))
}

/// The installer; `MEDUSA_INSTALLER_URL` overrides it (tests, mirrors).
pub fn installer_url() -> String {
    std::env::var("MEDUSA_INSTALLER_URL")
        .ok()
        .filter(|u| !u.trim().is_empty())
        .unwrap_or_else(|| format!("https://raw.githubusercontent.com/{REPO}/main/install.sh"))
}

/// Result of the last check.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Info {
    /// e.g. `0.2.0` (without `v`); empty until checked.
    pub latest: String,
    pub available: bool,
    /// Release page.
    pub url: String,
    /// Unix seconds of the last check.
    pub checked_at: u64,
    pub error: String,
}

/// Asks GitHub for the latest release.
pub fn check(current: &str, now: u64) -> Info {
    match latest() {
        Ok((latest, url)) => Info {
            available: is_newer(&latest, current),
            latest,
            url,
            checked_at: now,
            error: String::new(),
        },
        Err(e) => Info {
            checked_at: now,
            error: format!("{e:#}"),
            ..Default::default()
        },
    }
}

/// The latest version and its release page: from the redirect of the
/// release page, else from the API.
fn latest() -> Result<(String, String)> {
    match latest_from_page() {
        Ok(found) => Ok(found),
        Err(page_error) => latest_from_api().map_err(|api_error| {
            crate::log::warn(
                "update",
                &format!("checking for updates: {page_error:#}; API: {api_error:#}"),
            );
            api_error
        }),
    }
}

fn latest_from_page() -> Result<(String, String)> {
    let response = crate::atlassian::agent_without_redirects()
        .get(&releases_page_url())
        .call()
        .map_err(|e| anyhow!("cannot reach GitHub: {e}"))?;
    let status = response.status().as_u16();
    let location = response
        .headers()
        .get("location")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    if !(300..400).contains(&status) {
        bail!("the release page answered with status {status} instead of a redirect");
    }
    let tag = tag_from_location(location)
        .ok_or_else(|| anyhow!("the release page redirects to {location:?}, not to a release"))?;
    let url = if location.starts_with('/') {
        format!("https://github.com{location}")
    } else {
        location.to_string()
    };
    Ok((tag, url))
}

/// `…/releases/tag/v0.1.20` → `0.1.20`.
fn tag_from_location(location: &str) -> Option<String> {
    let (_, tag) = location.split_once("/releases/tag/")?;
    let tag = tag.split(['?', '#', '/']).next()?.trim();
    let version = tag.trim_start_matches('v');
    (!version.is_empty() && version.starts_with(|c: char| c.is_ascii_digit()))
        .then(|| version.to_string())
}

fn latest_from_api() -> Result<(String, String)> {
    let agent = crate::atlassian::agent();
    let mut response = agent
        .get(&releases_url())
        .header("Accept", "application/vnd.github+json")
        .call()
        .map_err(|e| anyhow!("cannot reach GitHub: {e}"))?;
    let status = response.status().as_u16();
    if status == 404 {
        bail!("no release published yet");
    }
    if status == 403 || status == 429 {
        let remaining = response
            .headers()
            .get("x-ratelimit-remaining")
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_string();
        let reset: Option<i64> = response
            .headers()
            .get("x-ratelimit-reset")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse().ok());
        if remaining == "0" {
            let when = reset
                .and_then(|r| jiff::Timestamp::from_second(r).ok())
                .map(|t| {
                    let dt = t.to_zoned_datetime(jiff::tz::TimeZone::system()).datetime();
                    format!(" (until {:02}:{:02})", dt.hour(), dt.minute())
                })
                .unwrap_or_default();
            bail!(
                "GitHub's limit of update checks for your network is used up{when}; Medusa tries again later"
            );
        }
        let message = response
            .body_mut()
            .read_json::<Value>()
            .ok()
            .and_then(|v| v["message"].as_str().map(str::to_string))
            .unwrap_or_default();
        bail!(
            "GitHub refused the request (status {status}){}",
            if message.is_empty() {
                String::new()
            } else {
                format!(": {message}")
            }
        );
    }
    if !(200..300).contains(&status) {
        bail!("GitHub answered with status {status}");
    }
    let v: Value = response
        .body_mut()
        .read_json()
        .context("GitHub sent an unreadable answer")?;
    let tag = v["tag_name"].as_str().unwrap_or_default();
    if tag.is_empty() {
        bail!("the latest release has no version tag");
    }
    Ok((
        tag.trim_start_matches('v').to_string(),
        v["html_url"].as_str().unwrap_or_default().to_string(),
    ))
}

/// Whether version `a` is newer than `b` (`1.10.0` > `1.9.3`; pre-release
/// suffixes are ignored).
pub fn is_newer(a: &str, b: &str) -> bool {
    let parse = |v: &str| -> Vec<u64> {
        v.trim()
            .trim_start_matches('v')
            .split(['-', '+'])
            .next()
            .unwrap_or("")
            .split('.')
            .map(|n| n.parse().unwrap_or(0))
            .collect()
    };
    let (a, b) = (parse(a), parse(b));
    for i in 0..a.len().max(b.len()) {
        let (x, y) = (
            a.get(i).copied().unwrap_or(0),
            b.get(i).copied().unwrap_or(0),
        );
        if x != y {
            return x > y;
        }
    }
    false
}

/// The shell command: download the installer and run it.
fn installer_command(home: &MedusaHome) -> Command {
    let mut cmd = Command::new("bash");
    cmd.arg("-c")
        .arg("set -o pipefail; curl -fsSL \"$MEDUSA_INSTALLER_URL\" | bash")
        .env("MEDUSA_INSTALLER_URL", installer_url())
        .env("MEDUSA_HOME", &home.root);
    cmd
}

/// Runs the installer in the terminal (`medusa update`) and waits for it.
pub fn run_in_terminal(home: &MedusaHome) -> Result<()> {
    let status = installer_command(home)
        .status()
        .context("running the installer (bash and curl are needed)")?;
    if !status.success() {
        bail!("the installer failed ({status})");
    }
    Ok(())
}

/// Starts the installer in the background (from the web UI). It must survive
/// the restart of the service it is started from: with systemd it runs as a
/// separate transient unit (a restart stops all processes of the service),
/// otherwise in its own process group. Output goes to `logs/update.log`.
pub fn start_detached(home: &MedusaHome) -> Result<()> {
    std::fs::create_dir_all(home.logs_dir())?;
    let log_path = home.logs_dir().join("update.log");
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
        .with_context(|| format!("opening {}", log_path.display()))?;
    let script = format!(
        "set -o pipefail; echo \"== $(date) update\"; curl -fsSL '{}' | MEDUSA_HOME='{}' bash",
        installer_url().replace('\'', ""),
        home.root.display().to_string().replace('\'', "")
    );
    let use_systemd_run = service::manager() == service::Manager::Systemd
        && Command::new("systemd-run")
            .arg("--version")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
    let mut cmd = if use_systemd_run {
        let mut cmd = Command::new("systemd-run");
        cmd.args(["--user", "--collect", "--quiet", "--unit"])
            .arg(format!("medusa-update-{}", std::process::id()))
            .args(["bash", "-c"])
            .arg(format!("{script} >> '{}' 2>&1", log_path.display()));
        cmd.stdout(Stdio::null()).stderr(Stdio::null());
        cmd
    } else {
        use std::os::unix::process::CommandExt;
        let mut cmd = Command::new("bash");
        cmd.arg("-c")
            .arg(&script)
            .stdout(log.try_clone()?)
            .stderr(log)
            .process_group(0);
        cmd
    };
    cmd.stdin(Stdio::null());
    if use_systemd_run {
        // systemd-run returns once the unit is started.
        let status = cmd
            .status()
            .context("starting the installer with systemd-run")?;
        if !status.success() {
            bail!("systemd-run failed ({status})");
        }
        return Ok(());
    }
    cmd.spawn().map(|_| ()).context("starting the installer")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tags_from_redirects() {
        assert_eq!(
            tag_from_location("https://github.com/mpetersen/medusa/releases/tag/v0.1.20")
                .as_deref(),
            Some("0.1.20")
        );
        assert_eq!(
            tag_from_location("/mpetersen/medusa/releases/tag/0.2.0?x=1").as_deref(),
            Some("0.2.0")
        );
        // No release yet: GitHub redirects to the list of releases.
        assert_eq!(
            tag_from_location("https://github.com/mpetersen/medusa/releases"),
            None
        );
        assert_eq!(
            tag_from_location("https://github.com/mpetersen/medusa/releases/tag/"),
            None
        );
    }

    #[test]
    fn versions() {
        assert!(is_newer("0.2.0", "0.1.9"));
        assert!(is_newer("v1.10.0", "1.9.3"));
        assert!(is_newer("1.0.1", "1.0"));
        assert!(!is_newer("0.1.7", "0.1.7"));
        assert!(!is_newer("0.1.6", "0.1.7"));
        assert!(!is_newer("1.0.0-rc1", "1.0.0"));
        assert!(!is_newer("", "0.1.0"));
    }
}
