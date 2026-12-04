//! The per-user local socket the native host and the app talk over (plan D6 A): a Unix socket file
//! with mode 0600 in a per-user directory on macOS and Linux, a named pipe on Windows. No TCP port.
//!
//! Linux abstract sockets (`GenericNamespaced`) were rejected: they have no file mode, so any local
//! user could connect to one.

use std::io;

use interprocess::local_socket::{Listener, Name, Stream, traits::Stream as _};

pub const SOCKET_STEM: &str = "bruha-recorder";

/// Debug builds only: lets the integration tests point the host binary at a private socket. A
/// release binary ignores it, so the shipped host can only reach the per-user socket.
pub const OVERRIDE_ENV: &str = "BRUHA_RECORDER_SOCKET";

/// `bruha-recorder-<username>`, with anything outside `[A-Za-z0-9_-]` replaced so the name is safe
/// in a file name and a pipe name.
pub fn socket_label() -> String {
    let user = std::env::var("USER")
        .or_else(|_| std::env::var("USERNAME"))
        .unwrap_or_else(|_| "user".to_string());
    label_for(&user)
}

pub fn label_for(user: &str) -> String {
    let clean: String = user
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
        .collect();
    format!("{SOCKET_STEM}-{clean}")
}

#[cfg(unix)]
mod unix {
    use super::*;
    use interprocess::local_socket::{GenericFilePath, ToFsName};
    use std::os::unix::fs::DirBuilderExt;
    use std::path::{Path, PathBuf};

    /// `$XDG_RUNTIME_DIR` on Linux (private to the user). Elsewhere, and when that is unset, an
    /// `ipc` directory of its own under the app's data dir, so the 0700 mode never touches the
    /// rest of that dir. Keep the path short: a Unix socket path must stay under 104 bytes.
    pub fn socket_dir() -> PathBuf {
        dirs::runtime_dir().unwrap_or_else(|| {
            dirs::data_local_dir()
                .unwrap_or_else(|| PathBuf::from("."))
                .join("com.bruha.recorder")
                .join("ipc")
        })
    }

    pub fn socket_path() -> PathBuf {
        socket_dir().join(format!("{SOCKET_STEM}.sock"))
    }

    /// Creates `dir` if needed and makes it readable by this user only.
    pub fn ensure_private_dir(dir: &Path) -> io::Result<()> {
        use std::os::unix::fs::PermissionsExt;
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
    }

    pub fn name_for(path: &Path) -> io::Result<Name<'static>> {
        path.to_path_buf().to_fs_name::<GenericFilePath>()
    }

    /// Binds the socket file with mode 0600. macOS cannot `fchmod` a socket, so there the bind
    /// happens without a mode and the file is chmod-ed straight after; the directory is 0700, so
    /// nobody else can reach the file in between.
    pub fn bind(path: &Path) -> io::Result<Listener> {
        use interprocess::local_socket::ListenerOptions;
        use interprocess::os::unix::local_socket::ListenerOptionsExt;
        use std::os::unix::fs::PermissionsExt;
        // sun_path is 104 bytes on macOS and 108 on Linux, with the terminating NUL.
        if path.as_os_str().len() >= 100 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("socket path is too long for a Unix socket: {}", path.display()),
            ));
        }
        let name = name_for(path)?;
        let with_mode = ListenerOptions::new()
            .name(name.clone())
            .try_overwrite(true)
            .mode(0o600)
            .create_sync();
        match with_mode {
            Err(e) if e.kind() == io::ErrorKind::Unsupported => {
                let listener =
                    ListenerOptions::new().name(name).try_overwrite(true).create_sync()?;
                std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
                Ok(listener)
            }
            other => other,
        }
    }
}

#[cfg(unix)]
pub use unix::{socket_dir, socket_path};

/// The socket name the app listens on and the host connects to.
pub fn endpoint() -> io::Result<Name<'static>> {
    match override_value() {
        Some(custom) => name_from(&custom),
        None => default_name(),
    }
}

/// A socket name from a caller-chosen string: a file path on Unix, a pipe name on Windows.
pub fn name_from(custom: &str) -> io::Result<Name<'static>> {
    #[cfg(unix)]
    {
        unix::name_for(std::path::Path::new(custom))
    }
    #[cfg(windows)]
    {
        use interprocess::local_socket::{GenericNamespaced, ToNsName};
        custom.to_string().to_ns_name::<GenericNamespaced>()
    }
}

fn default_name() -> io::Result<Name<'static>> {
    #[cfg(unix)]
    {
        unix::name_for(&unix::socket_path())
    }
    #[cfg(windows)]
    {
        name_from(&socket_label())
    }
}

fn override_value() -> Option<String> {
    if cfg!(debug_assertions) {
        std::env::var(OVERRIDE_ENV).ok().filter(|v| !v.is_empty())
    } else {
        None
    }
}

/// The access list of the app's Windows pipe: full access for the user with this SID and for
/// SYSTEM, nothing for anyone else. `P` blocks inherited entries. Pure text, so it is tested on
/// every platform.
pub fn pipe_sddl(user_sid: &str) -> String {
    format!("D:P(A;;GA;;;{user_sid})(A;;GA;;;SY)")
}

/// Host side: opens a connection to the running app. On Windows it also checks that the pipe's
/// server runs as this user, before the caller sends anything (see `win_pipe`).
pub fn connect() -> io::Result<Stream> {
    let stream = Stream::connect(endpoint()?).map_err(|e| {
        eprintln!("DIAG stage=connect {e:?}");
        e
    })?;
    #[cfg(windows)]
    crate::win_pipe::verify_server_is_same_user(&stream).map_err(|e| {
        eprintln!("DIAG stage=verify {e:?}");
        e
    })?;
    Ok(stream)
}

/// App side: binds the socket. Unix: the socket file is 0600 inside a 0700 directory, and a stale
/// file from a crashed run is replaced. Only one app runs at a time (single-instance plugin).
pub fn listen() -> io::Result<Listener> {
    match override_value() {
        Some(custom) => listen_custom(&custom),
        None => {
            #[cfg(unix)]
            {
                let path = unix::socket_path();
                if let Some(dir) = path.parent() {
                    unix::ensure_private_dir(dir)?;
                }
                unix::bind(&path)
            }
            #[cfg(windows)]
            {
                listen_custom(&socket_label())
            }
        }
    }
}

/// Binds a caller-chosen name (a file path on Unix, a pipe name on Windows). The tests use it
/// with a private socket; on Unix the file is still created with mode 0600.
pub fn listen_custom(custom: &str) -> io::Result<Listener> {
    #[cfg(unix)]
    {
        unix::bind(std::path::Path::new(custom))
    }
    #[cfg(windows)]
    {
        use interprocess::local_socket::ListenerOptions;
        use interprocess::os::windows::local_socket::ListenerOptionsExt;
        use interprocess::os::windows::security_descriptor::SecurityDescriptor;
        use widestring::U16CString;
        let sddl = U16CString::from_str(crate::win_pipe::current_user_sddl()?)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
        let descriptor = SecurityDescriptor::deserialize(&sddl)?;
        ListenerOptions::new()
            .name(name_from(custom)?)
            .security_descriptor(descriptor)
            .create_sync()
    }
}

#[cfg(test)]
mod sddl_tests {
    use super::pipe_sddl;

    #[test]
    fn the_pipe_acl_names_one_user_and_system_and_blocks_inheritance() {
        let sddl = pipe_sddl("S-1-5-21-111-222-333-1001");
        assert_eq!(sddl, "D:P(A;;GA;;;S-1-5-21-111-222-333-1001)(A;;GA;;;SY)");
        assert_eq!(sddl.matches("(A;").count(), 2, "exactly two access entries");
        assert!(sddl.starts_with("D:P"), "protected, so nothing is inherited");
        for open_to_all in [";;WD)", ";;AU)", ";;BU)", ";;IU)"] {
            assert!(!sddl.contains(open_to_all), "{sddl}");
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn scratch(tag: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!("bruha-socket-test-{}-{tag}", std::process::id()))
    }

    #[test]
    fn the_socket_file_is_private_to_the_user() {
        let dir = scratch("mode");
        unix::ensure_private_dir(&dir).unwrap();
        let path = dir.join("a.sock");
        let _listener = listen_custom(path.to_str().unwrap()).unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_socket_directory_is_made_private_even_when_it_already_exists() {
        let dir = scratch("dir");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        unix::ensure_private_dir(&dir).unwrap();
        let mode = std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_stale_socket_file_is_replaced() {
        let dir = scratch("stale");
        unix::ensure_private_dir(&dir).unwrap();
        let path = dir.join("b.sock");
        drop(listen_custom(path.to_str().unwrap()).unwrap());
        std::fs::write(&path, b"leftover").unwrap();
        let _again = listen_custom(path.to_str().unwrap()).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_path_too_long_for_a_unix_socket_is_refused_with_a_reason() {
        let long = scratch(&"x".repeat(120));
        let err = listen_custom(long.to_str().unwrap()).err().expect("refused");
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
    }

    #[test]
    fn the_default_socket_lives_in_a_directory_of_its_own() {
        let path = unix::socket_path();
        assert!(path.to_string_lossy().ends_with("bruha-recorder.sock"));
        assert!(path.as_os_str().len() < 100, "{}", path.display());
    }

    #[test]
    fn labels_keep_only_safe_characters() {
        assert_eq!(label_for("ana.maria o'neil"), "bruha-recorder-ana_maria_o_neil");
    }
}
