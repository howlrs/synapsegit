#![cfg(unix)]

//! Starting the localhost application: what a person sees without a project,
//! and how `--open` hands the printed address to the platform's opener.

use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

struct TempDirectory(PathBuf);

impl TempDirectory {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "synapse-serve-start-{}-{}",
            std::process::id(),
            NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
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

#[test]
fn starting_without_a_project_explains_the_next_step_and_still_fails() {
    let temporary = TempDirectory::new();
    let local = temporary.join("synapse-local");
    symlink(binary(), &local).unwrap();
    // The example keeps `$HOME` as typed; the person's real path is not printed.
    let home = temporary.join("home-not-to-be-printed");

    let mut serve = Command::new(binary());
    serve.arg("serve");
    for (mut command, program) in [
        (serve, "synapse serve"),
        (Command::new(&local), "synapse-local"),
    ] {
        let output = command.env("HOME", &home).output().unwrap();
        assert_eq!(output.status.code(), Some(1), "{program}");
        assert!(output.stdout.is_empty(), "{program}");
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert!(
            stderr.starts_with(&format!(
                "{program}: no --project folder was given, so the server did not start.\n"
            )),
            "{stderr}"
        );
        for phrase in [
            "at least one project folder",
            "The folder must already exist",
            "becomes a new project",
            r#"mkdir -p "$HOME/SynapseGit/demo" "$HOME/SynapseGit/archives""#,
            &format!(r#"{program} --project "demo=$HOME/SynapseGit/demo" \"#),
            r#"--archive-root "$HOME/SynapseGit/archives" --open"#,
            "turns on\nbackup export and restore",
            r#"--label "demo="#,
            "Maintenance (管理) tab",
            "use the same command each time you start",
            &format!("{program} --help"),
        ] {
            assert!(stderr.contains(phrase), "{program}: missing {phrase:?}");
        }
        assert!(!stderr.contains(home.to_str().unwrap()), "{stderr}");
    }

    // A label without its project is a mistake in a command, not a first
    // start, and keeps the one-line error.
    let orphan = Command::new(binary())
        .args(["serve", "--label", "demo=Demo"])
        .output()
        .unwrap();
    assert_eq!(orphan.status.code(), Some(1));
    assert_eq!(
        String::from_utf8(orphan.stderr).unwrap(),
        "synapse serve: at least one --project key=path registration is required\n"
    );
}

/// `--open` uses `xdg-open` on Linux and `open` on macOS. Each test puts a
/// fake opener, or none, first in the server's `PATH`, so no real browser
/// starts.
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod open {
    use super::*;
    use std::cell::RefCell;
    use std::ffi::{OsStr, OsString};
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpStream;
    use std::os::unix::fs::PermissionsExt;
    use std::process::{Child, Stdio};
    use std::sync::mpsc::{self, Receiver};
    use std::thread::{self, JoinHandle};
    use std::time::{Duration, Instant};

    const ORIGIN_PREFIX: &str = "SynapseGit Local is available at ";
    const WAIT: Duration = Duration::from_secs(10);

    #[cfg(target_os = "linux")]
    const OPENER: &str = "xdg-open";
    #[cfg(target_os = "macos")]
    const OPENER: &str = "open";

    /// Put an executable shell script named like the platform opener in
    /// `directory`.
    fn install_opener(directory: &Path, body: &str) {
        let path = directory.join(OPENER);
        fs::write(&path, format!("#!/bin/sh\n{body}")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// `directory` followed by the nonempty entries of the test's own `PATH`,
    /// so the fake opener wins and its script still finds `mv` and `sleep`.
    fn path_starting_with(directory: &Path) -> OsString {
        let inherited = std::env::var_os("PATH").unwrap_or_default();
        std::env::join_paths(
            std::iter::once(directory.to_path_buf()).chain(
                std::env::split_paths(&inherited).filter(|entry| !entry.as_os_str().is_empty()),
            ),
        )
        .unwrap()
    }

    /// A `synapse serve` process that is killed and reaped on drop, even when
    /// an assertion fails first.
    struct Server {
        child: Child,
        stderr: Receiver<String>,
        /// Lines read while waiting for another one. Server lines may arrive
        /// in either order (for example, the browser notice can come before
        /// the origin line when stderr is written by another thread), so a
        /// later wait looks here first.
        earlier: RefCell<Vec<String>>,
        reader: Option<JoinHandle<()>>,
    }

    impl Server {
        fn start(path: &OsStr, project: &Path, opener_record: &Path, open: bool) -> Self {
            Self::start_in(
                project.parent().unwrap(),
                path,
                project,
                opener_record,
                open,
            )
        }

        fn start_in(
            directory: &Path,
            path: &OsStr,
            project: &Path,
            opener_record: &Path,
            open: bool,
        ) -> Self {
            let mut command = Command::new(binary());
            command.current_dir(directory).args([
                "serve",
                "--project",
                &format!("demo={}", project.display()),
                "--port",
                "0",
            ]);
            if open {
                command.arg("--open");
            }
            let mut child = command
                .env("PATH", path)
                .env("SYNAPSE_TEST_OPENER_RECORD", opener_record)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            let pipe = child.stderr.take().unwrap();
            let (sender, stderr) = mpsc::channel();
            let reader = thread::spawn(move || {
                for line in BufReader::new(pipe).lines() {
                    let Ok(line) = line else { break };
                    let _ = sender.send(line);
                }
            });
            Self {
                child,
                stderr,
                earlier: RefCell::new(Vec::new()),
                reader: Some(reader),
            }
        }

        /// The first stderr line that `wanted` accepts, within [`WAIT`],
        /// whether it arrived before or after the lines already consumed.
        fn line(&self, what: &str, wanted: impl Fn(&str) -> bool) -> String {
            {
                let mut earlier = self.earlier.borrow_mut();
                if let Some(index) = earlier.iter().position(|line| wanted(line)) {
                    return earlier.remove(index);
                }
            }
            let deadline = Instant::now() + WAIT;
            loop {
                match self
                    .stderr
                    .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                {
                    Ok(line) if wanted(&line) => return line,
                    Ok(line) => self.earlier.borrow_mut().push(line),
                    Err(_) => panic!(
                        "no {what} within {WAIT:?}; stderr: {:?}",
                        self.earlier.borrow()
                    ),
                }
            }
        }

        fn origin(&self) -> String {
            let line = self.line("origin line", |line| line.starts_with(ORIGIN_PREFIX));
            let origin = line.strip_prefix(ORIGIN_PREFIX).unwrap().to_owned();
            assert!(origin.starts_with("http://127.0.0.1:"), "{origin}");
            origin
        }

        /// The server answers an HTTP request, not just a TCP connect that
        /// the kernel would accept into the listen backlog anyway.
        fn assert_serves(&mut self, origin: &str) {
            assert!(self.child.try_wait().unwrap().is_none(), "server stopped");
            let authority = origin.strip_prefix("http://").unwrap();
            let mut stream = TcpStream::connect(authority).expect("connect to the server");
            stream.set_read_timeout(Some(WAIT)).unwrap();
            stream.set_write_timeout(Some(WAIT)).unwrap();
            write!(
                stream,
                "GET / HTTP/1.1\r\nHost: {authority}\r\nConnection: close\r\n\r\n"
            )
            .unwrap();
            let mut status = String::new();
            BufReader::new(stream)
                .read_line(&mut status)
                .expect("no HTTP response within the timeout");
            assert!(status.starts_with("HTTP/1.1 "), "{status:?}");
        }
    }

    impl Drop for Server {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
            if let Some(reader) = self.reader.take() {
                let _ = reader.join();
            }
        }
    }

    fn wait_for_file(path: &Path) -> String {
        let deadline = Instant::now() + WAIT;
        loop {
            if let Ok(contents) = fs::read_to_string(path) {
                return contents;
            }
            assert!(
                Instant::now() < deadline,
                "{} did not appear within {WAIT:?}",
                path.display()
            );
            thread::sleep(Duration::from_millis(20));
        }
    }

    /// Writes `$1` and the argument count to the record, renamed into place so
    /// the test never reads a partly written file.
    const RECORDING_OPENER: &str = "printf '%s\\n' \"$#\" \"$@\" > \"$SYNAPSE_TEST_OPENER_RECORD.tmp\"\n\
         mv \"$SYNAPSE_TEST_OPENER_RECORD.tmp\" \"$SYNAPSE_TEST_OPENER_RECORD\"\n";

    #[test]
    fn open_hands_exactly_the_printed_origin_to_the_platform_opener() {
        let temporary = TempDirectory::new();
        let bin = temporary.join("bin");
        fs::create_dir(&bin).unwrap();
        install_opener(&bin, RECORDING_OPENER);
        let record = temporary.join("opener-arguments");
        // A new empty folder is accepted and becomes the project.
        let project = temporary.join("demo");
        fs::create_dir(&project).unwrap();

        let mut server = Server::start(&path_starting_with(&bin), &project, &record, true);
        let origin = server.origin();
        assert_eq!(wait_for_file(&record), format!("1\n{origin}\n"));
        server.assert_serves(&origin);
        assert!(project.join("refs.sqlite3").is_file());
    }

    #[test]
    fn without_open_the_opener_is_not_run() {
        let temporary = TempDirectory::new();
        let bin = temporary.join("bin");
        fs::create_dir(&bin).unwrap();
        install_opener(&bin, RECORDING_OPENER);
        let record = temporary.join("opener-arguments");
        let project = temporary.join("demo");
        fs::create_dir(&project).unwrap();

        let mut server = Server::start(&path_starting_with(&bin), &project, &record, false);
        let origin = server.origin();
        server.assert_serves(&origin);
        // With --open the opener runs within milliseconds of the origin line.
        thread::sleep(Duration::from_millis(500));
        assert!(!record.exists(), "the opener ran without --open");
    }

    /// Kills the blocking fake opener, which runs in its own process group and
    /// so outlives the server.
    struct OpenerProcess(String);

    impl Drop for OpenerProcess {
        fn drop(&mut self) {
            let _ = Command::new("kill").arg(&self.0).status();
        }
    }

    fn opener_is_running(opener: &OpenerProcess) -> bool {
        Command::new("kill")
            .args(["-0", &opener.0])
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    }

    #[test]
    fn open_serves_while_the_opener_is_still_running() {
        let temporary = TempDirectory::new();
        let bin = temporary.join("bin");
        fs::create_dir(&bin).unwrap();
        // Like `xdg-open` running a browser in the foreground: it records its
        // process ID and does not exit (bounded at 30 seconds).
        install_opener(
            &bin,
            "echo $$ > \"$SYNAPSE_TEST_OPENER_RECORD.tmp\"\n\
             mv \"$SYNAPSE_TEST_OPENER_RECORD.tmp\" \"$SYNAPSE_TEST_OPENER_RECORD\"\n\
             exec sleep 30\n",
        );
        let record = temporary.join("opener-pid");
        let project = temporary.join("demo");
        fs::create_dir(&project).unwrap();

        let mut server = Server::start(&path_starting_with(&bin), &project, &record, true);
        let origin = server.origin();
        let opener = OpenerProcess(wait_for_file(&record).trim().to_owned());
        server.assert_serves(&origin);
        assert!(opener_is_running(&opener), "the opener exited early");
    }

    #[test]
    fn open_keeps_serving_when_the_opener_is_missing_or_fails() {
        for failing_opener in [false, true] {
            let temporary = TempDirectory::new();
            let bin = temporary.join("bin");
            fs::create_dir(&bin).unwrap();
            let record = temporary.join("opener-ran");
            if failing_opener {
                install_opener(&bin, ": > \"$SYNAPSE_TEST_OPENER_RECORD\"\nexit 4\n");
            }
            let project = temporary.join("demo");
            fs::create_dir(&project).unwrap();

            // PATH holds only `bin`, so without the fake there is no opener.
            let mut server = Server::start(bin.as_os_str(), &project, &record, true);
            let origin = server.origin();
            let notice = server.line("browser notice", |line| line.contains("open a browser"));
            assert_eq!(
                notice,
                format!("Could not open a browser; open {origin} yourself.")
            );
            assert_eq!(record.exists(), failing_opener);
            server.assert_serves(&origin);
        }
    }

    #[test]
    fn open_ignores_an_opener_reached_only_through_empty_or_relative_path_entries() {
        let temporary = TempDirectory::new();
        // A folder the person started the server from, holding a program
        // named like the opener.
        let untrusted = temporary.join("untrusted-folder");
        fs::create_dir(&untrusted).unwrap();
        // Shell builtins only: this PATH finds no other program, and an
        // opener that ran must succeed so that it is told apart from none.
        install_opener(&untrusted, ": > \"$SYNAPSE_TEST_OPENER_RECORD\"\n");
        let record = temporary.join("opener-arguments");
        let project = temporary.join("demo");
        fs::create_dir(&project).unwrap();

        // The system lookup reads both entries as the current directory.
        let mut server = Server::start_in(&untrusted, OsStr::new(":."), &project, &record, true);
        let origin = server.origin();
        let notice = server.line("browser notice", |line| line.contains("open a browser"));
        assert_eq!(
            notice,
            format!("Could not open a browser; open {origin} yourself.")
        );
        assert!(!record.exists(), "an opener in the current directory ran");
        server.assert_serves(&origin);
    }
}
