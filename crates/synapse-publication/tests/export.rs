use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use synapse_canonical::{canonical_bytes, parse_strict};
use synapse_core::Repository;
use synapse_creator::{
    ANNOTATIONS_FORMAT, CreatorAnnotations, CreatorBeginOptions, CreatorDecisionOptions,
    CreatorDisposition, CreatorGenerationNote, CreatorImageRole, CreatorPin, CreatorRunOptions,
    CreatorSourceBinding, begin_creator_session, begin_creator_session_with_note,
    begin_creator_session_with_reuse_source, begin_creator_session_with_source, creator_report,
    creator_reuse_source_from_snapshot, decide_creator_session,
    decide_creator_session_with_annotations, run_creator_session_with_note,
};
use synapse_publication::{
    BundleManifest, ChecksumsDocument, DEFAULT_MAX_SESSIONS, ExportOptions, OutputTarget,
    PresentationInput, ProjectionOptions, PublicationError, PublicationLocale,
    PublicationVisibility, SessionPresentationInput, ValueOrigin, build_public_projection,
    export_bundle, verify_bundle,
};

static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

struct TempDirectory(PathBuf);

impl TempDirectory {
    fn new() -> Self {
        let sequence = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "synapse-publication-test-{}-{sequence}",
            std::process::id()
        ));
        fs::create_dir(&path).unwrap();
        // macOS places the temporary directory under the `/var` symlink, and
        // publication refuses symlinked parents, so tests use the real path.
        Self(path.canonicalize().unwrap())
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

fn create_input_fixture(root: &Path) -> (PathBuf, PathBuf, PathBuf) {
    let source = root.join("inputs");
    fs::create_dir(&source).unwrap();
    let original = source.join("original.bin");
    let current = source.join("current.bin");
    let proposal = source.join("proposal.bin");
    fs::write(&original, b"RAW_ORIGINAL_SECRET_91d6").unwrap();
    fs::write(&current, b"RAW_CURRENT_SECRET_82e5").unwrap();
    fs::write(&proposal, b"RAW_PROPOSAL_SECRET_73f4").unwrap();
    (original, current, proposal)
}

fn create_three_decision_fixture(root: &Path) {
    let (original, current, proposal) = create_input_fixture(root);

    for (session, disposition) in [
        ("adopt-story", CreatorDisposition::Adopt),
        ("defer-story", CreatorDisposition::Defer),
        ("reject-story", CreatorDisposition::Reject),
    ] {
        let mut pending = begin_creator_session_with_note(
            &CreatorBeginOptions {
                repository: root.join("repo"),
                session: session.into(),
                original_image: original.clone(),
                current_image: current.clone(),
                ai_output: proposal.clone(),
                subject_label: "private.person+projection@example.invalid".into(),
                creator_name: "private.person+projection@example.invalid".into(),
            },
            Some(&CreatorGenerationNote {
                prompt: "PRIVATE_GENERATION_CANARY 日本語\n秘密".into(),
                ..Default::default()
            }),
        )
        .unwrap();
        let annotations = CreatorAnnotations {
            format: ANNOTATIONS_FORMAT.into(),
            pins: vec![CreatorPin {
                role: CreatorImageRole::AiOutput,
                blob_oid: pending.receipt().ai_output_blob_oid.clone(),
                x: 100000,
                y: 800000,
                note: "PRIVATE_PIN_CANARY 日本語".into(),
            }],
        };
        decide_creator_session_with_annotations(
            &mut pending,
            &CreatorDecisionOptions {
                disposition,
                rationale: Some(format!(
                    "PRIVATE_RATIONALE_{session}_TOKEN_5c14 GH_TOKEN=secret"
                )),
            },
            Some(&annotations),
        )
        .unwrap();
    }
}

fn create_incomplete_fixture(root: &Path) -> String {
    let (original, current, proposal) = create_input_fixture(root);
    let pending = begin_creator_session(&CreatorBeginOptions {
        repository: root.join("repo"),
        session: "pending-story".into(),
        original_image: original,
        current_image: current,
        ai_output: proposal,
        subject_label: "private.pending@example.invalid".into(),
        creator_name: "Private Pending Creator".into(),
    })
    .unwrap();
    pending.receipt().original_blob_oid.clone()
}

fn projection_options(repository: PathBuf) -> ProjectionOptions {
    let mut presentation = PresentationInput {
        title: Some("A <script>alert('title')</script> history".into()),
        summary: Some("Public summary: [remote](javascript:alert(1))".into()),
        creator_display_name: Some("Public creator".into()),
        proposal_agent_display_name: None,
        sessions: BTreeMap::new(),
    };
    presentation.sessions.insert(
        "reject-story".into(),
        SessionPresentationInput {
            title: Some("A useful rejected direction".into()),
            public_decision_note: Some(
                "This is separately supplied public context, not the private rationale.".into(),
            ),
            original_caption: Some("First recorded state".into()),
            current_caption: None,
            proposal_caption: Some("Exploration retained for future readers".into()),
        },
    );
    ProjectionOptions {
        repository,
        session: None,
        visibility: PublicationVisibility::Public,
        presentation,
        max_sessions: 20,
    }
}

fn export(root: &TempDirectory, name: &str, target: OutputTarget) -> PathBuf {
    let destination = root.join(name);
    export_bundle(&ExportOptions {
        projection: projection_options(root.join("repo")),
        destination: destination.clone(),
        target,
        locale: None,
        replace: false,
    })
    .unwrap();
    destination
}

#[test]
fn frozen_v1_refuses_derived_sessions_without_writing_a_bundle() {
    let root = TempDirectory::new();
    create_three_decision_fixture(&root.0);
    for source_session in ["adopt-story", "reject-story", "defer-story"] {
        let source = CreatorSourceBinding::from_report(
            &creator_report(root.join("repo"), source_session).unwrap(),
        );
        let session = format!("next-{source_session}");
        let mut pending = begin_creator_session_with_source(
            &CreatorBeginOptions {
                repository: root.join("repo"),
                session: session.clone(),
                original_image: root.join("inputs/original.bin"),
                current_image: root.join("inputs/current.bin"),
                ai_output: root.join("inputs/proposal.bin"),
                subject_label: "Reference reuse".into(),
                creator_name: "Creator".into(),
            },
            None,
            &source,
        )
        .unwrap();
        decide_creator_session(
            &mut pending,
            &CreatorDecisionOptions {
                disposition: CreatorDisposition::Adopt,
                rationale: None,
            },
        )
        .unwrap();
        drop(pending);
        for selected in [Some(session.clone()), None] {
            let destination = root.join("refused-bundle");
            let mut projection = projection_options(root.join("repo"));
            projection.session = selected;
            let error = export_bundle(&ExportOptions {
                projection,
                destination: destination.clone(),
                target: OutputTarget::Github,
                locale: None,
                replace: false,
            })
            .unwrap_err();
            assert!(
                matches!(&error, PublicationError::InvalidArgument(_)),
                "{error}"
            );
            assert!(
                error
                    .to_string()
                    .contains("cannot represent reused reference images")
            );
            assert!(!destination.exists());
        }
    }
    // The newer three-Blob reuse lineage is also private-only. Check both a
    // selected session and the all-session form, since either must fail
    // closed before a public bundle directory is created.
    let repository = Repository::open(root.join("repo")).unwrap();
    let reuse = creator_reuse_source_from_snapshot(
        &repository,
        &repository.refs().snapshot().unwrap(),
        "defer-story",
    )
    .unwrap();
    let mut pending = begin_creator_session_with_reuse_source(
        &CreatorBeginOptions {
            repository: root.join("repo"),
            session: "reused-defer-story".into(),
            original_image: root.join("inputs/original.bin"),
            current_image: root.join("inputs/current.bin"),
            ai_output: root.join("inputs/proposal.bin"),
            subject_label: "Reuse review".into(),
            creator_name: "Creator".into(),
        },
        &reuse,
    )
    .unwrap();
    decide_creator_session(
        &mut pending,
        &CreatorDecisionOptions {
            disposition: CreatorDisposition::Adopt,
            rationale: None,
        },
    )
    .unwrap();
    drop(pending);
    drop(repository);
    for selected in [Some("reused-defer-story".into()), None] {
        let destination = root.join("reused-refused-bundle");
        let mut projection = projection_options(root.join("repo"));
        projection.session = selected;
        let error = export_bundle(&ExportOptions {
            projection,
            destination: destination.clone(),
            target: OutputTarget::Github,
            locale: None,
            replace: false,
        })
        .unwrap_err();
        assert!(
            matches!(&error, PublicationError::InvalidArgument(_)),
            "{error:?}"
        );
        assert!(
            error
                .to_string()
                .contains("cannot represent reused reference images")
        );
        assert!(!destination.exists());
    }
    // A normal session in the same repository remains exportable, and the
    // frozen verifier still accepts the resulting bundle.
    let mut projection = projection_options(root.join("repo"));
    projection.session = Some("adopt-story".into());
    let destination = root.join("ordinary-bundle");
    export_bundle(&ExportOptions {
        projection,
        destination: destination.clone(),
        target: OutputTarget::Github,
        locale: None,
        replace: false,
    })
    .unwrap();
    verify_bundle(&destination).unwrap();
}

#[test]
fn exports_adopt_reject_and_defer_without_private_or_raw_source_material() {
    let temporary = TempDirectory::new();
    create_three_decision_fixture(&temporary.0);
    let repository_before = snapshot_tree(&temporary.join("repo"));

    let bundle = export(&temporary, "github-bundle", OutputTarget::Github);
    let verified = verify_bundle(&bundle).unwrap();
    assert_eq!(verified.manifest.target, OutputTarget::Github);
    assert_eq!(verified.manifest.visibility, PublicationVisibility::Public);
    assert_eq!(verified.manifest.network_operations, 0);

    let projection: serde_json::Value =
        serde_json::from_slice(&fs::read(bundle.join("projection.json")).unwrap()).unwrap();
    let dispositions = projection["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|session| session["human_decision"]["disposition"].as_str().unwrap())
        .collect::<BTreeSet<_>>();
    assert_eq!(dispositions, BTreeSet::from(["adopt", "defer", "reject"]));
    assert_eq!(projection["publication"]["raw_assets_included"], false);
    assert_eq!(
        projection["publication"]["source_private_rationale_included"],
        false
    );
    assert_eq!(
        projection["publication"]["training_use_policy"],
        "prohibited"
    );

    let all_bundle_bytes = bundle_bytes(&bundle);
    for secret in [
        "PRIVATE_RATIONALE_",
        "PRIVATE_GENERATION_CANARY",
        "PRIVATE_PIN_CANARY",
        "GH_TOKEN=secret",
        "private.person+projection@example.invalid",
        "RAW_ORIGINAL_SECRET_91d6",
        "RAW_CURRENT_SECRET_82e5",
        "RAW_PROPOSAL_SECRET_73f4",
        temporary.join("repo").to_str().unwrap(),
    ] {
        assert!(
            !all_bundle_bytes.contains(secret),
            "bundle leaked canary {secret:?}"
        );
    }
    assert!(all_bundle_bytes.contains("separately supplied public context"));
    assert_eq!(snapshot_tree(&temporary.join("repo")), repository_before);
}

#[test]
fn creator_run_generation_notes_survive_every_decision_but_never_enter_public_bundles() {
    let temporary = TempDirectory::new();
    let (original, current, proposal) = create_input_fixture(&temporary.0);
    let repository = temporary.join("repo");
    for (session, disposition) in [
        ("adopt-story", CreatorDisposition::Adopt),
        ("reject-story", CreatorDisposition::Reject),
        ("defer-story", CreatorDisposition::Defer),
    ] {
        let note = CreatorGenerationNote {
            tool: "PRIVATE_NOTE_TOOL_CANARY".into(),
            model: "PRIVATE_NOTE_MODEL_CANARY".into(),
            prompt: format!("PRIVATE_NOTE_PROMPT_CANARY_{session}"),
            intent: "PRIVATE_NOTE_INTENT_CANARY".into(),
        };
        run_creator_session_with_note(
            &CreatorRunOptions {
                repository: repository.clone(),
                session: session.into(),
                original_image: original.clone(),
                current_image: current.clone(),
                ai_output: proposal.clone(),
                subject_label: "Public projection test".into(),
                creator_name: "Creator".into(),
                disposition,
                rationale: None,
            },
            Some(&note),
        )
        .unwrap();
        assert_eq!(
            creator_report(&repository, session)
                .unwrap()
                .generation_note,
            Some(note)
        );
    }

    let bundle = export(&temporary, "noted-public-bundle", OutputTarget::Github);
    verify_bundle(&bundle).unwrap();
    let all_bundle_bytes = bundle_bytes(&bundle);
    for canary in [
        "PRIVATE_NOTE_TOOL_CANARY",
        "PRIVATE_NOTE_MODEL_CANARY",
        "PRIVATE_NOTE_PROMPT_CANARY_",
        "PRIVATE_NOTE_INTENT_CANARY",
    ] {
        assert!(
            !all_bundle_bytes.contains(canary),
            "public bundle leaked generation-note canary {canary:?}"
        );
    }
}

#[test]
fn renders_untrusted_presentation_as_text_without_active_html_or_markdown() {
    let temporary = TempDirectory::new();
    create_three_decision_fixture(&temporary.0);
    let bundle = export(&temporary, "escaped-bundle", OutputTarget::Github);
    let html = fs::read_to_string(bundle.join("index.html")).unwrap();
    let story = fs::read_to_string(bundle.join("story.md")).unwrap();

    assert!(html.contains("&lt;script&gt;alert(&#39;title&#39;)&lt;/script&gt;"));
    assert!(!html.contains("<script"));
    assert!(!html.contains("href=\"javascript:"));
    assert!(!html.contains("<iframe"));
    assert!(!html.contains("<object"));
    assert!(!html.contains("<embed"));
    assert!(!html.contains("<form"));
    assert!(story.contains("\\<script\\>alert"));
    assert!(story.contains("\\[remote\\]\\(javascript:alert\\(1\\)\\)"));
    assert!(!story.contains("[remote](javascript:"));
}

#[test]
fn provider_targets_share_identical_projection_and_human_story() {
    let temporary = TempDirectory::new();
    create_three_decision_fixture(&temporary.0);
    let synapse = export(&temporary, "synapse-bundle", OutputTarget::Synapse);
    let github = export(&temporary, "github-bundle", OutputTarget::Github);

    for path in ["projection.json", "story.md", "index.html"] {
        assert_eq!(
            fs::read(synapse.join(path)).unwrap(),
            fs::read(github.join(path)).unwrap()
        );
    }
    assert_ne!(
        fs::read(synapse.join("manifest.json")).unwrap(),
        fs::read(github.join("manifest.json")).unwrap()
    );
    let projection = fs::read(synapse.join("projection.json")).unwrap();
    assert_eq!(
        canonical_bytes(&parse_strict(&projection).unwrap()).unwrap(),
        projection
    );
}

#[test]
fn repeated_exports_are_byte_deterministic_and_never_replace() {
    let temporary = TempDirectory::new();
    create_three_decision_fixture(&temporary.0);
    let first = export(&temporary, "first", OutputTarget::Github);
    let second = export(&temporary, "second", OutputTarget::Github);
    assert_eq!(snapshot_tree(&first), snapshot_tree(&second));

    let sentinel = temporary.join("occupied");
    fs::create_dir(&sentinel).unwrap();
    fs::write(sentinel.join("keep.txt"), b"keep").unwrap();
    let error = export_bundle(&ExportOptions {
        projection: projection_options(temporary.join("repo")),
        destination: sentinel.clone(),
        target: OutputTarget::Github,
        locale: None,
        replace: false,
    })
    .unwrap_err();
    assert!(matches!(error, PublicationError::DestinationExists(_)));
    assert_eq!(fs::read(sentinel.join("keep.txt")).unwrap(), b"keep");
}

#[test]
fn replace_creates_an_absent_destination_without_overwriting_new_targets() {
    let temporary = TempDirectory::new();
    create_three_decision_fixture(&temporary.0);
    let destination = temporary.join("created-by-replace");
    export_bundle(&ExportOptions {
        projection: projection_options(temporary.join("repo")),
        destination: destination.clone(),
        target: OutputTarget::Github,
        locale: None,
        replace: true,
    })
    .unwrap();
    assert!(verify_bundle(&destination).is_ok());

    let file = temporary.join("not-a-bundle");
    fs::write(&file, b"keep").unwrap();
    let error = export_bundle(&ExportOptions {
        projection: projection_options(temporary.join("repo")),
        destination: file.clone(),
        target: OutputTarget::Github,
        locale: None,
        replace: true,
    })
    .unwrap_err();
    assert!(matches!(error, PublicationError::UnsafePath(_)));
    assert_eq!(fs::read(file).unwrap(), b"keep");
}

#[cfg(unix)]
#[test]
fn replace_refuses_a_dangling_symlink_as_an_existing_target() {
    let temporary = TempDirectory::new();
    create_three_decision_fixture(&temporary.0);
    let destination = temporary.join("dangling");
    std::os::unix::fs::symlink("missing", &destination).unwrap();
    let error = export_bundle(&ExportOptions {
        projection: projection_options(temporary.join("repo")),
        destination: destination.clone(),
        target: OutputTarget::Github,
        locale: None,
        replace: true,
    })
    .unwrap_err();
    assert!(matches!(error, PublicationError::UnsafePath(_)));
    assert_eq!(
        fs::read_link(destination).unwrap(),
        PathBuf::from("missing")
    );
}

#[test]
fn explicit_locales_use_v2_views_without_changing_the_frozen_projection() {
    let temporary = TempDirectory::new();
    create_three_decision_fixture(&temporary.0);
    let en = temporary.join("en");
    let ja = temporary.join("ja");
    for (destination, locale) in [(&en, PublicationLocale::En), (&ja, PublicationLocale::Ja)] {
        export_bundle(&ExportOptions {
            projection: projection_options(temporary.join("repo")),
            destination: destination.clone(),
            target: OutputTarget::Github,
            locale: Some(locale),
            replace: false,
        })
        .unwrap();
        let verified = verify_bundle(destination).unwrap();
        assert_eq!(verified.manifest.schema.version, 2);
        assert_eq!(verified.manifest.locale, Some(locale));
        let story = fs::read_to_string(destination.join("story.md")).unwrap();
        let html = fs::read_to_string(destination.join("index.html")).unwrap();
        let (authorship, truth, physical_change, comparison_limit, raw_limit) = match locale {
            PublicationLocale::En => (
                "authorship",
                "truth",
                "physical change",
                "This compares primary Blob bytes only",
                "Original, current, and proposal bytes are omitted",
            ),
            PublicationLocale::Ja => (
                "著者性",
                "真実",
                "物理的な変化",
                "primary Blobのバイトだけを比較します",
                "Original、Current、Proposalのバイトは既定で省略されます",
            ),
        };
        for rendered in [&story, &html] {
            for required in [
                authorship,
                truth,
                physical_change,
                comparison_limit,
                raw_limit,
            ] {
                assert!(
                    rendered.contains(required),
                    "missing proof/privacy limit: {required}"
                );
            }
        }
        if locale == PublicationLocale::Ja {
            assert!(!story.contains("This compares primary Blob bytes only"));
            assert!(!html.contains("This compares primary Blob bytes only"));
            assert!(html.contains("lang=\"ja\""));
        }
        assert_eq!(
            story,
            fs::read_to_string(destination.join("target/README.md")).unwrap()
        );
    }
    assert_eq!(
        fs::read(en.join("projection.json")).unwrap(),
        fs::read(ja.join("projection.json")).unwrap()
    );
    assert!(
        String::from_utf8(fs::read(ja.join("story.md")).unwrap())
            .unwrap()
            .contains("この履歴の読み方")
    );
    let mut manifest: BundleManifest =
        serde_json::from_slice(&fs::read(ja.join("manifest.json")).unwrap()).unwrap();
    manifest.locale = Some(PublicationLocale::En);
    write_manifest_and_reconcile_checksums(&ja, &manifest);
    assert!(matches!(
        verify_bundle(&ja),
        Err(PublicationError::InvalidBundle(_))
    ));
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn replace_exchanges_only_a_verified_bundle() {
    let temporary = TempDirectory::new();
    create_three_decision_fixture(&temporary.0);
    let destination = export(&temporary, "bundle", OutputTarget::Github);
    let receipt = export_bundle(&ExportOptions {
        projection: projection_options(temporary.join("repo")),
        destination: destination.clone(),
        target: OutputTarget::Github,
        locale: Some(PublicationLocale::Ja),
        replace: true,
    })
    .unwrap();
    assert_eq!(
        verify_bundle(&destination).unwrap().manifest.locale,
        Some(PublicationLocale::Ja)
    );
    // The verified former bundle is removed, so nothing is left next to a
    // bundle that is committed to Git.
    assert_eq!(receipt.replacement_recovery_path, None);
    assert_eq!(receipt.sync_warning, None);
    assert!(
        temporary
            .0
            .read_dir()
            .unwrap()
            .flatten()
            .all(|entry| !entry.file_name().to_string_lossy().contains(".bundle.tmp-"))
    );
    fs::write(destination.join("unlisted"), b"must remain").unwrap();
    let error = export_bundle(&ExportOptions {
        projection: projection_options(temporary.join("repo")),
        destination: destination.clone(),
        target: OutputTarget::Github,
        locale: Some(PublicationLocale::En),
        replace: true,
    })
    .unwrap_err();
    assert!(matches!(error, PublicationError::InvalidBundle(_)));
    assert_eq!(
        fs::read(destination.join("unlisted")).unwrap(),
        b"must remain"
    );
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn replace_refuses_every_non_strict_old_inventory_without_touching_it() {
    for kind in ["checksum", "git", "file", "directory", "symlink"] {
        let temporary = TempDirectory::new();
        create_three_decision_fixture(&temporary.0);
        let destination = export(&temporary, "bundle", OutputTarget::Github);
        match kind {
            "checksum" => fs::write(destination.join("story.md"), b"corrupt").unwrap(),
            "git" => fs::create_dir(destination.join(".git")).unwrap(),
            "file" => fs::write(destination.join("foreign"), b"keep").unwrap(),
            "directory" => fs::create_dir(destination.join("foreign-dir")).unwrap(),
            "symlink" => {
                std::os::unix::fs::symlink("story.md", destination.join("foreign-link")).unwrap()
            }
            _ => unreachable!(),
        }
        let before = snapshot_tree(&destination);
        let error = export_bundle(&ExportOptions {
            projection: projection_options(temporary.join("repo")),
            destination: destination.clone(),
            target: OutputTarget::Github,
            locale: Some(PublicationLocale::Ja),
            replace: true,
        })
        .unwrap_err();
        assert!(matches!(error, PublicationError::InvalidBundle(_)));
        assert_eq!(snapshot_tree(&destination), before, "{kind}");
        assert!(
            !temporary
                .0
                .read_dir()
                .unwrap()
                .flatten()
                .any(|entry| entry.file_name().to_string_lossy().contains(".bundle.tmp-"))
        );
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn replace_removes_the_verified_old_bundle_for_both_targets() {
    for target in [OutputTarget::Github, OutputTarget::Synapse] {
        let temporary = TempDirectory::new();
        create_three_decision_fixture(&temporary.0);
        let destination = export(&temporary, "bundle", target);
        let receipt = export_bundle(&ExportOptions {
            projection: projection_options(temporary.join("repo")),
            destination: destination.clone(),
            target,
            locale: Some(PublicationLocale::Ja),
            replace: true,
        })
        .unwrap();
        assert!(verify_bundle(&destination).is_ok());
        assert_eq!(receipt.replacement_recovery_path, None);
        assert_eq!(
            fs::read_dir(&temporary.0)
                .unwrap()
                .flatten()
                .filter(|entry| entry.file_name().to_string_lossy().starts_with(".bundle"))
                .count(),
            0
        );
    }
}

#[cfg(unix)]
#[test]
fn exported_bundle_root_keeps_the_ordinary_directory_mode() {
    use std::os::unix::fs::PermissionsExt;
    let temporary = TempDirectory::new();
    create_three_decision_fixture(&temporary.0);
    let reference = temporary.join("reference");
    fs::create_dir(&reference).unwrap();
    let expected = fs::metadata(&reference).unwrap().permissions().mode() & 0o7777;
    let destination = export(&temporary, "bundle", OutputTarget::Github);
    let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o7777;
    // Staging is private while it is written; the published bundle is not.
    assert_eq!(mode(&destination), expected);
    assert_eq!(mode(&destination.join("target")), expected);
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        export_bundle(&ExportOptions {
            projection: projection_options(temporary.join("repo")),
            destination: destination.clone(),
            target: OutputTarget::Github,
            locale: Some(PublicationLocale::Ja),
            replace: true,
        })
        .unwrap();
        assert_eq!(mode(&destination), expected);
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn replace_invalid_source_preserves_old_bundle_before_staging() {
    let temporary = TempDirectory::new();
    create_three_decision_fixture(&temporary.0);
    let destination = export(&temporary, "bundle", OutputTarget::Github);
    let before = snapshot_tree(&destination);
    let error = export_bundle(&ExportOptions {
        projection: projection_options(temporary.join("missing-source")),
        destination: destination.clone(),
        target: OutputTarget::Github,
        locale: Some(PublicationLocale::Ja),
        replace: true,
    })
    .unwrap_err();
    assert_ne!(error.code(), "destination_exists");
    assert_eq!(snapshot_tree(&destination), before);
    assert!(
        temporary
            .0
            .read_dir()
            .unwrap()
            .flatten()
            .all(|entry| !entry.file_name().to_string_lossy().contains(".bundle.tmp-"))
    );
}

#[test]
fn verification_rejects_a_checksummed_human_view_that_does_not_render_from_projection() {
    let temporary = TempDirectory::new();
    create_three_decision_fixture(&temporary.0);
    let bundle = export(&temporary, "bundle", OutputTarget::Github);
    let replacement = b"# Internally checksummed but semantically unrelated\n";
    fs::write(bundle.join("story.md"), replacement).unwrap();
    fs::write(bundle.join("target/README.md"), replacement).unwrap();
    reconcile_bundle_checksums(&bundle);

    let error = verify_bundle(bundle).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("do not render from projection.json")
    );
}

#[test]
fn verification_rejects_consistent_bundle_with_source_rationale_payload() {
    let temporary = TempDirectory::new();
    create_three_decision_fixture(&temporary.0);
    let bundle = export(&temporary, "bundle", OutputTarget::Github);
    let private_canary = "PRIVATE_SOURCE_RATIONALE_CANARY_7f10";

    let mut projection: serde_json::Value =
        serde_json::from_slice(&fs::read(bundle.join("projection.json")).unwrap()).unwrap();
    projection["sessions"][0]["human_decision"]["source_rationale"]["reason"] =
        serde_json::Value::String(private_canary.into());
    let projection_bytes = canonical_json(&projection);
    fs::write(bundle.join("projection.json"), &projection_bytes).unwrap();
    fs::write(bundle.join("target/projection.json"), &projection_bytes).unwrap();

    let mut manifest: BundleManifest =
        serde_json::from_slice(&fs::read(bundle.join("manifest.json")).unwrap()).unwrap();
    manifest.projection_sha256 = sha256_hex(&projection_bytes);
    write_manifest_and_reconcile_checksums(&bundle, &manifest);

    assert_eq!(
        fs::read(bundle.join("story.md")).unwrap(),
        fs::read(bundle.join("target/README.md")).unwrap()
    );
    assert_eq!(
        fs::read(bundle.join("index.html")).unwrap(),
        fs::read(bundle.join("target/index.html")).unwrap()
    );
    assert_eq!(
        fs::read(bundle.join("projection.json")).unwrap(),
        fs::read(bundle.join("target/projection.json")).unwrap()
    );

    let error = verify_bundle(bundle).unwrap_err();
    assert!(matches!(error, PublicationError::InvalidBundle(_)));
}

#[test]
fn verification_rejects_a_bundle_with_a_calendar_invalid_timeline_ordering_time() {
    let temporary = TempDirectory::new();
    create_three_decision_fixture(&temporary.0);
    let bundle = export(&temporary, "bundle", OutputTarget::Github);

    let mut projection: serde_json::Value =
        serde_json::from_slice(&fs::read(bundle.join("projection.json")).unwrap()).unwrap();
    let timeline = projection["sessions"][0]["timeline"]
        .as_array_mut()
        .unwrap();
    assert!(
        !timeline.is_empty(),
        "fixture must produce at least one timeline entry to mutate"
    );
    let original_ordering_time = timeline[0]["ordering_time"].as_str().unwrap().to_owned();
    // Lexically valid (30 bytes, correct separators, all-digit fields) but not
    // a real Gregorian date: February only ever has up to 29 days.
    timeline[0]["ordering_time"] =
        serde_json::Value::String("2025-02-30T00:00:00.000000000Z".into());
    assert_ne!(
        timeline[0]["ordering_time"].as_str().unwrap(),
        original_ordering_time
    );
    let projection_bytes = canonical_json(&projection);
    fs::write(bundle.join("projection.json"), &projection_bytes).unwrap();
    fs::write(bundle.join("target/projection.json"), &projection_bytes).unwrap();

    let mut manifest: BundleManifest =
        serde_json::from_slice(&fs::read(bundle.join("manifest.json")).unwrap()).unwrap();
    manifest.projection_sha256 = sha256_hex(&projection_bytes);
    write_manifest_and_reconcile_checksums(&bundle, &manifest);

    let error = verify_bundle(bundle).unwrap_err();
    assert!(matches!(error, PublicationError::InvalidBundle(_)));
}

#[test]
fn verification_accepts_a_bundle_with_a_calendar_valid_timeline_ordering_time() {
    let temporary = TempDirectory::new();
    create_three_decision_fixture(&temporary.0);
    let bundle = export(&temporary, "bundle", OutputTarget::Github);

    let mut projection: serde_json::Value =
        serde_json::from_slice(&fs::read(bundle.join("projection.json")).unwrap()).unwrap();
    let timeline = projection["sessions"][0]["timeline"]
        .as_array_mut()
        .unwrap();
    assert!(
        !timeline.is_empty(),
        "fixture must produce at least one timeline entry to mutate"
    );
    // Lexically valid AND a real Gregorian date (2024 is a leap year, so
    // February 29th exists): bundle verification must still accept it.
    timeline[0]["ordering_time"] =
        serde_json::Value::String("2024-02-29T12:34:56.000000000Z".into());
    let projection_bytes = canonical_json(&projection);
    fs::write(bundle.join("projection.json"), &projection_bytes).unwrap();
    fs::write(bundle.join("target/projection.json"), &projection_bytes).unwrap();

    let mut manifest: BundleManifest =
        serde_json::from_slice(&fs::read(bundle.join("manifest.json")).unwrap()).unwrap();
    manifest.projection_sha256 = sha256_hex(&projection_bytes);
    write_manifest_and_reconcile_checksums(&bundle, &manifest);

    let verified = verify_bundle(bundle).unwrap();
    assert_eq!(verified.manifest.target, OutputTarget::Github);
}

#[test]
fn verification_accepts_legacy_v1_bundle_without_renderer_profile() {
    let temporary = TempDirectory::new();
    create_three_decision_fixture(&temporary.0);
    let bundle = export(&temporary, "legacy-v1-bundle", OutputTarget::Github);

    let mut manifest: BundleManifest =
        serde_json::from_slice(&fs::read(bundle.join("manifest.json")).unwrap()).unwrap();
    manifest.renderer_profile = None;
    write_manifest_and_reconcile_checksums(&bundle, &manifest);

    let verified = verify_bundle(bundle).unwrap();
    assert!(verified.manifest.renderer_profile.is_none());
}

#[test]
fn verification_rejects_unknown_renderer_profile_name_or_version() {
    let temporary = TempDirectory::new();
    create_three_decision_fixture(&temporary.0);

    for (bundle_name, unknown_name) in [
        ("unknown-renderer-name", true),
        ("unknown-renderer-version", false),
    ] {
        let bundle = export(&temporary, bundle_name, OutputTarget::Github);
        let mut manifest: BundleManifest =
            serde_json::from_slice(&fs::read(bundle.join("manifest.json")).unwrap()).unwrap();
        let profile = manifest.renderer_profile.as_mut().unwrap();
        if unknown_name {
            profile.name = "org.synapsegit.unknown-publication-renderer".into();
        } else {
            profile.version = profile.version.checked_add(1).unwrap();
        }
        write_manifest_and_reconcile_checksums(&bundle, &manifest);

        let error = verify_bundle(bundle).unwrap_err();
        match error {
            PublicationError::InvalidBundle(message) => assert!(
                message.contains("renderer profile"),
                "unexpected renderer error: {message}"
            ),
            other => panic!("unexpected renderer verification error: {other}"),
        }
    }
}

#[test]
fn verification_rejects_a_windows_drive_letter_bundle_path_as_the_explicit_syntax_rule() {
    // Before this change, `validate_bundle_relative_path` had no purpose-built
    // drive-letter check. A drive-letter-shaped path such as "C:/secret" was
    // still rejected end to end, but only as an incidental side effect of a
    // *different*, unrelated check: the fixed ASCII character allowlist a few
    // lines below, which happens to exclude ':' for its own reasons. That is
    // not the same as a named, intentional guarantee -- a future change to
    // the allowlist's exact character set (for example widening it to allow
    // ':' for some unrelated future path shape) could have silently reopened
    // the hole without any test catching it, because no test asserted
    // drive-letter rejection as its own property.
    //
    // This test proves the strengthening moved the rejection to the correct,
    // explicit layer: the error now carries the "unsafe bundle path" message
    // that `synapse_canonical::is_portable_relative_path`'s
    // `WindowsDriveLetter` rejection kind produces, not the "outside the
    // fixed ASCII profile" message the old incidental path would have
    // produced for the exact same input.
    let temporary = TempDirectory::new();
    create_three_decision_fixture(&temporary.0);
    let bundle = export(&temporary, "drive-letter-bundle", OutputTarget::Github);

    let mut checksums: ChecksumsDocument =
        serde_json::from_slice(&fs::read(bundle.join("checksums.json")).unwrap()).unwrap();
    checksums.files = vec![synapse_publication::FileChecksum {
        path: "C:/secret".into(),
        sha256: "0".repeat(64),
        byte_len: 0,
    }];
    fs::write(bundle.join("checksums.json"), canonical_json(&checksums)).unwrap();

    let error = verify_bundle(&bundle).unwrap_err();
    match error {
        PublicationError::InvalidBundle(message) => {
            assert!(
                message.contains("unsafe bundle path"),
                "expected the explicit portable-path syntax rejection, got: {message}"
            );
            assert!(
                !message.contains("fixed ASCII profile"),
                "drive-letter rejection should fire before the unrelated ASCII allowlist \
                 check, got: {message}"
            );
        }
        other => panic!("unexpected drive-letter verification error: {other}"),
    }
}

#[test]
fn incomplete_only_projection_marks_source_facts_unverified() {
    let temporary = TempDirectory::new();
    let unverified_blob = create_incomplete_fixture(&temporary.0);
    // An incomplete-only projection reports Ref shape without claiming a
    // verified CAS closure. Removing one reachable Blob proves this path does
    // not accidentally construct the complete-report reader.
    fs::remove_file(stored_object_path(
        &temporary.join("repo"),
        &unverified_blob,
    ))
    .unwrap();

    let mut options = ProjectionOptions::new(temporary.join("repo"));
    options.session = Some("pending-story".into());
    let projection = build_public_projection(&options).unwrap();

    assert!(projection.sessions.is_empty());
    assert_eq!(projection.incomplete_sessions.len(), 1);
    assert_ne!(
        projection.incomplete_sessions[0].origin,
        ValueOrigin::VerifiedFromSynapse
    );
    assert!(
        projection
            .source
            .verification_scope
            .to_ascii_lowercase()
            .contains("unverified"),
        "incomplete-only verification scope must disclose unverified CAS lineage: {}",
        projection.source.verification_scope
    );
}

fn stored_object_path(repository: &Path, oid: &str) -> PathBuf {
    let kind = oid.split(':').next().unwrap();
    let digest = oid.rsplit(':').next().unwrap();
    repository
        .join("cas/objects")
        .join(kind)
        .join(&digest[..2])
        .join(&digest[2..])
}

#[test]
fn rejects_max_sessions_above_hard_ceiling() {
    let temporary = TempDirectory::new();
    let repository = temporary.join("repo");
    drop(synapse_core::Repository::open(&repository).unwrap());

    let mut options = ProjectionOptions::new(repository);
    options.max_sessions = DEFAULT_MAX_SESSIONS + 1;
    let error = build_public_projection(&options).unwrap_err();
    match error {
        PublicationError::InvalidArgument(message) => assert!(
            message.contains("max_sessions") && message.contains(&DEFAULT_MAX_SESSIONS.to_string()),
            "unexpected hard-ceiling message: {message}"
        ),
        other => panic!("unexpected max_sessions error: {other}"),
    }
}

#[test]
fn rejects_output_inside_source_before_opening_it() {
    let temporary = TempDirectory::new();
    create_three_decision_fixture(&temporary.0);
    let repository = temporary.join("repo");
    let before = snapshot_tree(&repository);
    let error = export_bundle(&ExportOptions {
        projection: projection_options(repository.clone()),
        destination: repository.join("public"),
        target: OutputTarget::Github,
        locale: None,
        replace: false,
    })
    .unwrap_err();
    assert!(matches!(error, PublicationError::UnsafePath(_)));
    assert!(!repository.join("public").exists());
    assert_eq!(snapshot_tree(&repository), before);
}

#[test]
fn fails_closed_on_uncheckpointed_sqlite_sidecar_without_partial_output() {
    let temporary = TempDirectory::new();
    create_three_decision_fixture(&temporary.0);
    let repository = temporary.join("repo");
    let wal = repository.join("refs.sqlite3-wal");
    fs::write(&wal, b"UNTOUCHED_WAL_CANARY").unwrap();
    let destination = temporary.join("bundle");

    let error = export_bundle(&ExportOptions {
        projection: projection_options(repository),
        destination: destination.clone(),
        target: OutputTarget::Github,
        locale: None,
        replace: false,
    })
    .unwrap_err();
    assert_eq!(error.code(), "read_only_source_busy");
    assert_eq!(fs::read(wal).unwrap(), b"UNTOUCHED_WAL_CANARY");
    assert!(!destination.exists());
}

#[cfg(unix)]
#[test]
fn rejects_symlink_destination_parent_and_names_the_resolved_path() {
    use std::os::unix::fs::symlink;

    let temporary = TempDirectory::new();
    create_three_decision_fixture(&temporary.0);
    let real_parent = temporary.join("real-parent");
    fs::create_dir(&real_parent).unwrap();
    fs::write(real_parent.join("sentinel"), b"unchanged").unwrap();
    let linked_parent = temporary.join("linked-parent");
    symlink(&real_parent, &linked_parent).unwrap();

    let error = export_bundle(&ExportOptions {
        projection: projection_options(temporary.join("repo")),
        destination: linked_parent.join("bundle"),
        target: OutputTarget::Github,
        locale: None,
        replace: false,
    })
    .unwrap_err();
    assert_eq!(error.code(), "unsafe_path");
    let PublicationError::UnsafePath(message) = &error else {
        panic!("unexpected symlinked parent error: {error:?}");
    };
    // The message names the link, where it points, and the path to pass
    // instead, so the person can act without guessing.
    assert_eq!(
        message,
        &format!(
            "publication parent contains a symlink component: {} -> {}; if {} is where you meant, pass that resolved path instead, or keep publication inputs and outputs under your home folder",
            linked_parent.display(),
            real_parent.display(),
            real_parent.join("bundle").display()
        )
    );
    assert_eq!(
        fs::read(real_parent.join("sentinel")).unwrap(),
        b"unchanged"
    );
    assert!(!real_parent.join("bundle").exists());

    // The resolved path from the message is accepted.
    let receipt = export_bundle(&ExportOptions {
        projection: projection_options(temporary.join("repo")),
        destination: real_parent.join("bundle"),
        target: OutputTarget::Github,
        locale: None,
        replace: false,
    })
    .unwrap();
    assert_eq!(receipt.destination, real_parent.join("bundle"));
    verify_bundle(real_parent.join("bundle")).unwrap();
}

#[cfg(unix)]
#[test]
fn symlinked_parent_without_a_resolvable_path_still_names_the_link() {
    let temporary = TempDirectory::new();
    create_three_decision_fixture(&temporary.0);
    let dangling = temporary.join("dangling-parent");
    std::os::unix::fs::symlink("missing", &dangling).unwrap();

    let error = export_bundle(&ExportOptions {
        projection: projection_options(temporary.join("repo")),
        destination: dangling.join("nested").join("bundle"),
        target: OutputTarget::Github,
        locale: None,
        replace: false,
    })
    .unwrap_err();
    let PublicationError::UnsafePath(message) = &error else {
        panic!("unexpected dangling parent error: {error:?}");
    };
    assert_eq!(
        message,
        &format!(
            "publication parent contains a symlink component: {} -> missing; pass a path without symlinks, or keep publication inputs and outputs under your home folder",
            dangling.display()
        )
    );
    assert!(!temporary.join("missing").exists());
}

#[cfg(unix)]
#[test]
fn rejects_symlinked_source_cas_root_without_publishing_destination() {
    use std::os::unix::fs::symlink;

    let temporary = TempDirectory::new();
    create_three_decision_fixture(&temporary.0);
    let repository = temporary.join("repo");
    let real_cas = temporary.join("real-cas");
    fs::rename(repository.join("cas"), &real_cas).unwrap();
    symlink(&real_cas, repository.join("cas")).unwrap();
    let destination = temporary.join("bundle");

    let error = export_bundle(&ExportOptions {
        projection: projection_options(repository),
        destination: destination.clone(),
        target: OutputTarget::Github,
        locale: None,
        replace: false,
    })
    .unwrap_err();
    assert_eq!(error.code(), "repository_error");
    assert!(!destination.exists());
}

fn snapshot_tree(root: &Path) -> BTreeMap<String, Vec<u8>> {
    fn walk(root: &Path, directory: &Path, output: &mut BTreeMap<String, Vec<u8>>) {
        let mut entries = fs::read_dir(directory)
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            let path = entry.path();
            let relative = path
                .strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            let metadata = fs::symlink_metadata(&path).unwrap();
            if metadata.is_dir() {
                output.insert(format!("{relative}/"), Vec::new());
                walk(root, &path, output);
            } else if metadata.is_file() {
                output.insert(relative, fs::read(path).unwrap());
            } else {
                output.insert(format!("{relative}@special"), Vec::new());
            }
        }
    }

    let mut output = BTreeMap::new();
    walk(root, root, &mut output);
    output
}

fn bundle_bytes(root: &Path) -> String {
    snapshot_tree(root)
        .into_values()
        .flat_map(|bytes| bytes.into_iter())
        .map(char::from)
        .collect()
}

fn canonical_json(value: &impl serde::Serialize) -> Vec<u8> {
    let ordinary = serde_json::to_vec(value).unwrap();
    canonical_bytes(&parse_strict(&ordinary).unwrap()).unwrap()
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<Vec<_>>()
        .join("")
}

fn write_manifest_and_reconcile_checksums(bundle: &Path, manifest: &BundleManifest) {
    fs::write(bundle.join("manifest.json"), canonical_json(manifest)).unwrap();
    reconcile_bundle_checksums(bundle);
}

fn reconcile_bundle_checksums(bundle: &Path) {
    let mut checksums: ChecksumsDocument =
        serde_json::from_slice(&fs::read(bundle.join("checksums.json")).unwrap()).unwrap();
    for entry in &mut checksums.files {
        let bytes = fs::read(bundle.join(&entry.path)).unwrap();
        entry.byte_len = bytes.len() as u64;
        entry.sha256 = sha256_hex(&bytes);
    }
    fs::write(bundle.join("checksums.json"), canonical_json(&checksums)).unwrap();
}

#[test]
fn generated_sidecar_roundtrips_and_exports_with_existing_cli() {
    let temporary = TempDirectory::new();
    create_three_decision_fixture(&temporary.0);
    let text = "日本語の \"引用\" と \\ バックスラッシュ\n次の行";
    let mut input = PresentationInput {
        title: Some("日本語の作品".into()),
        summary: Some(text.into()),
        ..Default::default()
    };
    input.sessions.insert(
        "adopt-story".into(),
        SessionPresentationInput {
            public_decision_note: Some(text.into()),
            ..Default::default()
        },
    );
    let sidecar = temporary.join("presentation.toml");
    let serialized = synapse_publication::serialize_presentation(&input).unwrap();
    fs::write(&sidecar, &serialized).unwrap();
    assert_eq!(
        synapse_publication::load_presentation(&sidecar).unwrap(),
        input
    );
    let before = snapshot_tree(&temporary.join("repo"));
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_synapse-present"))
        .args([
            "export",
            temporary.join("repo").to_str().unwrap(),
            temporary.join("generated-bundle").to_str().unwrap(),
            "--session",
            "adopt-story",
            "--presentation",
            sidecar.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    verify_bundle(temporary.join("generated-bundle")).unwrap();
    let projection =
        fs::read_to_string(temporary.join("generated-bundle/projection.json")).unwrap();
    assert!(projection.contains("author_supplied"));
    assert!(projection.contains("日本語の作品"));
    for canary in [
        "PRIVATE_RATIONALE",
        "PRIVATE_GENERATION_CANARY",
        "PRIVATE_PIN_CANARY",
        "RAW_ORIGINAL_SECRET",
    ] {
        assert!(!projection.contains(canary));
        assert!(!serialized.contains(canary));
    }
    assert_eq!(before, snapshot_tree(&temporary.join("repo")));
}

#[test]
fn sidecar_serializer_reuses_field_control_and_file_limits() {
    for text in [
        "x".repeat(301),
        "line\nbreak".into(),
        "bad\u{202e}direction".into(),
        "nul\0byte".into(),
    ] {
        assert!(
            synapse_publication::serialize_presentation(&PresentationInput {
                title: Some(text),
                ..Default::default()
            })
            .is_err()
        );
    }
    let mut input = PresentationInput::default();
    for n in 0..20 {
        input.sessions.insert(
            format!("session-{n}"),
            SessionPresentationInput {
                public_decision_note: Some("x".repeat(5120)),
                ..Default::default()
            },
        );
    }
    assert!(synapse_publication::serialize_presentation(&input).is_err());
    input = PresentationInput::default();
    input.sessions.insert("bad\"key".into(), Default::default());
    assert!(synapse_publication::serialize_presentation(&input).is_err());
}

#[test]
fn japanese_default_summaries_preserve_zero_and_multiple_session_counts() {
    for count in [0, 3] {
        let temporary = TempDirectory::new();
        let repository = temporary.join("repo");
        if count == 0 {
            drop(Repository::open(&repository).unwrap());
        } else {
            create_three_decision_fixture(&temporary.0);
        }
        let destination = temporary.join("ja-defaults");
        export_bundle(&ExportOptions {
            projection: ProjectionOptions::new(&repository),
            destination: destination.clone(),
            target: OutputTarget::Github,
            locale: Some(PublicationLocale::Ja),
            replace: false,
        })
        .unwrap();
        verify_bundle(&destination).unwrap();
        let projection: serde_json::Value =
            serde_json::from_slice(&fs::read(destination.join("projection.json")).unwrap())
                .unwrap();
        assert_eq!(projection["sessions"].as_array().unwrap().len(), count);
        for path in ["story.md", "index.html", "target/README.md"] {
            let rendered = fs::read_to_string(destination.join(path)).unwrap();
            assert!(
                rendered.contains(&format!("Creator sessionは{count}件")),
                "{path}: missing count"
            );
            assert!(!rendered.contains("sessionはcomplete件"));
            if count > 0 {
                for session in ["adopt-story", "reject-story"] {
                    let displayed = if path.ends_with(".md") {
                        session.replace('-', "\\-")
                    } else {
                        session.to_owned()
                    };
                    assert!(
                        rendered.contains(&format!("セッション {displayed}")),
                        "{path}: missing session identifier"
                    );
                }
            }
        }
    }
}
