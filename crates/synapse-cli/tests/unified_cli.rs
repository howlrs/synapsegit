#![cfg(unix)]

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};
use synapse_core::Repository;

static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

struct TempDirectory(PathBuf);

impl TempDirectory {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "synapse-unified-cli-{}-{}",
            std::process::id(),
            NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        // macOS's /var temporary directory is a symlink; publication requires
        // real parent paths. Resolve the fixture directory, not binary aliases.
        Self(path.canonicalize().unwrap())
    }

    fn join(&self, name: impl AsRef<Path>) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for TempDirectory {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn binary() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_synapse"))
}

fn run(arguments: &[&str]) -> Output {
    Command::new(binary()).args(arguments).output().unwrap()
}

#[test]
fn canonical_dispatch_uses_canonical_help_and_one_synapse_version() {
    let help = run(&["--help"]);
    assert!(help.status.success());
    let help = String::from_utf8(help.stdout).unwrap();
    assert!(help.contains("synapse serve --project"));
    assert!(help.contains("synapse present export"));

    for arguments in [
        ["--version"].as_slice(),
        ["serve", "--version"].as_slice(),
        ["present", "--version"].as_slice(),
    ] {
        let output = run(arguments);
        assert!(output.status.success());
        assert_eq!(
            String::from_utf8(output.stdout).unwrap(),
            format!("synapse {}\n", env!("CARGO_PKG_VERSION"))
        );
    }

    let serve_help = run(&["serve", "--help"]);
    assert!(serve_help.status.success());
    assert!(
        String::from_utf8(serve_help.stdout)
            .unwrap()
            .contains("synapse serve --project")
    );
    let present_help = run(&["present", "--help"]);
    assert!(present_help.status.success());
    assert!(
        String::from_utf8(present_help.stdout)
            .unwrap()
            .contains("synapse present export")
    );
    let present_error = run(&["present", "unknown"]);
    assert_eq!(present_error.status.code(), Some(1));
    let present_error = String::from_utf8(present_error.stderr).unwrap();
    assert!(present_error.starts_with("usage_error: unknown command \"unknown\""));
    assert!(present_error.contains("synapse present export"));
    assert!(!present_error.contains("synapse-present export"));
}

#[test]
fn basename_aliases_keep_the_legacy_contract_without_resolving_symlinks() {
    let temporary = TempDirectory::new();
    let local = temporary.join("synapse-local");
    let present = temporary.join("synapse-present");
    symlink(binary(), &local).unwrap();
    symlink(binary(), &present).unwrap();

    let local_help = Command::new(&local).arg("--help").output().unwrap();
    assert!(local_help.status.success());
    assert!(
        String::from_utf8(local_help.stdout)
            .unwrap()
            .contains("synapse-local --project")
    );
    let local_version = Command::new(&local).arg("--version").output().unwrap();
    assert_eq!(
        String::from_utf8(local_version.stdout).unwrap(),
        format!("synapse-local {}\n", env!("CARGO_PKG_VERSION"))
    );
    let local_error = Command::new("./synapse-local")
        .current_dir(&temporary.0)
        .arg("--unknown")
        .output()
        .unwrap();
    assert!(
        String::from_utf8(local_error.stderr)
            .unwrap()
            .starts_with("synapse-local: unknown command-line option")
    );
    let path_local = Command::new("synapse-local")
        .env("PATH", &temporary.0)
        .arg("--version")
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8(path_local.stdout).unwrap(),
        format!("synapse-local {}\n", env!("CARGO_PKG_VERSION"))
    );

    let present_help = Command::new(&present).arg("--help").output().unwrap();
    assert!(present_help.status.success());
    assert!(
        String::from_utf8(present_help.stdout)
            .unwrap()
            .contains("synapse-present export")
    );
    let present_version = Command::new(&present).arg("--version").output().unwrap();
    assert_eq!(
        String::from_utf8(present_version.stdout).unwrap(),
        format!("synapse-present {}\n", env!("CARGO_PKG_VERSION"))
    );
    let present_error = Command::new(&present).arg("unknown").output().unwrap();
    assert_eq!(present_error.status.code(), Some(1));
    let present_error = String::from_utf8(present_error.stderr).unwrap();
    assert!(present_error.starts_with("usage_error: unknown command \"unknown\""));
    assert!(present_error.contains("synapse-present export"));

    // Help after a present subcommand must not export into `./--help` or
    // validate `--help` as a bundle, for either invocation name.
    let workspace = temporary.join("work");
    fs::create_dir(&workspace).unwrap();
    drop(Repository::open(workspace.join("repo")).unwrap());
    for (program, prefix, usage) in [
        (binary(), &["present"][..], "synapse present export <repo>"),
        (present, &[][..], "synapse-present export <repo>"),
    ] {
        for arguments in [
            &["export", "repo", "--help"][..],
            &["export", "repo", "out", "-h"],
            &["preview", "--help"],
            &["preview", "out", "-h"],
        ] {
            let output = Command::new(&program)
                .current_dir(&workspace)
                .args(prefix)
                .args(arguments)
                .output()
                .unwrap();
            assert!(output.status.success(), "{program:?} {arguments:?}");
            assert!(
                String::from_utf8(output.stdout).unwrap().contains(usage),
                "{program:?} {arguments:?}"
            );
            assert!(output.stderr.is_empty(), "{program:?} {arguments:?}");
        }
    }
    assert_eq!(fs::read_dir(&workspace).unwrap().count(), 1);
}

#[test]
fn canonical_present_export_and_preview_are_dispatched_separately_from_core_export() {
    let temporary = TempDirectory::new();
    let repository = temporary.join("repository");
    Repository::open(&repository).unwrap();
    let bundle = temporary.join("bundle");

    let export = run(&[
        "present",
        "export",
        repository.to_str().unwrap(),
        bundle.to_str().unwrap(),
    ]);
    assert!(
        export.status.success(),
        "{}",
        String::from_utf8_lossy(&export.stderr)
    );
    assert!(bundle.join("projection.json").is_file());
    let preview = run(&["present", "preview", bundle.to_str().unwrap()]);
    assert!(
        preview.status.success(),
        "{}",
        String::from_utf8_lossy(&preview.stderr)
    );

    let core_export = run(&[
        "export",
        repository.to_str().unwrap(),
        temporary.join("archive").to_str().unwrap(),
    ]);
    assert!(
        core_export.status.success(),
        "{}",
        String::from_utf8_lossy(&core_export.stderr)
    );
    assert!(temporary.join("archive/manifest.json").is_file());
}

#[test]
fn local_errors_use_the_invocation_label() {
    let canonical = run(&["serve", "--unknown"]);
    assert_eq!(canonical.status.code(), Some(1));
    assert!(
        String::from_utf8(canonical.stderr)
            .unwrap()
            .starts_with("synapse serve: unknown command-line option")
    );
}

#[test]
fn closed_stdout_is_successful_for_canonical_help_routes() {
    for arguments in [
        &["--help"][..],
        &["serve", "--help"],
        &["present", "--help"],
    ] {
        let (reader, writer) = std::io::pipe().unwrap();
        drop(reader);
        let output = Command::new(binary())
            .args(arguments)
            .stdout(writer)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{arguments:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    let temporary = TempDirectory::new();
    let local = temporary.join("synapse-local");
    let present = temporary.join("synapse-present");
    symlink(binary(), &local).unwrap();
    symlink(binary(), &present).unwrap();
    for program in [&local, &present] {
        let (reader, writer) = std::io::pipe().unwrap();
        drop(reader);
        let output = Command::new(program)
            .arg("--help")
            .stdout(writer)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}: {}",
            program.display(),
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

#[cfg(target_os = "linux")]
#[test]
fn local_version_reports_non_broken_stdout_failures() {
    let full = fs::OpenOptions::new()
        .write(true)
        .open("/dev/full")
        .unwrap();
    let canonical = Command::new(binary())
        .args(["serve", "--version"])
        .stdout(full)
        .output()
        .unwrap();
    assert_eq!(canonical.status.code(), Some(1));
    assert!(
        String::from_utf8(canonical.stderr)
            .unwrap()
            .starts_with("synapse serve: write standard output:")
    );

    let temporary = TempDirectory::new();
    let local = temporary.join("synapse-local");
    symlink(binary(), &local).unwrap();
    let full = fs::OpenOptions::new()
        .write(true)
        .open("/dev/full")
        .unwrap();
    let alias = Command::new(&local)
        .arg("--version")
        .stdout(full)
        .output()
        .unwrap();
    assert_eq!(alias.status.code(), Some(1));
    assert!(
        String::from_utf8(alias.stderr)
            .unwrap()
            .starts_with("synapse-local: write standard output:")
    );
}

#[test]
fn serve_starts_only_on_ipv4_loopback() {
    let temporary = TempDirectory::new();
    let repository = temporary.join("repository");
    Repository::open(&repository).unwrap();
    let mut child = Command::new(binary())
        .args([
            "serve",
            "--project",
            &format!("demo={}", repository.display()),
            "--port",
            "0",
        ])
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let stderr = child.stderr.take().unwrap();
    let (origin_sender, origin_receiver) = mpsc::channel();
    let stderr_reader = thread::spawn(move || {
        let reader = BufReader::new(stderr);
        for line in reader.lines() {
            let line = match line {
                Ok(line) => line,
                Err(_) => break,
            };
            if let Some(origin) = line.strip_prefix("SynapseGit Local is available at ") {
                let _ = origin_sender.send(origin.to_owned());
            }
        }
    });

    let origin = origin_receiver.recv_timeout(Duration::from_secs(10));
    let probe = origin
        .as_ref()
        .ok()
        .and_then(|origin| origin.strip_prefix("http://"))
        .map(TcpStream::connect);

    let _ = child.kill();
    let status = child.wait().unwrap();
    stderr_reader.join().unwrap();

    let origin = origin.expect("server did not report its loopback origin within ten seconds");
    assert!(
        origin.strip_prefix("http://127.0.0.1:").is_some(),
        "unexpected server origin {origin:?}"
    );
    assert!(
        probe.expect("origin must be an HTTP URL").is_ok(),
        "server did not accept a TCP connection at {origin} (status: {status})"
    );
}

const SQLITE_SIDECARS: [&str; 3] = [
    "refs.sqlite3-wal",
    "refs.sqlite3-shm",
    "refs.sqlite3-journal",
];
const REVIEW_SESSION: &str = "signal-probe";

fn present_sidecars(repository: &Path) -> Vec<&'static str> {
    SQLITE_SIDECARS
        .into_iter()
        .filter(|name| repository.join(name).exists())
        .collect()
}

/// One running `synapse serve` (or `synapse-local`) process for one project.
/// Dropping it kills a server that a failed assertion left running.
struct LocalServer {
    child: Child,
    address: String,
    stderr: Arc<Mutex<String>>,
    reader: Option<thread::JoinHandle<()>>,
}

impl LocalServer {
    fn start(program: &Path, prefix: Option<&str>, repository: &Path) -> Self {
        Self::start_with(program, prefix, repository, false)
    }

    /// Start the server, read its origin, then close the read end of its
    /// stderr pipe so every later write to stderr fails.
    fn start_then_close_stderr(repository: &Path) -> Self {
        Self::start_with(&binary(), Some("serve"), repository, true)
    }

    fn start_with(
        program: &Path,
        prefix: Option<&str>,
        repository: &Path,
        close_stderr_after_origin: bool,
    ) -> Self {
        let project = format!("demo={}", repository.display());
        let mut child = Command::new(program)
            .args(prefix)
            .args(["--project", &project, "--port", "0"])
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let stderr = child.stderr.take().unwrap();
        let log = Arc::new(Mutex::new(String::new()));
        let reader_log = Arc::clone(&log);
        let (origin_sender, origin_receiver) = mpsc::channel();
        let reader = thread::spawn(move || {
            for line in BufReader::new(stderr).lines() {
                let Ok(line) = line else { break };
                if let Some(origin) = line.strip_prefix("SynapseGit Local is available at ") {
                    let _ = origin_sender.send(origin.to_owned());
                    if close_stderr_after_origin {
                        // Dropping the reader closes the only read end.
                        break;
                    }
                }
                let mut log = reader_log.lock().unwrap();
                log.push_str(&line);
                log.push('\n');
            }
        });
        let mut server = Self {
            child,
            address: String::new(),
            stderr: log,
            reader: Some(reader),
        };
        let origin = origin_receiver
            .recv_timeout(Duration::from_secs(10))
            .unwrap_or_else(|_| {
                panic!(
                    "server did not report its loopback origin within ten seconds:\n{}",
                    server.stderr()
                )
            });
        server.address = origin.strip_prefix("http://").unwrap().to_owned();
        server
    }

    /// Start the server with a stderr pipe whose read end is already closed,
    /// so even its startup lines cannot be written.
    fn start_with_closed_stderr(repository: &Path) -> Self {
        let (reader, writer) = std::io::pipe().unwrap();
        drop(reader);
        Self::start_on_free_port(repository, &writer)
    }

    /// Start the server with `stderr` as its standard error. Without readable
    /// stderr the origin is unknown, so a free port is chosen first. A
    /// startup failure with exit status 1, such as that port being taken
    /// meanwhile, is retried; a panic (101) fails the test. The dashboard must
    /// show this start's unique label, which proves the listener is ours.
    fn start_on_free_port(repository: &Path, stderr: &std::io::PipeWriter) -> Self {
        let project = format!("demo={}", repository.display());
        for _ in 0..5 {
            let label = format!(
                "signal-test-{}-{}",
                std::process::id(),
                NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
            );
            let port = std::net::TcpListener::bind("127.0.0.1:0")
                .and_then(|listener| listener.local_addr())
                .unwrap()
                .port();
            let child = Command::new(binary())
                .args(["serve", "--project", &project, "--label"])
                .arg(format!("demo={label}"))
                .args(["--port", &port.to_string()])
                .stderr(stderr.try_clone().unwrap())
                .spawn()
                .unwrap();
            let mut server = Self {
                child,
                address: format!("127.0.0.1:{port}"),
                stderr: Arc::new(Mutex::new(String::new())),
                reader: None,
            };
            let deadline = Instant::now() + Duration::from_secs(10);
            loop {
                if let Some(status) = server.child.try_wait().unwrap() {
                    assert_eq!(status.code(), Some(1), "server exited early: {status}");
                    break;
                }
                if dashboard_shows(&server.address, &label) {
                    return server;
                }
                assert!(Instant::now() < deadline, "server did not start serving");
                thread::sleep(Duration::from_millis(50));
            }
        }
        panic!("could not start the server on a free loopback port");
    }

    fn stderr(&self) -> String {
        self.stderr.lock().unwrap().clone()
    }

    fn signal(&self, signal: &str) {
        let sent = Command::new("kill")
            .args([signal, &self.child.id().to_string()])
            .status()
            .unwrap();
        assert!(sent.success(), "could not send {signal} to the server");
    }

    /// Wait for the process to exit, failing with its stderr after `limit`.
    fn wait_for_exit(&mut self, limit: Duration) -> ExitStatus {
        let deadline = Instant::now() + limit;
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                if let Some(reader) = self.reader.take() {
                    reader.join().unwrap();
                }
                return status;
            }
            assert!(
                Instant::now() < deadline,
                "server did not exit within {limit:?}; stderr:\n{}",
                self.stderr()
            );
            thread::sleep(Duration::from_millis(50));
        }
    }

    /// Wait until the listener is closed, which shows the server has taken
    /// a stop request and stopped accepting connections.
    fn wait_until_not_accepting(&self) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while TcpStream::connect(&self.address).is_ok() {
            assert!(
                Instant::now() < deadline,
                "server kept accepting connections after a stop request; stderr:\n{}",
                self.stderr()
            );
            thread::sleep(Duration::from_millis(50));
        }
    }
}

impl Drop for LocalServer {
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

/// Whether the dashboard at `address` lists `label`, read with a short timeout.
fn dashboard_shows(address: &str, label: &str) -> bool {
    let Ok(mut stream) = TcpStream::connect(address) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let request = format!("GET / HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n\r\n");
    if stream.write_all(request.as_bytes()).is_err() {
        return false;
    }
    let mut response = Vec::new();
    let _ = stream.read_to_end(&mut response);
    String::from_utf8_lossy(&response).contains(label)
}

fn connect(address: &str) -> TcpStream {
    let stream = TcpStream::connect(address).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(60)))
        .unwrap();
    stream
}

/// Send one HTTP/1.1 request that asks the server to close the connection,
/// and return the status code with the raw response body.
fn http_exchange(address: &str, head: &str, body: &[u8]) -> (u16, String) {
    let mut stream = connect(address);
    stream.write_all(head.as_bytes()).unwrap();
    stream.write_all(body).unwrap();
    let mut response = Vec::new();
    stream.read_to_end(&mut response).unwrap();
    let response = String::from_utf8_lossy(&response).into_owned();
    let status = response
        .split_whitespace()
        .nth(1)
        .and_then(|code| code.parse().ok())
        .unwrap_or_else(|| panic!("malformed HTTP response: {response}"));
    let body = response
        .split_once("\r\n\r\n")
        .map(|(_, body)| body.to_owned())
        .unwrap_or_default();
    (status, body)
}

/// Read the local API token that the project page gives the browser.
fn local_token(address: &str) -> String {
    let (status, page) = http_exchange(
        address,
        &format!("GET /projects/demo HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n\r\n"),
        b"",
    );
    assert_eq!(status, 200, "{page}");
    page.split_once(r#"name="synapse-local-token" content=""#)
        .and_then(|(_, rest)| rest.split_once('"'))
        .map(|(token, _)| token.to_owned())
        .expect("the project page must carry the local API token")
}

/// One creator upload as the project page sends it: three text fields and
/// three files as `multipart/form-data`. Returns the boundary and body.
fn creator_upload(session: &str) -> (&'static str, Vec<u8>) {
    creator_upload_with(
        session,
        [
            b"signal test original",
            b"signal test current",
            b"signal test AI proposal",
        ],
    )
}

/// The same upload with the given original, current, and AI output bytes.
fn creator_upload_with(session: &str, files: [&[u8]; 3]) -> (&'static str, Vec<u8>) {
    let boundary = "synapse-signal-test-boundary";
    let mut body = Vec::new();
    for (name, value) in [
        ("session", session),
        ("subject_label", "Signal test"),
        ("creator_name", "Signal tester"),
    ] {
        body.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\
                 Content-Type: text/plain; charset=utf-8\r\n\r\n{value}\r\n"
            )
            .as_bytes(),
        );
    }
    for (name, bytes) in ["original_image", "current_image", "ai_output"]
        .into_iter()
        .zip(files)
    {
        body.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"; \
                 filename=\"{name}.bin\"\r\nContent-Type: application/octet-stream\r\n\r\n"
            )
            .as_bytes(),
        );
        body.extend_from_slice(bytes);
        body.extend_from_slice(b"\r\n");
    }
    body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    (boundary, body)
}

fn creator_upload_head(address: &str, boundary: &str, length: usize, extra: &str) -> String {
    let token = local_token(address);
    format!(
        "POST /api/v1/projects/demo/creator-sessions HTTP/1.1\r\nHost: {address}\r\n\
         Origin: http://{address}\r\nx-synapse-local-token: {token}\r\n\
         Content-Type: multipart/form-data; boundary={boundary}\r\n\
         Content-Length: {length}\r\n{extra}\r\n"
    )
}

/// Leave one creator review pending through the same browser API the
/// project page uses. The server retains a writable Ref database connection
/// for the review until the process stops, so SQLite keeps its WAL sidecars.
fn begin_pending_review(server: &LocalServer, repository: &Path) {
    begin_review(&server.address, REVIEW_SESSION);
    // Precondition: the retained review holds the database open, the state
    // an abrupt stop leaves behind.
    assert!(
        !present_sidecars(repository).is_empty(),
        "a pending review should hold the Ref database open"
    );
}

/// Begin one creator review through the project page's upload API.
fn begin_review(address: &str, session: &str) {
    let (boundary, body) = creator_upload(session);
    let head = creator_upload_head(address, boundary, body.len(), "Connection: close\r\n");
    let (status, response) = http_exchange(address, &head, &body);
    assert_eq!(status, 201, "{response}");
}

/// Start a creator upload and return once its handler is reading the body:
/// the server answered `100 Continue` and only the first bytes were sent.
/// Returns the connection and the bytes not yet sent.
fn start_upload(address: &str, session: &str) -> (TcpStream, Vec<u8>) {
    let (boundary, body) = creator_upload(session);
    let head = creator_upload_head(address, boundary, body.len(), "Expect: 100-continue\r\n");
    let mut stream = connect(address);
    stream.write_all(head.as_bytes()).unwrap();
    let mut interim = Vec::new();
    let mut byte = [0_u8; 1];
    while !interim.ends_with(b"\r\n\r\n") {
        assert!(
            interim.len() < 1024,
            "no interim response: {:?}",
            String::from_utf8_lossy(&interim)
        );
        assert_eq!(
            stream.read(&mut byte).unwrap(),
            1,
            "connection closed early"
        );
        interim.push(byte[0]);
    }
    assert!(
        interim.starts_with(b"HTTP/1.1 100"),
        "the upload handler did not start reading the body: {:?}",
        String::from_utf8_lossy(&interim)
    );
    let (sent, rest) = body.split_at(64);
    stream.write_all(sent).unwrap();
    (stream, rest.to_vec())
}

/// The Ref database was closed cleanly: no sidecar remains, read-only
/// publication export works, and the review's committed proposal Ref is in
/// the database.
fn assert_closed_and_exportable(case: &str, repository: &Path, session: &str, bundle: &Path) {
    assert_eq!(
        present_sidecars(repository),
        Vec::<&str>::new(),
        "{case}: the Ref database was not closed"
    );
    let export = run(&[
        "present",
        "export",
        repository.to_str().unwrap(),
        bundle.to_str().unwrap(),
    ]);
    assert!(
        export.status.success(),
        "{case}: {}",
        String::from_utf8_lossy(&export.stderr)
    );
    let refs = run(&["refs", repository.to_str().unwrap()]);
    assert!(
        refs.status.success(),
        "{case}: {}",
        String::from_utf8_lossy(&refs.stderr)
    );
    assert!(
        String::from_utf8(refs.stdout)
            .unwrap()
            .contains(&format!("proposal/creator-agent/{session}\t")),
        "{case}: the review's proposal Ref was lost"
    );
}

#[test]
fn stop_signals_close_the_ref_database_before_read_only_export() {
    let temporary = TempDirectory::new();
    let local = temporary.join("synapse-local");
    symlink(binary(), &local).unwrap();

    // SIGTERM is what `kill`, service managers, and test harnesses send, and
    // SIGHUP is what a closing terminal sends; both must take the same
    // graceful path as Ctrl-C (SIGINT), for the canonical command and the
    // compatibility alias alike.
    for (case, program, prefix, signal) in [
        ("serve-int", binary(), Some("serve"), "-INT"),
        ("serve-term", binary(), Some("serve"), "-TERM"),
        ("serve-hup", binary(), Some("serve"), "-HUP"),
        ("alias-term", local.clone(), None, "-TERM"),
    ] {
        let repository = temporary.join(format!("{case}-repository"));
        Repository::open(&repository).unwrap();
        let mut server = LocalServer::start(&program, prefix, &repository);
        begin_pending_review(&server, &repository);

        server.signal(signal);
        let status = server.wait_for_exit(Duration::from_secs(20));
        let stderr = server.stderr();
        assert!(
            status.success(),
            "{case}: stop was not graceful: {status}\n{stderr}"
        );
        assert!(
            stderr.contains(
                "1 review is still waiting for a decision. It will be kept as incomplete"
            ),
            "{case}: {stderr}"
        );
        assert_closed_and_exportable(
            case,
            &repository,
            REVIEW_SESSION,
            &temporary.join(format!("{case}-bundle")),
        );
    }
}

#[test]
fn an_upload_in_progress_finishes_after_a_stop_request() {
    let temporary = TempDirectory::new();
    let repository = temporary.join("repository");
    Repository::open(&repository).unwrap();
    let mut server = LocalServer::start(&binary(), Some("serve"), &repository);
    let (mut upload, rest) = start_upload(&server.address, "late-upload");

    server.signal("-TERM");
    server.wait_until_not_accepting();
    upload.write_all(&rest).unwrap();
    let mut response = Vec::new();
    upload.read_to_end(&mut response).unwrap();
    let response = String::from_utf8_lossy(&response);
    assert!(response.starts_with("HTTP/1.1 201"), "{response}");
    // The open request finished, so the stop does not wait out the drain.
    let status = server.wait_for_exit(Duration::from_secs(8));
    let stderr = server.stderr();
    assert!(
        status.success(),
        "stop was not graceful: {status}\n{stderr}"
    );
    assert!(
        stderr.contains("Stopping: waiting up to 10 seconds for open requests."),
        "{stderr}"
    );
    assert!(!stderr.contains("did not finish"), "{stderr}");
    // The review that became ready during the drain is reported too.
    assert!(
        stderr.contains("1 review is still waiting for a decision."),
        "{stderr}"
    );
    assert_closed_and_exportable(
        "late-upload",
        &repository,
        "late-upload",
        &temporary.join("bundle"),
    );
}

#[test]
fn a_stalled_upload_delays_a_stop_only_for_the_bounded_drain() {
    let temporary = TempDirectory::new();
    let repository = temporary.join("repository");
    Repository::open(&repository).unwrap();
    let mut server = LocalServer::start(&binary(), Some("serve"), &repository);
    begin_pending_review(&server, &repository);
    let stalled = start_upload(&server.address, "stalled-upload");

    server.signal("-TERM");
    // The drain is 10 seconds; the rest is slack for a loaded machine.
    let status = server.wait_for_exit(Duration::from_secs(25));
    drop(stalled);
    let stderr = server.stderr();
    assert!(
        status.success(),
        "stop was not graceful: {status}\n{stderr}"
    );
    assert!(
        stderr.contains("Open requests did not finish within 10 seconds"),
        "{stderr}"
    );
    assert_closed_and_exportable(
        "drain",
        &repository,
        REVIEW_SESSION,
        &temporary.join("bundle"),
    );
}

#[test]
fn a_second_stop_signal_closes_stalled_requests_at_once() {
    let temporary = TempDirectory::new();
    for (case, first, second) in [
        ("term-int", "-TERM", "-INT"),
        ("term-term", "-TERM", "-TERM"),
        ("hup-hup", "-HUP", "-HUP"),
    ] {
        let repository = temporary.join(format!("{case}-repository"));
        Repository::open(&repository).unwrap();
        let mut server = LocalServer::start(&binary(), Some("serve"), &repository);
        begin_pending_review(&server, &repository);
        let stalled = start_upload(&server.address, "stalled-upload");

        server.signal(first);
        // The closed listener shows the first signal was taken, so the second
        // one is a separate request rather than a duplicate delivery.
        server.wait_until_not_accepting();
        server.signal(second);
        // Well under the 10 second drain that the first signal started.
        let status = server.wait_for_exit(Duration::from_secs(5));
        drop(stalled);
        let stderr = server.stderr();
        assert!(
            status.success(),
            "{case}: stop was not graceful: {status}\n{stderr}"
        );
        assert!(
            stderr.contains("Stopping without waiting for open requests."),
            "{case}: {stderr}"
        );
        assert_closed_and_exportable(
            case,
            &repository,
            REVIEW_SESSION,
            &temporary.join(format!("{case}-bundle")),
        );
    }
}

/// The documented recovery after an abrupt stop that no handler can catch.
#[test]
fn fsck_recovers_a_repository_left_by_a_killed_server() {
    let temporary = TempDirectory::new();
    let repository = temporary.join("repository");
    Repository::open(&repository).unwrap();
    let mut server = LocalServer::start(&binary(), Some("serve"), &repository);
    begin_pending_review(&server, &repository);
    server.signal("-KILL");
    let status = server.wait_for_exit(Duration::from_secs(10));
    assert!(!status.success(), "SIGKILL cannot be handled: {status}");
    let left = present_sidecars(&repository);
    assert!(left.contains(&"refs.sqlite3-wal"), "{left:?}");

    let refused = run(&[
        "present",
        "export",
        repository.to_str().unwrap(),
        temporary.join("refused-bundle").to_str().unwrap(),
    ]);
    assert!(!refused.status.success());
    let refused = String::from_utf8(refused.stderr).unwrap();
    assert!(refused.starts_with("read_only_source_busy:"), "{refused}");

    // Copy the database with every sidecar first, as the guide says.
    let saved = temporary.join("saved-ref-database");
    fs::create_dir(&saved).unwrap();
    for name in ["refs.sqlite3"].into_iter().chain(left.iter().copied()) {
        fs::copy(repository.join(name), saved.join(name)).unwrap();
    }
    let fsck = run(&["fsck", repository.to_str().unwrap()]);
    assert!(
        fsck.status.success(),
        "{}",
        String::from_utf8_lossy(&fsck.stderr)
    );
    assert!(String::from_utf8(fsck.stdout).unwrap().contains("issues=0"));
    assert_closed_and_exportable(
        "fsck-recovery",
        &repository,
        REVIEW_SESSION,
        &temporary.join("bundle"),
    );
}

/// Closing a terminal sends SIGHUP and makes every later write to it fail.
/// A pipe whose read end is closed fails the same way, so the server must
/// neither panic on its startup lines nor on its stop lines.
#[test]
fn a_stop_after_stderr_is_gone_is_still_graceful() {
    let temporary = TempDirectory::new();
    for case in ["closed-before-start", "closed-after-origin"] {
        let repository = temporary.join(format!("{case}-repository"));
        Repository::open(&repository).unwrap();
        let mut server = if case == "closed-before-start" {
            LocalServer::start_with_closed_stderr(&repository)
        } else {
            LocalServer::start_then_close_stderr(&repository)
        };
        begin_pending_review(&server, &repository);

        server.signal("-HUP");
        let status = server.wait_for_exit(Duration::from_secs(20));
        assert!(status.success(), "{case}: stop was not graceful: {status}");
        assert_closed_and_exportable(
            case,
            &repository,
            REVIEW_SESSION,
            &temporary.join(format!("{case}-bundle")),
        );
    }
}

/// Reviews waiting for a decision live only in the running process, so a
/// stop says how many become incomplete and how to pick them up again.
#[test]
fn a_stop_reports_reviews_still_waiting_for_a_decision() {
    let temporary = TempDirectory::new();
    for waiting in [0, 2] {
        let repository = temporary.join(format!("waiting-{waiting}-repository"));
        Repository::open(&repository).unwrap();
        let mut server = LocalServer::start(&binary(), Some("serve"), &repository);
        for index in 0..waiting {
            begin_review(&server.address, &format!("waiting-{index}"));
        }

        server.signal("-TERM");
        let status = server.wait_for_exit(Duration::from_secs(20));
        let stderr = server.stderr();
        assert!(
            status.success(),
            "stop was not graceful: {status}\n{stderr}"
        );
        assert!(stderr.contains("Stopping: waiting up to"), "{stderr}");
        if waiting == 0 {
            assert!(!stderr.contains("waiting for a decision"), "{stderr}");
        } else {
            assert!(
                stderr.contains(
                    "2 reviews are still waiting for a decision. They will be kept as incomplete; \
                     after restarting, open each session and choose \"Review this proposal in a new session\"."
                ),
                "{stderr}"
            );
        }
        assert_eq!(present_sidecars(&repository), Vec::<&str>::new());
    }
}

/// Bytes that do not repeat, so the creator write costs what a photo would.
fn pseudo_random_bytes(seed: u64, length: usize) -> Vec<u8> {
    let mut state = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
    (0..length)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state as u8
        })
        .collect()
}

/// A creator write that is already running when a second signal cuts the
/// drain cannot be interrupted safely: it finishes before the process exits,
/// and the review it creates is counted among those left incomplete.
#[test]
fn a_write_running_at_the_cutoff_finishes_and_its_review_is_reported() {
    let temporary = TempDirectory::new();
    let repository = temporary.join("repository");
    Repository::open(&repository).unwrap();
    let mut server = LocalServer::start(&binary(), Some("serve"), &repository);
    // Large enough that the write takes seconds in a debug build.
    let files = [1, 2, 3].map(|seed| pseudo_random_bytes(seed, 8 << 20));
    let (boundary, body) = creator_upload_with(
        "cutoff-write",
        [
            files[0].as_slice(),
            files[1].as_slice(),
            files[2].as_slice(),
        ],
    );
    let head = creator_upload_head(
        &server.address,
        boundary,
        body.len(),
        "Connection: close\r\n",
    );
    let upload = thread::spawn({
        let address = server.address.clone();
        move || {
            let mut stream = connect(&address);
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.write_all(&body);
            let mut response = Vec::new();
            let _ = stream.read_to_end(&mut response);
        }
    });
    // Objects reach the store only inside the blocking repository work, so
    // the first stored file shows that the write has started.
    let blobs = repository.join("cas/objects/blob");
    let deadline = Instant::now() + Duration::from_secs(60);
    while fs::read_dir(&blobs).map_or(true, |mut entries| entries.next().is_none()) {
        assert!(Instant::now() < deadline, "the creator write did not start");
        thread::sleep(Duration::from_millis(10));
    }

    server.signal("-TERM");
    server.wait_until_not_accepting();
    server.signal("-TERM");
    let status = server.wait_for_exit(Duration::from_secs(120));
    upload.join().unwrap();
    let stderr = server.stderr();
    assert!(
        status.success(),
        "stop was not graceful: {status}\n{stderr}"
    );
    assert!(
        stderr.contains("Stopping without waiting for open requests."),
        "{stderr}"
    );
    let waiting = stderr
        .find("Waiting for repository work in progress to finish.")
        .unwrap_or_else(|| panic!("the cutoff did not find the write running:\n{stderr}"));
    let reported = stderr
        .find("1 review is still waiting for a decision.")
        .unwrap_or_else(|| panic!("the finished review was not counted:\n{stderr}"));
    assert!(waiting < reported, "{stderr}");
    assert_closed_and_exportable(
        "cutoff-write",
        &repository,
        "cutoff-write",
        &temporary.join("bundle"),
    );
}

/// A stderr that blocks, such as a paused terminal or a pipe nobody reads,
/// must stall neither startup nor a stop.
#[test]
fn a_blocked_stderr_does_not_stall_startup_or_a_stop() {
    use std::sync::atomic::AtomicUsize;

    let temporary = TempDirectory::new();
    let repository = temporary.join("repository");
    Repository::open(&repository).unwrap();
    let (reader, writer) = std::io::pipe().unwrap();
    // Fill the pipe until a write blocks; the filler stays blocked until the
    // read end closes at the end of the test.
    let written = Arc::new(AtomicUsize::new(0));
    let filler = thread::spawn({
        let mut writer = writer.try_clone().unwrap();
        let written = Arc::clone(&written);
        move || {
            while writer.write_all(&[b'x'; 1024]).is_ok() {
                written.fetch_add(1024, Ordering::Relaxed);
            }
        }
    });
    let mut seen = 0;
    loop {
        thread::sleep(Duration::from_millis(200));
        let now = written.load(Ordering::Relaxed);
        if now > 0 && now == seen {
            break;
        }
        seen = now;
    }

    let mut server = LocalServer::start_on_free_port(&repository, &writer);
    drop(writer);
    begin_pending_review(&server, &repository);
    server.signal("-TERM");
    // Exit waits at most two seconds for queued lines; the rest is slack.
    let status = server.wait_for_exit(Duration::from_secs(15));
    assert!(status.success(), "stop was not graceful: {status}");
    assert_closed_and_exportable(
        "blocked-stderr",
        &repository,
        REVIEW_SESSION,
        &temporary.join("bundle"),
    );
    drop(reader);
    filler.join().unwrap();
}
