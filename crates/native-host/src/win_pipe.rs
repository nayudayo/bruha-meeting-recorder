//! Windows named-pipe hardening (security audit 2026-12, finding A01): who may open the app's pipe,
//! and whether the host talks to the right server.
//!
//! * The app creates the pipe with a protected ACL that grants access to its own user and SYSTEM
//!   only ([`current_user_sddl`]). The default ACL lets every local user read the pipe.
//! * The host checks, right after it connects and before it sends a byte, that the server process
//!   runs as the same user ([`verify_server_is_same_user`]). A pipe someone else created first fails
//!   that check. The host sends nothing before the check, and a pipe server can only impersonate a
//!   client after reading from it, so a refused server never gets the host's token.
//!
//! `interprocess` 2.4.11 does not expose `SECURITY_SQOS_PRESENT` on the client open, so the
//! impersonation level cannot be lowered. The ordering above is what stands in for it.

use std::io;
use std::os::windows::io::{FromRawHandle, OwnedHandle, RawHandle};
use std::ptr;

use interprocess::local_socket::Stream;
use interprocess::local_socket::traits::StreamCommon as _;
use windows_sys::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, HANDLE, LocalFree};
use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
use windows_sys::Win32::Security::{GetTokenInformation, TOKEN_QUERY, TOKEN_USER, TokenUser};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION,
};

use crate::socket::pipe_sddl;

/// The SDDL string for this process's own pipe: this user and SYSTEM, nobody else.
pub fn current_user_sddl() -> io::Result<String> {
    let me = current_process_user_sid()?;
    Ok(pipe_sddl(&me))
}

/// Refuses a stream whose server process runs as a different user than this process.
pub fn verify_server_is_same_user(stream: &Stream) -> io::Result<()> {
    let creds = stream.peer_creds().map_err(|e| {
        eprintln!("DIAG verify step=peer_creds {e:?}");
        e
    })?;
    let pid = creds
        .pid()
        .ok_or_else(|| io::Error::other("the pipe server's process id is not known"))?;
    let server = user_sid_of_process(pid).map_err(|e| {
        eprintln!("DIAG verify step=server_sid pid={pid} {e:?}");
        io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("could not read the user of the pipe server (process {pid}): {e}"),
        )
    })?;
    let me = current_process_user_sid().map_err(|e| {
        eprintln!("DIAG verify step=current_sid {e:?}");
        e
    })?;
    if server == me {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("the pipe server (process {pid}) runs as another user"),
        ))
    }
}

fn current_process_user_sid() -> io::Result<String> {
    // SAFETY: GetCurrentProcess returns a pseudo handle that needs no closing.
    user_sid_of_process_handle(unsafe { GetCurrentProcess() })
}

fn user_sid_of_process(pid: u32) -> io::Result<String> {
    // SAFETY: plain call; a null handle is checked below.
    let raw = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if raw.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `raw` is a handle this call owns; OwnedHandle closes it.
    let process = unsafe { OwnedHandle::from_raw_handle(raw as RawHandle) };
    user_sid_of_process_handle(std::os::windows::io::AsRawHandle::as_raw_handle(&process) as HANDLE)
}

fn user_sid_of_process_handle(process: HANDLE) -> io::Result<String> {
    let mut token: HANDLE = ptr::null_mut();
    // SAFETY: `token` is a valid out pointer.
    if unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: OpenProcessToken succeeded, so this call owns the token handle.
    let token = unsafe { OwnedHandle::from_raw_handle(token as RawHandle) };
    token_user_sid(std::os::windows::io::AsRawHandle::as_raw_handle(&token) as HANDLE)
}

fn token_user_sid(token: HANDLE) -> io::Result<String> {
    let mut needed: u32 = 0;
    // SAFETY: a null buffer with length 0 asks for the size.
    let sized = unsafe { GetTokenInformation(token, TokenUser, ptr::null_mut(), 0, &mut needed) };
    let err = io::Error::last_os_error();
    if sized != 0 || err.raw_os_error() != Some(ERROR_INSUFFICIENT_BUFFER as i32) || needed == 0 {
        return Err(err);
    }
    // u64 elements keep the buffer aligned for TOKEN_USER.
    let mut buffer = vec![0u64; (needed as usize).div_ceil(8)];
    // SAFETY: the buffer holds at least `needed` bytes.
    let filled = unsafe {
        GetTokenInformation(token, TokenUser, buffer.as_mut_ptr().cast(), needed, &mut needed)
    };
    if filled == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the call filled the aligned buffer with a TOKEN_USER whose SID points into it.
    let sid = unsafe { (*buffer.as_ptr().cast::<TOKEN_USER>()).User.Sid };
    let mut text: *mut u16 = ptr::null_mut();
    // SAFETY: `sid` is valid for the life of `buffer`; `text` is a valid out pointer.
    if unsafe { ConvertSidToStringSidW(sid, &mut text) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: on success `text` is a NUL-terminated UTF-16 string that LocalFree releases.
    let sid_text = unsafe {
        let mut len = 0;
        while *text.add(len) != 0 {
            len += 1;
        }
        let owned = String::from_utf16_lossy(std::slice::from_raw_parts(text, len));
        LocalFree(text.cast());
        owned
    };
    Ok(sid_text)
}
