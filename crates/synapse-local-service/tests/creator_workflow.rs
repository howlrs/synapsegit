use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use synapse_core::Repository;
use synapse_local_service::{
    BeginCreatorSessionRequest, BeginReuseCreatorSessionRequest, CompleteState, CreatorDecision,
    CreatorDecisionRequest, CreatorGenerationNote, CreatorSessionDetail, CreatorSessionState,
    ImageMediaType, ImageRole, LocalService, MAX_PENDING_CREATOR_SESSIONS_PER_PROJECT,
    PendingReviewState, ProjectRegistration, creator_session_for_ref,
};
use synapse_sqlite::{RefUpdate, ReflogMetadata};

static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

struct TempDirectory(PathBuf);

impl TempDirectory {
    fn new() -> Self {
        let sequence = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "synapse-local-service-creator-test-{}-{sequence}",
            std::process::id()
        ));
        fs::create_dir(&path).unwrap();
        // macOS places the temporary directory under the `/var` symlink, and
        // publication refuses symlinked parents, so tests use the real path.
        Self(path.canonicalize().unwrap())
    }

    fn directory(&self, name: &str) -> PathBuf {
        let path = self.0.join(name);
        fs::create_dir(&path).unwrap();
        path
    }

    fn join(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for TempDirectory {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn service(repository: &Path) -> LocalService {
    LocalService::new([ProjectRegistration::new(
        "project",
        "Creator project",
        repository,
    )])
    .unwrap()
}

fn begin_request(temporary: &TempDirectory, session: &str) -> BeginCreatorSessionRequest {
    let original_image = temporary.join(&format!("{session}-original.png"));
    let current_image = temporary.join(&format!("{session}-current.bin"));
    let ai_output = temporary.join(&format!("{session}-ai.gif"));
    fs::write(&original_image, b"\x89PNG\r\n\x1a\ncreator-original").unwrap();
    fs::write(&current_image, b"creator-current").unwrap();
    fs::write(&ai_output, b"GIF89acreator-ai-output").unwrap();
    BeginCreatorSessionRequest {
        generation_note: None,
        session: session.into(),
        subject_label: "North wall mural".into(),
        creator_name: "Aki".into(),
        original_image,
        current_image,
        ai_output,
    }
}

fn decision(review_id: impl Into<String>, disposition: CreatorDecision) -> CreatorDecisionRequest {
    CreatorDecisionRequest {
        annotations: None,
        review_id: review_id.into(),
        disposition,
        rationale: Some("Reviewed in the local application.".into()),
    }
}

#[test]
fn begin_overlays_ready_state_and_decide_rebuilds_a_complete_report() {
    let temporary = TempDirectory::new();
    let repository = temporary.directory("repository");
    let service = service(&repository);

    let pending = service
        .begin_creator_session(
            "project",
            "server-instance-a",
            begin_request(&temporary, "review-session"),
        )
        .unwrap();
    assert_eq!(pending.state, PendingReviewState::PendingReview);
    assert_eq!(pending.server_instance, "server-instance-a");
    assert_eq!(pending.review_id.len(), 64);
    assert!(
        pending
            .review_id
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit())
    );
    assert_eq!(pending.ai_output_source, "caller_supplied");
    assert_eq!(pending.comparison.comparability, "partial");
    assert!(pending.snapshot.projection_source_fingerprint.is_none());
    let pending_json = serde_json::to_string(&pending).unwrap();
    assert!(!pending_json.contains(repository.to_str().unwrap()));
    assert!(!pending_json.contains(temporary.0.to_str().unwrap()));

    let sessions = service.list_creator_sessions("project").unwrap();
    assert_eq!(sessions.sessions.len(), 1);
    assert_eq!(
        sessions.sessions[0].state,
        CreatorSessionState::PendingReview
    );
    let status = service.project_status("project").unwrap();
    assert_eq!(status.creator_session_counts.pending_review, 1);
    assert_eq!(status.creator_session_counts.complete, 0);
    assert_eq!(status.creator_session_counts.incomplete, 0);

    let CreatorSessionDetail::PendingReview(refreshed) = service
        .get_creator_session("project", "review-session")
        .unwrap()
    else {
        panic!("ready registry entry was not overlaid as pending_review");
    };
    assert_eq!(refreshed.review_id, pending.review_id);
    assert_eq!(refreshed.proposal_head, pending.proposal_head);

    let diagnostic = service
        .get_creator_session_diagnostic("project", "review-session")
        .unwrap();
    assert_eq!(diagnostic.state, CreatorSessionState::PendingReview);
    assert_eq!(
        diagnostic.proposal_head.as_deref(),
        Some(pending.proposal_head.as_str())
    );
    assert!(diagnostic.decision_head.is_some());
    assert!(!diagnostic.automatic_resume_supported);
    assert!(!diagnostic.automatic_cleanup_supported);
    assert!(
        diagnostic
            .recommended_action
            .contains("running localhost process")
    );

    let original = service
        .get_creator_session_image("project", "review-session", ImageRole::Original)
        .unwrap();
    assert_eq!(original.blob_oid, pending.original_blob_oid);
    assert_eq!(original.media_type, ImageMediaType::Png);
    let ai_output = service
        .get_creator_session_image("project", "review-session", ImageRole::AiOutput)
        .unwrap();
    assert_eq!(ai_output.blob_oid, pending.ai_output_blob_oid);
    assert_eq!(ai_output.media_type, ImageMediaType::Gif);

    let complete = service
        .decide_creator_session(
            "project",
            "review-session",
            "server-instance-a",
            decision(&pending.review_id, CreatorDecision::Adopt),
        )
        .unwrap()
        .into_complete()
        .expect("unchanged repository returns the rebuilt complete report");
    assert_eq!(complete.state, CompleteState::Complete);
    assert_eq!(complete.report.disposition, "adopt");
    assert!(complete.report.selected_ai_output);
    assert!(
        complete
            .report
            .snapshot
            .projection_source_fingerprint
            .as_deref()
            .unwrap()
            .starts_with("projection-source-v1:sha256:")
    );

    let sessions = service.list_creator_sessions("project").unwrap();
    assert_eq!(sessions.sessions[0].state, CreatorSessionState::Complete);
    let status = service.project_status("project").unwrap();
    assert_eq!(status.creator_session_counts.pending_review, 0);
    assert_eq!(status.creator_session_counts.complete, 1);
    let retry = service
        .decide_creator_session(
            "project",
            "review-session",
            "server-instance-a",
            decision(pending.review_id, CreatorDecision::Reject),
        )
        .unwrap_err();
    assert_eq!(retry.code(), "creator_review_state_lost");
}

#[test]
fn creator_service_never_recreates_a_removed_repository_during_begin_or_decide() {
    let temporary = TempDirectory::new();
    let repository = temporary.directory("repository");
    let service = service(&repository);
    fs::remove_dir_all(&repository).unwrap();

    let begin_error = service
        .begin_creator_session("project", "instance", begin_request(&temporary, "missing"))
        .unwrap_err();
    assert_eq!(begin_error.code(), "storage_error");
    assert!(begin_error.retryable());
    assert!(!repository.exists());

    fs::create_dir(&repository).unwrap();
    Repository::open(&repository).unwrap();
    let pending = service
        .begin_creator_session("project", "instance", begin_request(&temporary, "removed"))
        .unwrap();
    fs::remove_dir_all(&repository).unwrap();
    let decision_error = service
        .decide_creator_session(
            "project",
            "removed",
            "instance",
            decision(pending.review_id, CreatorDecision::Adopt),
        )
        .unwrap_err();
    assert_eq!(decision_error.code(), "storage_error");
    assert!(!repository.exists());
}

#[test]
fn rejected_inputs_and_wrong_bindings_leave_the_ready_review_available() {
    let temporary = TempDirectory::new();
    let repository = temporary.directory("repository");
    let other_repository = temporary.directory("other-repository");
    let service = LocalService::new([
        ProjectRegistration::new("project", "Creator project", &repository),
        ProjectRegistration::new("other", "Other project", &other_repository),
    ])
    .unwrap();
    let pending = service
        .begin_creator_session(
            "project",
            "server-instance-a",
            begin_request(&temporary, "bound-session"),
        )
        .unwrap();

    let wrong_server = service
        .decide_creator_session(
            "project",
            "bound-session",
            "server-instance-b",
            decision(&pending.review_id, CreatorDecision::Reject),
        )
        .unwrap_err();
    assert_eq!(wrong_server.code(), "creator_review_state_lost");

    let unknown_review = service
        .decide_creator_session(
            "project",
            "bound-session",
            "server-instance-a",
            decision("a".repeat(64), CreatorDecision::Reject),
        )
        .unwrap_err();
    assert_eq!(unknown_review.code(), "creator_review_state_lost");

    let wrong_session = service
        .decide_creator_session(
            "project",
            "other-session",
            "server-instance-a",
            decision(&pending.review_id, CreatorDecision::Reject),
        )
        .unwrap_err();
    assert_eq!(wrong_session.code(), "creator_review_state_lost");

    let wrong_project = service
        .decide_creator_session(
            "other",
            "bound-session",
            "server-instance-a",
            decision(&pending.review_id, CreatorDecision::Reject),
        )
        .unwrap_err();
    assert_eq!(wrong_project.code(), "creator_review_state_lost");

    let invalid_rationale = service
        .decide_creator_session(
            "project",
            "bound-session",
            "server-instance-a",
            CreatorDecisionRequest {
                annotations: None,
                review_id: pending.review_id.clone(),
                disposition: CreatorDecision::Defer,
                rationale: Some("x".repeat(5_001)),
            },
        )
        .unwrap_err();
    assert_eq!(invalid_rationale.code(), "usage_error");

    let CreatorSessionDetail::PendingReview(still_ready) = service
        .get_creator_session("project", "bound-session")
        .unwrap()
    else {
        panic!("input rejection consumed a ready review");
    };
    assert_eq!(still_ready.review_id, pending.review_id);

    let complete = service
        .decide_creator_session(
            "project",
            "bound-session",
            "server-instance-a",
            decision(pending.review_id, CreatorDecision::Defer),
        )
        .unwrap()
        .into_complete()
        .expect("unchanged repository returns the rebuilt complete report");
    assert_eq!(complete.report.disposition, "defer");
    // The dashboard deliberately uses only ref-selected raw objects.  It can
    // expose bounded, unverified labels without constructing the full report;
    // private rationale never appears in this summary DTO.
    let summary = service
        .list_creator_sessions("project")
        .unwrap()
        .sessions
        .into_iter()
        .find(|summary| summary.session == "bound-session")
        .unwrap();
    assert_eq!(summary.creator_name.as_deref(), Some("Aki"));
    assert_eq!(summary.subject_label.as_deref(), Some("North wall mural"));
    assert_eq!(summary.disposition.as_deref(), Some("defer"));
    assert_eq!(summary.recorded_time_basis.as_deref(), Some("recorded_at"));
    assert!(summary.recorded_at.is_some());
}

#[test]
fn changed_live_heads_make_pending_authority_unavailable_without_retry() {
    let temporary = TempDirectory::new();
    let repository_path = temporary.directory("repository");
    let service = service(&repository_path);
    let pending = service
        .begin_creator_session(
            "project",
            "server-instance-a",
            begin_request(&temporary, "stale-session"),
        )
        .unwrap();
    let summary = service
        .list_creator_sessions("project")
        .unwrap()
        .sessions
        .pop()
        .unwrap();
    let base_head = summary.decision_head.unwrap();

    let mut repository = Repository::open(&repository_path).unwrap();
    repository
        .update_ref(RefUpdate {
            ref_name: "decision/creator/stale-session",
            expected_head: Some(&base_head),
            new_head: &pending.proposal_head,
            metadata: ReflogMetadata::at(500),
        })
        .unwrap();
    drop(repository);

    let CreatorSessionDetail::Incomplete(_) = service
        .get_creator_session("project", "stale-session")
        .unwrap()
    else {
        panic!("changed base head remained exposed as a ready review");
    };
    let image_error = service
        .get_creator_session_image("project", "stale-session", ImageRole::Original)
        .unwrap_err();
    assert_eq!(image_error.code(), "creator_report_invalid");
    let decision_error = service
        .decide_creator_session(
            "project",
            "stale-session",
            "server-instance-a",
            decision(pending.review_id, CreatorDecision::Adopt),
        )
        .unwrap_err();
    assert_eq!(decision_error.code(), "creator_review_state_lost");
    let problem = decision_error.to_problem(409, "request-stale");
    assert!(
        !serde_json::to_string(&problem)
            .unwrap()
            .contains(repository_path.to_str().unwrap())
    );
}

#[test]
fn externally_moved_review_refs_are_never_overlaid_and_the_decision_stays_refused() {
    for moved in ["decision", "proposal"] {
        let temporary = TempDirectory::new();
        let repository_path = temporary.directory("repository");
        let service = service(&repository_path);
        let pending = service
            .begin_creator_session(
                "project",
                "server-instance-a",
                begin_request(&temporary, "moved"),
            )
            .unwrap();
        let base_head = service.list_creator_sessions("project").unwrap().sessions[0]
            .decision_head
            .clone()
            .unwrap();
        let (ref_name, review_head, other_head) = if moved == "decision" {
            ("decision/creator/moved", &base_head, &pending.proposal_head)
        } else {
            (
                "proposal/creator-agent/moved",
                &pending.proposal_head,
                &base_head,
            )
        };
        let move_ref = |expected: &str, new_head: &str, at: i64| {
            Repository::open(&repository_path)
                .unwrap()
                .update_ref(RefUpdate {
                    ref_name,
                    expected_head: Some(expected),
                    new_head,
                    metadata: ReflogMetadata::at(at),
                })
                .unwrap();
        };
        // Another writer moves one of the review's Refs.
        move_ref(review_head, other_head, 500);

        // Pages follow the moved Ref and show nothing from the review.
        let row = service
            .list_creator_sessions("project")
            .unwrap()
            .sessions
            .pop()
            .unwrap();
        assert_ne!(row.state, CreatorSessionState::PendingReview, "{moved}");
        let shown = if moved == "decision" {
            row.decision_head
        } else {
            row.proposal_head
        };
        assert_eq!(shown.as_ref(), Some(other_head), "{moved}");
        let status = service.project_status("project").unwrap();
        assert_eq!(status.creator_session_counts.pending_review, 0, "{moved}");
        assert!(
            !matches!(
                service.get_creator_session("project", "moved"),
                Ok(CreatorSessionDetail::PendingReview(_))
            ),
            "{moved}"
        );

        let refused = service
            .decide_creator_session(
                "project",
                "moved",
                "server-instance-a",
                decision(&pending.review_id, CreatorDecision::Adopt),
            )
            .unwrap_err();
        assert_eq!(refused.code(), "creator_review_state_lost", "{moved}");

        // Once a decision is refused, the refusal is final: moving the Ref
        // back does not revive the review, and the refusal wrote nothing.
        move_ref(other_head, review_head, 501);
        let retried = service
            .decide_creator_session(
                "project",
                "moved",
                "server-instance-a",
                decision(&pending.review_id, CreatorDecision::Adopt),
            )
            .unwrap_err();
        assert_eq!(retried.code(), "creator_review_state_lost", "{moved}");
        assert_ne!(
            service.list_creator_sessions("project").unwrap().sessions[0].state,
            CreatorSessionState::PendingReview,
            "{moved}"
        );
        assert_eq!(
            Repository::open(&repository_path)
                .unwrap()
                .refs()
                .reflog()
                .unwrap()
                .len(),
            4,
            "{moved}"
        );
    }
}

#[test]
fn dashboard_isolates_invalid_heads_from_other_sessions() {
    for mutation in ["non-decision", "missing", "corrupt"] {
        let temporary = TempDirectory::new();
        let repository_path = temporary.directory("repository");
        let service = service(&repository_path);
        for session in ["valid", "broken"] {
            let pending = service
                .begin_creator_session(
                    "project",
                    "server-instance-a",
                    begin_request(&temporary, session),
                )
                .unwrap();
            service
                .decide_creator_session(
                    "project",
                    session,
                    "server-instance-a",
                    decision(&pending.review_id, CreatorDecision::Adopt),
                )
                .unwrap();
        }
        let before = service.list_creator_sessions("project").unwrap();
        let broken = before
            .sessions
            .iter()
            .find(|summary| summary.session == "broken")
            .unwrap();
        let broken_head = broken.decision_head.as_deref().unwrap().to_owned();
        if mutation == "non-decision" {
            let invalid_head = broken.proposal_head.as_deref().unwrap().to_owned();
            let mut repository = Repository::open(&repository_path).unwrap();
            repository
                .update_ref(RefUpdate {
                    ref_name: "decision/creator/broken",
                    expected_head: Some(&broken_head),
                    new_head: &invalid_head,
                    metadata: ReflogMetadata::at(999),
                })
                .unwrap();
        } else {
            let digest = broken_head.rsplit(':').next().unwrap();
            let path = repository_path
                .join("cas/objects/commit")
                .join(&digest[..2])
                .join(&digest[2..]);
            if mutation == "missing" {
                fs::remove_file(path).unwrap();
            } else {
                fs::write(path, b"invalid structured object").unwrap();
            }
        }

        let summaries = service.list_creator_sessions("project").unwrap().sessions;
        let status = service.project_status("project").unwrap();
        assert_eq!(status.creator_session_counts.complete, 1);
        assert_eq!(status.creator_session_counts.incomplete, 1);
        assert_eq!(summaries.len(), 2);
        let valid = summaries
            .iter()
            .find(|summary| summary.session == "valid")
            .unwrap();
        assert_eq!(valid.state, CreatorSessionState::Complete);
        assert_eq!(valid.subject_label.as_deref(), Some("North wall mural"));
        let broken = summaries
            .iter()
            .find(|summary| summary.session == "broken")
            .unwrap();
        assert_eq!(broken.state, CreatorSessionState::Incomplete);
        assert!(broken.disposition.is_none());
        if mutation == "non-decision" {
            assert_eq!(broken.subject_label.as_deref(), Some("North wall mural"));
            assert!(matches!(
                service.get_creator_session("project", "broken").unwrap(),
                CreatorSessionDetail::Incomplete(_)
            ));
        } else {
            assert!(broken.subject_label.is_none());
            assert!(service.get_creator_session("project", "broken").is_err());
        }
    }
}

#[test]
fn failed_staged_input_is_safe_and_releases_its_prepublication_reservation() {
    let temporary = TempDirectory::new();
    let repository_path = temporary.directory("repository");
    let service = service(&repository_path);
    let missing_path = temporary.join("private-missing-image.png");
    let mut request = begin_request(&temporary, "retry-session");
    request.original_image = missing_path.clone();

    let error = service
        .begin_creator_session("project", "server-instance-a", request)
        .unwrap_err();
    assert_eq!(error.code(), "storage_error");
    assert!(
        error
            .diagnostic()
            .is_some_and(|diagnostic| diagnostic.contains(missing_path.to_str().unwrap()))
    );
    assert!(
        !serde_json::to_string(&error.to_problem(500, "request-input"))
            .unwrap()
            .contains(missing_path.to_str().unwrap())
    );

    let pending = service
        .begin_creator_session(
            "project",
            "server-instance-a",
            begin_request(&temporary, "retry-session"),
        )
        .unwrap();
    assert_eq!(pending.state, PendingReviewState::PendingReview);
}

#[test]
fn process_restart_exposes_a_published_proposal_as_incomplete_without_reconstruction() {
    let temporary = TempDirectory::new();
    let repository = temporary.directory("repository");
    let initial_service = service(&repository);
    let pending = initial_service
        .begin_creator_session(
            "project",
            "server-instance-before-restart",
            begin_request(&temporary, "restart-session"),
        )
        .unwrap();
    drop(initial_service);

    let restarted = service(&repository);
    let CreatorSessionDetail::Incomplete(incomplete) = restarted
        .get_creator_session("project", "restart-session")
        .unwrap()
    else {
        panic!("a restarted service reconstructed process-local review authority");
    };
    assert_eq!(incomplete.session, "restart-session");
    assert!(incomplete.recovery_supported);
    assert_eq!(
        incomplete
            .reuse_source
            .as_ref()
            .map(|source| source.kind.as_str()),
        Some("interrupted_pending")
    );
    let summary = restarted
        .list_creator_sessions("project")
        .unwrap()
        .sessions
        .remove(0);
    assert_eq!(summary.state, CreatorSessionState::Incomplete);
    assert_eq!(summary.subject_label.as_deref(), Some("North wall mural"));
    assert_eq!(summary.creator_name.as_deref(), Some("Aki"));

    let error = restarted
        .decide_creator_session(
            "project",
            "restart-session",
            "server-instance-after-restart",
            decision(pending.review_id, CreatorDecision::Adopt),
        )
        .unwrap_err();
    assert_eq!(error.code(), "creator_review_state_lost");
}

#[test]
fn restarted_incomplete_page_read_returns_the_generation_note_its_proposal_recorded() {
    let temporary = TempDirectory::new();
    let repository = temporary.directory("repository");
    let note = CreatorGenerationNote {
        tool: "Declared tool".into(),
        model: "Declared model".into(),
        prompt: "Keep the evening light".into(),
        intent: "Compare the outline".into(),
    };
    let initial_service = service(&repository);
    let mut noted = begin_request(&temporary, "noted-session");
    noted.generation_note = Some(note.clone());
    initial_service
        .begin_creator_session("project", "server-instance-before-restart", noted)
        .unwrap();
    initial_service
        .begin_creator_session(
            "project",
            "server-instance-before-restart",
            begin_request(&temporary, "plain-session"),
        )
        .unwrap();
    drop(initial_service);

    let restarted = service(&repository);
    let (detail, diagnostic, recorded) = restarted
        .get_creator_session_with_diagnostic("project", "noted-session")
        .unwrap();
    assert!(matches!(detail, CreatorSessionDetail::Incomplete(_)));
    assert!(diagnostic.is_some());
    let recorded = recorded.expect("a verified interrupted proposal is read for display");
    assert!(!recorded.unavailable);
    assert_eq!(recorded.generation_note.as_ref(), Some(&note));
    // The re-review confirmation shows the same recorded note.
    let preview = restarted
        .prepare_creator_reuse_source("project", "noted-session", "server-instance-after-restart")
        .unwrap();
    assert_eq!(preview.source_generation_note.as_ref(), Some(&note));

    // A proposal recorded without a note still reads as having none.
    let (_, _, plain) = restarted
        .get_creator_session_with_diagnostic("project", "plain-session")
        .unwrap();
    let plain = plain.expect("a verified interrupted proposal is read for display");
    assert!(!plain.unavailable);
    assert_eq!(plain.generation_note, None);
}

#[test]
fn project_capacity_is_reserved_before_a_ninth_proposal_can_publish() {
    let temporary = TempDirectory::new();
    let repository_path = temporary.directory("repository");
    let service = service(&repository_path);
    for index in 0..MAX_PENDING_CREATOR_SESSIONS_PER_PROJECT {
        service
            .begin_creator_session(
                "project",
                "server-instance-a",
                begin_request(&temporary, &format!("pending-{index}")),
            )
            .unwrap();
    }

    let error = service
        .begin_creator_session(
            "project",
            "server-instance-a",
            begin_request(&temporary, "pending-over-limit"),
        )
        .unwrap_err();
    assert_eq!(error.code(), "resource_limit");
    assert_eq!(
        service
            .list_creator_sessions("project")
            .unwrap()
            .sessions
            .len(),
        MAX_PENDING_CREATOR_SESSIONS_PER_PROJECT
    );
    let repository = Repository::open(&repository_path).unwrap();
    assert!(
        repository
            .refs()
            .get("decision/creator/pending-over-limit")
            .unwrap()
            .is_none()
    );
    assert!(
        repository
            .refs()
            .get("proposal/creator-agent/pending-over-limit")
            .unwrap()
            .is_none()
    );
}

#[test]
fn concurrent_begins_publish_as_serialized_project_writer_operations() {
    let temporary = TempDirectory::new();
    let repository_path = temporary.directory("repository");
    let service = Arc::new(service(&repository_path));
    let barrier = Arc::new(std::sync::Barrier::new(3));
    let mut workers = Vec::new();
    for session in ["parallel-one", "parallel-two"] {
        let worker_service = service.clone();
        let worker_barrier = barrier.clone();
        let request = begin_request(&temporary, session);
        workers.push(std::thread::spawn(move || {
            worker_barrier.wait();
            worker_service.begin_creator_session("project", "server-instance-a", request)
        }));
    }
    barrier.wait();
    for worker in workers {
        worker.join().unwrap().unwrap();
    }

    let repository = Repository::open(&repository_path).unwrap();
    let reflog = repository.refs().reflog().unwrap();
    assert_eq!(reflog.len(), 4);
    for pair in reflog.chunks_exact(2) {
        let decision_session = pair[0]
            .ref_name
            .strip_prefix("decision/creator/")
            .expect("begin publishes its decision Ref first");
        let proposal_session = pair[1]
            .ref_name
            .strip_prefix("proposal/creator-agent/")
            .expect("begin publishes its proposal Ref second");
        assert_eq!(decision_session, proposal_session);
    }
    assert!(repository.fsck().unwrap().is_clean());
}

#[test]
fn concurrent_decisions_publish_at_most_once() {
    let temporary = TempDirectory::new();
    let repository = temporary.directory("repository");
    let service = Arc::new(service(&repository));
    let pending = service
        .begin_creator_session(
            "project",
            "server-instance-a",
            begin_request(&temporary, "exclusive-session"),
        )
        .unwrap();
    let first_service = service.clone();
    let first_review = pending.review_id.clone();
    let first = std::thread::spawn(move || {
        first_service.decide_creator_session(
            "project",
            "exclusive-session",
            "server-instance-a",
            decision(first_review, CreatorDecision::Adopt),
        )
    });
    let second_service = service.clone();
    let second_review = pending.review_id;
    let second = std::thread::spawn(move || {
        second_service.decide_creator_session(
            "project",
            "exclusive-session",
            "server-instance-a",
            decision(second_review, CreatorDecision::Reject),
        )
    });
    let results = [first.join().unwrap(), second.join().unwrap()];
    assert_eq!(results.iter().filter(|result| result.is_ok()).count(), 1);
    let losing_code = results
        .iter()
        .find_map(|result| result.as_ref().err())
        .unwrap()
        .code();
    assert!(matches!(
        losing_code,
        "creator_review_busy" | "creator_review_state_lost"
    ));
}

#[test]
fn decision_pin_requests_validate_json_budget_and_restore_pending_after_rejection() {
    use synapse_local_service::{CreatorAnnotations, CreatorImageRole, CreatorPin};
    let temporary = TempDirectory::new();
    let repository = temporary.directory("repository");
    let service = service(&repository);
    let pending = service
        .begin_creator_session(
            "project",
            "server-instance-a",
            begin_request(&temporary, "pin-review"),
        )
        .unwrap();
    let annotations = CreatorAnnotations {
        format: "synapsegit-creator-decision-pins-v1".into(),
        pins: vec![CreatorPin {
            role: CreatorImageRole::AiOutput,
            blob_oid: pending.ai_output_blob_oid.clone(),
            x: 123456,
            y: 654321,
            note: "位置を確認".into(),
        }],
    };
    let mut request = decision(&pending.review_id, CreatorDecision::Defer);
    request.annotations = Some(annotations.clone());
    request.rationale = Some("\"".repeat(4100));
    assert_eq!(
        service
            .decide_creator_session(
                "project",
                "pin-review",
                "server-instance-a",
                request.clone()
            )
            .unwrap_err()
            .code(),
        "usage_error"
    );
    request.rationale = Some("別の理由".into());
    request.annotations.as_mut().unwrap().pins[0].blob_oid = pending.original_blob_oid.clone();
    assert!(
        service
            .decide_creator_session(
                "project",
                "pin-review",
                "server-instance-a",
                request.clone()
            )
            .is_err()
    );
    let CreatorSessionDetail::PendingReview(still_pending) = service
        .get_creator_session("project", "pin-review")
        .unwrap()
    else {
        panic!("validation consumed review");
    };
    assert_eq!(still_pending.review_id, pending.review_id);
    request.annotations = Some(annotations.clone());
    service
        .decide_creator_session("project", "pin-review", "server-instance-a", request)
        .unwrap();
    let CreatorSessionDetail::Complete(complete) = service
        .get_creator_session("project", "pin-review")
        .unwrap()
    else {
        panic!("not complete");
    };
    assert_eq!(complete.report.annotations, Some(annotations));
    assert_eq!(complete.report.rationale.as_deref(), Some("別の理由"));
}

#[test]
fn derivation_confirmation_is_scoped_revalidated_and_consumed() {
    use synapse_local_service::BeginDerivedCreatorSessionRequest;
    let temporary = TempDirectory::new();
    let repository = temporary.directory("derived");
    let service = service(&repository);
    let pending = service
        .begin_creator_session("project", "instance", begin_request(&temporary, "source"))
        .unwrap();
    assert!(
        service
            .prepare_creator_source("project", "source", "instance")
            .is_err()
    );
    let source = service
        .decide_creator_session(
            "project",
            "source",
            "instance",
            decision(&pending.review_id, CreatorDecision::Adopt),
        )
        .unwrap()
        .into_complete()
        .unwrap();
    let preview = service
        .prepare_creator_source("project", "source", "instance")
        .unwrap();
    assert_eq!(preview.creator_name, "Aki");
    assert_eq!(
        preview,
        service
            .prepare_creator_source("project", "source", "instance")
            .unwrap()
    );
    let candidate = temporary.join("new.gif");
    fs::write(&candidate, b"GIF89anew").unwrap();
    let request = || BeginDerivedCreatorSessionRequest {
        confirmation_id: preview.confirmation_id.clone(),
        session: "child".into(),
        creator_name: "New creator".into(),
        subject_label: "New subject".into(),
        ai_output: candidate.clone(),
        generation_note: None,
    };
    let before = Repository::open(&repository)
        .unwrap()
        .refs()
        .snapshot()
        .unwrap();
    for (source, instance) in [("source", "different"), ("other", "instance")] {
        assert!(
            service
                .begin_derived_creator_session("project", source, instance, request())
                .is_err()
        );
        assert_eq!(
            Repository::open(&repository)
                .unwrap()
                .refs()
                .snapshot()
                .unwrap(),
            before
        );
    }
    let mut missing = request();
    missing.ai_output = temporary.join("missing");
    assert!(
        service
            .begin_derived_creator_session("project", "source", "instance", missing)
            .is_err()
    );
    assert_eq!(
        Repository::open(&repository)
            .unwrap()
            .refs()
            .snapshot()
            .unwrap(),
        before
    );
    let child = service
        .begin_derived_creator_session("project", "source", "instance", request())
        .unwrap();
    assert_eq!(child.original_blob_oid, source.report.original_blob_oid);
    assert_eq!(child.current_blob_oid, source.report.current_blob_oid);
    assert_ne!(child.current_blob_oid, source.report.ai_output_blob_oid);
    // Reverse navigation is a shallow, unverified lookup and must work while
    // the child is still a same-process pending review as well as after it is
    // committed and no pending overlay remains.
    assert_eq!(
        service
            .creator_session_derivations("project", "source")
            .unwrap(),
        vec!["child"]
    );
    let child_overview = service
        .list_creator_sessions("project")
        .unwrap()
        .sessions
        .into_iter()
        .find(|summary| summary.session == "child")
        .unwrap();
    assert_eq!(child_overview.source_session.as_deref(), Some("source"));
    service
        .decide_creator_session(
            "project",
            "child",
            "instance",
            decision(&child.review_id, CreatorDecision::Adopt),
        )
        .unwrap();
    assert_eq!(
        service
            .creator_session_derivations("project", "source")
            .unwrap(),
        vec!["child"]
    );
    let error = service
        .prepare_presentation_sidecar(
            "project",
            synapse_local_service::PresentationSidecarRequest {
                session: "child".into(),
                ..Default::default()
            },
        )
        .unwrap_err();
    assert_eq!(error.code(), "local_request_denied");
    assert!(error.to_string().contains("公開形式v1に未対応"));
    assert!(
        service
            .begin_derived_creator_session("project", "source", "instance", request())
            .is_err()
    );
}

fn candidate_names(group: &synapse_local_service::CreatorCandidateGroup) -> Vec<&str> {
    group
        .candidates
        .iter()
        .map(|summary| summary.session.as_str())
        .collect()
}

#[test]
fn candidates_group_only_sessions_with_the_same_original_and_current() {
    use synapse_local_service::BeginDerivedCreatorSessionRequest;
    let temporary = TempDirectory::new();
    let repository = temporary.directory("candidates");
    let service = service(&repository);
    let pending = service
        .begin_creator_session("project", "instance", begin_request(&temporary, "source"))
        .unwrap();
    service
        .decide_creator_session(
            "project",
            "source",
            "instance",
            decision(&pending.review_id, CreatorDecision::Reject),
        )
        .unwrap();
    // A separate upload of the same reference bytes, a derived candidate that
    // reuses the source's references, and two sessions whose Current or
    // Original differs.
    service
        .begin_creator_session("project", "instance", begin_request(&temporary, "upload"))
        .unwrap();
    let preview = service
        .prepare_creator_source("project", "source", "instance")
        .unwrap();
    let candidate = temporary.join("derived.gif");
    fs::write(&candidate, b"GIF89aderived-candidate").unwrap();
    service
        .begin_derived_creator_session(
            "project",
            "source",
            "instance",
            BeginDerivedCreatorSessionRequest {
                confirmation_id: preview.confirmation_id,
                session: "derived".into(),
                creator_name: "Aki".into(),
                subject_label: "North wall mural".into(),
                ai_output: candidate,
                generation_note: None,
            },
        )
        .unwrap();
    let other_current = begin_request(&temporary, "other-current");
    fs::write(&other_current.current_image, b"another-current").unwrap();
    service
        .begin_creator_session("project", "instance", other_current)
        .unwrap();
    let other_original = begin_request(&temporary, "other-original");
    fs::write(&other_original.original_image, b"\x89PNG\r\n\x1a\nanother").unwrap();
    service
        .begin_creator_session("project", "instance", other_original)
        .unwrap();
    let before = Repository::open(&repository)
        .unwrap()
        .refs()
        .snapshot()
        .unwrap();

    let group = service
        .creator_session_candidates("project", "derived")
        .unwrap();
    assert!(group.references_available);
    // The opened session first, then pending reviews, then the most recently
    // updated: `source` was decided before `upload` began.
    assert_eq!(candidate_names(&group), ["derived", "upload", "source"]);
    assert_eq!(group.matched, 3);
    assert!(group.other_matches.is_empty());
    // The session page's count-only path agrees without reading overviews.
    assert_eq!(
        service
            .creator_session_candidate_count("project", "derived")
            .unwrap(),
        3
    );
    assert!(!group.comparison_limited);
    // Candidates carry the dashboard's unverified overview fields.
    let source = group
        .candidates
        .iter()
        .find(|summary| summary.session == "source")
        .unwrap();
    assert_eq!(source.state, CreatorSessionState::Complete);
    assert_eq!(source.disposition.as_deref(), Some("reject"));
    assert_eq!(source.subject_label.as_deref(), Some("North wall mural"));
    let derived = &group.candidates[0];
    assert_eq!(derived.state, CreatorSessionState::PendingReview);
    assert_eq!(derived.source_session.as_deref(), Some("source"));

    for session in ["other-current", "other-original"] {
        let alone = service
            .creator_session_candidates("project", session)
            .unwrap();
        assert_eq!(candidate_names(&alone), [session]);
        assert_eq!(alone.matched, 1);
        assert_eq!(
            service
                .creator_session_candidate_count("project", session)
                .unwrap(),
            1
        );
    }
    for session in ["missing", "Not-A-Slug", ""] {
        assert_eq!(
            service
                .creator_session_candidates("project", session)
                .unwrap_err()
                .code(),
            "creator_session_not_found"
        );
        assert_eq!(
            service
                .creator_session_candidate_count("project", session)
                .unwrap_err()
                .code(),
            "creator_session_not_found"
        );
    }
    assert_eq!(
        Repository::open(&repository)
            .unwrap()
            .refs()
            .snapshot()
            .unwrap(),
        before,
        "grouping candidates must not write"
    );

    // After a restart the interrupted proposals are incomplete, and the
    // references their heads name still group them.
    drop(service);
    let restarted = self::service(&repository);
    let group = restarted
        .creator_session_candidates("project", "source")
        .unwrap();
    // Without pending overlays every row is ordered by its latest Ref update.
    assert_eq!(candidate_names(&group), ["source", "derived", "upload"]);
    assert!(
        group.candidates[1..]
            .iter()
            .all(|summary| summary.state == CreatorSessionState::Incomplete)
    );
}

#[test]
fn candidates_are_capped_and_count_every_compared_match() {
    let temporary = TempDirectory::new();
    let repository = temporary.directory("candidate-cap");
    let service = service(&repository);
    let total = synapse_local_service::MAX_CREATOR_CANDIDATES + 1;
    for index in 0..total {
        service
            .begin_creator_session(
                "project",
                "instance",
                begin_request(&temporary, &format!("candidate-{index}")),
            )
            .unwrap();
    }
    let group = service
        .creator_session_candidates("project", "candidate-0")
        .unwrap();
    // The opened (oldest) session first, then the newest pending reviews.
    assert_eq!(
        candidate_names(&group),
        [
            "candidate-0",
            "candidate-6",
            "candidate-5",
            "candidate-4",
            "candidate-3",
            "candidate-2"
        ]
    );
    assert_eq!(
        group.candidates.len(),
        synapse_local_service::MAX_CREATOR_CANDIDATES
    );
    assert_eq!(group.matched, total);
    // The one match beyond the cap is named without further reads.
    assert_eq!(group.other_matches, ["candidate-1"]);
    assert_eq!(
        service
            .creator_session_candidate_count("project", "candidate-0")
            .unwrap(),
        total
    );
}

/// Publish a decision Ref for `session` whose head copies `base_head` with a
/// Tree that lacks `missing_entry`. The closure stays valid, so the repository
/// still passes verification; only the grouping references are absent.
fn publish_session_without_entry(
    repository_path: &Path,
    base_head: &str,
    session: &str,
    missing_entry: &str,
) {
    let mut repository = Repository::open(repository_path).unwrap();
    let read = |oid: &str| -> serde_json::Value {
        serde_json::from_slice(&repository.objects().read_raw(oid).unwrap().unwrap()).unwrap()
    };
    let mut commit = read(base_head);
    let mut tree = read(commit["snapshot"].as_str().unwrap());
    tree["entries"]
        .as_object_mut()
        .unwrap()
        .remove(missing_entry)
        .unwrap();
    let tree_oid = repository
        .put_object(&serde_json::to_vec(&tree).unwrap())
        .unwrap()
        .oid;
    commit["snapshot"] = tree_oid.into();
    let head = repository
        .put_object(&serde_json::to_vec(&commit).unwrap())
        .unwrap()
        .oid;
    repository
        .update_ref(RefUpdate {
            ref_name: &format!("decision/creator/{session}"),
            expected_head: None,
            new_head: &head,
            metadata: ReflogMetadata::at(10_000),
        })
        .unwrap();
}

#[test]
fn unreadable_or_missing_references_group_nothing_and_leave_other_groups_intact() {
    let temporary = TempDirectory::new();
    let repository = temporary.directory("broken-references");
    let service = service(&repository);
    for session in ["intact-a", "intact-b", "lost-head", "lost-tree"] {
        let pending = service
            .begin_creator_session("project", "instance", begin_request(&temporary, session))
            .unwrap();
        service
            .decide_creator_session(
                "project",
                session,
                "instance",
                decision(&pending.review_id, CreatorDecision::Defer),
            )
            .unwrap();
    }
    // The Proposal Commit's parent is the base checkpoint.
    let base_head = {
        let snapshot = Repository::open(&repository)
            .unwrap()
            .refs()
            .snapshot()
            .unwrap();
        let proposal = snapshot
            .refs
            .iter()
            .find(|reference| reference.name == "proposal/creator-agent/intact-a")
            .unwrap()
            .head
            .clone();
        let commit: serde_json::Value = serde_json::from_slice(
            &Repository::open(&repository)
                .unwrap()
                .objects()
                .read_raw(&proposal)
                .unwrap()
                .unwrap(),
        )
        .unwrap();
        commit["parents"][0].as_str().unwrap().to_owned()
    };
    for (session, entry) in [
        ("no-original", "original.image"),
        ("no-current", "current.image"),
    ] {
        publish_session_without_entry(&repository, &base_head, session, entry);
    }
    // Remove the decision Commit of one session and the decision Tree of
    // another. The bytes are gone, so the shallow read cannot follow them.
    let object_path = |oid: &str| {
        let (kind, digest) = oid.split_once(":sg-oid-v1:sha256:").unwrap();
        repository
            .join("cas/objects")
            .join(kind)
            .join(&digest[..2])
            .join(&digest[2..])
    };
    let snapshot = Repository::open(&repository)
        .unwrap()
        .refs()
        .snapshot()
        .unwrap();
    let decision_head = |session: &str| {
        snapshot
            .refs
            .iter()
            .find(|reference| reference.name == format!("decision/creator/{session}"))
            .unwrap()
            .head
            .clone()
    };
    fs::remove_file(object_path(&decision_head("lost-head"))).unwrap();
    let lost_tree_commit: serde_json::Value = serde_json::from_slice(
        &Repository::open(&repository)
            .unwrap()
            .objects()
            .read_raw(&decision_head("lost-tree"))
            .unwrap()
            .unwrap(),
    )
    .unwrap();
    fs::remove_file(object_path(lost_tree_commit["snapshot"].as_str().unwrap())).unwrap();

    for session in ["no-original", "no-current", "lost-head", "lost-tree"] {
        let group = service
            .creator_session_candidates("project", session)
            .unwrap();
        assert!(!group.references_available, "{session}");
        assert_eq!(candidate_names(&group), [session]);
        assert_eq!(group.matched, 1, "{session}");
        assert_eq!(
            service
                .creator_session_candidate_count("project", session)
                .unwrap(),
            1,
            "{session}"
        );
    }
    // Broken rows never join another group.
    let intact = service
        .creator_session_candidates("project", "intact-a")
        .unwrap();
    assert!(intact.references_available);
    assert_eq!(candidate_names(&intact), ["intact-a", "intact-b"]);
}

#[test]
fn interrupted_proposal_can_be_reused_after_restart_without_changing_source_refs() {
    let temporary = TempDirectory::new();
    let repository = temporary.directory("interrupted-reuse");
    let initial_service = service(&repository);
    let pending = initial_service
        .begin_creator_session(
            "project",
            "instance",
            begin_request(&temporary, "interrupted"),
        )
        .unwrap();
    let source_proposal = pending.proposal_head.clone();
    let source_decision = Repository::open(&repository)
        .unwrap()
        .refs()
        .get("decision/creator/interrupted")
        .unwrap()
        .unwrap()
        .head;
    drop(initial_service);

    let restarted = service(&repository);
    let preview = restarted
        .prepare_creator_reuse_source("project", "interrupted", "instance")
        .unwrap();
    assert_eq!(preview.source.kind, "interrupted_pending");
    assert_eq!(preview.source.proposal_head, source_proposal);
    assert_eq!(preview.source.decision_head, source_decision);
    for role in [ImageRole::Original, ImageRole::Current, ImageRole::AiOutput] {
        assert!(
            restarted
                .get_creator_reuse_source_image(
                    "project",
                    "interrupted",
                    "instance",
                    &preview.confirmation_id,
                    role,
                )
                .is_ok()
        );
    }
    let next = restarted
        .begin_reuse_creator_session(
            "project",
            "interrupted",
            "instance",
            BeginReuseCreatorSessionRequest {
                confirmation_id: preview.confirmation_id,
                session: "recovered".into(),
                creator_name: preview.creator_name,
                subject_label: preview.subject_label,
            },
        )
        .unwrap();
    assert_eq!(next.original_blob_oid, pending.original_blob_oid);
    assert_eq!(next.current_blob_oid, pending.current_blob_oid);
    assert_eq!(next.ai_output_blob_oid, pending.ai_output_blob_oid);
    assert_eq!(
        Repository::open(&repository)
            .unwrap()
            .refs()
            .get("proposal/creator-agent/interrupted")
            .unwrap()
            .unwrap()
            .head,
        source_proposal
    );
    assert_eq!(
        Repository::open(&repository)
            .unwrap()
            .refs()
            .get("decision/creator/interrupted")
            .unwrap()
            .unwrap()
            .head,
        source_decision
    );
    let completed = restarted
        .decide_creator_session(
            "project",
            "recovered",
            "instance",
            decision(next.review_id, CreatorDecision::Adopt),
        )
        .unwrap()
        .into_complete()
        .unwrap();
    assert_eq!(
        completed.report.reuse_source.as_ref().unwrap().kind,
        "interrupted_pending"
    );
}

#[test]
fn deferred_proposal_reuse_keeps_reason_as_reference_and_requires_a_fresh_decision() {
    let temporary = TempDirectory::new();
    let repository = temporary.directory("deferred-reuse");
    let service = service(&repository);
    let pending = service
        .begin_creator_session("project", "instance", begin_request(&temporary, "deferred"))
        .unwrap();
    let mut deferred_decision = decision(pending.review_id, CreatorDecision::Defer);
    deferred_decision.rationale = Some("相談してから決める".into());
    let source = service
        .decide_creator_session("project", "deferred", "instance", deferred_decision)
        .unwrap()
        .into_complete()
        .unwrap();
    let preview = service
        .prepare_creator_reuse_source("project", "deferred", "instance")
        .unwrap();
    assert_eq!(preview.source.kind, "deferred_rereview");
    assert_eq!(
        preview.deferred_rationale.as_deref(),
        Some("相談してから決める")
    );
    let next = service
        .begin_reuse_creator_session(
            "project",
            "deferred",
            "instance",
            BeginReuseCreatorSessionRequest {
                confirmation_id: preview.confirmation_id,
                session: "rereviewed".into(),
                creator_name: preview.creator_name,
                subject_label: preview.subject_label,
            },
        )
        .unwrap();
    assert_eq!(next.ai_output_blob_oid, source.report.ai_output_blob_oid);
    let pending_summary = service
        .list_creator_sessions("project")
        .unwrap()
        .sessions
        .into_iter()
        .find(|summary| summary.session == "rereviewed")
        .unwrap();
    assert_eq!(pending_summary.state, CreatorSessionState::PendingReview);
    assert_eq!(
        pending_summary.subject_label.as_deref(),
        Some("North wall mural")
    );
    assert_eq!(pending_summary.creator_name.as_deref(), Some("Aki"));
    assert_eq!(pending_summary.source_session.as_deref(), Some("deferred"));
    assert_eq!(
        service
            .creator_session_derivations("project", "deferred")
            .unwrap(),
        vec!["rereviewed"]
    );
    let complete = service
        .decide_creator_session(
            "project",
            "rereviewed",
            "instance",
            decision(next.review_id, CreatorDecision::Adopt),
        )
        .unwrap()
        .into_complete()
        .unwrap();
    assert_eq!(
        complete.report.reuse_source.as_ref().unwrap().kind,
        "deferred_rereview"
    );
    assert_ne!(
        complete.report.rationale.as_deref(),
        Some("相談してから決める")
    );
    assert_eq!(
        service
            .creator_session_derivations("project", "deferred")
            .unwrap(),
        vec!["rereviewed"]
    );
    assert!(
        service
            .prepare_presentation_sidecar(
                "project",
                synapse_local_service::PresentationSidecarRequest {
                    session: "rereviewed".into(),
                    ..Default::default()
                },
            )
            .is_err()
    );
}

#[test]
fn reuse_refuses_live_or_ineligible_sources_without_creating_a_target() {
    let temporary = TempDirectory::new();
    let repository = temporary.directory("reuse-refusals");
    let service = service(&repository);

    // A pending review in this process has authority that must never be
    // reconstructed as a reuse source.
    let live = service
        .begin_creator_session("project", "instance", begin_request(&temporary, "live"))
        .unwrap();
    assert_eq!(
        service
            .prepare_creator_reuse_source("project", "live", "instance")
            .unwrap_err()
            .code(),
        "creator_review_state_lost"
    );

    for (session, disposition) in [
        ("adopted", CreatorDecision::Adopt),
        ("rejected", CreatorDecision::Reject),
    ] {
        let pending = service
            .begin_creator_session("project", "instance", begin_request(&temporary, session))
            .unwrap();
        service
            .decide_creator_session(
                "project",
                session,
                "instance",
                decision(pending.review_id, disposition),
            )
            .unwrap();
        assert!(
            service
                .prepare_creator_reuse_source("project", session, "instance")
                .is_err()
        );
    }

    // A valid Defer confirmation cannot be applied to another source.
    let deferred = service
        .begin_creator_session("project", "instance", begin_request(&temporary, "deferred"))
        .unwrap();
    service
        .decide_creator_session(
            "project",
            "deferred",
            "instance",
            decision(deferred.review_id, CreatorDecision::Defer),
        )
        .unwrap();
    let preview = service
        .prepare_creator_reuse_source("project", "deferred", "instance")
        .unwrap();
    let before = Repository::open(&repository)
        .unwrap()
        .refs()
        .snapshot()
        .unwrap();
    let error = service
        .begin_reuse_creator_session(
            "project",
            "adopted",
            "instance",
            BeginReuseCreatorSessionRequest {
                confirmation_id: preview.confirmation_id,
                session: "wrong-source-target".into(),
                creator_name: "Aki".into(),
                subject_label: "North wall mural".into(),
            },
        )
        .unwrap_err();
    assert_eq!(error.code(), "local_request_denied");
    assert_eq!(
        Repository::open(&repository)
            .unwrap()
            .refs()
            .snapshot()
            .unwrap(),
        before
    );
    drop(live);
}

#[test]
fn reuse_stale_duplicate_and_capacity_failures_leave_refs_and_reflog_unchanged() {
    let temporary = TempDirectory::new();
    let repository = temporary.directory("reuse-atomicity");
    let service = service(&repository);
    let source_pending = service
        .begin_creator_session("project", "instance", begin_request(&temporary, "source"))
        .unwrap();
    let source = service
        .decide_creator_session(
            "project",
            "source",
            "instance",
            decision(source_pending.review_id, CreatorDecision::Defer),
        )
        .unwrap()
        .into_complete()
        .unwrap();
    let stale = service
        .prepare_creator_reuse_source("project", "source", "instance")
        .unwrap();
    let mut storage = Repository::open(&repository).unwrap();
    storage
        .update_ref(RefUpdate {
            ref_name: &source.report.decision_ref,
            expected_head: Some(&source.report.decision_head),
            new_head: &source.report.base_head,
            metadata: ReflogMetadata::at(99),
        })
        .unwrap();
    let before = storage.refs().snapshot().unwrap();
    let reflog = storage.refs().reflog().unwrap();
    drop(storage);
    assert_eq!(
        service
            .begin_reuse_creator_session(
                "project",
                "source",
                "instance",
                BeginReuseCreatorSessionRequest {
                    confirmation_id: stale.confirmation_id,
                    session: "stale-target".into(),
                    creator_name: "Aki".into(),
                    subject_label: "North wall mural".into(),
                },
            )
            .unwrap_err()
            .code(),
        "local_request_denied"
    );
    let storage = Repository::open(&repository).unwrap();
    assert_eq!(storage.refs().snapshot().unwrap(), before);
    assert_eq!(storage.refs().reflog().unwrap(), reflog);
    drop(storage);

    // Recreate a usable source and fill the pending pool. The rejected reuse
    // must not publish either target Ref or a reflog row.
    let valid_pending = service
        .begin_creator_session(
            "project",
            "instance",
            begin_request(&temporary, "fresh-source"),
        )
        .unwrap();
    service
        .decide_creator_session(
            "project",
            "fresh-source",
            "instance",
            decision(valid_pending.review_id, CreatorDecision::Defer),
        )
        .unwrap();
    let preview = service
        .prepare_creator_reuse_source("project", "fresh-source", "instance")
        .unwrap();
    // A target name already occupied by the source itself is rejected before
    // any Ref/reflog mutation. The failed attempt must also leave both the
    // confirmation and its pending reservation available for a new name.
    let storage = Repository::open(&repository).unwrap();
    let before_duplicate = storage.refs().snapshot().unwrap();
    let reflog_before_duplicate = storage.refs().reflog().unwrap();
    drop(storage);
    assert_eq!(
        service
            .begin_reuse_creator_session(
                "project",
                "fresh-source",
                "instance",
                BeginReuseCreatorSessionRequest {
                    confirmation_id: preview.confirmation_id.clone(),
                    session: "fresh-source".into(),
                    creator_name: preview.creator_name.clone(),
                    subject_label: preview.subject_label.clone(),
                },
            )
            .unwrap_err()
            .code(),
        "creator_session_exists"
    );
    let storage = Repository::open(&repository).unwrap();
    assert_eq!(storage.refs().snapshot().unwrap(), before_duplicate);
    assert_eq!(storage.refs().reflog().unwrap(), reflog_before_duplicate);
    drop(storage);
    let retry = service
        .begin_reuse_creator_session(
            "project",
            "fresh-source",
            "instance",
            BeginReuseCreatorSessionRequest {
                confirmation_id: preview.confirmation_id,
                session: "retry-after-duplicate".into(),
                creator_name: preview.creator_name,
                subject_label: preview.subject_label,
            },
        )
        .expect("duplicate target must retain confirmation and release its pending reservation");
    service
        .decide_creator_session(
            "project",
            "retry-after-duplicate",
            "instance",
            decision(retry.review_id, CreatorDecision::Reject),
        )
        .unwrap();
    let preview = service
        .prepare_creator_reuse_source("project", "fresh-source", "instance")
        .unwrap();
    for number in 0..MAX_PENDING_CREATOR_SESSIONS_PER_PROJECT {
        service
            .begin_creator_session(
                "project",
                "instance",
                begin_request(&temporary, &format!("full-{number}")),
            )
            .unwrap();
    }
    let storage = Repository::open(&repository).unwrap();
    let before = storage.refs().snapshot().unwrap();
    let reflog = storage.refs().reflog().unwrap();
    drop(storage);
    assert_eq!(
        service
            .begin_reuse_creator_session(
                "project",
                "fresh-source",
                "instance",
                BeginReuseCreatorSessionRequest {
                    confirmation_id: preview.confirmation_id,
                    session: "over-capacity".into(),
                    creator_name: "Aki".into(),
                    subject_label: "North wall mural".into(),
                },
            )
            .unwrap_err()
            .code(),
        "resource_limit"
    );
    let storage = Repository::open(&repository).unwrap();
    assert_eq!(storage.refs().snapshot().unwrap(), before);
    assert_eq!(storage.refs().reflog().unwrap(), reflog);
    assert!(
        storage
            .refs()
            .get("decision/creator/over-capacity")
            .unwrap()
            .is_none()
    );
    assert!(
        storage
            .refs()
            .get("proposal/creator-agent/over-capacity")
            .unwrap()
            .is_none()
    );
}

#[test]
fn public_sidecar_uses_only_fresh_text_and_does_not_write_core() {
    use synapse_local_service::PresentationSidecarRequest;
    let temporary = TempDirectory::new();
    let repository = temporary.directory("public-sidecar");
    let service = service(&repository);
    let mut request = begin_request(&temporary, "source");
    request.generation_note = Some(synapse_local_service::CreatorGenerationNote {
        prompt: "PRIVATE_PROMPT_CANARY".into(),
        ..Default::default()
    });
    let pending = service
        .begin_creator_session("project", "instance", request)
        .unwrap();
    assert!(
        service
            .prepare_presentation_sidecar(
                "project",
                PresentationSidecarRequest {
                    session: "source".into(),
                    ..Default::default()
                }
            )
            .is_err()
    );
    let mut decision = decision(&pending.review_id, CreatorDecision::Reject);
    decision.rationale = Some("PRIVATE_RATIONALE_CANARY".into());
    service
        .decide_creator_session("project", "source", "instance", decision)
        .unwrap();
    let before = Repository::open(&repository)
        .unwrap()
        .refs()
        .snapshot()
        .unwrap();
    let sidecar = service
        .prepare_presentation_sidecar(
            "project",
            PresentationSidecarRequest {
                session: "source".into(),
                title: Some("".into()),
                summary: Some("公開用\n別の文章".into()),
                ..Default::default()
            },
        )
        .unwrap();
    assert!(!sidecar.toml.contains("PRIVATE_"));
    assert!(!sidecar.toml.contains("creator-current"));
    let path = temporary.join("presentation.toml");
    fs::write(&path, &sidecar.toml).unwrap();
    let parsed = synapse_publication::load_presentation(path).unwrap();
    assert_eq!(parsed.title, None);
    assert_eq!(parsed.summary.as_deref(), Some("公開用\n別の文章"));
    assert_eq!(parsed.sessions.len(), 1);
    assert!(
        service
            .prepare_presentation_sidecar(
                "project",
                PresentationSidecarRequest {
                    session: "missing".into(),
                    ..Default::default()
                }
            )
            .is_err()
    );
    assert_eq!(
        Repository::open(&repository)
            .unwrap()
            .refs()
            .snapshot()
            .unwrap(),
        before
    );
}

#[test]
fn derivation_rejects_changed_missing_corrupt_and_tombstoned_source() {
    use synapse_local_service::BeginDerivedCreatorSessionRequest;
    for mutation in ["changed", "missing", "corrupt", "tombstone"] {
        let temporary = TempDirectory::new();
        let repository = temporary.directory(mutation);
        let service = service(&repository);
        let pending = service
            .begin_creator_session("project", "instance", begin_request(&temporary, "source"))
            .unwrap();
        let source = service
            .decide_creator_session(
                "project",
                "source",
                "instance",
                decision(&pending.review_id, CreatorDecision::Adopt),
            )
            .unwrap()
            .into_complete()
            .unwrap();
        let preview = service
            .prepare_creator_source("project", "source", "instance")
            .unwrap();
        let mut storage = Repository::open(&repository).unwrap();
        let digest = source.report.original_blob_oid.rsplit(':').next().unwrap();
        let blob_path = repository
            .join("cas/objects/blob")
            .join(&digest[..2])
            .join(&digest[2..]);
        match mutation {
            "changed" => {
                storage
                    .update_ref(RefUpdate {
                        ref_name: &source.report.decision_ref,
                        expected_head: Some(&source.report.decision_head),
                        new_head: &source.report.base_head,
                        metadata: ReflogMetadata {
                            occurred_at_unix_nanos: 1,
                            actor: None,
                            message: None,
                        },
                    })
                    .unwrap();
            }
            "missing" => fs::remove_file(blob_path).unwrap(),
            "corrupt" => fs::write(blob_path, b"different bytes").unwrap(),
            "tombstone" => {
                let mut tombstone: serde_json::Value = serde_json::from_str(include_str!(
                    "../../../spec/core/v0.1/fixtures/tombstone.json"
                ))
                .unwrap();
                tombstone["payload"]["target_ref"] =
                    serde_json::json!(source.report.original_blob_oid);
                storage
                    .put_object(&serde_json::to_vec(&tombstone).unwrap())
                    .unwrap();
                fs::remove_file(blob_path).unwrap();
            }
            _ => unreachable!(),
        }
        let before = storage.refs().snapshot().unwrap();
        let reflog = storage.refs().reflog().unwrap();
        let request = BeginDerivedCreatorSessionRequest {
            confirmation_id: preview.confirmation_id.clone(),
            session: "child".into(),
            creator_name: "New".into(),
            subject_label: "New".into(),
            ai_output: temporary.join("source-ai.gif"),
            generation_note: None,
        };
        assert!(
            service
                .get_creator_source_image(
                    "project",
                    "source",
                    "instance",
                    &preview.confirmation_id,
                    ImageRole::Original
                )
                .is_err(),
            "{mutation}"
        );
        assert!(
            service
                .begin_derived_creator_session("project", "source", "instance", request)
                .is_err(),
            "{mutation}"
        );
        assert_eq!(storage.refs().snapshot().unwrap(), before, "{mutation}");
        assert_eq!(storage.refs().reflog().unwrap(), reflog, "{mutation}");
    }
}

#[test]
fn every_creator_ref_names_its_session_for_default_name_suggestions() {
    let temporary = TempDirectory::new();
    let repository = temporary.directory("repository");
    let service = service(&repository);
    let decided = service
        .begin_creator_session(
            "project",
            "server-instance",
            begin_request(&temporary, "decided-session"),
        )
        .unwrap();
    service
        .decide_creator_session(
            "project",
            "decided-session",
            "server-instance",
            decision(decided.review_id, CreatorDecision::Adopt),
        )
        .unwrap();
    service
        .begin_creator_session(
            "project",
            "server-instance",
            begin_request(&temporary, "pending-session"),
        )
        .unwrap();

    let refs = service.list_refs("project").unwrap().refs;
    let mut owners = refs
        .iter()
        .filter_map(|reference| creator_session_for_ref(&reference.name))
        .collect::<Vec<_>>();
    // Creator sessions write no other Refs, so a new creator Ref prefix that
    // the helper does not know would show up as a missing owner here.
    assert_eq!(owners.len(), refs.len(), "{refs:?}");
    owners.sort_unstable();
    // Both sessions own a proposal Ref and a decision Ref; a pending review's
    // Refs are published before the Human decision is recorded.
    assert_eq!(
        owners,
        [
            "decided-session",
            "decided-session",
            "pending-session",
            "pending-session"
        ]
    );
    assert_eq!(creator_session_for_ref("decision/creator/Not-A-Slug"), None);
    assert_eq!(
        creator_session_for_ref("review/creator/decided-session"),
        None
    );
}
