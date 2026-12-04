//! Runs the real `bruha-recorder-host` binary against a test socket server (plan Task 14 step 6).

use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::thread;
use std::time::Duration;

use interprocess::local_socket::traits::Listener as _;
use native_host::codec::{Inbound, MAX_INBOUND, read_frame};
use native_host::socket::{OVERRIDE_ENV, listen_custom};

const WAIT: Duration = Duration::from_secs(10);

/// A socket file path on Unix, a pipe name on Windows.
fn socket_path(tag: &str) -> String {
    let leaf = format!("bruha-host-test-{}-{tag}", std::process::id());
    if cfg!(windows) {
        leaf
    } else {
        std::env::temp_dir().join(format!("{leaf}.sock")).to_string_lossy().into_owned()
    }
}

fn diag(line: String) {
    let _ = writeln!(std::io::stderr(), "{line}");
}

fn now_us() -> u128 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_micros())
}

struct Host {
    child: Child,
    stdin: Option<ChildStdin>,
    stdout: ChildStdout,
}

impl Host {
    fn spawn(socket: &str) -> Self {
        diag(format!("DIAG spawning host for {socket} at_us={}", now_us()));
        let mut child = Command::new(env!("CARGO_BIN_EXE_bruha-recorder-host"))
            .env(OVERRIDE_ENV, socket)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .expect("the host binary starts");
        let stdin = child.stdin.take();
        let stdout = child.stdout.take().expect("piped stdout");
        Self { child, stdin, stdout }
    }

    fn call(&mut self, payload: &[u8]) -> String {
        let stdin = self.stdin.as_mut().expect("stdin is open");
        write_frame_raw(stdin, payload);
        match read_frame(&mut self.stdout).expect("a reply frame") {
            Inbound::Message(bytes) => String::from_utf8(bytes).expect("utf-8 reply"),
            other => panic!("expected a reply, got {other:?}"),
        }
    }

    /// Closes Chrome's end of the pipe and waits for the host to exit.
    fn close_and_wait(&mut self) -> bool {
        self.stdin = None;
        self.child.wait().expect("the host exits").success()
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        let _ = self.child.kill();
    }
}

/// Chrome's side of the framing, built by hand so it can also send frames the host must refuse.
fn write_frame_raw(out: &mut impl Write, payload: &[u8]) {
    out.write_all(&(payload.len() as u32).to_le_bytes()).unwrap();
    out.write_all(payload).unwrap();
    out.flush().unwrap();
}

/// A one-connection app stand-in: acknowledges every line, reports each line and the close.
fn fake_app(path: &str) -> (Receiver<Option<String>>, thread::JoinHandle<()>) {
    let _ = std::fs::remove_file(path);
    let listener = listen_custom(path).expect("listener");
    diag(format!("DIAG listening {path} at_us={}", now_us()));
    let (tx, rx) = channel();
    let handle = thread::spawn(move || {
        diag(format!("DIAG accepting at_us={}", now_us()));
        let stream = listener.accept().expect("a host connects");
        diag(format!("DIAG accepted at_us={}", now_us()));
        let mut reader = BufReader::new(stream);
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).unwrap() == 0 {
                tx.send(None).unwrap();
                return;
            }
            tx.send(Some(line.trim_end().to_string())).unwrap();
            let writer = reader.get_mut();
            writer.write_all(b"{\"ok\":true}\n").unwrap();
            writer.flush().unwrap();
        }
    });
    (rx, handle)
}

#[test]
fn a_framed_message_reaches_the_socket_and_closing_stdin_closes_the_connection() {
    let path = socket_path("flow");
    let (lines, app) = fake_app(&path);
    let mut host = Host::spawn(&path);

    let message = br#"{"v":1,"kind":"call_started","meet_session":"abc-defg-hij","at":1}"#;
    assert_eq!(host.call(message), r#"{"ok":true}"#);
    assert_eq!(
        lines.recv_timeout(WAIT).unwrap().as_deref(),
        Some(std::str::from_utf8(message).unwrap())
    );

    assert!(host.close_and_wait(), "the host exits cleanly when Chrome closes stdin");
    assert_eq!(lines.recv_timeout(WAIT).unwrap(), None, "the app sees the connection close");
    app.join().unwrap();
    let _ = std::fs::remove_file(&path);
}

#[test]
fn without_a_running_app_the_reply_says_so() {
    let path = socket_path("down");
    let _ = std::fs::remove_file(&path);
    let mut host = Host::spawn(&path);
    assert_eq!(host.call(br#"{"v":1}"#), r#"{"ok":false,"error":"app_not_running"}"#);
    assert!(host.close_and_wait());
}

#[test]
fn an_oversized_frame_is_refused_and_the_next_one_still_works() {
    let path = socket_path("big");
    let (lines, app) = fake_app(&path);
    let mut host = Host::spawn(&path);

    let big = vec![b'x'; MAX_INBOUND + 1];
    assert_eq!(host.call(&big), r#"{"ok":false,"error":"message_too_large"}"#);
    assert_eq!(host.call(br#"{"v":1}"#), r#"{"ok":true}"#);
    assert_eq!(lines.recv_timeout(WAIT).unwrap().as_deref(), Some(r#"{"v":1}"#));

    assert!(host.close_and_wait());
    assert_eq!(lines.recv_timeout(WAIT).unwrap(), None);
    app.join().unwrap();
    let _ = std::fs::remove_file(&path);
}

#[test]
fn a_message_with_a_line_break_is_refused() {
    let path = socket_path("nl");
    let (lines, app) = fake_app(&path);
    let mut host = Host::spawn(&path);
    assert_eq!(host.call(b"{\"v\":1}\n{\"v\":1}"), r#"{"ok":false,"error":"invalid_message"}"#);
    assert!(lines.try_recv().is_err(), "nothing reached the app");
    assert!(host.close_and_wait());
    assert_eq!(lines.recv_timeout(WAIT).unwrap(), None);
    app.join().unwrap();
    let _ = std::fs::remove_file(&path);
}

#[test]
fn zz_stress_connect_under_load() {
    let workers: Vec<_> = (0..8)
        .map(|t| {
            thread::spawn(move || {
                let mut bad = 0;
                for i in 0..12 {
                    let path = socket_path(&format!("s{t}x{i}"));
                    let (lines, app) = fake_app(&path);
                    let mut host = Host::spawn(&path);
                    let reply = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        host.call(br#"{"v":1}"#)
                    }));
                    if reply.as_deref().ok() != Some(r#"{"ok":true}"#) {
                        bad += 1;
                    }
                    let _ = host.close_and_wait();
                    let _ = lines.recv_timeout(Duration::from_secs(2));
                    drop(host);
                    let _ = std::fs::remove_file(&path);
                    let _ = app;
                }
                bad
            })
        })
        .collect();
    let bad: i32 = workers.into_iter().map(|w| w.join().unwrap()).sum();
    diag(format!("DIAG STRESS bad replies = {bad} of 96"));
}

/// Unix only: Windows resolves the profile folders by API, not by `HOME`, and `--install` also
/// writes the registry, so a test must not run it for real there.
#[test]
#[cfg(unix)]
fn install_writes_a_manifest_with_the_allowed_origins() {
    let home = std::env::temp_dir().join(format!("bruha-host-home-{}", std::process::id()));
    std::fs::create_dir_all(&home).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_bruha-recorder-host"))
        .arg("--install")
        .env("HOME", &home)
        .env("LOCALAPPDATA", &home)
        .output()
        .expect("--install runs");
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let printed = String::from_utf8(output.stdout).unwrap();
    let manifest: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(printed.trim()).unwrap()).unwrap();
    // One origin (the dev ID) unless this build was made with BRUHA_STORE_EXTENSION_ID set, which
    // adds the store ID as the second.
    let mut expected = vec![format!("chrome-extension://{}/", native_host::install::EXTENSION_ID)];
    if let Some(store) = native_host::install::STORE_EXTENSION_ID.filter(|id| !id.trim().is_empty()) {
        if store.trim() != native_host::install::EXTENSION_ID {
            expected.push(format!("chrome-extension://{}/", store.trim()));
        }
    }
    let origins: Vec<String> = manifest["allowed_origins"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect();
    assert_eq!(origins, expected);
    assert_eq!(manifest["path"], env!("CARGO_BIN_EXE_bruha-recorder-host"));
    std::fs::remove_dir_all(&home).unwrap();
}
