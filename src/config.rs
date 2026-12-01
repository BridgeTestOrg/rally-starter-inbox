//! Start-up settings for both commands.
//!
//! Each setting is read once when a command starts. Errors name the setting
//! and never include its value. Neither command reads `DATABASE_URL`.

use std::fmt;
use std::path::PathBuf;

use crate::clock::Clock;

/// A missing or invalid setting. Carries only the setting's name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigError {
    /// The setting is required but absent (or empty where empty is not allowed).
    Missing(&'static str),
    /// The setting is present but its value is not acceptable.
    Invalid(&'static str),
}

impl ConfigError {
    /// The name of the setting this error is about.
    pub fn setting(&self) -> &'static str {
        match self {
            ConfigError::Missing(name) | ConfigError::Invalid(name) => name,
        }
    }
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ConfigError::Missing(name) => write!(f, "missing setting {name}"),
            ConfigError::Invalid(name) => write!(f, "invalid setting {name}"),
        }
    }
}

impl std::error::Error for ConfigError {}

/// Settings for `serve`. Deliberately has no `Debug`: it holds secrets.
pub struct ServeConfig {
    pub port: u16,
    pub db_path: PathBuf,
    pub admin_token: String,
    pub webhook_secret: Vec<u8>,
    pub clock: Clock,
}

/// Settings for `drain`.
pub struct DrainConfig {
    pub db_path: PathBuf,
    pub clock: Clock,
}

impl ServeConfig {
    /// Reads every `serve` setting through `lookup`, once each.
    pub fn from_lookup(lookup: impl Fn(&str) -> Option<String>) -> Result<Self, ConfigError> {
        let port = match lookup("PORT") {
            None => 3000,
            Some(value) => value.parse::<u16>().map_err(|_| ConfigError::Invalid("PORT"))?,
        };
        let db_path = db_path(&lookup)?;
        let admin_token = required("RALLY_ADMIN_TOKEN", &lookup)?;
        if !admin_token.bytes().all(|b| (0x21..=0x7E).contains(&b)) {
            return Err(ConfigError::Invalid("RALLY_ADMIN_TOKEN"));
        }
        let webhook_secret = required("RALLY_WEBHOOK_SECRET", &lookup)?.into_bytes();
        let clock = clock(&lookup)?;
        Ok(ServeConfig {
            port,
            db_path,
            admin_token,
            webhook_secret,
            clock,
        })
    }

    /// Reads the settings from the process environment.
    pub fn from_env() -> Result<Self, ConfigError> {
        Self::from_lookup(|name| std::env::var(name).ok())
    }
}

impl DrainConfig {
    /// Reads every `drain` setting through `lookup`, once each.
    pub fn from_lookup(lookup: impl Fn(&str) -> Option<String>) -> Result<Self, ConfigError> {
        let db_path = db_path(&lookup)?;
        let clock = clock(&lookup)?;
        Ok(DrainConfig { db_path, clock })
    }

    /// Reads the settings from the process environment.
    pub fn from_env() -> Result<Self, ConfigError> {
        Self::from_lookup(|name| std::env::var(name).ok())
    }
}

/// A required, non-empty setting, untrimmed.
fn required(
    name: &'static str,
    lookup: &impl Fn(&str) -> Option<String>,
) -> Result<String, ConfigError> {
    match lookup(name) {
        Some(value) if !value.is_empty() => Ok(value),
        _ => Err(ConfigError::Missing(name)),
    }
}

fn db_path(lookup: &impl Fn(&str) -> Option<String>) -> Result<PathBuf, ConfigError> {
    required("RALLY_DB_PATH", lookup).map(PathBuf::from)
}

fn clock(lookup: &impl Fn(&str) -> Option<String>) -> Result<Clock, ConfigError> {
    Clock::from_rally_now(lookup("RALLY_NOW").as_deref())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    /// A lookup over `pairs` that panics if anything asks for `DATABASE_URL`.
    fn lookup(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        move |name: &str| {
            assert_ne!(name, "DATABASE_URL", "DATABASE_URL must never be read");
            map.get(name).cloned()
        }
    }

    const SERVE: &[(&str, &str)] = &[
        ("RALLY_DB_PATH", "/tmp/rally.db"),
        ("RALLY_ADMIN_TOKEN", "admin-token"),
        ("RALLY_WEBHOOK_SECRET", "webhook secret"),
    ];

    fn serve_with(overrides: &[(&str, Option<&str>)]) -> Result<ServeConfig, ConfigError> {
        let mut pairs: Vec<(&str, &str)> = SERVE.to_vec();
        for (name, value) in overrides {
            pairs.retain(|(k, _)| k != name);
            if let Some(value) = value {
                pairs.push((name, value));
            }
        }
        ServeConfig::from_lookup(lookup(&pairs))
    }

    fn serve_err(overrides: &[(&str, Option<&str>)]) -> ConfigError {
        match serve_with(overrides) {
            Ok(_) => panic!("expected a config error for {overrides:?}"),
            Err(err) => err,
        }
    }

    #[test]
    fn serve_defaults_port_and_reads_settings() {
        let config = serve_with(&[]).unwrap();
        assert_eq!(config.port, 3000);
        assert_eq!(config.db_path, PathBuf::from("/tmp/rally.db"));
        assert_eq!(config.admin_token, "admin-token");
        assert_eq!(config.webhook_secret, b"webhook secret".to_vec());
        assert!(matches!(config.clock, Clock::System));
    }

    #[test]
    fn serve_port_boundaries() {
        assert_eq!(serve_with(&[("PORT", Some("0"))]).unwrap().port, 0);
        assert_eq!(serve_with(&[("PORT", Some("65535"))]).unwrap().port, 65535);
        for bad in ["abc", "", "65536", "-1", " 80"] {
            assert_eq!(
                serve_err(&[("PORT", Some(bad))]),
                ConfigError::Invalid("PORT"),
                "PORT={bad:?}"
            );
        }
    }

    #[test]
    fn serve_requires_db_path() {
        assert_eq!(
            serve_err(&[("RALLY_DB_PATH", None)]),
            ConfigError::Missing("RALLY_DB_PATH")
        );
        assert_eq!(
            serve_err(&[("RALLY_DB_PATH", Some(""))]),
            ConfigError::Missing("RALLY_DB_PATH")
        );
    }

    #[test]
    fn serve_requires_admin_token() {
        for value in [None, Some("")] {
            assert_eq!(
                serve_err(&[("RALLY_ADMIN_TOKEN", value)]),
                ConfigError::Missing("RALLY_ADMIN_TOKEN")
            );
        }
    }

    #[test]
    fn serve_rejects_non_visible_ascii_admin_token() {
        for value in ["has space", " lead", "trail\n", "tab\there", "caf\u{e9}", "\u{7f}"] {
            let err = serve_err(&[("RALLY_ADMIN_TOKEN", Some(value))]);
            assert_eq!(err, ConfigError::Invalid("RALLY_ADMIN_TOKEN"));
            assert!(!err.to_string().contains(value));
        }
        assert!(serve_with(&[("RALLY_ADMIN_TOKEN", Some("!~"))]).is_ok());
    }

    #[test]
    fn serve_requires_webhook_secret_and_keeps_bytes() {
        for value in [None, Some("")] {
            assert_eq!(
                serve_err(&[("RALLY_WEBHOOK_SECRET", value)]),
                ConfigError::Missing("RALLY_WEBHOOK_SECRET")
            );
        }
        let config = serve_with(&[("RALLY_WEBHOOK_SECRET", Some(" s p ace "))]).unwrap();
        assert_eq!(config.webhook_secret, b" s p ace ".to_vec());
    }

    #[test]
    fn serve_rejects_invalid_rally_now() {
        assert_eq!(
            serve_err(&[("RALLY_NOW", Some("not-a-time"))]),
            ConfigError::Invalid("RALLY_NOW")
        );
        let config = serve_with(&[("RALLY_NOW", Some("2026-03-08T19:30:00-05:00"))]).unwrap();
        assert_eq!(config.clock.now_rfc3339(), "2026-03-09T00:30:00Z");
    }

    #[test]
    fn errors_name_the_setting_without_its_value() {
        let err = serve_err(&[("PORT", Some("secret-ish-port"))]);
        let text = err.to_string();
        assert!(text.contains("PORT"));
        assert!(!text.contains("secret-ish-port"));
        assert_eq!(err.setting(), "PORT");
    }

    #[test]
    fn drain_needs_only_db_path() {
        let config = DrainConfig::from_lookup(lookup(&[("RALLY_DB_PATH", "/tmp/d.db")])).unwrap();
        assert_eq!(config.db_path, PathBuf::from("/tmp/d.db"));
        assert!(matches!(config.clock, Clock::System));
        assert_eq!(
            DrainConfig::from_lookup(lookup(&[])).err(),
            Some(ConfigError::Missing("RALLY_DB_PATH"))
        );
        assert_eq!(
            DrainConfig::from_lookup(lookup(&[("RALLY_DB_PATH", "/tmp/d.db"), ("RALLY_NOW", "x")]))
                .err(),
            Some(ConfigError::Invalid("RALLY_NOW"))
        );
    }

    #[test]
    fn database_url_is_never_read() {
        // `lookup` panics on DATABASE_URL; reaching the end proves it was not asked for.
        let _ = ServeConfig::from_lookup(lookup(SERVE));
        let _ = ServeConfig::from_lookup(lookup(&[]));
        let _ = DrainConfig::from_lookup(lookup(&[("RALLY_DB_PATH", "/tmp/d.db")]));
        let _ = DrainConfig::from_lookup(lookup(&[]));
    }
}
