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

    /// `$XDG_RUNTIME_DIR` on Linux (already private to the user). Elsewhere, and when that is
    /// unset, a 0700 directory under the user's local data dir.
    pub fn socket_dir() -> PathBuf {
        dirs::runtime_dir().unwrap_or_else(|| {
            dirs::data_local_dir()
                .unwrap_or_else(|| PathBuf::from("."))
                .join("com.bruha.recorder")
        })
    }

    pub fn socket_path() -> PathBuf {
        socket_dir().join(format!("{}.sock", socket_label()))
    }

    pub fn ensure_private_dir(dir: &Path) -> io::Result<()> {
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)
    }

    pub fn name_for(path: &Path) -> io::Result<Name<'static>> {
        path.to_path_buf().to_fs_name::<GenericFilePath>()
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

/// Host side: opens a connection to the running app.
pub fn connect() -> io::Result<Stream> {
    Stream::connect(endpoint()?)
}

/// App side: binds the socket. Unix: the socket file is 0600 inside a 0700 directory, and a stale
/// file from a crashed run is replaced. Only one app runs at a time (single-instance plugin).
pub fn listen() -> io::Result<Listener> {
    #[cfg(unix)]
    {
        let path = match override_value() {
            Some(custom) => std::path::PathBuf::from(custom),
            None => unix::socket_path(),
        };
        if let Some(dir) = path.parent() {
            unix::ensure_private_dir(dir)?;
        }
    }
    listen_on(endpoint()?)
}

/// Binds a given name. The tests use it with a private socket name.
pub fn listen_on(name: Name<'static>) -> io::Result<Listener> {
    use interprocess::local_socket::ListenerOptions;
    #[cfg(unix)]
    {
        use interprocess::os::unix::local_socket::ListenerOptionsExt;
        ListenerOptions::new().name(name).try_overwrite(true).mode(0o600).create_sync()
    }
    #[cfg(windows)]
    {
        ListenerOptions::new().name(name).create_sync()
    }
}
