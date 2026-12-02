//! `bruha-recorder-host`: started by Chrome (only for the Bruha Recorder extension) over stdio.
//! `bruha-recorder-host --install` writes the Native Messaging manifest by hand.

use std::process::ExitCode;

use native_host::host;
use native_host::install::{EXTENSION_ID, ensure_host_manifest};

fn main() -> ExitCode {
    // Chrome passes the caller's origin (and on Windows a parent-window flag); only `--install` is ours.
    if std::env::args().nth(1).as_deref() == Some("--install") {
        return install();
    }
    match host::run(std::io::stdin().lock(), std::io::stdout().lock()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("bruha-recorder-host: {e}");
            ExitCode::FAILURE
        }
    }
}

fn install() -> ExitCode {
    let installed = std::env::current_exe()
        .map_err(|e| e.to_string())
        .and_then(|exe| ensure_host_manifest(EXTENSION_ID, &exe).map_err(|e| e.to_string()));
    match installed {
        Ok(manifest) => {
            println!("{}", manifest.display());
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("bruha-recorder-host --install: {e}");
            ExitCode::FAILURE
        }
    }
}
