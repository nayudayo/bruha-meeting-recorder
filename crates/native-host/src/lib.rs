//! Shared pieces of the Chrome Native Messaging host (`bruha-recorder-host`) and the desktop app:
//! the stdio framing, the per-user local socket, and the host manifest installer.

pub mod codec;
pub mod host;
pub mod install;
pub mod socket;
#[cfg(windows)]
mod win_pipe;
