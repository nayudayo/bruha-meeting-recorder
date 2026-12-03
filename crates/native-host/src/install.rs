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

/// The Chrome Web Store item ID, read when this crate is compiled from `BRUHA_STORE_EXTENSION_ID`
/// (`scripts/build-host.mjs` checks the value and passes it on). The store assigns its own ID and
/// drops `key`, so the store build is a second extension ID. `None` (unset) means dev only.
pub const STORE_EXTENSION_ID: Option<&str> = option_env!("BRUHA_STORE_EXTENSION_ID");

#[derive(Debug, thiserror::Error)]
pub enum InstallError {
    #[error("host path {0} is not absolute")]
    NotAbsolute(PathBuf),
    #[error("no home or local data directory for this user")]
    NoHome,
    #[error(
        "BRUHA_STORE_EXTENSION_ID \"{0}\" is not a Chrome extension ID (32 letters a to p); \
         rebuild with the item ID from the Chrome Web Store dashboard"
    )]
    BadStoreId(String),
    #[error("host path {path} is not safe to register: {reason}")]
    UnsafeHostPath { path: PathBuf, reason: String },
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

/// Where an AppImage's host copy lives: `<data_local>/com.bruha.recorder/bin/bruha-recorder-host`.
/// The AppImage itself runs from a temporary mount that disappears when the app quits, so Chrome
/// cannot be pointed there.
pub fn stable_host_path(data_local: &Path) -> PathBuf {
    data_local.join("com.bruha.recorder").join("bin").join(HOST_BINARY)
}

/// The path to register for the host: the stable copy when the app runs as an
/// AppImage (under `data_local`), otherwise the file `bundled` beside the executable.
pub fn registration_path(bundled: &Path, appimage: bool, data_local: &Path) -> PathBuf {
    if appimage { stable_host_path(data_local) } else { bundled.to_path_buf() }
}

/// Why `host` must not be registered, or `None` when it is fine. Chrome runs the registered path
/// whenever the extension connects, with the app running or not, so the path must stay under the user's
/// control: its folder cannot be one any other user can write to, and it cannot sit under a
/// temporary directory (`temp_dirs`) where another user could create the folder first.
pub fn host_path_problem(host: &Path, temp_dirs: &[PathBuf]) -> Option<String> {
    let Some(parent) = host.parent() else {
        return Some("it has no folder".into());
    };
    let folder = std::fs::canonicalize(parent).unwrap_or_else(|_| parent.to_path_buf());
    for temp in temp_dirs {
        let temp = std::fs::canonicalize(temp).unwrap_or_else(|_| temp.clone());
        if folder.starts_with(&temp) {
            return Some(format!("its folder is under the temporary directory {}", temp.display()));
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        match std::fs::metadata(&folder) {
            Ok(meta) if meta.permissions().mode() & 0o002 != 0 => {
                return Some(format!("its folder {} is writable by every user", folder.display()));
            }
            Ok(_) => {}
            Err(e) => return Some(format!("its folder {} cannot be read: {e}", folder.display())),
        }
    }
    None
}

/// The directories whose children count as temporary: the OS temp dir (`TMPDIR`) and the fixed
/// Unix ones.
pub fn temp_dirs() -> Vec<PathBuf> {
    let mut dirs = vec![std::env::temp_dir()];
    if cfg!(unix) {
        dirs.push(PathBuf::from("/tmp"));
        dirs.push(PathBuf::from("/var/tmp"));
    }
    dirs
}

/// Copies the bundled host to `dest` (mode 0700 inside a 0700 folder on Unix) and replaces any
/// older copy in one step, so Chrome never sees half a file.
pub fn install_host_copy(bundled: &Path, dest: &Path) -> Result<(), InstallError> {
    let dir = dest.parent().unwrap_or_else(|| Path::new("."));
    create_private_dir(dir)?;
    let staging = dest.with_extension("new");
    std::fs::copy(bundled, &staging).map_err(|e| InstallError::io(&staging, e))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&staging, std::fs::Permissions::from_mode(0o700))
            .map_err(|e| InstallError::io(&staging, e))?;
    }
    std::fs::rename(&staging, dest).map_err(|e| InstallError::io(dest, e))
}

fn create_private_dir(dir: &Path) -> Result<(), InstallError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
            .map_err(|e| InstallError::io(dir, e))?;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
            .map_err(|e| InstallError::io(dir, e))
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir_all(dir).map_err(|e| InstallError::io(dir, e))
    }
}

/// The host path to register for this run. Under an AppImage (`APPIMAGE` set) the bundled host
/// sits in a temporary mount, so it is copied to the stable per-user path first; otherwise the
/// bundled file is used where it is. `ensure_host_manifest` still refuses an unsafe result.
pub fn prepare_host(bundled: &Path, appimage: bool) -> Result<PathBuf, InstallError> {
    let data_local = dirs::data_local_dir().ok_or(InstallError::NoHome)?;
    let path = registration_path(bundled, appimage, &data_local);
    if appimage {
        install_host_copy(bundled, &path)?;
    }
    Ok(path)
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

/// The extension IDs the host answers to: `dev` (the pinned-key build), then the Chrome Web Store ID
/// when one is set. Unset or blank means dev only. A set value must be 32 letters `a..p`; anything
/// else is an error, because a typo here would silently lock the store build out.
pub fn allowed_extension_ids(dev: &str, store: Option<&str>) -> Result<Vec<String>, InstallError> {
    let mut ids = vec![dev.to_string()];
    let store = store.map(str::trim).filter(|id| !id.is_empty());
    if let Some(store) = store {
        if store.len() != 32 || !store.chars().all(|c| ('a'..='p').contains(&c)) {
            return Err(InstallError::BadStoreId(store.to_string()));
        }
        if store != dev {
            ids.push(store.to_string());
        }
    }
    Ok(ids)
}

/// The manifest body. `allowed_origins` holds exactly the given extensions, one origin each;
/// Chrome takes no wildcards.
pub fn manifest_json(extension_ids: &[String], host_path: &Path) -> String {
    let origins: Vec<String> =
        extension_ids.iter().map(|id| format!("chrome-extension://{id}/")).collect();
    let body = json!({
        "name": HOST_NAME,
        "description": "Bruha Recorder: passes Google Meet call events to the desktop app",
        "path": host_path,
        "type": "stdio",
        "allowed_origins": origins,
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
    if let Some(reason) = host_path_problem(host_path, &temp_dirs()) {
        return Err(InstallError::UnsafeHostPath { path: host_path.to_path_buf(), reason });
    }
    let ids = allowed_extension_ids(extension_id, STORE_EXTENSION_ID)?;
    let target = manifest_file_path()?;
    write_manifest(&target, &ids, host_path)?;
    #[cfg(windows)]
    register_in_registry(&target)?;
    Ok(target)
}

fn write_manifest(target: &Path, extension_ids: &[String], host_path: &Path) -> Result<(), InstallError> {
    let dir = target.parent().unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(dir).map_err(|e| InstallError::io(dir, e))?;
    let staging = target.with_extension("json.tmp");
    std::fs::write(&staging, manifest_json(extension_ids, host_path))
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

    const STORE_ID: &str = "abcdefghijklmnopabcdefghijklmnop";

    fn dev_only() -> Vec<String> {
        allowed_extension_ids(EXTENSION_ID, None).unwrap()
    }

    #[test]
    fn the_manifest_json_names_one_origin_and_the_host_path() {
        let text = manifest_json(&dev_only(), Path::new("/opt/bruha/bruha-recorder-host"));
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
    fn with_a_store_id_both_origins_are_allowed_dev_first() {
        let ids = allowed_extension_ids(EXTENSION_ID, Some(STORE_ID)).unwrap();
        let text = manifest_json(&ids, Path::new("/opt/bruha/bruha-recorder-host"));
        let value: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(
            value["allowed_origins"],
            json!([
                format!("chrome-extension://{EXTENSION_ID}/"),
                format!("chrome-extension://{STORE_ID}/")
            ])
        );
    }

    #[test]
    fn an_unset_or_blank_store_id_leaves_only_the_dev_origin() {
        assert_eq!(allowed_extension_ids(EXTENSION_ID, None).unwrap(), vec![EXTENSION_ID]);
        assert_eq!(allowed_extension_ids(EXTENSION_ID, Some("")).unwrap(), vec![EXTENSION_ID]);
        assert_eq!(allowed_extension_ids(EXTENSION_ID, Some("  ")).unwrap(), vec![EXTENSION_ID]);
    }

    #[test]
    fn a_store_id_equal_to_the_dev_id_is_listed_once() {
        assert_eq!(
            allowed_extension_ids(EXTENSION_ID, Some(EXTENSION_ID)).unwrap(),
            vec![EXTENSION_ID]
        );
    }

    #[test]
    fn a_malformed_store_id_is_refused_not_written() {
        for bad in ["short", "ABCDEFGHIJKLMNOPABCDEFGHIJKLMNOP", "qqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq", "*"] {
            let err = allowed_extension_ids(EXTENSION_ID, Some(bad)).unwrap_err();
            assert!(matches!(err, InstallError::BadStoreId(_)), "{bad}: {err}");
        }
        let too_long = format!("{STORE_ID}a");
        assert!(allowed_extension_ids(EXTENSION_ID, Some(&too_long)).is_err());
    }

    #[test]
    fn the_build_time_store_id_is_valid_or_absent() {
        // `BRUHA_STORE_EXTENSION_ID` is read when this crate is compiled; whatever it was, it must
        // pass the same check the installer applies.
        assert!(allowed_extension_ids(EXTENSION_ID, STORE_EXTENSION_ID).is_ok());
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

    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("bruha-host-test-{}-{tag}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn an_appimage_registers_the_stable_copy_not_the_temporary_mount() {
        let mounted = Path::new("/tmp/.mount_BruhaXYZ/usr/bin/bruha-recorder-host");
        let data = Path::new("/home/ana/.local/share");
        assert_eq!(
            registration_path(mounted, true, data),
            Path::new("/home/ana/.local/share/com.bruha.recorder/bin/bruha-recorder-host")
        );
        assert_eq!(registration_path(mounted, false, data), mounted, "a normal install stays beside the exe");
    }

    #[test]
    fn a_host_under_a_temporary_directory_is_refused() {
        let dir = scratch("under-temp");
        let mount = dir.join(".mount_BruhaXYZ").join("usr").join("bin");
        std::fs::create_dir_all(&mount).unwrap();
        let reason = host_path_problem(&mount.join(HOST_BINARY), &[std::env::temp_dir()])
            .expect("refused");
        assert!(reason.contains("temporary"), "{reason}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    fn chmod(path: &Path, mode: u32) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_host_in_an_ordinary_private_folder_is_accepted() {
        let dir = scratch("ok");
        chmod(&dir, 0o755);
        let host = dir.join(HOST_BINARY);
        let elsewhere = vec![PathBuf::from("/definitely/not/here")];
        assert_eq!(host_path_problem(&host, &elsewhere), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_host_in_a_world_writable_folder_is_refused() {
        let dir = scratch("open");
        chmod(&dir, 0o777);
        let reason = host_path_problem(&dir.join(HOST_BINARY), &[]).expect("refused");
        assert!(reason.contains("writable by every user"), "{reason}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn ensure_host_manifest_refuses_an_unsafe_host_before_writing_anything() {
        let host = std::env::temp_dir().join(HOST_BINARY);
        let err = ensure_host_manifest(EXTENSION_ID, &host).unwrap_err();
        assert!(matches!(err, InstallError::UnsafeHostPath { .. }), "{err}");
    }

    #[cfg(unix)]
    #[test]
    fn the_stable_copy_is_private_and_replaces_an_older_one() {
        use std::os::unix::fs::PermissionsExt;
        let root = scratch("copy");
        let bundled = root.join("bundled-host");
        std::fs::write(&bundled, b"new build").unwrap();
        let dest = stable_host_path(&root);
        install_host_copy(&bundled, &dest).unwrap();
        std::fs::write(&bundled, b"newer build").unwrap();
        install_host_copy(&bundled, &dest).unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), b"newer build");
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&dest), 0o700);
        assert_eq!(mode(dest.parent().unwrap()), 0o700);
        assert!(!dest.with_extension("new").exists(), "no staging file is left behind");
        std::fs::remove_dir_all(&root).unwrap();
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
        write_manifest(&target, &dev_only(), Path::new("/old/host")).unwrap();
        write_manifest(&target, &dev_only(), Path::new("/new/host")).unwrap();
        let value: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&target).unwrap()).unwrap();
        assert_eq!(value["path"], "/new/host");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
