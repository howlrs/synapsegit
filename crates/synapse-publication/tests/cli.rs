use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};
use synapse_core::Repository;

static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

struct TempDirectory(PathBuf);

impl TempDirectory {
    fn new(label: &str) -> Self {
        loop {
            let sequence = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "synapse-present-cli-{label}-{}-{sequence}",
                std::process::id()
            ));
            match fs::create_dir(&path) {
                // macOS places the temporary directory under the `/var` symlink,
                // and publication refuses symlinked parents.
                Ok(()) => return Self(path.canonicalize().unwrap()),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => panic!("create {}: {error}", path.display()),
            }
        }
    }

    fn join(&self, path: impl AsRef<Path>) -> PathBuf {
        self.0.join(path)
    }
}

impl Drop for TempDirectory {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn command() -> Command {
    Command::new(env!("CARGO_BIN_EXE_synapse-present"))
}

fn run(arguments: &[String]) -> Output {
    command().args(arguments).output().unwrap()
}

fn strings(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| (*value).to_owned()).collect()
}

fn assert_success(output: &Output) {
    assert!(
        output.status.success(),
        "stdout={}\nstderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

fn empty_repository(path: &Path) {
    drop(Repository::open(path).unwrap());
}

fn export_arguments(repository: &Path, output: &Path, tail: &[&str]) -> Vec<String> {
    let mut arguments = vec![
        "export".to_owned(),
        repository.to_str().unwrap().to_owned(),
        output.to_str().unwrap().to_owned(),
    ];
    arguments.extend(tail.iter().map(|value| (*value).to_owned()));
    arguments
}

fn bundle_files(root: &Path) -> BTreeMap<String, Vec<u8>> {
    fn visit(root: &Path, directory: &Path, files: &mut BTreeMap<String, Vec<u8>>) {
        let mut entries = fs::read_dir(directory)
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        entries.sort_by_key(fs::DirEntry::file_name);
        for entry in entries {
            let path = entry.path();
            let metadata = fs::symlink_metadata(&path).unwrap();
            assert!(!metadata.file_type().is_symlink());
            if metadata.is_dir() {
                visit(root, &path, files);
            } else {
                assert!(metadata.is_file());
                files.insert(
                    path.strip_prefix(root)
                        .unwrap()
                        .to_string_lossy()
                        .replace('\\', "/"),
                    fs::read(path).unwrap(),
                );
            }
        }
    }

    let mut files = BTreeMap::new();
    visit(root, root, &mut files);
    files
}

#[test]
fn help_and_version_follow_the_companion_binary_contract() {
    let version = run(&strings(&["--version"]));
    assert_success(&version);
    assert_eq!(
        String::from_utf8(version.stdout).unwrap(),
        format!("synapse-present {}\n", env!("CARGO_PKG_VERSION"))
    );
    assert!(version.stderr.is_empty());

    let help = run(&strings(&["--help"]));
    assert_success(&help);
    let help = String::from_utf8(help.stdout).unwrap();
    assert!(help.contains("synapse-present export <repo> <output-dir>"));
    assert!(help.contains("synapse-present preview <bundle-dir>"));
    assert!(!help.contains("publish"));
}

#[test]
fn subcommand_help_anywhere_prints_usage_without_reading_or_writing() {
    let temporary = TempDirectory::new("subcommand-help");
    empty_repository(&temporary.join("repository"));
    let entries = || {
        let mut names = fs::read_dir(&temporary.0)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect::<Vec<_>>();
        names.sort();
        names
    };
    let before = entries();
    for arguments in [
        &["export", "--help"][..],
        &["export", "-h"],
        &["export", "repository", "--help"],
        &["export", "repository", "-h"],
        &["export", "repository", "bundle", "--help"],
        &[
            "export",
            "repository",
            "bundle",
            "--public",
            "--locale",
            "ja",
            "-h",
        ],
        &[
            "export",
            "missing-repository",
            "bundle",
            "--help",
            "--unknown",
        ],
        &["preview", "--help"],
        &["preview", "-h"],
        &["preview", "missing-bundle", "--help"],
    ] {
        let output = command()
            .current_dir(&temporary.0)
            .args(arguments)
            .output()
            .unwrap();
        assert_success(&output);
        let stdout = String::from_utf8(output.stdout).unwrap();
        assert!(
            stdout.contains("synapse-present export <repo> <output-dir>"),
            "{arguments:?}: {stdout}"
        );
        assert!(
            stdout.contains("synapse-present preview <bundle-dir>"),
            "{arguments:?}: {stdout}"
        );
        assert!(
            output.stderr.is_empty(),
            "{arguments:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(entries(), before, "{arguments:?} changed the directory");
    }

    // A directory literally named `--help` stays reachable as a path.
    let exported = command()
        .current_dir(&temporary.0)
        .args(["export", "repository", "./--help"])
        .output()
        .unwrap();
    assert_success(&exported);
    assert!(temporary.join("--help/projection.json").is_file());
    let previewed = command()
        .current_dir(&temporary.0)
        .args(["preview", "./--help"])
        .output()
        .unwrap();
    assert_success(&previewed);
    assert!(
        String::from_utf8(previewed.stdout)
            .unwrap()
            .starts_with("target=synapse\nvisibility=private_review\n")
    );
}

#[test]
fn a_closed_stdout_discards_output_and_keeps_the_exit_status() {
    let temporary = TempDirectory::new("closed-stdout");
    let repository = temporary.join("repository");
    empty_repository(&repository);
    let bundle = temporary.join("bundle");
    let closed = |arguments: Vec<String>| {
        let (reader, writer) = std::io::pipe().unwrap();
        drop(reader);
        command().args(arguments).stdout(writer).output().unwrap()
    };
    for (label, output) in [
        ("help", closed(strings(&["--help"]))),
        (
            "export",
            closed(export_arguments(&repository, &bundle, &[])),
        ),
        (
            "preview",
            closed(strings(&["preview", bundle.to_str().unwrap()])),
        ),
    ] {
        assert_eq!(
            output.status.code(),
            Some(0),
            "{label}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            output.stderr.is_empty(),
            "{label}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    assert!(bundle.join("projection.json").is_file());
}

#[test]
fn default_and_explicit_target_aliases_are_deterministic() {
    let temporary = TempDirectory::new("target-aliases");
    let repository = temporary.join("repository");
    empty_repository(&repository);

    let default_output = temporary.join("default");
    let synapse_alias_output = temporary.join("synapse-alias");
    let synapse_target_output = temporary.join("synapse-target");
    for (output, tail) in [
        (&default_output, Vec::<&str>::new()),
        (&synapse_alias_output, vec!["--synapse"]),
        (&synapse_target_output, vec!["--target", "synapse"]),
    ] {
        let result = run(&export_arguments(&repository, output, &tail));
        assert_success(&result);
        assert!(
            String::from_utf8(result.stdout)
                .unwrap()
                .contains("target=synapse\n")
        );
    }
    assert_eq!(
        bundle_files(&default_output),
        bundle_files(&synapse_alias_output)
    );
    assert_eq!(
        bundle_files(&synapse_alias_output),
        bundle_files(&synapse_target_output)
    );

    let github_alias_output = temporary.join("github-alias");
    let github_target_output = temporary.join("github-target");
    for (output, tail) in [
        (&github_alias_output, vec!["--github"]),
        (&github_target_output, vec!["--target", "github"]),
    ] {
        let result = run(&export_arguments(&repository, output, &tail));
        assert_success(&result);
        assert!(
            String::from_utf8(result.stdout)
                .unwrap()
                .contains("target=github\n")
        );
    }
    assert_eq!(
        bundle_files(&github_alias_output),
        bundle_files(&github_target_output)
    );
    assert_eq!(
        fs::read(default_output.join("projection.json")).unwrap(),
        fs::read(github_alias_output.join("projection.json")).unwrap(),
        "provider targets must retain one canonical public projection"
    );
}

#[test]
fn locale_is_strict_and_may_be_selected_once() {
    let temporary = TempDirectory::new("locale-options");
    let repository = temporary.join("repository");
    empty_repository(&repository);
    for tail in [
        vec!["--locale", "jp"],
        vec!["--locale", "ja", "--locale", "en"],
    ] {
        let output = temporary.join(format!("out-{}", tail.len()));
        let result = run(&export_arguments(&repository, &output, &tail));
        assert!(!result.status.success());
        assert!(String::from_utf8_lossy(&result.stderr).contains("usage_error"));
        assert!(!output.exists());
    }
}

#[test]
fn repeated_or_combined_target_selectors_fail_before_source_or_output_access() {
    let temporary = TempDirectory::new("target-conflicts");
    let missing_repository = temporary.join("missing-repository");
    let cases = [
        vec!["--github", "--synapse"],
        vec!["--synapse", "--github"],
        vec!["--github", "--github"],
        vec!["--synapse", "--synapse"],
        vec!["--target", "github", "--github"],
        vec!["--target", "synapse", "--synapse"],
        vec!["--target", "github", "--target", "github"],
        vec!["--target", "synapse", "--target", "github"],
    ];

    for (index, tail) in cases.into_iter().enumerate() {
        let output_path = temporary.join(format!("output-{index}"));
        let output = run(&export_arguments(&missing_repository, &output_path, &tail));
        assert!(
            !output.status.success(),
            "case {tail:?} unexpectedly succeeded"
        );
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert!(stderr.starts_with("usage_error:"), "{stderr}");
        assert!(stderr.contains("Usage:"), "{stderr}");
        assert!(!output_path.exists());
        assert!(!missing_repository.exists());
    }
}

#[test]
fn invalid_case_sensitive_targets_and_duplicate_options_are_usage_errors() {
    let temporary = TempDirectory::new("usage-errors");
    let missing_repository = temporary.join("missing-repository");
    let presentation_a = temporary.join("a.toml");
    let presentation_b = temporary.join("b.toml");
    let cases = [
        vec!["--target", "GitHub"],
        vec!["--target", "SYNAPSE"],
        vec!["--target"],
        vec!["--target", "--github"],
        vec!["--target=github"],
        vec!["--unknown"],
        vec!["--public", "--public"],
        vec!["--session", "one", "--session", "two"],
        vec![
            "--presentation",
            presentation_a.to_str().unwrap(),
            "--presentation",
            presentation_b.to_str().unwrap(),
        ],
    ];

    for (index, tail) in cases.into_iter().enumerate() {
        let output_path = temporary.join(format!("output-{index}"));
        let output = run(&export_arguments(&missing_repository, &output_path, &tail));
        assert!(
            !output.status.success(),
            "case {tail:?} unexpectedly succeeded"
        );
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert!(stderr.starts_with("usage_error:"), "{stderr}");
        assert!(stderr.contains("Usage:"), "{stderr}");
        assert!(!output_path.exists());
        assert!(!missing_repository.exists());
    }
}

#[test]
fn public_presentation_exports_locally_and_preview_prints_only_bundle_metadata() {
    let temporary = TempDirectory::new("preview");
    let repository = temporary.join("repository");
    let destination = temporary.join("bundle");
    let presentation = temporary.join("presentation.toml");
    empty_repository(&repository);
    fs::write(
        &presentation,
        "title = \"Public synthetic history\"\nsummary = \"A local review bundle.\"\n",
    )
    .unwrap();

    let exported = run(&export_arguments(
        &repository,
        &destination,
        &[
            "--presentation",
            presentation.to_str().unwrap(),
            "--public",
            "--github",
        ],
    ));
    assert_success(&exported);
    let exported = String::from_utf8(exported.stdout).unwrap();
    assert!(exported.contains("target=github\n"));
    assert!(exported.contains("visibility=public\n"));
    let digest = exported
        .lines()
        .find_map(|line| line.strip_prefix("projection_sha256="))
        .unwrap();
    assert_eq!(digest.len(), 64);

    let previewed = run(&[
        "preview".to_owned(),
        destination.to_str().unwrap().to_owned(),
    ]);
    assert_success(&previewed);
    assert_eq!(
        String::from_utf8(previewed.stdout).unwrap(),
        format!(
            "target=github\nvisibility=public\nprojection_sha256={digest}\nindex_path={}\n",
            destination.join("index.html").display()
        )
    );
    assert!(previewed.stderr.is_empty());
}

#[test]
fn busy_source_error_is_stable_and_does_not_echo_the_local_repository_path() {
    let temporary = TempDirectory::new("busy-source");
    let repository = temporary.join("private-repository-name");
    let destination = temporary.join("bundle");
    empty_repository(&repository);
    let wal = repository.join("refs.sqlite3-wal");
    fs::write(&wal, b"BUSY_CANARY").unwrap();

    let output = run(&export_arguments(&repository, &destination, &[]));
    assert!(!output.status.success());
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.starts_with("read_only_source_busy:"), "{stderr}");
    assert!(!stderr.contains(repository.to_str().unwrap()), "{stderr}");
    // The message keeps the sidecars, which can hold committed changes: it
    // says to stop every process, never delete them, copy them first, and
    // follow the guide that says when opening the repository is safe.
    for step in [
        "stop every program that uses the repository's database",
        "do not delete it",
        "keep those programs stopped",
        "copy refs.sqlite3 and every refs.sqlite3-* file",
        "\"If export says the repository is busy\"",
    ] {
        assert!(stderr.contains(step), "missing {step:?}: {stderr}");
    }
    assert_eq!(fs::read(wal).unwrap(), b"BUSY_CANARY");
    assert!(!destination.exists());
}

#[cfg(unix)]
#[test]
fn github_export_ignores_credentials_and_never_invokes_git_or_network_tools() {
    use std::os::unix::fs::PermissionsExt;

    let temporary = TempDirectory::new("github-offline");
    let repository = temporary.join("repository");
    let destination = temporary.join("bundle");
    let tools = temporary.join("tools");
    empty_repository(&repository);
    fs::create_dir(&tools).unwrap();
    let mut markers = Vec::new();
    for tool in ["git", "gh", "curl"] {
        let marker = temporary.join(format!("{tool}-invoked"));
        let executable = tools.join(tool);
        fs::write(
            &executable,
            format!(
                "#!/bin/sh\nprintf invoked > '{}'\nexit 97\n",
                marker.display()
            ),
        )
        .unwrap();
        let mut permissions = fs::metadata(&executable).unwrap().permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(&executable, permissions).unwrap();
        markers.push(marker);
    }

    let output = command()
        .env_clear()
        .env("PATH", &tools)
        .env("GH_TOKEN", "PRIVATE_GH_TOKEN_CANARY")
        .env("GITHUB_TOKEN", "PRIVATE_GITHUB_TOKEN_CANARY")
        .env("SYNAPSE_LOCAL_TOKEN", "PRIVATE_SYNAPSE_TOKEN_CANARY")
        .args(export_arguments(&repository, &destination, &["--github"]))
        .output()
        .unwrap();
    assert_success(&output);
    assert!(markers.iter().all(|marker| !marker.exists()));
    let files = bundle_files(&destination);
    for bytes in files.values() {
        let text = String::from_utf8_lossy(bytes);
        assert!(!text.contains("PRIVATE_GH_TOKEN_CANARY"));
        assert!(!text.contains("PRIVATE_GITHUB_TOKEN_CANARY"));
        assert!(!text.contains("PRIVATE_SYNAPSE_TOKEN_CANARY"));
    }
}

fn stderr_line(output: &Output) -> String {
    assert!(!output.status.success());
    let stderr = String::from_utf8(output.stderr.clone()).unwrap();
    assert_eq!(stderr.lines().count(), 1, "{stderr}");
    stderr.trim_end().to_owned()
}

#[cfg(unix)]
#[test]
fn a_symlinked_parent_is_refused_with_the_link_and_the_resolved_path() {
    let temporary = TempDirectory::new("symlinked-parent");
    let repository = temporary.join("repository");
    empty_repository(&repository);
    // Like macOS `/tmp -> private/tmp`, the link has a relative target.
    let real = temporary.join("private");
    let link = temporary.join("tmp");
    fs::create_dir(&real).unwrap();
    std::os::unix::fs::symlink("private", &link).unwrap();
    let presentation = real.join("presentation.toml");
    fs::write(&presentation, "title = \"Public synthetic history\"\n").unwrap();
    let remedy = |resolved: &Path| {
        format!(
            "; if {} is where you meant, pass that resolved path instead, or keep publication inputs and outputs under your home folder",
            resolved.display()
        )
    };

    let refused = run(&export_arguments(&repository, &link.join("view"), &[]));
    assert_eq!(
        stderr_line(&refused),
        format!(
            "unsafe_path: publication parent contains a symlink component: {} -> private{}",
            link.display(),
            remedy(&real.join("view"))
        )
    );

    // A relative output path is joined to the current directory first.
    let refused = command()
        .current_dir(&temporary.0)
        .args(["export", repository.to_str().unwrap(), "tmp/view"])
        .output()
        .unwrap();
    assert_eq!(
        stderr_line(&refused),
        format!(
            "unsafe_path: publication parent contains a symlink component: {} -> private{}",
            link.display(),
            remedy(&real.join("view"))
        )
    );

    let linked_presentation = link.join("presentation.toml");
    let refused = run(&export_arguments(
        &repository,
        &real.join("view"),
        &["--presentation", linked_presentation.to_str().unwrap()],
    ));
    assert_eq!(
        stderr_line(&refused),
        format!(
            "unsafe_path: presentation sidecar parent contains a symlink component: {} -> private{}",
            link.display(),
            remedy(&presentation)
        )
    );
    assert!(!real.join("view").exists());

    // The resolved paths from the messages work.
    let exported = run(&export_arguments(
        &repository,
        &real.join("view"),
        &["--presentation", presentation.to_str().unwrap()],
    ));
    assert_success(&exported);
    assert!(
        String::from_utf8(exported.stdout)
            .unwrap()
            .starts_with(&format!("exported={}\n", real.join("view").display()))
    );

    // Preview only reads and checks the bundle folder itself, so a link in
    // the path above it does not stop it.
    let previewed = run(&[
        "preview".to_owned(),
        link.join("view").to_str().unwrap().to_owned(),
    ]);
    assert_success(&previewed);
}

#[cfg(unix)]
#[test]
fn a_symlinked_output_or_sidecar_keeps_its_own_refusal() {
    let temporary = TempDirectory::new("symlinked-leaf");
    let repository = temporary.join("repository");
    empty_repository(&repository);
    let real_output = temporary.join("real-output");
    fs::create_dir(&real_output).unwrap();
    fs::write(real_output.join("keep.txt"), b"keep").unwrap();
    let linked_output = temporary.join("linked-output");
    std::os::unix::fs::symlink("real-output", &linked_output).unwrap();
    let presentation = temporary.join("presentation.toml");
    fs::write(&presentation, "title = \"Public synthetic history\"\n").unwrap();
    let linked_presentation = temporary.join("linked-presentation.toml");
    std::os::unix::fs::symlink("presentation.toml", &linked_presentation).unwrap();

    assert_eq!(
        stderr_line(&run(&export_arguments(&repository, &linked_output, &[]))),
        format!(
            "destination_exists: refusing to replace existing publication destination {}; to update a bundle made by an earlier export, add --replace",
            linked_output.display()
        )
    );
    assert_eq!(
        stderr_line(&run(&export_arguments(
            &repository,
            &linked_output,
            &["--replace"]
        ))),
        "unsafe_path: replacement destination must be a real directory"
    );
    assert_eq!(
        stderr_line(&run(&export_arguments(
            &repository,
            &temporary.join("view"),
            &["--presentation", linked_presentation.to_str().unwrap()],
        ))),
        format!(
            "unsafe_path: presentation sidecar must be a regular file, not a symlink: {}",
            linked_presentation.display()
        )
    );
    assert_eq!(fs::read(real_output.join("keep.txt")).unwrap(), b"keep");
    assert_eq!(fs::read_dir(&real_output).unwrap().count(), 1);
    assert!(!temporary.join("view").exists());
}
