//! Installs the Chrome Native Messaging host manifest that lets the extension (and only the
//! extension with the fixed ID below) start `bruha-recorder-host`.

use std::path::{Path, PathBuf};

use serde_json::json;
use sha2::{Digest, Sha256};

/// The name the extension passes to `connectNative`.
pub const HOST_NAME: &str = "com.bruha.recorder";
pub const HOST_BINARY: &str = "bruha-recorder-host";

/// Base64 DER public key stored as `key` in `extension/manifest.json`. It pins the extension ID.
/// The matching private key is NOT in this repository (README: where it lives and who packs with it).
pub const EXTENSION_PUBLIC_KEY: &str = "MIIBIjANBgkqhkiG9w0BAQEFAAOCAQ8AMIIBCgKCAQEAzRJcHrMFASUdqT8C2bZ1XhED7Y/Ie/nqV+GakuQS0TMzsdru+2lEX8rBUooB1oewFEWTN4lyJsTpoXYgavJCzm13BHkrzhcV4Ypk3mUOYFek740myXJMi0SXxn13fyJxA6NzsKfemCWeWThG8V3LPgA94DLysIC4rNVUJ/fjqFK/kB5/Xoc4OjvJCn5kgj3Le9qIdJx9N0oWRKKTAvp4NcWDW6MYjUlK463HffKLbmeICHKleFzdRLwNvIvC1FIRO9NDEKtj300PRl6DgLzR+KsxHZcjkxbxouKuG3GpkDcoRH2BogzWbLWRe6KXppL+u4KjOaQ0qnbJcQay936opQIDAQAB";

/// The extension ID derived from [`EXTENSION_PUBLIC_KEY`].
pub const EXTENSION_ID: &str = "hhjceofonkobgnihicmianokbnddcgcf";

#[derive(Debug, thiserror::Error)]
pub enum InstallError {
    #[error("host path {0} is not absolute")]
    NotAbsolute(PathBuf),
    #[error("no home or local data directory for this user")]
    NoHome,
    #[error("i/o error on {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("could not register the host in the Windows registry: {0}")]
    Registry(String),
}

impl InstallError {
    fn io(path: &Path, source: std::io::Error) -> Self {
        Self::Io { path: path.to_path_buf(), source }
    }
}

/// Chrome's rule: the first 128 bits of the SHA-256 of the DER public key, each hex digit
/// `0..f` written as `a..p`.
pub fn extension_id_from_public_key(der: &[u8]) -> String {
    let digest = Sha256::digest(der);
    digest
        .iter()
        .take(16)
        .flat_map(|byte| [byte >> 4, byte & 0x0f])
        .map(|nibble| char::from(b'a' + nibble))
        .collect()
}

/// Where Tauri puts an `externalBin` binary: beside the app executable, without the target triple.
pub fn host_path_beside(exe: &Path) -> PathBuf {
    host_path_beside_for(exe, cfg!(windows))
}

pub fn host_path_beside_for(exe: &Path, windows: bool) -> PathBuf {
    let dir = exe.parent().unwrap_or_else(|| Path::new("."));
    let file = if windows { format!("{HOST_BINARY}.exe") } else { HOST_BINARY.to_string() };
    dir.join(file)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetOs {
    MacOs,
    Linux,
    Windows,
}

impl TargetOs {
    pub fn current() -> Self {
        if cfg!(target_os = "macos") {
            Self::MacOs
        } else if cfg!(windows) {
            Self::Windows
        } else {
            Self::Linux
        }
    }
}

/// The directory Chrome reads host manifests from. Windows has no fixed directory: Chrome follows
/// the registry value, so the file lives under the user's local app data.
pub fn manifest_dir_for(os: TargetOs, home: &Path, local_data: &Path) -> PathBuf {
    match os {
        TargetOs::MacOs => home.join("Library/Application Support/Google/Chrome/NativeMessagingHosts"),
        TargetOs::Linux => home.join(".config/google-chrome/NativeMessagingHosts"),
        TargetOs::Windows => local_data.join("com.bruha.recorder").join("NativeMessagingHosts"),
    }
}

/// The manifest body. `allowed_origins` holds exactly the one extension; Chrome takes no wildcards.
pub fn manifest_json(extension_id: &str, host_path: &Path) -> String {
    let body = json!({
        "name": HOST_NAME,
        "description": "Bruha Recorder: passes Google Meet call events to the desktop app",
        "path": host_path,
        "type": "stdio",
        "allowed_origins": [format!("chrome-extension://{extension_id}/")],
    });
    let mut text = serde_json::to_string_pretty(&body).expect("a json! value always serializes");
    text.push('\n');
    text
}

fn manifest_file_path() -> Result<PathBuf, InstallError> {
    let os = TargetOs::current();
    let home = dirs::home_dir();
    let local = dirs::data_local_dir();
    let (home, local) = match os {
        TargetOs::Windows => (PathBuf::new(), local.ok_or(InstallError::NoHome)?),
        _ => (home.ok_or(InstallError::NoHome)?, PathBuf::new()),
    };
    Ok(manifest_dir_for(os, &home, &local).join(format!("{HOST_NAME}.json")))
}

/// Writes (or rewrites) `com.bruha.recorder.json`, atomically, and on Windows points the Chrome
/// registry key at it. `host_path` must be absolute: Chrome refuses a relative one.
pub fn ensure_host_manifest(extension_id: &str, host_path: &Path) -> Result<PathBuf, InstallError> {
    if !host_path.is_absolute() {
        return Err(InstallError::NotAbsolute(host_path.to_path_buf()));
    }
    let target = manifest_file_path()?;
    write_manifest(&target, extension_id, host_path)?;
    #[cfg(windows)]
    register_in_registry(&target)?;
    Ok(target)
}

fn write_manifest(target: &Path, extension_id: &str, host_path: &Path) -> Result<(), InstallError> {
    let dir = target.parent().unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(dir).map_err(|e| InstallError::io(dir, e))?;
    let staging = target.with_extension("json.tmp");
    std::fs::write(&staging, manifest_json(extension_id, host_path))
        .map_err(|e| InstallError::io(&staging, e))?;
    std::fs::rename(&staging, target).map_err(|e| InstallError::io(target, e))
}

#[cfg(windows)]
fn register_in_registry(manifest: &Path) -> Result<(), InstallError> {
    let key = format!(r"HKCU\Software\Google\Chrome\NativeMessagingHosts\{HOST_NAME}");
    use std::os::windows::process::CommandExt;
    // The app has no console; without this flag `reg.exe` flashes one at every launch.
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let status = std::process::Command::new("reg")
        .args(["add", &key, "/ve", "/t", "REG_SZ", "/d"])
        .arg(manifest)
        .arg("/f")
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| InstallError::Registry(e.to_string()))?;
    if status.status.success() {
        Ok(())
    } else {
        Err(InstallError::Registry(String::from_utf8_lossy(&status.stderr).trim().to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine as _;

    /// Pair computed with openssl, independent of this code:
    /// `openssl rsa -in key.pem -pubout -outform DER | openssl dgst -sha256 -binary | xxd -p -c 64
    /// | cut -c1-32 | tr '0-9a-f' 'a-p'`. Chrome itself confirms it in Task 20.
    #[test]
    fn the_extension_id_matches_the_public_key() {
        let der = base64::engine::general_purpose::STANDARD.decode(EXTENSION_PUBLIC_KEY).unwrap();
        assert_eq!(extension_id_from_public_key(&der), EXTENSION_ID);
    }

    #[test]
    fn the_id_mapping_turns_hex_digits_into_a_to_p() {
        // The digest of the empty input starts e3b0c442 98fc1c14 9afbf4c8 996fb924.
        assert_eq!(extension_id_from_public_key(b""), "odlameecjipmbmbejkplpemijjgpljce");
    }

    #[test]
    fn the_id_has_32_letters_a_to_p() {
        assert_eq!(EXTENSION_ID.len(), 32);
        assert!(EXTENSION_ID.chars().all(|c| ('a'..='p').contains(&c)));
    }

    #[test]
    fn the_extension_manifest_carries_the_same_key() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../extension/manifest.json");
        let text = std::fs::read_to_string(&path).unwrap();
        let manifest: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(manifest["key"], EXTENSION_PUBLIC_KEY);
    }

    #[test]
    fn the_manifest_json_names_one_origin_and_the_host_path() {
        let text = manifest_json(EXTENSION_ID, Path::new("/opt/bruha/bruha-recorder-host"));
        let value: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(value["name"], "com.bruha.recorder");
        assert_eq!(value["type"], "stdio");
        assert_eq!(value["path"], "/opt/bruha/bruha-recorder-host");
        assert_eq!(
            value["allowed_origins"],
            json!([format!("chrome-extension://{EXTENSION_ID}/")])
        );
    }

    #[test]
    fn manifest_dirs_per_os() {
        let home = Path::new("/home/ana");
        let local = Path::new("C:/Users/ana/AppData/Local");
        assert_eq!(
            manifest_dir_for(TargetOs::MacOs, home, local),
            Path::new("/home/ana/Library/Application Support/Google/Chrome/NativeMessagingHosts")
        );
        assert_eq!(
            manifest_dir_for(TargetOs::Linux, home, local),
            Path::new("/home/ana/.config/google-chrome/NativeMessagingHosts")
        );
        assert_eq!(
            manifest_dir_for(TargetOs::Windows, home, local),
            Path::new("C:/Users/ana/AppData/Local/com.bruha.recorder/NativeMessagingHosts")
        );
    }

    #[test]
    fn the_host_sits_beside_the_executable() {
        assert_eq!(
            host_path_beside_for(Path::new("/usr/bin/bruha-recorder"), false),
            Path::new("/usr/bin/bruha-recorder-host")
        );
        assert_eq!(
            host_path_beside_for(Path::new("C:/Program Files/Bruha Recorder/bruha-recorder.exe"), true),
            Path::new("C:/Program Files/Bruha Recorder/bruha-recorder-host.exe")
        );
    }

    #[test]
    fn a_relative_host_path_is_refused() {
        let err = ensure_host_manifest(EXTENSION_ID, Path::new("bruha-recorder-host")).unwrap_err();
        assert!(matches!(err, InstallError::NotAbsolute(_)));
    }

    #[test]
    fn writing_replaces_an_older_manifest() {
        let dir = std::env::temp_dir().join(format!("bruha-install-test-{}", std::process::id()));
        let target = dir.join("nested").join("com.bruha.recorder.json");
        write_manifest(&target, EXTENSION_ID, Path::new("/old/host")).unwrap();
        write_manifest(&target, EXTENSION_ID, Path::new("/new/host")).unwrap();
        let value: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&target).unwrap()).unwrap();
        assert_eq!(value["path"], "/new/host");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
