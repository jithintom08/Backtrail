use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

use anyhow::{Context, Result};
use directories::ProjectDirs;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

const KEYRING_SERVICE: &str = "rustic-gui";
const KEYRING_SENTINEL: &str = "__KEYRING__";

/// Configuration for a single restic/rustic backup location (repository).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct RepoConfig {
    pub id: String,
    pub name: String,
    /// Repository path or backend URL (e.g. `D:\Backups\repo`, `rest:https://...`, `rclone:remote:path`, `opendal:b2`)
    pub repository: String,
    /// In-memory repository password (stored in OS Credential Manager on disk, not plain-text TOML).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password: Option<String>,
    /// Indicates that the password is stored securely in the OS Credential Manager.
    #[serde(default, skip_serializing_if = "is_false")]
    pub password_in_keyring: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password_file: Option<String>,
    /// Optional key=value backend options (secret values are stored in OS Credential Manager).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub options: BTreeMap<String, String>,
}

fn is_false(b: &bool) -> bool {
    !*b
}

/// Returns true if a backend option key holds a secret that should be stored in the OS Credential Manager.
pub fn is_secret_option_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    lower == "application_key"
        || lower == "secret_access_key"
        || lower == "account_key"
        || lower.contains("secret")
        || lower.contains("password")
        || lower.contains("token")
        || lower.contains("private_key")
}

fn keyring_set(account: &str, secret: &str) -> Result<()> {
    let entry = keyring::Entry::new(KEYRING_SERVICE, account)
        .with_context(|| format!("Failed to access OS credential store for '{account}'"))?;
    entry
        .set_password(secret)
        .with_context(|| format!("Failed to save secret '{account}' to OS credential store"))?;
    Ok(())
}

fn keyring_get(account: &str) -> Result<Option<String>> {
    let entry = keyring::Entry::new(KEYRING_SERVICE, account)
        .with_context(|| format!("Failed to access OS credential store for '{account}'"))?;
    match entry.get_password() {
        Ok(val) => Ok(Some(val)),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(err) => Err(anyhow::anyhow!(
            "Failed to read secret '{account}' from OS credential store: {err}"
        )),
    }
}

fn keyring_delete(account: &str) {
    if let Ok(entry) = keyring::Entry::new(KEYRING_SERVICE, account) {
        let _ = entry.delete_credential();
    }
}

fn password_account(repo_id: &str) -> String {
    format!("{repo_id}:password")
}

fn option_account(repo_id: &str, key: &str) -> String {
    format!("{repo_id}:opt:{key}")
}

impl RepoConfig {
    pub fn new(
        name: impl Into<String>,
        repository: impl Into<String>,
        password: Option<String>,
        password_file: Option<String>,
        options: BTreeMap<String, String>,
    ) -> Self {
        let password = password.filter(|s| !s.is_empty());
        Self {
            id: Uuid::new_v4().to_string(),
            name: name.into(),
            repository: repository.into(),
            password_in_keyring: password.is_some(),
            password,
            password_file: password_file.filter(|s| !s.trim().is_empty()),
            options,
        }
    }

    /// Infer a short human-readable backend badge from the repository URI/path.
    pub fn backend_badge(&self) -> &'static str {
        let lower = self.repository.trim().to_ascii_lowercase();
        if lower == "opendal:b2" || lower.starts_with("opendal:b2:") || lower.starts_with("b2:") {
            "B2"
        } else if lower == "opendal:s3"
            || lower.starts_with("opendal:s3:")
            || lower.starts_with("s3:")
        {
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

    /// Produces a disk-safe copy with all secrets moved to the OS Credential Manager.
    fn strip_secrets_for_disk(&self) -> Self {
        let mut sanitized = self.clone();
        if sanitized.password.is_some() {
            sanitized.password_in_keyring = true;
            sanitized.password = None;
        }
        for (k, v) in sanitized.options.iter_mut() {
            if is_secret_option_key(k) && !v.is_empty() {
                *v = KEYRING_SENTINEL.to_string();
            }
        }
        sanitized
    }

    fn store_secrets_in_keyring(&self) -> Result<()> {
        if let Some(ref pw) = self.password {
            if !pw.is_empty() {
                keyring_set(&password_account(&self.id), pw)?;
            } else {
                keyring_delete(&password_account(&self.id));
            }
        } else if !self.password_in_keyring {
            keyring_delete(&password_account(&self.id));
        }

        for (k, v) in &self.options {
            if is_secret_option_key(k) && !v.is_empty() && v != KEYRING_SENTINEL {
                keyring_set(&option_account(&self.id, k), v)?;
            }
        }
        Ok(())
    }

    /// Hydrates secrets from OS Credential Manager. Returns `true` if legacy plain-text secrets
    /// were detected and should be migrated to the keyring.
    fn hydrate_secrets_from_keyring(&mut self) -> Result<bool> {
        let mut needs_migration = false;

        if self.password.is_some() {
            needs_migration = true;
        } else if self.password_in_keyring {
            self.password = keyring_get(&password_account(&self.id))?;
        }

        for (k, v) in self.options.iter_mut() {
            if is_secret_option_key(k) {
                if v == KEYRING_SENTINEL {
                    if let Some(secret) = keyring_get(&option_account(&self.id, k))? {
                        *v = secret;
                    }
                } else if !v.is_empty() {
                    needs_migration = true;
                }
            }
        }

        Ok(needs_migration)
    }

    fn delete_secrets_from_keyring(&self) {
        keyring_delete(&password_account(&self.id));
        for k in self.options.keys() {
            if is_secret_option_key(k) {
                keyring_delete(&option_account(&self.id, k));
            }
        }
    }
}

/// Top-level persisted application configuration.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct AppConfig {
    /// Persisted UI theme: `"light"` (default) or `"dark"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub theme: Option<String>,
    /// Whether the Dashboard runs health checks automatically on app startup (default: true).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_check_on_startup: Option<bool>,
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

    pub fn auto_check_enabled(&self) -> bool {
        self.auto_check_on_startup.unwrap_or(true)
    }

    /// Returns the OS-appropriate config file path, e.g. `%APPDATA%\rustic-gui\rustic-gui\config\repositories.toml`.
    pub fn config_path() -> Result<PathBuf> {
        let proj = ProjectDirs::from("io", "rustic-gui", "rustic-gui")
            .context("Could not determine OS configuration directory")?;
        Ok(proj.config_dir().join("repositories.toml"))
    }

    /// Loads config from disk, hydrates secrets from OS Credential Manager,
    /// and automatically migrates any legacy plain-text secrets into the keyring.
    pub fn load() -> Result<Self> {
        let path = Self::config_path()?;
        let mut cfg = Self::load_from(&path)?;
        let mut needs_migration = false;
        for repo in &mut cfg.repositories {
            if repo.hydrate_secrets_from_keyring()? {
                needs_migration = true;
            }
        }
        if needs_migration {
            let _ = cfg.save();
        }
        Ok(cfg)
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

    /// Stores all secrets in OS Credential Manager and saves sanitized metadata to disk.
    pub fn save(&self) -> Result<()> {
        for repo in &self.repositories {
            repo.store_secrets_in_keyring()?;
        }
        let sanitized = Self {
            theme: self.theme.clone(),
            auto_check_on_startup: self.auto_check_on_startup,
            repositories: self
                .repositories
                .iter()
                .map(RepoConfig::strip_secrets_for_disk)
                .collect(),
        };
        let path = Self::config_path()?;
        sanitized.save_to(&path)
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
        if let Some(repo) = self.repositories.iter().find(|r| r.id == id) {
            repo.delete_secrets_from_keyring();
        }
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
    fn roundtrip_config_and_secret_stripping() {
        let opts = parse_options_text(
            "# comment\nbucket = my-bucket\napplication_key = \"super-secret-b2\"\n",
        );
        assert_eq!(opts.get("bucket").map(String::as_str), Some("my-bucket"));
        assert_eq!(
            opts.get("application_key").map(String::as_str),
            Some("super-secret-b2")
        );

        let mut cfg = AppConfig::default();
        let repo = RepoConfig::new(
            "Backblaze B2",
            "opendal:b2",
            Some("repo-master-pw".to_string()),
            None,
            opts,
        );
        assert_eq!(repo.backend_badge(), "B2");
        let sanitized = repo.strip_secrets_for_disk();
        assert_eq!(sanitized.password, None);
        assert!(sanitized.password_in_keyring);
        assert_eq!(
            sanitized.options.get("application_key").map(String::as_str),
            Some(KEYRING_SENTINEL)
        );
        assert_eq!(
            sanitized.options.get("bucket").map(String::as_str),
            Some("my-bucket")
        );

        let id = sanitized.id.clone();
        cfg.upsert_repository(sanitized);

        let tmp =
            std::env::temp_dir().join(format!("rustic_gui_cfg_test_{}.toml", Uuid::new_v4()));
        cfg.save_to(&tmp).unwrap();
        let raw_toml = fs::read_to_string(&tmp).unwrap();
        assert!(!raw_toml.contains("repo-master-pw"));
        assert!(!raw_toml.contains("super-secret-b2"));

        let loaded = AppConfig::load_from(&tmp).unwrap();
        let _ = fs::remove_file(&tmp);

        assert_eq!(loaded.repositories.len(), 1);
        assert_eq!(loaded.repositories[0].id, id);
        assert_eq!(loaded.repositories[0].name, "Backblaze B2");
    }
}
