//! The app's settings: a small JSON file in the app config directory, written atomically.
//!
//! `server_url` starts as [`DEFAULT_SERVER_URL`], so a fresh install uploads without anyone typing
//! an address. A settings file with no value, or a stored `null` (what older builds wrote for an
//! address nobody set), reads as that default. An address the user saved is kept as it is, and the
//! field stays editable. An empty box in Settings saves the default again.

use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};

use recorder_core::state;
use serde::{Deserialize, Deserializer, Serialize};
use url::{Host, Url};

/// Where recordings go until the user picks another address.
pub const DEFAULT_SERVER_URL: &str = "https://os.bruhaos.com";

fn server_url_or_default<'de, D: Deserializer<'de>>(de: D) -> Result<Option<String>, D::Error> {
    let stored = Option::<String>::deserialize(de)?.filter(|s| !s.trim().is_empty());
    Ok(Some(stored.unwrap_or_else(|| DEFAULT_SERVER_URL.to_string())))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    #[serde(deserialize_with = "server_url_or_default")]
    pub server_url: Option<String>,
    pub meet_auto_start: bool,
    pub upload_enabled: bool,
    pub consent_acknowledged: bool,
    /// Whether a new recording shows a live transcript. Off until the user turns it on; the Record
    /// view can override it for one recording.
    pub live_transcript: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            server_url: Some(DEFAULT_SERVER_URL.to_string()),
            meet_auto_start: false,
            upload_enabled: true,
            consent_acknowledged: false,
            live_transcript: false,
        }
    }
}

impl Settings {
    /// The two flags the state machine reads.
    pub fn to_state(&self) -> state::Settings {
        state::Settings {
            meet_auto_start: self.meet_auto_start,
            consent_acknowledged: self.consent_acknowledged,
        }
    }
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum UrlError {
    #[error("That is not a web address.")]
    Malformed,
    #[error("The address must start with https://.")]
    NotHttps,
    #[error("The address needs a computer name, like os.example.com.")]
    NoHost,
    #[error("Leave the user name and password out of the address.")]
    Credentials,
}

fn is_local_host(host: &Host<&str>) -> bool {
    match host {
        Host::Domain(name) => {
            let name = name.to_ascii_lowercase();
            name == "localhost" || name.ends_with(".localhost")
        }
        Host::Ipv4(ip) => ip.is_loopback() && ip.octets() == [127, 0, 0, 1],
        Host::Ipv6(_) => false,
    }
}

/// `https://` for any host; `http://` only for `localhost`, `127.0.0.1` and `*.localhost`.
pub fn validate_server_url(raw: &str) -> Result<Url, UrlError> {
    let url = Url::parse(raw.trim()).map_err(|_| UrlError::Malformed)?;
    if !url.username().is_empty() || url.password().is_some() {
        return Err(UrlError::Credentials);
    }
    let host = url.host().ok_or(UrlError::NoHost)?;
    match url.scheme() {
        "https" => Ok(url),
        "http" if is_local_host(&host) => Ok(url),
        _ => Err(UrlError::NotHttps),
    }
}

/// An empty box means "unset". Anything else must be a valid address.
pub fn normalize_server_url(raw: Option<&str>) -> Result<Option<String>, UrlError> {
    match raw.map(str::trim).filter(|s| !s.is_empty()) {
        None => Ok(None),
        Some(text) => validate_server_url(text).map(|u| Some(u.as_str().trim_end_matches('/').to_string())),
    }
}

/// What the Settings window saves: the checked address, or the default when the box is empty.
pub fn resolve_server_url(raw: Option<&str>) -> Result<String, UrlError> {
    Ok(normalize_server_url(raw)?.unwrap_or_else(|| DEFAULT_SERVER_URL.to_string()))
}

#[derive(Debug, thiserror::Error)]
pub enum SettingsError {
    #[error("settings file {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("settings file {path} is not valid: {source}")]
    Json {
        path: PathBuf,
        #[source]
        source: serde_json::Error,
    },
}

/// A missing file gives the defaults. A damaged file is an error: the caller decides, nothing is
/// silently reset (a reset would also clear the consent flag).
pub fn load(path: &Path) -> Result<Settings, SettingsError> {
    match fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map_err(|source| SettingsError::Json { path: path.to_path_buf(), source }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Settings::default()),
        Err(source) => Err(SettingsError::Io { path: path.to_path_buf(), source }),
    }
}

pub fn save(path: &Path, settings: &Settings) -> Result<(), SettingsError> {
    let io = |source| SettingsError::Io { path: path.to_path_buf(), source };
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(io)?;
    }
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    let json = serde_json::to_vec_pretty(settings)
        .map_err(|source| SettingsError::Json { path: path.to_path_buf(), source })?;
    let mut file = File::create(&tmp).map_err(io)?;
    file.write_all(&json).map_err(io)?;
    file.sync_all().map_err(io)?;
    drop(file);
    fs::rename(&tmp, path).map_err(io)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("rc-settings-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn the_defaults_point_at_bruhaos_and_never_auto_record() {
        let s = Settings::default();
        assert_eq!(s.server_url.as_deref(), Some("https://os.bruhaos.com"));
        assert!(validate_server_url(DEFAULT_SERVER_URL).is_ok());
        assert!(!s.meet_auto_start);
        assert!(s.upload_enabled);
        assert!(!s.consent_acknowledged);
        assert!(!s.live_transcript, "live transcript is opt-in");
    }

    #[test]
    fn a_settings_file_from_before_live_transcript_reads_it_as_off_and_keeps_the_rest() {
        let older = read(r#"{"server_url":"https://os.example.com","meet_auto_start":true,"upload_enabled":false,"consent_acknowledged":true}"#);
        assert!(!older.live_transcript);
        assert!(older.meet_auto_start && older.consent_acknowledged && !older.upload_enabled);
        assert!(read(r#"{"live_transcript":true}"#).live_transcript);
    }

    fn read(json: &str) -> Settings {
        let dir = temp_dir();
        let path = dir.join("settings.json");
        fs::write(&path, json).unwrap();
        let loaded = load(&path).unwrap();
        fs::remove_dir_all(&dir).unwrap();
        loaded
    }

    #[test]
    fn a_file_with_no_address_or_a_stored_null_reads_as_the_default() {
        assert_eq!(read("{}").server_url.as_deref(), Some(DEFAULT_SERVER_URL));
        let older = read(r#"{"server_url":null,"meet_auto_start":true,"upload_enabled":true,"consent_acknowledged":true}"#);
        assert_eq!(older.server_url.as_deref(), Some(DEFAULT_SERVER_URL));
        assert!(older.meet_auto_start && older.consent_acknowledged, "the other values are kept");
        assert_eq!(read(r#"{"server_url":"  "}"#).server_url.as_deref(), Some(DEFAULT_SERVER_URL));
    }

    #[test]
    fn an_address_the_user_saved_is_kept() {
        let s = read(r#"{"server_url":"http://os.localhost:3201"}"#);
        assert_eq!(s.server_url.as_deref(), Some("http://os.localhost:3201"));
        let dir = temp_dir();
        let path = dir.join("settings.json");
        save(&path, &Settings { server_url: Some("https://os.example.com".into()), ..Settings::default() }).unwrap();
        assert_eq!(load(&path).unwrap().server_url.as_deref(), Some("https://os.example.com"));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_empty_box_saves_the_default_and_a_typed_address_is_checked_and_kept() {
        assert_eq!(resolve_server_url(None).as_deref(), Ok(DEFAULT_SERVER_URL));
        assert_eq!(resolve_server_url(Some("   ")).as_deref(), Ok(DEFAULT_SERVER_URL));
        assert_eq!(
            resolve_server_url(Some("https://os.example.com/")).as_deref(),
            Ok("https://os.example.com")
        );
        assert_eq!(resolve_server_url(Some("http://example.com")), Err(UrlError::NotHttps));
    }

    #[test]
    fn https_is_accepted_for_any_host() {
        assert!(validate_server_url("https://os.bruhaos.com").is_ok());
        assert!(validate_server_url("https://example.org:8443/x").is_ok());
    }

    #[test]
    fn http_is_accepted_only_for_local_hosts() {
        assert!(validate_server_url("http://os.localhost:3201").is_ok());
        assert!(validate_server_url("http://localhost:3201").is_ok());
        assert!(validate_server_url("http://127.0.0.1:3201").is_ok());
        assert_eq!(validate_server_url("http://example.com"), Err(UrlError::NotHttps));
        assert_eq!(validate_server_url("http://10.0.0.5"), Err(UrlError::NotHttps));
        assert_eq!(validate_server_url("http://notlocalhost"), Err(UrlError::NotHttps));
        assert_eq!(validate_server_url("http://evil.com/.localhost"), Err(UrlError::NotHttps));
    }

    #[test]
    fn other_schemes_and_junk_are_refused() {
        assert_eq!(validate_server_url("ftp://example.com"), Err(UrlError::NotHttps));
        assert_eq!(validate_server_url("not a url"), Err(UrlError::Malformed));
        assert_eq!(validate_server_url("https://user:pw@example.com"), Err(UrlError::Credentials));
    }

    #[test]
    fn an_empty_address_means_unset_and_a_trailing_slash_is_dropped() {
        assert_eq!(normalize_server_url(Some("  ")), Ok(None));
        assert_eq!(normalize_server_url(None), Ok(None));
        assert_eq!(
            normalize_server_url(Some("https://os.example.com/")),
            Ok(Some("https://os.example.com".to_string()))
        );
        assert!(normalize_server_url(Some("http://example.com")).is_err());
    }

    #[test]
    fn save_then_load_round_trips_and_a_missing_file_gives_defaults() {
        let dir = temp_dir();
        let path = dir.join("settings.json");
        assert_eq!(load(&path).unwrap(), Settings::default());
        let s = Settings {
            server_url: Some("https://os.example.com".into()),
            meet_auto_start: true,
            ..Settings::default()
        };
        save(&path, &s).unwrap();
        assert_eq!(load(&path).unwrap(), s);
        assert!(!dir.join("settings.json.tmp").exists());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_damaged_settings_file_is_an_error_not_a_silent_reset() {
        let dir = temp_dir();
        let path = dir.join("settings.json");
        fs::write(&path, b"{ nope").unwrap();
        assert!(matches!(load(&path), Err(SettingsError::Json { .. })));
        fs::remove_dir_all(&dir).unwrap();
    }
}
