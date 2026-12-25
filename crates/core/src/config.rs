use std::collections::HashSet;
use std::net::SocketAddr;
use std::path::Path;

use chrono::NaiveTime;
use serde::{Deserialize, Serialize};

use crate::{Error, Result};

/// Default listen address (HTTP only).
pub const DEFAULT_LISTEN: &str = "0.0.0.0:8080";
/// Default SQLite database path used by the container image.
pub const DEFAULT_DATABASE_PATH: &str = "/data/random-image-server.db";
/// Default time of day at which every user's order is re-randomized.
pub const DEFAULT_DAILY_SHUFFLE_TIME: &str = "04:00";
/// Default interval for the fallback filesystem rescan.
pub const DEFAULT_RESCAN_INTERVAL_SECONDS: u64 = 3600;
/// Default debounce window for inotify events.
pub const DEFAULT_DEBOUNCE_MILLISECONDS: u64 = 500;

fn default_listen() -> String {
    DEFAULT_LISTEN.to_string()
}

fn default_database_path() -> String {
    DEFAULT_DATABASE_PATH.to_string()
}

fn default_daily_shuffle_time() -> String {
    DEFAULT_DAILY_SHUFFLE_TIME.to_string()
}

fn default_rescan_interval_seconds() -> u64 {
    DEFAULT_RESCAN_INTERVAL_SECONDS
}

fn default_debounce_milliseconds() -> u64 {
    DEFAULT_DEBOUNCE_MILLISECONDS
}

/// Top-level JSONC configuration file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// Address the HTTP server listens on, e.g. `0.0.0.0:8080`.
    #[serde(default = "default_listen")]
    pub listen: String,
    /// Path to the SQLite database file.
    #[serde(default = "default_database_path")]
    pub database_path: String,
    /// Image libraries served by this instance.
    #[serde(default)]
    pub libraries: Vec<LibraryConfig>,
    /// Local time of day (`HH:MM`) when the order of all images is regenerated.
    #[serde(default = "default_daily_shuffle_time")]
    pub daily_shuffle_time: String,
    /// Interval of the fallback full rescan, in seconds.
    #[serde(default = "default_rescan_interval_seconds")]
    pub rescan_interval_seconds: u64,
    /// Debounce window for filesystem notification events, in milliseconds.
    #[serde(default = "default_debounce_milliseconds")]
    pub debounce_milliseconds: u64,
}

/// One image library, consisting of one or more folder paths.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LibraryConfig {
    /// Unique library name. Used for per-user library selection.
    pub name: String,
    /// Folder paths that belong to this library.
    pub paths: Vec<FolderConfig>,
}

/// One folder path in a library.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FolderConfig {
    /// Full (absolute) path to the folder.
    pub path: String,
    /// Whether sub-folders are scanned recursively.
    pub recursive: bool,
}

/// Parse a `HH:MM` time of day (24-hour clock).
pub fn parse_daily_time(value: &str) -> Result<NaiveTime> {
    NaiveTime::parse_from_str(value, "%H:%M").map_err(|_| {
        Error::Config(format!(
            "invalid daily_shuffle_time '{value}', expected HH:MM"
        ))
    })
}

impl Config {
    /// Parse and validate a JSONC configuration string.
    pub fn parse(text: &str) -> Result<Self> {
        if text.trim().is_empty() {
            return Err(Error::Config("configuration file is empty".to_string()));
        }
        let config: Config = jsonc_parser::parse_to_serde_value(text, &Default::default())
            .map_err(|e| Error::Config(format!("invalid JSONC: {e}")))?;
        config.validate()?;
        Ok(config)
    }

    /// Read, parse and validate a JSONC configuration file.
    pub fn from_file(path: impl AsRef<Path>) -> Result<Self> {
        let text = std::fs::read_to_string(path.as_ref()).map_err(|e| {
            Error::Config(format!(
                "cannot read configuration file '{}': {e}",
                path.as_ref().display()
            ))
        })?;
        Self::parse(&text)
    }

    /// Validate field values and cross-field constraints.
    pub fn validate(&self) -> Result<()> {
        self.listen_addr()?;
        if self.database_path.trim().is_empty() {
            return Err(Error::Config("database_path must not be empty".to_string()));
        }
        if self.rescan_interval_seconds == 0 {
            return Err(Error::Config(
                "rescan_interval_seconds must be greater than 0".to_string(),
            ));
        }
        parse_daily_time(&self.daily_shuffle_time)?;

        let mut names = HashSet::new();
        for library in &self.libraries {
            let name = library.name.trim();
            if name.is_empty() {
                return Err(Error::Config("library name must not be empty".to_string()));
            }
            if name != library.name {
                return Err(Error::Config(format!(
                    "library name '{}' must not have leading or trailing whitespace",
                    library.name
                )));
            }
            if !names.insert(library.name.as_str()) {
                return Err(Error::Config(format!(
                    "duplicate library name '{}'",
                    library.name
                )));
            }
            if library.paths.is_empty() {
                return Err(Error::Config(format!(
                    "library '{}' must contain at least one folder path",
                    library.name
                )));
            }
            for folder in &library.paths {
                let path = Path::new(&folder.path);
                if folder.path.trim().is_empty() || !path.is_absolute() {
                    return Err(Error::Config(format!(
                        "library '{}' has a non-absolute folder path '{}'; full file paths are required",
                        library.name, folder.path
                    )));
                }
            }
        }
        Ok(())
    }

    /// Parsed socket address for [`Config::listen`].
    pub fn listen_addr(&self) -> Result<SocketAddr> {
        self.listen
            .parse()
            .map_err(|_| Error::Config(format!("invalid listen address '{}'", self.listen)))
    }

    /// Parsed time of day for the daily order regeneration.
    pub fn daily_time(&self) -> Result<NaiveTime> {
        parse_daily_time(&self.daily_shuffle_time)
    }

    /// Names of all configured libraries, in configuration order.
    pub fn library_names(&self) -> Vec<String> {
        self.libraries.iter().map(|l| l.name.clone()).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"
    {
        // network
        "listen": "127.0.0.1:9000",
        "database_path": "/tmp/test.db",
        "libraries": [
            {
                "name": "photos",
                "paths": [
                    { "path": "/srv/photos", "recursive": true },
                    { "path": "/srv/walls", "recursive": false },
                ],
            },
        ],
        "daily_shuffle_time": "03:30",
        "rescan_interval_seconds": 60,
    }
    "#;

    #[test]
    fn parses_jsonc_with_comments_and_trailing_commas() {
        let config = Config::parse(SAMPLE).unwrap();
        assert_eq!(config.listen, "127.0.0.1:9000");
        assert_eq!(config.database_path, "/tmp/test.db");
        assert_eq!(config.libraries.len(), 1);
        assert_eq!(config.libraries[0].name, "photos");
        assert_eq!(config.libraries[0].paths.len(), 2);
        assert!(config.libraries[0].paths[0].recursive);
        assert!(!config.libraries[0].paths[1].recursive);
        assert_eq!(config.daily_shuffle_time, "03:30");
        assert_eq!(config.rescan_interval_seconds, 60);
        assert_eq!(config.library_names(), vec!["photos".to_string()]);
    }

    #[test]
    fn applies_defaults() {
        let config = Config::parse(r#"{"libraries": []}"#).unwrap();
        assert_eq!(config.listen, DEFAULT_LISTEN);
        assert_eq!(config.database_path, DEFAULT_DATABASE_PATH);
        assert_eq!(config.daily_shuffle_time, DEFAULT_DAILY_SHUFFLE_TIME);
        assert_eq!(
            config.rescan_interval_seconds,
            DEFAULT_RESCAN_INTERVAL_SECONDS
        );
        assert_eq!(config.debounce_milliseconds, DEFAULT_DEBOUNCE_MILLISECONDS);
        assert_eq!(
            config.listen_addr().unwrap(),
            "0.0.0.0:8080".parse().unwrap()
        );
        assert_eq!(
            config.daily_time().unwrap(),
            NaiveTime::from_hms_opt(4, 0, 0).unwrap()
        );
    }

    #[test]
    fn from_file_reads_and_validates() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.jsonc");
        std::fs::write(&path, SAMPLE).unwrap();
        let config = Config::from_file(&path).unwrap();
        assert_eq!(config.libraries[0].name, "photos");
    }

    #[test]
    fn from_file_reports_missing_file() {
        let err = Config::from_file("/definitely/not/here/config.jsonc").unwrap_err();
        assert!(matches!(err, Error::Config(_)));
    }

    #[test]
    fn rejects_invalid_jsonc() {
        assert!(matches!(Config::parse("{ not json"), Err(Error::Config(_))));
        assert!(matches!(Config::parse("  "), Err(Error::Config(_))));
        assert!(matches!(
            Config::parse("{} trailing"),
            Err(Error::Config(_))
        ));
    }

    #[test]
    fn rejects_unknown_fields() {
        assert!(Config::parse(r#"{"unknown": 1}"#).is_err());
    }

    #[test]
    fn validate_rejects_bad_values() {
        assert!(Config::parse(r#"{"listen": "nonsense"}"#).is_err());
        assert!(Config::parse(r#"{"database_path": "  "}"#).is_err());
        assert!(Config::parse(r#"{"daily_shuffle_time": "25:00"}"#).is_err());
        assert!(Config::parse(r#"{"daily_shuffle_time": "4am"}"#).is_err());
        assert!(Config::parse(r#"{"rescan_interval_seconds": 0}"#).is_err());
        assert!(Config::parse(
            r#"{"libraries":[{"name":"","paths":[{"path":"/a","recursive":true}]}]}"#
        )
        .is_err());
        assert!(Config::parse(
            r#"{"libraries":[{"name":" a ","paths":[{"path":"/a","recursive":true}]}]}"#
        )
        .is_err());
        assert!(Config::parse(r#"{"libraries":[{"name":"a","paths":[]}]}"#).is_err());
        assert!(Config::parse(
            r#"{"libraries":[{"name":"a","paths":[{"path":"relative/dir","recursive":true}]}]}"#
        )
        .is_err());
    }

    #[test]
    fn validate_rejects_duplicate_library_names() {
        let text = r#"{"libraries":[
            {"name":"a","paths":[{"path":"/a","recursive":true}]},
            {"name":"a","paths":[{"path":"/b","recursive":false}]}
        ]}"#;
        assert!(Config::parse(text).is_err());
    }

    #[test]
    fn parse_daily_time_works() {
        assert_eq!(
            parse_daily_time("04:00").unwrap(),
            NaiveTime::from_hms_opt(4, 0, 0).unwrap()
        );
        assert_eq!(
            parse_daily_time("23:59").unwrap(),
            NaiveTime::from_hms_opt(23, 59, 0).unwrap()
        );
        assert!(parse_daily_time("24:00").is_err());
        assert!(parse_daily_time("bogus").is_err());
    }
}
