use crate::build_local_application;
use std::collections::BTreeMap;
use std::error::Error;
use std::future::IntoFuture;
use std::io::{self, Write};
use std::net::{Ipv4Addr, SocketAddrV4};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::Duration;
use synapse_local_service::{LocalService, ProjectRegistration};

const DEFAULT_PORT: u16 = 8787;

pub async fn run_cli(args: Vec<String>) -> ExitCode {
    run_cli_as(args, "synapse-local", "synapse-local", "synapse-local").await
}

pub async fn run_cli_as(
    args: Vec<String>,
    help_program: &str,
    version_program: &str,
    error_program: &str,
) -> ExitCode {
    let status = match run(args).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(RunError::Help) => print_help(help_program, error_program),
        Err(RunError::Version) => print_version(version_program, error_program),
        Err(RunError::NoProject) => print_start_guidance(help_program, error_program),
        Err(RunError::Failure(error)) => {
            // A stop request during startup may follow a closed terminal.
            notice(format_args!("{error_program}: {error}"));
            ExitCode::from(1)
        }
    };
    flush_notices();
    status
}

/// Handle command-line outcomes that never start the server.  Callers that
/// own a runtime use this before creating it, so help, version, and invalid
/// invocations do not initialize Tokio or any local service state.
pub fn immediate_exit(
    args: &[String],
    help_program: &str,
    version_program: &str,
    error_program: &str,
) -> Option<ExitCode> {
    match parse_args(args.iter().cloned()) {
        Ok(_) => None,
        Err(RunError::Help) => Some(print_help(help_program, error_program)),
        Err(RunError::Version) => Some(print_version(version_program, error_program)),
        Err(RunError::NoProject) => Some(print_start_guidance(help_program, error_program)),
        Err(RunError::Failure(error)) => {
            eprintln!("{error_program}: {error}");
            Some(ExitCode::from(1))
        }
    }
}

async fn run(args: Vec<String>) -> Result<(), RunError> {
    let cli = parse_args(args)?;
    // Install the stop handlers before any repository is opened or
    // initialized. A stop request that arrives during startup is then held
    // until the server is ready and handled as an ordinary graceful stop,
    // instead of ending the process halfway through creating a repository.
    let mut stop = StopSignals::install().map_err(|error| {
        RunError::failure(format!(
            "could not install the stop signal handlers: {error}"
        ))
    })?;
    let registrations = cli
        .projects
        .into_iter()
        .map(|(key, path)| {
            let label = cli.labels.get(&key).cloned().unwrap_or_else(|| key.clone());
            ProjectRegistration::new(key, label, path)
        })
        .collect::<Vec<_>>();
    let mut service =
        LocalService::new(registrations).map_err(|error| RunError::failure(error.to_string()))?;
    if let Some(archive_root) = cli.archive_root {
        // Fail closed at startup, matching the exact-catalog project paths:
        // an archive root that does not exist or is not a directory is a
        // misconfiguration, not "no archives yet" (an existing-but-empty
        // directory is the supported way to say that).
        let metadata = std::fs::metadata(&archive_root).map_err(|error| {
            RunError::failure(format!(
                "--archive-root {} is not accessible: {error}",
                archive_root.display()
            ))
        })?;
        if !metadata.is_dir() {
            return Err(RunError::failure(format!(
                "--archive-root {} is not a directory",
                archive_root.display()
            )));
        }
        let canonical = std::fs::canonicalize(&archive_root).map_err(|error| {
            RunError::failure(format!(
                "--archive-root {} could not be canonicalized: {error}",
                archive_root.display()
            ))
        })?;
        service = service
            .with_archive_root(canonical)
            .map_err(|error| RunError::failure(error.to_string()))?;
    }
    let mut import_roots = BTreeMap::new();
    for (key, root) in cli.import_roots {
        let metadata = std::fs::metadata(&root).map_err(|error| {
            RunError::failure(format!(
                "--import-root {key}={} is not accessible: {error}",
                root.display()
            ))
        })?;
        if !metadata.is_dir() {
            return Err(RunError::failure(format!(
                "--import-root {key}={} is not a directory",
                root.display()
            )));
        }
        let canonical = std::fs::canonicalize(&root).map_err(|error| {
            RunError::failure(format!(
                "--import-root {key}={} could not be canonicalized: {error}",
                root.display()
            ))
        })?;
        import_roots.insert(key, canonical);
    }
    service = service
        .with_import_roots(import_roots)
        .map_err(|error| RunError::failure(error.to_string()))?;
    let service = Arc::new(service);
    let reviews = Arc::clone(&service);

    // The host is deliberately not configurable. Port zero is accepted only
    // as an OS-selected development port and is resolved before router setup.
    let listener = tokio::net::TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, cli.port))
        .await
        .map_err(|_| RunError::failure("could not bind the IPv4 loopback listener"))?;
    let address = listener
        .local_addr()
        .map_err(|_| RunError::failure("could not inspect the loopback listener"))?;
    if !address.ip().is_loopback() {
        return Err(RunError::failure(
            "refusing to start on a non-loopback listener",
        ));
    }
    let application = build_local_application(service, address.port())
        .map_err(|error| RunError::failure(error.to_string()))?;
    // The handlers are installed, so a terminal closed during startup has
    // not ended the process; these writes must not panic on it.
    notice(format_args!(
        "SynapseGit Local is available at {}",
        application.origin()
    ));
    notice(format_args!(
        "Press Ctrl-C to stop. No network sharing is enabled."
    ));
    if cli.open {
        open_browser(application.origin());
    }

    let blocking = application.blocking_gates();
    let served =
        serve_until_stopped(listener, application.into_router(), &mut stop, &blocking).await;
    // Whatever ended serving, admit no new repository work (closing again is
    // harmless). Work already admitted cannot be interrupted safely, and
    // dropping the runtime would wait for it anyway, so wait here: a review
    // that such work completes is then included in the count below.
    blocking.close();
    if blocking.in_use() {
        notice(format_args!(
            "Waiting for repository work in progress to finish."
        ));
        while blocking.in_use() {
            tokio::time::sleep(SETTLE_POLL).await;
        }
    }
    // Such reviews live only in this process and cannot be resumed later.
    match reviews.reviews_waiting_for_decision() {
        0 => {}
        1 => notice(format_args!(
            "1 review is still waiting for a decision. It will be kept as incomplete; \
             after restarting, open its session and choose \"Review this proposal in a new session\"."
        )),
        waiting => notice(format_args!(
            "{waiting} reviews are still waiting for a decision. They will be kept as incomplete; \
             after restarting, open each session and choose \"Review this proposal in a new session\"."
        )),
    }
    served
}

/// How long a stop request lets open requests finish before closing them.
const SHUTDOWN_DRAIN: Duration = Duration::from_secs(10);

/// How often the stop path checks whether admitted repository work ended.
const SETTLE_POLL: Duration = Duration::from_millis(50);

/// Lines that may wait for stderr; later ones are dropped while it is full.
const NOTICE_QUEUE: usize = 32;

/// How long the process lets queued lines reach stderr before it exits.
const NOTICE_FLUSH: Duration = Duration::from_secs(2);

/// One thread writes the server's lines to stderr, so a stderr that blocks
/// (a paused terminal, a pipe nobody reads) cannot stall startup or a stop.
struct NoticeWriter {
    lines: Mutex<Option<SyncSender<String>>>,
    finished: Mutex<Option<Receiver<()>>>,
}

static NOTICES: OnceLock<Option<NoticeWriter>> = OnceLock::new();

fn notice_writer() -> Option<&'static NoticeWriter> {
    NOTICES
        .get_or_init(|| {
            let (lines, queue) = mpsc::sync_channel::<String>(NOTICE_QUEUE);
            let (done, finished) = mpsc::channel::<()>();
            std::thread::Builder::new()
                .name("synapse-local-stderr".to_owned())
                .spawn(move || {
                    for line in queue {
                        // After a terminal closes (SIGHUP) writes fail;
                        // `eprintln!` would panic, so errors are ignored.
                        let _ = writeln!(io::stderr().lock(), "{line}");
                    }
                    let _ = done.send(());
                })
                .ok()?;
            Some(NoticeWriter {
                lines: Mutex::new(Some(lines)),
                finished: Mutex::new(Some(finished)),
            })
        })
        .as_ref()
}

/// Queue one line for stderr without waiting for it to be written.
fn notice(message: std::fmt::Arguments<'_>) {
    let line = message.to_string();
    match notice_writer() {
        Some(writer) => {
            if let Some(lines) = writer
                .lines
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .as_ref()
            {
                let _ = lines.try_send(line);
            }
        }
        // Without a writer thread, write directly and still ignore failure.
        None => {
            let _ = writeln!(io::stderr().lock(), "{line}");
        }
    }
}

/// Let queued lines reach stderr before the process exits, for at most
/// [`NOTICE_FLUSH`], so a blocked stderr cannot hold the exit either.
fn flush_notices() {
    let Some(writer) = NOTICES.get().and_then(Option::as_ref) else {
        return;
    };
    // Closing the queue ends the writer once it has written what it holds.
    drop(
        writer
            .lines
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take(),
    );
    if let Some(finished) = writer
        .finished
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take()
    {
        let _ = finished.recv_timeout(NOTICE_FLUSH);
    }
}

/// Serve until the first stop request, then stop accepting connections and
/// let open requests finish for at most [`SHUTDOWN_DRAIN`]. A second stop
/// request ends that wait at once.
///
/// Either way this returns normally, and dropping the server and then the
/// Tokio runtime drops the application and its retained creator reviews,
/// which closes their SQLite connections so SQLite checkpoints and removes
/// the WAL. Runtime shutdown drops the connection tasks. Repository work runs
/// on the blocking pool through `spawn_blocking`: in Tokio 1.54,
/// `BlockingPool::drop` calls `shutdown(None)`, which waits without a timeout
/// for blocking tasks that have started, while queued ones, which are
/// non-mandatory, are shut down without running. So a write in progress
/// always completes, and work that has not started never does.
async fn serve_until_stopped(
    listener: tokio::net::TcpListener,
    router: axum::Router,
    stop: &mut StopSignals,
    blocking: &crate::state::BlockingGates,
) -> Result<(), RunError> {
    let unexpected = |_| RunError::failure("the loopback HTTP server stopped unexpectedly");
    let (begin_drain, drain_requested) = tokio::sync::oneshot::channel::<()>();
    let server = axum::serve(listener, router)
        .with_graceful_shutdown(async move {
            let _ = drain_requested.await;
        })
        .into_future();
    tokio::pin!(server);

    tokio::select! {
        finished = &mut server => return finished.map_err(unexpected),
        () = stop.recv() => {}
    }
    let _ = begin_drain.send(());
    notice(format_args!(
        "Stopping: waiting up to {} seconds for open requests. Press Ctrl-C again to stop waiting.",
        SHUTDOWN_DRAIN.as_secs()
    ));
    let cut_short = tokio::select! {
        finished = &mut server => {
            finished.map_err(unexpected)?;
            None
        }
        () = tokio::time::sleep(SHUTDOWN_DRAIN) => Some(false),
        () = stop.recv() => Some(true),
    };
    // Close admission before anything else, so a queued operation cannot
    // take a permit that work finishing right now releases.
    blocking.close();
    match cut_short {
        None => {}
        Some(false) => notice(format_args!(
            "Open requests did not finish within {} seconds; stopping without them.",
            SHUTDOWN_DRAIN.as_secs()
        )),
        Some(true) => notice(format_args!("Stopping without waiting for open requests.")),
    }
    Ok(())
}

/// Stop requests: Ctrl-C (SIGINT) and, on Unix, SIGTERM, which `kill`,
/// service managers, and test harnesses send, and SIGHUP, which a closing
/// terminal window sends.
///
/// Without these handlers the default action ends the process before a
/// retained creator review closes its writable SQLite connection, leaving
/// `refs.sqlite3-wal`/`-shm` beside the repository and making read-only
/// publication export fail as busy. The handlers stay installed for the whole
/// process, so later signals are still observed while open requests drain.
#[cfg(unix)]
struct StopSignals {
    interrupt: tokio::signal::unix::Signal,
    terminate: tokio::signal::unix::Signal,
    hangup: tokio::signal::unix::Signal,
}

#[cfg(unix)]
impl StopSignals {
    fn install() -> io::Result<Self> {
        use tokio::signal::unix::{SignalKind, signal};

        Ok(Self {
            interrupt: signal(SignalKind::interrupt())?,
            terminate: signal(SignalKind::terminate())?,
            hangup: signal(SignalKind::hangup())?,
        })
    }

    /// Wait for the next stop request. Cancel-safe: a signal that arrives
    /// while another `select!` branch wins is kept for the next call.
    async fn recv(&mut self) {
        tokio::select! {
            _ = self.interrupt.recv() => {}
            _ = self.terminate.recv() => {}
            _ = self.hangup.recv() => {}
        }
    }
}

/// Other platforms keep Ctrl-C only, registered on first wait as before.
#[cfg(not(unix))]
struct StopSignals;

#[cfg(not(unix))]
impl StopSignals {
    fn install() -> io::Result<Self> {
        Ok(Self)
    }

    async fn recv(&mut self) {
        let _ = tokio::signal::ctrl_c().await;
    }
}

/// Ask the platform's opener to show `origin` in the default browser.
///
/// `origin` is the loopback origin the server has just printed. It carries no
/// token and no user input, and it is the opener's only argument. The opener
/// is found in the absolute `PATH` entries only (see [`find_opener`]) and
/// started directly, without a shell, with null standard streams and in its
/// own process group, so Ctrl-C in the terminal stops the server without also
/// interrupting a browser that the opener runs in the foreground.
///
/// Nothing here blocks the server. A dedicated thread starts the opener and
/// waits for it: that reaps the child, so a finished opener never stays a
/// zombie for the life of the server, and lets a nonzero exit be reported.
/// The opener may wait for a browser it started, so it is not waited for on
/// the async path. If the opener is missing or fails, one line asks the person
/// to open the address themselves, and the server keeps running.
fn open_browser(origin: &str) {
    let opened = origin.to_owned();
    let started = std::thread::Builder::new()
        .name("browser-opener".to_owned())
        .spawn(move || {
            if !run_browser_opener(&opened) {
                report_browser_not_opened(&opened);
            }
        });
    if started.is_err() {
        report_browser_not_opened(origin);
    }
}

/// The platform opener: `xdg-open` on Linux, `open` on macOS (a normal macOS
/// `PATH` finds `/usr/bin/open`).
#[cfg(target_os = "linux")]
const OPENER: &str = "xdg-open";
#[cfg(target_os = "macos")]
const OPENER: &str = "open";

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn run_browser_opener(origin: &str) -> bool {
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};

    let Some(opener) = find_opener(std::env::var_os("PATH").as_deref(), OPENER) else {
        return false;
    };
    Command::new(opener)
        .arg(origin)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .and_then(|mut opener| opener.wait())
        .is_ok_and(|status| status.success())
}

/// The first regular, executable file called `name` in an absolute entry of
/// `path`, the value of `PATH`.
///
/// Empty and relative entries are skipped. The system lookup treats them as
/// the current directory, so `--open` started from an untrusted folder could
/// otherwise run a program of that name from it. The opener is then spawned by
/// this absolute path, so no further lookup happens.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn find_opener(path: Option<&std::ffi::OsStr>, name: &str) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;

    std::env::split_paths(path?)
        .filter(|directory| directory.is_absolute())
        .map(|directory| directory.join(name))
        .find(|candidate| {
            std::fs::metadata(candidate).is_ok_and(|metadata| {
                metadata.is_file() && metadata.permissions().mode() & 0o111 != 0
            })
        })
}

/// Release binaries exist only for Linux and macOS; elsewhere there is no
/// known opener, so the person is asked to open the address.
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn run_browser_opener(_origin: &str) -> bool {
    false
}

fn report_browser_not_opened(origin: &str) {
    // Written without `eprintln!`, which panics when stderr is closed.
    let _ = writeln!(
        io::stderr().lock(),
        "Could not open a browser; open {origin} yourself."
    );
}

#[derive(Debug, Eq, PartialEq)]
struct Cli {
    port: u16,
    open: bool,
    projects: Vec<(String, PathBuf)>,
    labels: BTreeMap<String, String>,
    archive_root: Option<PathBuf>,
    import_roots: BTreeMap<String, PathBuf>,
}

fn parse_args(arguments: impl IntoIterator<Item = String>) -> Result<Cli, RunError> {
    let mut arguments = arguments.into_iter();
    let mut port = DEFAULT_PORT;
    let mut open = false;
    let mut projects = Vec::new();
    let mut labels = BTreeMap::new();
    let mut archive_root = None;
    let mut import_roots = BTreeMap::new();
    while let Some(argument) = arguments.next() {
        match argument.as_str() {
            "-h" | "--help" => return Err(RunError::Help),
            "-V" | "--version" => return Err(RunError::Version),
            "--port" => {
                let value = arguments
                    .next()
                    .ok_or_else(|| RunError::failure("--port requires a value"))?;
                port = value
                    .parse()
                    .map_err(|_| RunError::failure("--port must be between 0 and 65535"))?;
            }
            "--open" => {
                if open {
                    return Err(RunError::failure("--open may only be given once"));
                }
                open = true;
            }
            "--project" => {
                let value = arguments
                    .next()
                    .ok_or_else(|| RunError::failure("--project requires key=path"))?;
                let (key, path) = split_assignment(&value, "--project requires key=path")?;
                if projects
                    .iter()
                    .any(|(registered_key, _)| registered_key == key)
                {
                    return Err(RunError::failure("duplicate --project key"));
                }
                projects.push((key.to_owned(), PathBuf::from(path)));
            }
            "--label" => {
                let value = arguments
                    .next()
                    .ok_or_else(|| RunError::failure("--label requires key=display-label"))?;
                let (key, label) = split_assignment(&value, "--label requires key=display-label")?;
                if labels.insert(key.to_owned(), label.to_owned()).is_some() {
                    return Err(RunError::failure("duplicate --label project key"));
                }
            }
            "--archive-root" => {
                let value = arguments
                    .next()
                    .ok_or_else(|| RunError::failure("--archive-root requires a value"))?;
                if archive_root.is_some() {
                    return Err(RunError::failure("--archive-root may only be given once"));
                }
                archive_root = Some(PathBuf::from(value));
            }
            "--import-root" => {
                let value = arguments
                    .next()
                    .ok_or_else(|| RunError::failure("--import-root requires key=path"))?;
                let (key, path) = split_assignment(&value, "--import-root requires key=path")?;
                if import_roots
                    .insert(key.to_owned(), PathBuf::from(path))
                    .is_some()
                {
                    return Err(RunError::failure("duplicate --import-root project key"));
                }
            }
            _ => return Err(RunError::failure("unknown command-line option")),
        }
    }
    if projects.is_empty() {
        // With nothing that names a project, the person most likely does not
        // know what to type yet: explain it. A --label or --import-root
        // without its --project is a mistake in a command, so keep the
        // short error for it.
        if labels.is_empty() && import_roots.is_empty() {
            return Err(RunError::NoProject);
        }
        return Err(RunError::failure(
            "at least one --project key=path registration is required",
        ));
    }
    for key in labels.keys() {
        if !projects.iter().any(|(project, _)| project == key) {
            return Err(RunError::failure(
                "--label refers to an unregistered project key",
            ));
        }
    }
    for key in import_roots.keys() {
        if !projects.iter().any(|(project, _)| project == key) {
            return Err(RunError::failure(
                "--import-root refers to an unregistered project key",
            ));
        }
    }
    Ok(Cli {
        port,
        open,
        projects,
        labels,
        archive_root,
        import_roots,
    })
}

fn split_assignment<'a>(value: &'a str, message: &str) -> Result<(&'a str, &'a str), RunError> {
    let (key, assigned) = value
        .split_once('=')
        .ok_or_else(|| RunError::failure(message))?;
    if key.is_empty() || assigned.is_empty() {
        return Err(RunError::failure(message));
    }
    Ok((key, assigned))
}

#[derive(Debug)]
enum RunError {
    Help,
    Version,
    /// No project was named at all; print what to do next instead of a
    /// one-line error.
    NoProject,
    Failure(Box<dyn Error + Send + Sync>),
}

impl RunError {
    fn failure(message: impl Into<String>) -> Self {
        Self::Failure(std::io::Error::other(message.into()).into())
    }
}

fn print_help(program: &str, error_program: &str) -> ExitCode {
    write_stdout_line(
        format_args!(
            "SynapseGit Local\n\nUsage:\n  {program} --project KEY=PATH [--label KEY=LABEL] [--archive-root PATH] [--import-root KEY=PATH] [--port PORT] [--open]\n\nThe server always binds to 127.0.0.1. --project and --import-root may be repeated.\nA --project PATH must be an existing directory: an empty one becomes a new project, and any other must already be a SynapseGit repository.\n--archive-root PATH turns on archive export, restore, and listing on the Maintenance page; PATH must be an existing directory outside the project directories.\n--open opens the printed address in the default browser (open on macOS, xdg-open on Linux); if that fails, the server keeps running and prints the address to open yourself.\n--import-root enables manifest-last inbox candidates for exactly that project; paths must already exist, be directories, and not overlap repositories, archive root, or another import root."
        ),
        error_program,
    )
}

/// Explain what to do next when no project was named. Exit status stays 1, so
/// scripts and AI agents still see that no server started. No path is
/// printed: the example keeps `$HOME` unexpanded.
fn print_start_guidance(program: &str, error_program: &str) -> ExitCode {
    // Written without `eprintln!`, which panics when stderr is closed.
    let _ = io::stderr()
        .lock()
        .write_all(start_guidance(program, error_program).as_bytes());
    ExitCode::from(1)
}

fn start_guidance(program: &str, error_program: &str) -> String {
    format!(
        "{error_program}: no --project folder was given, so the server did not start.

SynapseGit Local shows your projects in a browser on this computer only.
Give it at least one project folder. The folder must already exist: an empty
folder becomes a new project, and a folder that is not empty must already be
a SynapseGit project. For example:

  mkdir -p \"$HOME/SynapseGit/demo\" \"$HOME/SynapseGit/archives\"
  {program} --project \"demo=$HOME/SynapseGit/demo\" \\
    --archive-root \"$HOME/SynapseGit/archives\" --open

\"demo\" is the project's short name: lowercase letters, digits and hyphens,
starting with a letter. Add --label \"demo=My mural\" to show another name.
--archive-root, an existing folder outside the project folder, turns on
backup export and restore on the Maintenance (管理) tab; without it they are off.
--open opens the address in your browser. Press Ctrl-C to stop the server.
Projects are not saved yet, so use the same command each time you start.
For all options, run: {program} --help
"
    )
}

fn print_version(program: &str, error_program: &str) -> ExitCode {
    write_stdout_line(
        format_args!("{program} {}", env!("CARGO_PKG_VERSION")),
        error_program,
    )
}

fn write_stdout_line(arguments: std::fmt::Arguments<'_>, error_program: &str) -> ExitCode {
    let result = (|| -> io::Result<()> {
        let mut stdout = io::stdout();
        writeln!(stdout, "{arguments}")?;
        stdout.flush()
    })();
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) if error.kind() == io::ErrorKind::BrokenPipe => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error_program}: write standard output: {error}");
            ExitCode::from(1)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_owned()).collect()
    }

    #[test]
    fn cli_accepts_exact_project_registrations_without_a_host_option() {
        let cli = parse_args(strings(&[
            "--project",
            "demo=/tmp/demo",
            "--label",
            "demo=Demo project",
            "--port",
            "0",
        ]))
        .unwrap();
        assert_eq!(cli.port, 0);
        assert!(!cli.open);
        assert_eq!(cli.projects, [("demo".into(), PathBuf::from("/tmp/demo"))]);
        assert_eq!(cli.labels.get("demo").unwrap(), "Demo project");
        assert_eq!(cli.archive_root, None);
    }

    #[test]
    fn cli_accepts_open_once_and_only_as_a_bare_flag() {
        let cli = parse_args(strings(&["--open", "--project", "demo=/tmp/demo"])).unwrap();
        assert!(cli.open);

        for arguments in [
            &["--project", "demo=/tmp/demo", "--open", "--open"][..],
            &["--project", "demo=/tmp/demo", "--open=yes"],
            &["--project", "demo=/tmp/demo", "--open", "yes"],
        ] {
            assert!(
                matches!(parse_args(strings(arguments)), Err(RunError::Failure(_))),
                "{arguments:?}"
            );
        }
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn opener_lookup_uses_only_absolute_path_entries() {
        use std::ffi::OsString;
        use std::fs;
        use std::os::unix::fs::PermissionsExt;
        use std::path::Path;

        struct Root(PathBuf);
        impl Drop for Root {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let root = Root(std::env::temp_dir().join(format!(
            "synapse-local-opener-lookup-{}",
            std::process::id()
        )));
        let _ = fs::remove_dir_all(&root.0);
        fs::create_dir(&root.0).unwrap();
        let opener_directory = |name: &str, mode: u32| {
            let directory = root.0.join(name);
            fs::create_dir(&directory).unwrap();
            let opener = directory.join(OPENER);
            fs::write(&opener, "#!/bin/sh\n").unwrap();
            fs::set_permissions(&opener, fs::Permissions::from_mode(mode)).unwrap();
            directory
        };
        let reachable_relatively = opener_directory("relative", 0o755);
        let not_executable = opener_directory("not-executable", 0o644);
        let first = opener_directory("first", 0o755);
        let second = opener_directory("second", 0o755);
        let directory_named_like_opener = root.0.join("directory");
        fs::create_dir_all(directory_named_like_opener.join(OPENER)).unwrap();

        // A relative entry that does lead to an executable opener from the
        // current directory, so skipping it is observable.
        let current = std::env::current_dir().unwrap();
        let relative = Path::new(&"../".repeat(current.components().count() - 1))
            .join(reachable_relatively.strip_prefix("/").unwrap());
        assert!(relative.is_relative() && relative.join(OPENER).is_file());

        let path = |entries: &[&Path]| -> OsString { std::env::join_paths(entries).unwrap() };
        let empty = Path::new("");
        assert_eq!(
            find_opener(
                Some(&path(&[
                    empty,
                    &relative,
                    Path::new("."),
                    &not_executable,
                    &directory_named_like_opener,
                    &first,
                    &second,
                ])),
                OPENER
            ),
            Some(first.join(OPENER))
        );
        assert_eq!(
            find_opener(Some(&path(&[empty, &relative, &not_executable])), OPENER),
            None
        );
        assert_eq!(find_opener(None, OPENER), None);
    }

    #[test]
    fn cli_accepts_an_archive_root_and_rejects_a_repeated_one() {
        let cli = parse_args(strings(&[
            "--project",
            "demo=/tmp/demo",
            "--archive-root",
            "/tmp/archives",
        ]))
        .unwrap();
        assert_eq!(cli.archive_root, Some(PathBuf::from("/tmp/archives")));

        assert!(matches!(
            parse_args(strings(&[
                "--project",
                "demo=/tmp/demo",
                "--archive-root",
                "/tmp/archives",
                "--archive-root",
                "/tmp/other-archives",
            ])),
            Err(RunError::Failure(_))
        ));

        assert!(matches!(
            parse_args(strings(&["--project", "demo=/tmp/demo", "--archive-root"])),
            Err(RunError::Failure(_))
        ));
    }

    #[test]
    fn cli_recognizes_the_version_flag_without_a_project() {
        assert!(matches!(
            parse_args(strings(&["--version"])),
            Err(RunError::Version)
        ));
        assert!(matches!(
            parse_args(strings(&["-V"])),
            Err(RunError::Version)
        ));
    }

    #[test]
    fn cli_guides_when_nothing_names_a_project() {
        for arguments in [
            &[][..],
            &["--open"],
            &["--port", "0"],
            &["--archive-root", "/tmp/archives"],
        ] {
            assert!(
                matches!(parse_args(strings(arguments)), Err(RunError::NoProject)),
                "{arguments:?}"
            );
        }
        // A label or import root without its project is a mistake in a
        // command and keeps the short error.
        for arguments in [
            &["--label", "demo=Demo"][..],
            &["--import-root", "demo=/tmp/inbox"],
        ] {
            assert!(
                matches!(parse_args(strings(arguments)), Err(RunError::Failure(_))),
                "{arguments:?}"
            );
        }
        // Help and version still win over the missing project.
        assert!(matches!(
            parse_args(strings(&["--open", "--help"])),
            Err(RunError::Help)
        ));
    }

    #[test]
    fn cli_rejects_missing_projects_unknown_options_and_orphan_labels() {
        assert!(matches!(parse_args(Vec::new()), Err(RunError::NoProject)));
        assert!(matches!(
            parse_args(strings(&["--host", "0.0.0.0"])),
            Err(RunError::Failure(_))
        ));
        assert!(matches!(
            parse_args(strings(&[
                "--project",
                "demo=/tmp/demo",
                "--label",
                "other=Other"
            ])),
            Err(RunError::Failure(_))
        ));
    }

    #[test]
    fn cli_rejects_duplicate_project_keys() {
        assert!(matches!(
            parse_args(strings(&[
                "--project",
                "demo=/tmp/first",
                "--project",
                "demo=/tmp/second"
            ])),
            Err(RunError::Failure(_))
        ));
    }
}
