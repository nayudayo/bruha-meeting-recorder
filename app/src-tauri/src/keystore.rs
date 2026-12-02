//! Where the recorder key lives.
//!
//! macOS and Windows use the system credential store (`keyring-core` with the per-target store
//! crates). Linux, and any machine where no store can be opened (`NoDefaultStore`), use a file in
//! the app config directory that is created with mode 0600 and holds only the key. The `keyring`
//! v1 feature is not used: it pulls zbus on Linux for a path that falls back to the file anyway
//! (Task 1 spike, step 6).

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

#[cfg(any(target_os = "macos", target_os = "windows"))]
const SERVICE: &str = "bruha-recorder";
#[cfg(any(target_os = "macos", target_os = "windows"))]
const ACCOUNT: &str = "recorder-key";
const KEY_PREFIX: &str = "bos_rec_";
const KEY_LEN: usize = 51; // "bos_rec_" + 43 base64url characters

#[derive(Debug, thiserror::Error)]
pub enum KeyError {
    #[error("That is not a recorder key. It starts with bos_rec_ and has 51 characters.")]
    Invalid,
    #[error("key file {path}: {source}")]
    File {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("system credential store: {0}")]
    Store(String),
}

/// Trims the key and checks its shape. Only a well-formed key is ever stored.
pub fn validate_key(raw: &str) -> Result<&str, KeyError> {
    let key = raw.trim();
    let tail_ok = key
        .strip_prefix(KEY_PREFIX)
        .is_some_and(|t| t.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'));
    if key.len() == KEY_LEN && tail_ok {
        Ok(key)
    } else {
        Err(KeyError::Invalid)
    }
}

pub struct Keystore {
    file: PathBuf,
    /// True when a system credential store opened.
    os: bool,
}

impl Keystore {
    /// Opens the system store where the OS has one; `file` is the fallback.
    pub fn new(file: PathBuf) -> Self {
        Self { file, os: open_os_store() }
    }

    /// File only, for tests and for Linux.
    pub fn file_only(file: PathBuf) -> Self {
        Self { file, os: false }
    }

    pub fn store_key(&self, key: &str) -> Result<(), KeyError> {
        let key = validate_key(key)?;
        if self.os {
            match os_set(key) {
                Ok(()) => return self.remove_file(),
                Err(OsError::NoStore) => {}
                Err(OsError::Other(e)) => return Err(KeyError::Store(e)),
            }
        }
        self.write_file(key)
    }

    pub fn load_key(&self) -> Result<Option<String>, KeyError> {
        if self.os {
            match os_get() {
                Ok(Some(key)) => return Ok(Some(key)),
                Ok(None) | Err(OsError::NoStore) => {}
                Err(OsError::Other(e)) => return Err(KeyError::Store(e)),
            }
        }
        match fs::read_to_string(&self.file) {
            Ok(text) => Ok(Some(text.trim().to_string()).filter(|k| !k.is_empty())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(source) => Err(KeyError::File { path: self.file.clone(), source }),
        }
    }

    pub fn clear_key(&self) -> Result<(), KeyError> {
        if self.os {
            match os_clear() {
                Ok(()) | Err(OsError::NoStore) => {}
                Err(OsError::Other(e)) => return Err(KeyError::Store(e)),
            }
        }
        self.remove_file()
    }

    fn remove_file(&self) -> Result<(), KeyError> {
        match fs::remove_file(&self.file) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(source) => Err(KeyError::File { path: self.file.clone(), source }),
        }
    }

    /// Created with mode 0600 from the start (not chmod after the write), then renamed into place.
    fn write_file(&self, key: &str) -> Result<(), KeyError> {
        let err = |source| KeyError::File { path: self.file.clone(), source };
        if let Some(dir) = self.file.parent() {
            fs::create_dir_all(dir).map_err(err)?;
        }
        let mut tmp = self.file.as_os_str().to_owned();
        tmp.push(".tmp");
        let tmp = PathBuf::from(tmp);
        let mut opts = fs::OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut file = opts.open(&tmp).map_err(err)?;
        file.write_all(key.as_bytes()).map_err(err)?;
        file.sync_all().map_err(err)?;
        drop(file);
        fs::rename(&tmp, &self.file).map_err(err)
    }

    pub fn file_path(&self) -> &Path {
        &self.file
    }
}

enum OsError {
    /// No credential store could be opened on this machine: use the file.
    NoStore,
    /// Only the macOS and Windows stores can fail in another way.
    #[cfg_attr(not(any(target_os = "macos", target_os = "windows")), allow(dead_code))]
    Other(String),
}

#[cfg(target_os = "macos")]
fn open_os_store() -> bool {
    apple_native_keyring_store::keychain::Store::new()
        .map(|store| keyring_core::set_default_store(store))
        .is_ok()
}

#[cfg(target_os = "windows")]
fn open_os_store() -> bool {
    windows_native_keyring_store::Store::new()
        .map(|store| keyring_core::set_default_store(store))
        .is_ok()
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn open_os_store() -> bool {
    false
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
fn os_entry() -> Result<keyring_core::Entry, OsError> {
    keyring_core::Entry::new(SERVICE, ACCOUNT).map_err(os_error)
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
fn os_error(e: keyring_core::Error) -> OsError {
    match e {
        keyring_core::Error::NoDefaultStore => OsError::NoStore,
        other => OsError::Other(other.to_string()),
    }
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
fn os_set(key: &str) -> Result<(), OsError> {
    os_entry()?.set_password(key).map_err(os_error)
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
fn os_get() -> Result<Option<String>, OsError> {
    match os_entry()?.get_password() {
        Ok(key) => Ok(Some(key)),
        Err(keyring_core::Error::NoEntry) => Ok(None),
        Err(e) => Err(os_error(e)),
    }
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
fn os_clear() -> Result<(), OsError> {
    match os_entry()?.delete_credential() {
        Ok(()) | Err(keyring_core::Error::NoEntry) => Ok(()),
        Err(e) => Err(os_error(e)),
    }
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn os_set(_key: &str) -> Result<(), OsError> {
    Err(OsError::NoStore)
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn os_get() -> Result<Option<String>, OsError> {
    Err(OsError::NoStore)
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn os_clear() -> Result<(), OsError> {
    Err(OsError::NoStore)
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str = "bos_rec_Q7vK2mXp9LrT4wZb8nHc3sFd6gJy1aEu5oPi0kRlM2q";

    fn temp_file() -> (PathBuf, PathBuf) {
        let dir = std::env::temp_dir().join(format!("rc-keys-{}", uuid::Uuid::new_v4()));
        (dir.clone(), dir.join("nested").join("recorder-key"))
    }

    #[test]
    fn the_sample_key_has_the_documented_shape() {
        assert_eq!(KEY.len(), KEY_LEN);
        assert_eq!(validate_key(&format!("  {KEY}\n")).unwrap(), KEY);
    }

    #[test]
    fn malformed_keys_are_refused() {
        for bad in ["", "bos_rec_short", "nope_Q7vK2mXp9LrT4wZb8nHc3sFd6gJy1aEu5oPi0kRlM2qxx", &format!("{KEY}!")] {
            assert!(matches!(validate_key(bad), Err(KeyError::Invalid)), "{bad}");
        }
    }

    #[test]
    fn the_file_fallback_round_trips_and_clears() {
        let (dir, file) = temp_file();
        let store = Keystore::file_only(file.clone());
        assert_eq!(store.load_key().unwrap(), None);
        store.store_key(KEY).unwrap();
        assert_eq!(store.load_key().unwrap().as_deref(), Some(KEY));
        store.clear_key().unwrap();
        assert_eq!(store.load_key().unwrap(), None);
        assert!(!file.exists());
        store.clear_key().unwrap();
        fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn the_key_file_is_private_to_the_user() {
        use std::os::unix::fs::PermissionsExt;
        let (dir, file) = temp_file();
        let store = Keystore::file_only(file.clone());
        store.store_key(KEY).unwrap();
        let mode = fs::metadata(&file).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "{mode:o}");
        store.store_key(KEY).unwrap();
        assert_eq!(fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_invalid_key_is_never_written() {
        let (dir, file) = temp_file();
        let store = Keystore::file_only(file.clone());
        assert!(store.store_key("hello").is_err());
        assert!(!file.exists());
        let _ = fs::remove_dir_all(&dir);
    }
}
