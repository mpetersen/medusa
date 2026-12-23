//! Well-known locations below the Medusa home directory (`~/.medusa`).

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

/// The user's home directory.
pub fn user_home() -> Result<PathBuf> {
    std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .map(PathBuf::from)
        .context("HOME is not set")
}

/// Expands a leading `~` or `~/` to the user's home directory.
pub fn expand_tilde(path: &str) -> PathBuf {
    if path == "~" {
        if let Ok(home) = user_home() {
            return home;
        }
    } else if let Some(rest) = path.strip_prefix("~/")
        && let Ok(home) = user_home()
    {
        return home.join(rest);
    }
    PathBuf::from(path)
}

/// Locations inside the Medusa home directory.
#[derive(Debug, Clone)]
pub struct MedusaHome {
    pub root: PathBuf,
}

impl MedusaHome {
    /// `$MEDUSA_HOME` if set (useful for development and tests), else `~/.medusa`.
    pub fn locate() -> Result<Self> {
        let root = match std::env::var_os("MEDUSA_HOME").filter(|v| !v.is_empty()) {
            Some(dir) => PathBuf::from(dir),
            None => user_home()?.join(".medusa"),
        };
        Ok(Self { root })
    }

    #[cfg(test)]
    pub fn at(root: impl AsRef<Path>) -> Self {
        Self {
            root: root.as_ref().to_path_buf(),
        }
    }

    pub fn bin_dir(&self) -> PathBuf {
        self.root.join("bin")
    }

    pub fn binary(&self) -> PathBuf {
        self.bin_dir().join("medusa")
    }

    pub fn config_file(&self) -> PathBuf {
        self.root.join("config.toml")
    }

    pub fn env_file(&self) -> PathBuf {
        self.root.join("medusa.env")
    }

    pub fn secrets_dir(&self) -> PathBuf {
        self.root.join("secrets")
    }

    pub fn index_dir(&self) -> PathBuf {
        self.root.join("index")
    }

    /// A secret by name, e.g. `jira_token` (file mode 0600).
    pub fn secret_file(&self, name: &str) -> PathBuf {
        self.secrets_dir().join(name)
    }

    /// Derived cache of JIRA issue data (can be deleted at any time).
    pub fn jira_cache_file(&self) -> PathBuf {
        self.index_dir().join("jira.json")
    }

    /// Derived cache of wiki page data (can be deleted at any time).
    pub fn wiki_cache_file(&self) -> PathBuf {
        self.index_dir().join("wiki.json")
    }

    /// Slack thread data and the messages already turned into todos. Not in
    /// `index/`: deleting it would bring back todos you deleted.
    pub fn slack_state_file(&self) -> PathBuf {
        self.root.join("slack.json")
    }

    /// JIRA status todos already added (see `jira::TodoState`). Not in
    /// `index/`: deleting it would bring back todos you deleted.
    pub fn jira_todos_file(&self) -> PathBuf {
        self.root.join("jira_todos.json")
    }

    /// People directory used for autocomplete.
    pub fn people_file(&self) -> PathBuf {
        self.root.join("people.json")
    }

    pub fn logs_dir(&self) -> PathBuf {
        self.root.join("logs")
    }

    pub fn log_file(&self) -> PathBuf {
        self.logs_dir().join("medusa.log")
    }

    pub fn pid_file(&self) -> PathBuf {
        self.root.join("medusa.pid")
    }
}

/// Writes a file atomically: write to a temporary sibling, then rename.
pub fn write_atomic(path: &Path, contents: &[u8]) -> Result<()> {
    let dir = path
        .parent()
        .with_context(|| format!("{} has no parent directory", path.display()))?;
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let file_name = path
        .file_name()
        .with_context(|| format!("{} has no file name", path.display()))?
        .to_string_lossy();
    let tmp = dir.join(format!(".{file_name}.medusa-tmp"));
    std::fs::write(&tmp, contents).with_context(|| format!("writing {}", tmp.display()))?;
    std::fs::rename(&tmp, path).with_context(|| format!("replacing {}", path.display()))?;
    Ok(())
}

/// `KEY=value` lines of an env file such as `~/.medusa/medusa.env` (`#`
/// comments, optional `export` and quotes). Missing file: no entries.
pub fn read_env_file(path: &Path) -> Vec<(String, String)> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    text.lines()
        .filter_map(|line| {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                return None;
            }
            let line = line.strip_prefix("export ").unwrap_or(line);
            let (key, value) = line.split_once('=')?;
            let key = key.trim();
            let value = value.trim();
            let value = value
                .strip_prefix('"')
                .and_then(|v| v.strip_suffix('"'))
                .or_else(|| value.strip_prefix('\'').and_then(|v| v.strip_suffix('\'')))
                .unwrap_or(value);
            (!key.is_empty()).then(|| (key.to_string(), value.to_string()))
        })
        .collect()
}

/// Writes a secret with permissions 0600 (atomically); an empty value
/// removes it.
pub fn write_secret(path: &Path, value: &str) -> Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    if value.is_empty() {
        return match std::fs::remove_file(path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                Err(e).with_context(|| format!("removing {}", path.display()))
            }
            _ => Ok(()),
        };
    }
    let dir = path
        .parent()
        .with_context(|| format!("{} has no parent directory", path.display()))?;
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let tmp = path.with_extension("medusa-tmp");
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&tmp)
        .with_context(|| format!("writing {}", tmp.display()))?;
    file.write_all(value.as_bytes())?;
    drop(file);
    std::fs::rename(&tmp, path).with_context(|| format!("replacing {}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expands_tilde_only_at_start() {
        let home = user_home().unwrap();
        assert_eq!(expand_tilde("~"), home);
        assert_eq!(expand_tilde("~/vault"), home.join("vault"));
        assert_eq!(expand_tilde("/abs/~/x"), PathBuf::from("/abs/~/x"));
        assert_eq!(expand_tilde("~other"), PathBuf::from("~other"));
    }

    #[test]
    fn env_file_parsing() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("medusa.env");
        assert!(read_env_file(&file).is_empty());
        std::fs::write(
            &file,
            "# comment\nA=1\nexport B = \"two words\"\nC='x=y'\n=bad\nnoequals\n",
        )
        .unwrap();
        let entries = read_env_file(&file);
        let expected = [("A", "1"), ("B", "two words"), ("C", "x=y")];
        assert_eq!(entries.len(), expected.len());
        for ((k, v), (ek, ev)) in entries.iter().zip(expected) {
            assert_eq!((k.as_str(), v.as_str()), (ek, ev));
        }
    }

    #[test]
    fn secrets_are_private() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("secrets/token");
        write_secret(&file, "s3cret").unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "s3cret");
        let mode = std::fs::metadata(&file).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        write_secret(&file, "").unwrap();
        assert!(!file.exists());
        write_secret(&file, "").unwrap();
    }

    #[test]
    fn atomic_write_creates_parents_and_replaces() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a/b/c.txt");
        write_atomic(&file, b"one").unwrap();
        write_atomic(&file, b"two").unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "two");
        assert_eq!(
            std::fs::read_dir(file.parent().unwrap()).unwrap().count(),
            1
        );
    }
}
