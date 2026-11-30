use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct RocksSettings {
    pub block_cache_mb: u64,
    pub blob_min_kb: u64,
}

impl Default for RocksSettings {
    fn default() -> Self {
        RocksSettings { block_cache_mb: 256, blob_min_kb: 4 }
    }
}

/// Settings stored in `<data>/ddbd.toml`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub port: u16,
    pub bind: String,
    pub tls: bool,
    pub tls_cert: Option<String>,
    pub tls_key: Option<String>,
    pub session_idle_hours: u64,
    pub notify_keep: String,
    pub private_key_ttl: String,
    pub login_free_attempts: u32,
    pub login_max_delay: String,
    /// 0 = unlimited
    pub max_indexes: usize,
    /// 0 = unlimited
    pub max_tags: usize,
    pub log: String,
    /// Web admin sessions end after this many idle minutes.
    pub admin_session_idle_minutes: u64,
    /// Sites whose pages may call the API from a browser (CORS), like "https://app.example.com", or "*"
    /// for any site. Empty (the default): no site may.
    pub cors_origins: Vec<String>,
    /// The socket (the user API without HTTP, for app servers): its port, 0 = off (the default).
    pub socket_port: u16,
    /// The socket's listen address. It speaks plain TCP, so the default keeps it on this machine.
    pub socket_bind: String,
    pub rocksdb: RocksSettings,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            port: 7070,
            bind: "0.0.0.0".into(),
            tls: false,
            tls_cert: None,
            tls_key: None,
            session_idle_hours: 24,
            notify_keep: "1d".into(),
            private_key_ttl: "1h".into(),
            login_free_attempts: 5,
            login_max_delay: "15m".into(),
            max_indexes: 0,
            max_tags: 0,
            log: "stdout".into(),
            admin_session_idle_minutes: 60,
            cors_origins: vec![],
            socket_port: 0,
            socket_bind: "127.0.0.1".into(),
            rocksdb: RocksSettings::default(),
        }
    }
}

impl Config {
    pub fn path(data: &Path) -> PathBuf {
        data.join("ddbd.toml")
    }

    /// A data folder set up before the rename to DDBD (0.1.x) has its settings in dadabada.toml. It is not
    /// read: this only stops `start` and `init` from treating it as a new folder (an `init` would replace the
    /// settings with defaults) and says how to move it over.
    pub fn old_name(data: &Path) -> Option<String> {
        let old = data.join("dadabada.toml");
        (!Self::path(data).exists() && old.exists()).then(|| {
            format!(
                "{} was set up by DADABADA 0.1.x, whose settings file is dadabada.toml. Rename it, then start again:\n  mv {} {}",
                data.display(),
                old.display(),
                Self::path(data).display()
            )
        })
    }

    pub fn load(data: &Path) -> Result<Config, String> {
        if let Some(msg) = Self::old_name(data) {
            return Err(msg);
        }
        let p = Self::path(data);
        let text = std::fs::read_to_string(&p)
            .map_err(|e| format!("Could not read {}: {e}. Run `ddbd init --data {}` first.", p.display(), data.display()))?;
        toml::from_str(&text).map_err(|e| format!("Settings file {} is not valid: {e}", p.display()))
    }

    pub fn save(&self, data: &Path) -> Result<(), String> {
        let p = Self::path(data);
        let text = toml::to_string_pretty(self).map_err(|e| e.to_string())?;
        std::fs::write(&p, text).map_err(|e| format!("Could not write {}: {e}", p.display()))
    }

    pub fn notify_keep_ms(&self) -> u64 {
        parse_duration_ms(&self.notify_keep).unwrap_or(86_400_000)
    }
    pub fn private_key_ttl_ms(&self) -> u64 {
        parse_duration_ms(&self.private_key_ttl).unwrap_or(3_600_000)
    }
    pub fn login_max_delay_ms(&self) -> u64 {
        parse_duration_ms(&self.login_max_delay).unwrap_or(900_000)
    }
}

/// Parses `30s`, `30m`, `12h`, `7d` (or a bare number of seconds) into milliseconds.
pub fn parse_duration_ms(s: &str) -> Option<u64> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    let (num, unit) = match s.char_indices().find(|(_, c)| !c.is_ascii_digit()) {
        Some((i, _)) => (&s[..i], &s[i..]),
        None => (s, "s"),
    };
    let n: u64 = num.parse().ok()?;
    let mult = match unit.trim() {
        "ms" => 1,
        "s" => 1_000,
        "m" => 60_000,
        "h" => 3_600_000,
        "d" => 86_400_000,
        "w" => 604_800_000,
        _ => return None,
    };
    n.checked_mul(mult)
}
