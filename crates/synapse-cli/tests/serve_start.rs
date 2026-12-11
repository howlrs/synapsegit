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
            &format!(r#"{program} --project "demo=$HOME/SynapseGit/demo" --open"#),
            r#"--label "demo="#,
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
    use std::io::{BufRead, BufReader};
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

    /// A `synapse serve --open` process that is killed and reaped on drop, even
    /// when an assertion fails first.
    struct Server {
        child: Child,
        stderr: Receiver<String>,
        reader: Option<JoinHandle<()>>,
    }

    impl Server {
        fn start(path: &str, project: &Path, opener_record: &Path) -> Self {
            let mut child = Command::new(binary())
                .args([
                    "serve",
                    "--project",
                    &format!("demo={}", project.display()),
                    "--port",
                    "0",
                    "--open",
                ])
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
                reader: Some(reader),
            }
        }

        /// The next stderr line that `wanted` accepts, within [`WAIT`].
        fn line(&self, what: &str, wanted: impl Fn(&str) -> bool) -> String {
            let deadline = Instant::now() + WAIT;
            let mut skipped = Vec::new();
            loop {
                match self
                    .stderr
                    .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                {
                    Ok(line) if wanted(&line) => return line,
                    Ok(line) => skipped.push(line),
                    Err(_) => panic!("no {what} within {WAIT:?}; stderr: {skipped:?}"),
                }
            }
        }

        fn origin(&self) -> String {
            let line = self.line("origin line", |line| line.starts_with(ORIGIN_PREFIX));
            let origin = line.strip_prefix(ORIGIN_PREFIX).unwrap().to_owned();
            assert!(origin.starts_with("http://127.0.0.1:"), "{origin}");
            origin
        }

        fn assert_still_serving(&mut self, origin: &str) {
            assert!(self.child.try_wait().unwrap().is_none(), "server stopped");
            TcpStream::connect(origin.strip_prefix("http://").unwrap())
                .expect("server no longer accepts connections");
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

    #[test]
    fn open_hands_exactly_the_printed_origin_to_the_platform_opener() {
        let temporary = TempDirectory::new();
        let bin = temporary.join("bin");
        fs::create_dir(&bin).unwrap();
        // One argument per line after the count; renamed into place so the test
        // never reads a partly written record.
        install_opener(
            &bin,
            "printf '%s\\n' \"$#\" \"$@\" > \"$SYNAPSE_TEST_OPENER_RECORD.tmp\"\n\
             mv \"$SYNAPSE_TEST_OPENER_RECORD.tmp\" \"$SYNAPSE_TEST_OPENER_RECORD\"\n",
        );
        let record = temporary.join("opener-arguments");
        // A new empty folder is accepted and becomes the project.
        let project = temporary.join("demo");
        fs::create_dir(&project).unwrap();
        let path = format!(
            "{}:{}",
            bin.display(),
            std::env::var("PATH").unwrap_or_default()
        );

        let mut server = Server::start(&path, &project, &record);
        let origin = server.origin();
        assert_eq!(wait_for_file(&record), format!("1\n{origin}\n"));
        server.assert_still_serving(&origin);
        assert!(project.join("refs.sqlite3").is_file());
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
            let mut server = Server::start(bin.to_str().unwrap(), &project, &record);
            let origin = server.origin();
            let notice = server.line("browser notice", |line| line.contains("open a browser"));
            assert_eq!(
                notice,
                format!("Could not open a browser; open {origin} yourself.")
            );
            assert_eq!(record.exists(), failing_opener);
            server.assert_still_serving(&origin);
        }
    }
}
