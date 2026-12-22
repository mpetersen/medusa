//! Moving files and folders to the system trash, so they can be restored.
//!
//! * Linux: the freedesktop.org trash of the user
//!   (`$XDG_DATA_HOME/Trash`, usually `~/.local/share/Trash`): the item goes
//!   to `files/`, a `.trashinfo` file in `info/` records where it came from,
//!   so file managers can restore it.
//! * macOS: the system's trash via `NSFileManager.trashItemAtURL` (as
//!   Finder does: works for iCloud Drive and other file providers, and
//!   Finder's "Put Back" restores the item). It is called through
//!   `osascript`'s JavaScript bridge, which every Mac has. Only if that fails,
//!   the item is moved into `~/.Trash` directly.
//!
//! Items on another file system than the trash are copied, then removed
//! (Linux, and the macOS fallback).

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

/// Moves `path` to the trash; returns where it is now.
pub fn move_to_trash(path: &Path) -> Result<PathBuf> {
    let home = crate::paths::user_home()?;
    if cfg!(target_os = "macos") {
        return match mac_trash(path) {
            Ok(moved) => Ok(moved),
            Err(e) => into_dir(path, &home.join(".Trash"), None)
                .with_context(|| format!("the system trash failed ({e:#}); moving to ~/.Trash")),
        };
    }
    if cfg!(target_os = "linux") {
        let data = std::env::var_os("XDG_DATA_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".local/share"));
        return freedesktop(path, &data.join("Trash"));
    }
    bail!("moving to the trash is not supported on this system")
}

/// macOS: `NSFileManager.trashItemAtURL` through `osascript` (JavaScript for
/// Automation with its Objective-C bridge). The path is passed as an
/// argument, never as part of the script. Returns where the item went.
fn mac_trash(path: &Path) -> Result<PathBuf> {
    const SCRIPT: &str = r#"
ObjC.import("Foundation");
function run(argv) {
  const url = $.NSURL.fileURLWithPath(argv[0]);
  const result = $();
  const error = $();
  const ok = $.NSFileManager.defaultManager.trashItemAtURLResultingItemURLError(url, result, error);
  if (!ok) {
    let message = "unknown error";
    try { message = error.localizedDescription.js; } catch (e) {}
    throw new Error(message);
  }
  try { return result.path.js; } catch (e) { return ""; }
}
"#;
    let source =
        std::fs::canonicalize(path).with_context(|| format!("{} not found", path.display()))?;
    let output = std::process::Command::new("osascript")
        .args(["-l", "JavaScript", "-e", SCRIPT])
        .arg(&source)
        .output()
        .context("running osascript")?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        // e.g. "execution error: Error: … (-2700)"
        let message = stderr
            .trim()
            .trim_start_matches("execution error:")
            .trim()
            .trim_start_matches("Error:")
            .trim();
        bail!(
            "{}",
            if message.is_empty() {
                "osascript failed"
            } else {
                message
            }
        );
    }
    if source.exists() {
        bail!("{} is still there", source.display());
    }
    let moved = String::from_utf8_lossy(&output.stdout).trim().to_string();
    Ok(if moved.is_empty() {
        crate::paths::user_home()?.join(".Trash")
    } else {
        PathBuf::from(moved)
    })
}

/// The freedesktop.org trash at `trash` (with `files/` and `info/`).
fn freedesktop(path: &Path, trash: &Path) -> Result<PathBuf> {
    let info_dir = trash.join("info");
    std::fs::create_dir_all(&info_dir)
        .with_context(|| format!("creating {}", info_dir.display()))?;
    into_dir(path, &trash.join("files"), Some(&info_dir))
}

/// Moves `path` into `dir` under a free name (`Name`, `Name 2`, …). With
/// `info_dir`, writes the freedesktop.org `.trashinfo` first (reserving the
/// name, as the specification asks).
fn into_dir(path: &Path, dir: &Path, info_dir: Option<&Path>) -> Result<PathBuf> {
    let source =
        std::fs::canonicalize(path).with_context(|| format!("{} not found", path.display()))?;
    let name = source
        .file_name()
        .context("cannot move the root to the trash")?
        .to_string_lossy()
        .into_owned();
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let mut n = 1;
    let (target, info) = loop {
        let candidate = if n == 1 {
            name.clone()
        } else {
            format!("{name} {n}")
        };
        n += 1;
        let target = dir.join(&candidate);
        if target.exists() {
            continue;
        }
        let Some(info_dir) = info_dir else {
            break (target, None);
        };
        let info = info_dir.join(format!("{candidate}.trashinfo"));
        // `create_new`: another program may pick the same name.
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&info)
        {
            Ok(mut file) => {
                use std::io::Write;
                write!(
                    file,
                    "[Trash Info]\nPath={}\nDeletionDate={}\n",
                    encode_path(&source),
                    deletion_date()
                )
                .with_context(|| format!("writing {}", info.display()))?;
                break (target, Some(info));
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e).with_context(|| format!("writing {}", info.display())),
        }
    };
    let moved = match std::fs::rename(&source, &target) {
        Ok(()) => Ok(()),
        // Another file system (EXDEV, 18 on Linux and macOS): copy, then
        // remove the original.
        Err(e) if e.raw_os_error() == Some(18) => copy_all(&source, &target).and_then(|()| {
            std::fs::remove_dir_all(&source)
                .or_else(|_| std::fs::remove_file(&source))
                .with_context(|| format!("removing {}", source.display()))
        }),
        Err(e) => {
            Err(e).with_context(|| format!("moving {} to {}", source.display(), target.display()))
        }
    };
    if let Err(e) = moved {
        if let Some(info) = info {
            let _ = std::fs::remove_file(info);
        }
        return Err(e);
    }
    Ok(target)
}

fn copy_all(from: &Path, to: &Path) -> Result<()> {
    if from.is_dir() {
        std::fs::create_dir_all(to).with_context(|| format!("creating {}", to.display()))?;
        for entry in std::fs::read_dir(from)? {
            let entry = entry?;
            copy_all(&entry.path(), &to.join(entry.file_name()))?;
        }
        Ok(())
    } else {
        std::fs::copy(from, to)
            .map(|_| ())
            .with_context(|| format!("copying {}", from.display()))
    }
}

/// An absolute path, percent-encoded as in a URL (`/` kept).
fn encode_path(path: &Path) -> String {
    let mut out = String::new();
    for b in path.to_string_lossy().bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Local time, `YYYY-MM-DDThh:mm:ss`.
fn deletion_date() -> String {
    let dt = jiff::Timestamp::now()
        .to_zoned_datetime(jiff::tz::TimeZone::system())
        .datetime();
    format!(
        "{}T{:02}:{:02}:{:02}",
        dt.date(),
        dt.hour(),
        dt.minute(),
        dt.second()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn moves_folders_with_trash_info() {
        let dir = tempfile::tempdir().unwrap();
        let trash = dir.path().join("Trash");
        for _ in 0..2 {
            let project = dir.path().join("My Project");
            std::fs::create_dir_all(project.join("attachments")).unwrap();
            std::fs::write(project.join("project.md"), "# P\n").unwrap();
            let moved = freedesktop(&project, &trash).unwrap();
            assert!(!project.exists());
            assert!(moved.join("project.md").is_file());
        }
        assert!(trash.join("files/My Project/attachments").is_dir());
        assert!(trash.join("files/My Project 2/project.md").is_file());
        let info = std::fs::read_to_string(trash.join("info/My Project 2.trashinfo")).unwrap();
        assert!(info.starts_with("[Trash Info]\nPath=/"), "{info}");
        assert!(info.contains("/My%20Project\nDeletionDate=2"), "{info}");
        assert!(freedesktop(&dir.path().join("missing"), &trash).is_err());
    }

    #[test]
    fn copies_across_file_systems() {
        let dir = tempfile::tempdir().unwrap();
        let from = dir.path().join("a");
        std::fs::create_dir_all(from.join("b")).unwrap();
        std::fs::write(from.join("b/c.txt"), "x").unwrap();
        copy_all(&from, &dir.path().join("copy")).unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.path().join("copy/b/c.txt")).unwrap(),
            "x"
        );
    }
}
