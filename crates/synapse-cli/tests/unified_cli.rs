#![cfg(unix)]

use std::fs;
use std::io::{BufRead, BufReader};
use std::net::TcpStream;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;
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

/// Kill a server that a failed assertion left running.
struct ServerProcess(std::process::Child);

impl Drop for ServerProcess {
    fn drop(&mut self) {
        if matches!(self.0.try_wait(), Ok(None)) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

fn present_sidecars(repository: &Path) -> Vec<&'static str> {
    SQLITE_SIDECARS
        .into_iter()
        .filter(|name| repository.join(name).exists())
        .collect()
}

/// Send one HTTP/1.1 request that asks the server to close the connection,
/// and return the status code with the raw response body.
fn http_exchange(address: &str, head: &str, body: &[u8]) -> (u16, String) {
    use std::io::{Read, Write};

    let mut stream = TcpStream::connect(address).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(60)))
        .unwrap();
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

/// Leave one creator review pending through the same browser API the
/// project page uses. The server retains a writable Ref database connection
/// for the review until the process stops.
fn begin_pending_review(address: &str, session: &str) {
    let (status, page) = http_exchange(
        address,
        &format!("GET /projects/demo HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n\r\n"),
        b"",
    );
    assert_eq!(status, 200, "{page}");
    let token = page
        .split_once(r#"name="synapse-local-token" content=""#)
        .and_then(|(_, rest)| rest.split_once('"'))
        .map(|(token, _)| token.to_owned())
        .expect("the project page must carry the local API token");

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
    for (name, bytes) in [
        ("original_image", b"signal test original".as_slice()),
        ("current_image", b"signal test current".as_slice()),
        ("ai_output", b"signal test AI proposal".as_slice()),
    ] {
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
    let (status, response) = http_exchange(
        address,
        &format!(
            "POST /api/v1/projects/demo/creator-sessions HTTP/1.1\r\nHost: {address}\r\n\
             Origin: http://{address}\r\nx-synapse-local-token: {token}\r\n\
             Content-Type: multipart/form-data; boundary={boundary}\r\n\
             Content-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        ),
        &body,
    );
    assert_eq!(status, 201, "{response}");
}

#[test]
fn stop_signals_close_the_ref_database_before_read_only_export() {
    let temporary = TempDirectory::new();
    let local = temporary.join("synapse-local");
    symlink(binary(), &local).unwrap();

    // SIGTERM is what `kill`, service managers, and test harnesses send; it
    // must take the same graceful path as Ctrl-C (SIGINT), for the canonical
    // command and the compatibility alias alike.
    for (case, program, prefix, signal) in [
        ("serve-int", binary(), Some("serve"), "-INT"),
        ("serve-term", binary(), Some("serve"), "-TERM"),
        ("alias-term", local.clone(), None, "-TERM"),
    ] {
        let repository = temporary.join(format!("{case}-repository"));
        Repository::open(&repository).unwrap();
        let project = format!("demo={}", repository.display());
        let mut server = ServerProcess(
            Command::new(&program)
                .args(prefix)
                .args(["--project", &project, "--port", "0"])
                .stderr(std::process::Stdio::piped())
                .spawn()
                .unwrap(),
        );
        let stderr = server.0.stderr.take().unwrap();
        let (origin_sender, origin_receiver) = mpsc::channel();
        let stderr_reader = thread::spawn(move || {
            for line in BufReader::new(stderr).lines() {
                let Ok(line) = line else { break };
                if let Some(origin) = line.strip_prefix("SynapseGit Local is available at ") {
                    let _ = origin_sender.send(origin.to_owned());
                }
            }
        });
        let origin = origin_receiver
            .recv_timeout(Duration::from_secs(10))
            .unwrap_or_else(|_| {
                panic!("{case}: server did not report its loopback origin within ten seconds")
            });
        let address = origin.strip_prefix("http://").unwrap().to_owned();

        begin_pending_review(&address, "signal-probe");
        // Precondition: the retained review keeps the database in WAL mode
        // with live sidecars, the state an abrupt stop used to leave behind.
        assert!(
            !present_sidecars(&repository).is_empty(),
            "{case}: a pending review should hold the Ref database open"
        );

        let sent = Command::new("kill")
            .args([signal, &server.0.id().to_string()])
            .status()
            .unwrap();
        assert!(sent.success(), "{case}: could not signal the server");
        let status = server.0.wait().unwrap();
        stderr_reader.join().unwrap();
        assert!(status.success(), "{case}: stop was not graceful: {status}");
        assert_eq!(
            present_sidecars(&repository),
            Vec::<&str>::new(),
            "{case}: the Ref database was not closed"
        );

        let bundle = temporary.join(format!("{case}-bundle"));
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
        // The review's committed proposal Ref reached the main database file.
        let refs = run(&["refs", repository.to_str().unwrap()]);
        assert!(
            String::from_utf8(refs.stdout)
                .unwrap()
                .contains("proposal/creator-agent/signal-probe\t"),
            "{case}: the pending proposal Ref was lost"
        );
    }
}
