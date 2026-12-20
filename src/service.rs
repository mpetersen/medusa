//! Background process management and auto-launch on login.
//!
//! * Linux: systemd user service `medusa.service`.
//! * macOS: LaunchAgent `com.github.mpetersen.medusa`.
//! * Fallback (no service manager): a detached `medusa serve` process tracked
//!   by a pid file.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};

use crate::paths::{MedusaHome, user_home, write_atomic};

pub const SYSTEMD_UNIT: &str = "medusa.service";
pub const LAUNCHD_LABEL: &str = "com.github.mpetersen.medusa";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Manager {
    Systemd,
    Launchd,
    None,
}

/// The service manager available on this machine.
pub fn manager() -> Manager {
    if cfg!(target_os = "macos") {
        Manager::Launchd
    } else if cfg!(target_os = "linux") && systemd_user_available() {
        Manager::Systemd
    } else {
        Manager::None
    }
}

fn systemd_user_available() -> bool {
    Command::new("systemctl")
        .args(["--user", "show-environment"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

fn run(cmd: &mut Command) -> Result<()> {
    let output = cmd
        .stdin(Stdio::null())
        .output()
        .with_context(|| format!("running {cmd:?}"))?;
    if !output.status.success() {
        bail!(
            "{cmd:?} failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(())
}

fn succeeds(cmd: &mut Command) -> bool {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

fn systemd_unit_path() -> Result<PathBuf> {
    let config = match std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
        Some(dir) => PathBuf::from(dir),
        None => user_home()?.join(".config"),
    };
    Ok(config.join("systemd/user").join(SYSTEMD_UNIT))
}

fn launchd_plist_path() -> Result<PathBuf> {
    Ok(user_home()?
        .join("Library/LaunchAgents")
        .join(format!("{LAUNCHD_LABEL}.plist")))
}

fn uid() -> Result<String> {
    let out = Command::new("id")
        .arg("-u")
        .output()
        .context("running id -u")?;
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn systemd_quote(s: &str) -> String {
    format!(
        "\"{}\"",
        s.replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('%', "%%")
    )
}

pub fn systemd_unit(home: &MedusaHome) -> String {
    let binary = home.binary().display().to_string();
    let env = format!("MEDUSA_HOME={}", home.root.display());
    format!(
        "[Unit]\n\
         Description=Medusa project tracker\n\
         \n\
         [Service]\n\
         Type=simple\n\
         ExecStart={} serve\n\
         Environment={}\n\
         Restart=on-failure\n\
         RestartSec=5\n\
         \n\
         [Install]\n\
         WantedBy=default.target\n",
        systemd_quote(&binary),
        systemd_quote(&env),
    )
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

pub fn launchd_plist(home: &MedusaHome, run_at_load: bool) -> String {
    let binary = xml_escape(&home.binary().display().to_string());
    let log = xml_escape(&home.log_file().display().to_string());
    let root = xml_escape(&home.root.display().to_string());
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>{LAUNCHD_LABEL}</string>
  <key>ProgramArguments</key>
  <array>
    <string>{binary}</string>
    <string>serve</string>
  </array>
  <key>EnvironmentVariables</key>
  <dict>
    <key>MEDUSA_HOME</key>
    <string>{root}</string>
  </dict>
  <key>RunAtLoad</key>
  <{run_at_load}/>
  <key>KeepAlive</key>
  <dict>
    <key>SuccessfulExit</key>
    <false/>
  </dict>
  <key>StandardOutPath</key>
  <string>{log}</string>
  <key>StandardErrorPath</key>
  <string>{log}</string>
</dict>
</plist>
"#
    )
}

/// Whether the service definition (unit file / plist) exists.
pub fn is_installed() -> bool {
    match manager() {
        Manager::Systemd => systemd_unit_path().is_ok_and(|p| p.is_file()),
        Manager::Launchd => launchd_plist_path().is_ok_and(|p| p.is_file()),
        Manager::None => false,
    }
}

/// Writes the service definition and applies the auto-launch setting.
pub fn install(home: &MedusaHome, autostart: bool) -> Result<()> {
    match manager() {
        Manager::Systemd => {
            write_atomic(&systemd_unit_path()?, systemd_unit(home).as_bytes())?;
            run(Command::new("systemctl").args(["--user", "daemon-reload"]))?;
            set_autostart(home, autostart)
        }
        Manager::Launchd => write_atomic(
            &launchd_plist_path()?,
            launchd_plist(home, autostart).as_bytes(),
        ),
        Manager::None => Ok(()),
    }
}

/// Enables or disables auto-launch on login without stopping a running instance.
pub fn set_autostart(home: &MedusaHome, enabled: bool) -> Result<()> {
    match manager() {
        Manager::Systemd => {
            if !is_installed() {
                write_atomic(&systemd_unit_path()?, systemd_unit(home).as_bytes())?;
                run(Command::new("systemctl").args(["--user", "daemon-reload"]))?;
            }
            let action = if enabled { "enable" } else { "disable" };
            run(Command::new("systemctl").args(["--user", action, SYSTEMD_UNIT]))
        }
        // The loaded job is unaffected; the new value applies on next login.
        Manager::Launchd => write_atomic(
            &launchd_plist_path()?,
            launchd_plist(home, enabled).as_bytes(),
        ),
        Manager::None => {
            if enabled {
                bail!("auto-launch is not supported on this system (no systemd user session)")
            }
            Ok(())
        }
    }
}

/// Removes the service definition (stops nothing).
pub fn remove() -> Result<()> {
    match manager() {
        Manager::Systemd => {
            let path = systemd_unit_path()?;
            if path.exists() {
                let _ = run(Command::new("systemctl").args(["--user", "disable", SYSTEMD_UNIT]));
                std::fs::remove_file(&path)?;
                let _ = run(Command::new("systemctl").args(["--user", "daemon-reload"]));
            }
        }
        Manager::Launchd => {
            let path = launchd_plist_path()?;
            if path.exists() {
                std::fs::remove_file(&path)?;
            }
        }
        Manager::None => {}
    }
    Ok(())
}

/// Reads the pid of a running Medusa server, if any.
pub fn running_pid(home: &MedusaHome) -> Option<u32> {
    let pid: u32 = std::fs::read_to_string(home.pid_file())
        .ok()?
        .trim()
        .parse()
        .ok()?;
    process_alive(pid).then_some(pid)
}

fn process_alive(pid: u32) -> bool {
    succeeds(Command::new("kill").args(["-0", &pid.to_string()]))
}

/// Starts Medusa in the background.
pub fn start(home: &MedusaHome) -> Result<()> {
    if let Some(pid) = running_pid(home) {
        println!("Medusa is already running (pid {pid}).");
        return Ok(());
    }
    match manager() {
        Manager::Systemd if is_installed() => {
            run(Command::new("systemctl").args(["--user", "start", SYSTEMD_UNIT]))?
        }
        Manager::Launchd if is_installed() => {
            let domain = format!("gui/{}", uid()?);
            let target = format!("{domain}/{LAUNCHD_LABEL}");
            if !succeeds(Command::new("launchctl").args(["print", &target])) {
                let plist = launchd_plist_path()?;
                run(Command::new("launchctl").args([
                    "bootstrap",
                    &domain,
                    &plist.display().to_string(),
                ]))?;
            }
            run(Command::new("launchctl").args(["kickstart", &target]))?;
        }
        _ => spawn_detached(home)?,
    }
    wait_for(|| running_pid(home).is_some(), Duration::from_secs(10))
        .then_some(())
        .context("Medusa did not start; see the log for details")
}

fn spawn_detached(home: &MedusaHome) -> Result<()> {
    use std::os::unix::process::CommandExt;

    std::fs::create_dir_all(home.logs_dir())?;
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(home.log_file())
        .with_context(|| format!("opening {}", home.log_file().display()))?;
    let exe = std::env::current_exe().context("locating the medusa binary")?;
    Command::new(exe)
        .arg("serve")
        .env("MEDUSA_HOME", &home.root)
        .stdin(Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log)
        .process_group(0)
        .spawn()
        .context("starting medusa serve")?;
    Ok(())
}

/// Stops a running Medusa instance.
pub fn stop(home: &MedusaHome) -> Result<()> {
    match manager() {
        Manager::Systemd if is_installed() => {
            let _ = run(Command::new("systemctl").args(["--user", "stop", SYSTEMD_UNIT]));
        }
        Manager::Launchd => {
            let target = format!("gui/{}/{LAUNCHD_LABEL}", uid()?);
            if succeeds(Command::new("launchctl").args(["print", &target])) {
                let _ = run(Command::new("launchctl").args(["bootout", &target]));
            }
        }
        _ => {}
    }
    // Also covers instances started without the service manager.
    if let Some(pid) = running_pid(home) {
        run(Command::new("kill").args(["-TERM", &pid.to_string()]))?;
        if !wait_for(|| !process_alive(pid), Duration::from_secs(10)) {
            bail!("Medusa (pid {pid}) did not stop");
        }
    }
    Ok(())
}

fn wait_for(mut condition: impl FnMut() -> bool, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if condition() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    condition()
}

/// Path of the `PATH` symlink created by the installer.
pub fn path_link() -> Result<PathBuf> {
    Ok(user_home()?.join(".local/bin/medusa"))
}

/// Creates `~/.local/bin/medusa` pointing to the installed binary (if free).
pub fn create_path_link(home: &MedusaHome) -> Result<Option<PathBuf>> {
    let link = path_link()?;
    if let Ok(target) = std::fs::read_link(&link)
        && target == home.binary()
    {
        return Ok(Some(link));
    }
    if link.symlink_metadata().is_ok() {
        return Ok(None); // Something else lives there; leave it alone.
    }
    std::fs::create_dir_all(link.parent().unwrap_or(Path::new("/")))?;
    std::os::unix::fs::symlink(home.binary(), &link)
        .with_context(|| format!("creating {}", link.display()))?;
    Ok(Some(link))
}

/// Removes the `PATH` symlink if it points into this Medusa home.
pub fn remove_path_link(home: &MedusaHome) -> Result<()> {
    let link = path_link()?;
    if std::fs::read_link(&link).is_ok_and(|t| t.starts_with(&home.root)) {
        std::fs::remove_file(&link)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unit_quotes_paths() {
        let home = MedusaHome::at("/home/a b/.medusa");
        let unit = systemd_unit(&home);
        assert!(unit.contains("ExecStart=\"/home/a b/.medusa/bin/medusa\" serve\n"));
        assert!(unit.contains("Environment=\"MEDUSA_HOME=/home/a b/.medusa\"\n"));
    }

    #[test]
    fn plist_escapes_and_sets_run_at_load() {
        let home = MedusaHome::at("/Users/a&b/.medusa");
        let plist = launchd_plist(&home, false);
        assert!(plist.contains("<string>/Users/a&amp;b/.medusa/bin/medusa</string>"));
        assert!(plist.contains("<key>RunAtLoad</key>\n  <false/>"));
        assert!(launchd_plist(&home, true).contains("<true/>"));
    }
}
