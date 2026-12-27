use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

use anyhow::{Context, Result};
use directories::ProjectDirs;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Configuration for a single restic/rustic backup location (repository).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct RepoConfig {
    pub id: String,
    pub name: String,
    /// Repository path or backend URL (e.g. `D:\Backups\repo`, `rest:https://...`, `rclone:remote:path`, `opendal:s3`)
    pub repository: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password_file: Option<String>,
    /// Optional key=value backend options (e.g. S3 bucket, region, endpoint, access_key_id, etc.)
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub options: BTreeMap<String, String>,
}

impl RepoConfig {
    pub fn new(
        name: impl Into<String>,
        repository: impl Into<String>,
        password: Option<String>,
        password_file: Option<String>,
        options: BTreeMap<String, String>,
    ) -> Self {
        Self {
            id: Uuid::new_v4().to_string(),
            name: name.into(),
            repository: repository.into(),
            password: password.filter(|s| !s.is_empty()),
            password_file: password_file.filter(|s| !s.trim().is_empty()),
            options,
        }
    }

    /// Infer a short human-readable backend badge from the repository URI/path.
    pub fn backend_badge(&self) -> &'static str {
        let lower = self.repository.trim().to_ascii_lowercase();
        if lower == "opendal:b2" || lower.starts_with("opendal:b2:") || lower.starts_with("b2:") {
            "B2"
        } else if lower == "opendal:s3" || lower.starts_with("opendal:s3:") || lower.starts_with("s3:") {
            "S3"
        } else if lower.starts_with("rest:") {
            "REST"
        } else if lower.starts_with("rclone:") {
            "RCLONE"
        } else if lower.starts_with("opendal:") {
            "OPENDAL"
        } else if lower.starts_with("sftp:") {
            "SFTP"
        } else {
            "LOCAL"
        }
    }
}

/// Top-level persisted application configuration.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct AppConfig {
    /// Persisted UI theme: `"light"` (default) or `"dark"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub theme: Option<String>,
    #[serde(default)]
    pub repositories: Vec<RepoConfig>,
}

impl AppConfig {
    pub fn is_dark_theme(&self) -> bool {
        matches!(self.theme.as_deref(), Some("dark"))
    }

    pub fn set_dark_theme(&mut self, dark: bool) {
        self.theme = Some(if dark { "dark" } else { "light" }.to_string());
    }
    /// Returns the OS-appropriate config file path, e.g. `%APPDATA%\rustic-gui\config\repositories.toml`.
    pub fn config_path() -> Result<PathBuf> {
        let proj = ProjectDirs::from("io", "rustic-gui", "rustic-gui")
            .context("Could not determine OS configuration directory")?;
        Ok(proj.config_dir().join("repositories.toml"))
    }

    /// Loads the saved configuration from disk, returning an empty config if it doesn't exist yet.
    pub fn load() -> Result<Self> {
        let path = Self::config_path()?;
        Self::load_from(&path)
    }

    pub fn load_from(path: &PathBuf) -> Result<Self> {
        if !path.exists() {
            return Ok(Self::default());
        }
        let raw = fs::read_to_string(path)
            .with_context(|| format!("Failed to read config file {}", path.display()))?;
        let parsed: Self = toml::from_str(&raw)
            .with_context(|| format!("Failed to parse TOML config {}", path.display()))?;
        Ok(parsed)
    }

    /// Saves the configuration to disk.
    pub fn save(&self) -> Result<()> {
        let path = Self::config_path()?;
        self.save_to(&path)
    }

    pub fn save_to(&self, path: &PathBuf) -> Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).with_context(|| {
                format!("Failed to create config directory {}", parent.display())
            })?;
        }
        let serialized = toml::to_string_pretty(self).context("Failed to serialize config")?;
        fs::write(path, serialized)
            .with_context(|| format!("Failed to write config file {}", path.display()))?;
        Ok(())
    }

    pub fn upsert_repository(&mut self, repo: RepoConfig) {
        if let Some(existing) = self.repositories.iter_mut().find(|r| r.id == repo.id) {
            *existing = repo;
        } else {
            self.repositories.push(repo);
        }
    }

    pub fn remove_repository(&mut self, id: &str) {
        self.repositories.retain(|r| r.id != id);
    }
}

/// Parses newline-separated `key=value` pairs into a `BTreeMap`, trimming whitespace and optional quotes.
pub fn parse_options_text(text: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some((k, v)) = trimmed.split_once('=') {
            let key = k.trim();
            let val = strip_quotes(v.trim());
            if !key.is_empty() {
                map.insert(key.to_string(), val.to_string());
            }
        }
    }
    map
}

/// Strips a single pair of matching surrounding `"` or `'` quotes if present.
pub fn strip_quotes(s: &str) -> &str {
    let bytes = s.as_bytes();
    if bytes.len() >= 2
        && ((bytes[0] == b'"' && bytes[bytes.len() - 1] == b'"')
            || (bytes[0] == b'\'' && bytes[bytes.len() - 1] == b'\''))
    {
        &s[1..s.len() - 1]
    } else {
        s
    }
}

/// Formats a `BTreeMap` of backend options into newline-separated `key=value` lines.
pub fn format_options_text(options: &BTreeMap<String, String>) -> String {
    options
        .iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_config_and_options() {
        let opts = parse_options_text("# comment\nbucket = my-bucket\nregion=us-east-1\n");
        assert_eq!(opts.get("bucket").map(String::as_str), Some("my-bucket"));
        assert_eq!(opts.get("region").map(String::as_str), Some("us-east-1"));

        let mut cfg = AppConfig::default();
        let repo = RepoConfig::new(
            "Home NAS",
            "rest:https://backup.local/repo",
            Some("secret".to_string()),
            None,
            opts,
        );
        assert_eq!(repo.backend_badge(), "REST");
        let id = repo.id.clone();
        cfg.upsert_repository(repo);

        let tmp = std::env::temp_dir().join(format!("rustic_gui_cfg_test_{}.toml", Uuid::new_v4()));
        cfg.save_to(&tmp).unwrap();
        let loaded = AppConfig::load_from(&tmp).unwrap();
        let _ = fs::remove_file(&tmp);

        assert_eq!(loaded.repositories.len(), 1);
        assert_eq!(loaded.repositories[0].id, id);
        assert_eq!(loaded.repositories[0].name, "Home NAS");
    }
}
