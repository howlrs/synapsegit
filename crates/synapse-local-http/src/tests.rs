use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::header::{CONTENT_DISPOSITION, CONTENT_TYPE, HOST, ORIGIN};
use axum::http::{Request, StatusCode, header};
use axum::response::Response;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, UNIX_EPOCH};
use synapse_creator::{
    CreatorBeginOptions, CreatorDisposition, CreatorRunOptions, begin_creator_session,
    begin_creator_session_with_note, run_creator_session,
};
use synapse_local_service::{
    CommittedCreatorSession, CommittedState, CreatorDecision, CreatorDecisionReceipt,
    CreatorDecisionResponse, LocalService, OperationKind, OperationResult, OperationState,
};
use tokio::sync::Semaphore;
use tower::ServiceExt;

use crate::app::{
    MAX_CONCURRENT_CREATOR_UPLOADS, build_with_identity, civil_date_from_unix_days,
    monotonic_operation_timestamp,
};
use crate::default_names::{
    DatedSuggestions, MAX_ARCHIVE_NAME_PROBES, suggest_archive_name, suggest_session_name, utc_date,
};
use crate::handlers::{
    MAX_DECISION_JSON_BYTES, ReuseRequest, decision_success_response, parse_json_object,
    run_blocking_after_acquire, valid_operation_id,
};
use crate::security::SecurityPolicy;
use crate::staging::{MAX_CREATOR_FILE_BYTES, StagingDirectory, is_session_slug};
use crate::state::{
    AppState, BlockingGates, MAX_ACTIVE_OPERATIONS, MAX_BLOCKING_OPERATIONS,
    MAX_BLOCKING_OPERATIONS_PER_PROJECT, MAX_OPERATION_ENTRIES, OperationRegistry,
    OperationRegistryError,
};
use crate::templates::{APP_ICON, APP_JS};

static NEXT_DIRECTORY: AtomicU64 = AtomicU64::new(0);

struct TestDirectory(PathBuf);

impl TestDirectory {
    fn new() -> Self {
        let sequence = NEXT_DIRECTORY.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "synapse-local-http-{}-{sequence}",
            std::process::id()
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}

impl Drop for TestDirectory {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn test_app() -> (TestDirectory, Router) {
    let directory = TestDirectory::new();
    let repository = directory.0.join("repository");
    fs::create_dir(&repository).unwrap();
    let service = Arc::new(
        LocalService::new([synapse_local_service::ProjectRegistration::new(
            "demo",
            "Demo project",
            repository,
        )])
        .unwrap(),
    );
    let application =
        build_with_identity(service, 43123, "a".repeat(64), "local-test-instance".into());
    (directory, application.into_router())
}

fn test_app_with_import_root() -> (TestDirectory, Router) {
    let directory = TestDirectory::new();
    let repository = directory.0.join("repository");
    let import_root = directory.0.join("inbox");
    fs::create_dir(&repository).unwrap();
    fs::create_dir(&import_root).unwrap();
    let service = Arc::new(
        LocalService::new([synapse_local_service::ProjectRegistration::new(
            "demo",
            "Demo project",
            repository,
        )])
        .unwrap()
        .with_import_roots(BTreeMap::from([("demo".to_owned(), import_root)]))
        .unwrap(),
    );
    let application =
        build_with_identity(service, 43123, "a".repeat(64), "local-test-instance".into());
    (directory, application.into_router())
}

#[tokio::test]
async fn pages_negotiate_and_persist_display_language_without_localizing_api_responses() {
    let (_directory, app) = test_app();

    let explicit = app
        .clone()
        .oneshot(
            request("/projects/demo?filter=complete&lang=en")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(explicit.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        explicit.headers().get(header::LOCATION).unwrap(),
        "http://127.0.0.1:43123/projects/demo?filter=complete"
    );
    assert!(
        explicit
            .headers()
            .get(header::SET_COOKIE)
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("synapse_local_lang=en;")
    );

    let english = app
        .clone()
        .oneshot(
            request("/projects/demo/import")
                .header(header::COOKIE, "synapse_local_lang=en")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(english.status(), StatusCode::OK);
    assert_eq!(
        english.headers().get(header::CONTENT_LANGUAGE).unwrap(),
        "en"
    );
    assert_eq!(
        english.headers().get(header::VARY).unwrap(),
        "Accept-Language, Cookie"
    );
    let english = to_bytes(english.into_body(), 2 * 1024 * 1024)
        .await
        .unwrap();
    let english = std::str::from_utf8(&english).unwrap();
    assert!(english.contains("<html lang=\"en\">"));
    assert!(english.contains("Start from three files"));

    let api = app
        .oneshot(request("/api/v1/health").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(api.status(), StatusCode::OK);
    assert!(api.headers().get(header::CONTENT_LANGUAGE).is_none());
    assert!(api.headers().get(header::SET_COOKIE).is_none());
}

#[tokio::test]
async fn import_inbox_page_is_rendered_only_for_configured_projects() {
    let (_directory, app) = test_app();
    let page = app
        .clone()
        .oneshot(
            request("/projects/demo/import")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(page.status(), StatusCode::OK);
    let page = to_bytes(page.into_body(), 2 * 1024 * 1024).await.unwrap();
    let page = std::str::from_utf8(&page).unwrap();
    assert!(!page.contains("data-import-inbox"));

    let unavailable = app
        .oneshot(
            request("/api/v1/projects/demo/import-inbox")
                .header("x-synapse-local-token", "a".repeat(64))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_problem(
        unavailable,
        StatusCode::SERVICE_UNAVAILABLE,
        "service_unavailable",
    )
    .await;

    let (_directory, app) = test_app_with_import_root();
    let page = app
        .clone()
        .oneshot(
            request("/projects/demo/import")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(page.status(), StatusCode::OK);
    let page = to_bytes(page.into_body(), 2 * 1024 * 1024).await.unwrap();
    let page = std::str::from_utf8(&page).unwrap();
    assert!(page.contains("data-import-inbox"));
    assert!(page.contains("<span>Inboxのセッション名</span>"));
    assert!(page.contains(">新しいセッション名</label>"));
    assert_no_application_english(page);

    // The session list is the default project page; its filter is translated.
    let sessions = app
        .clone()
        .oneshot(request("/projects/demo").body(Body::empty()).unwrap())
        .await
        .unwrap();
    let sessions = to_bytes(sessions.into_body(), 2 * 1024 * 1024)
        .await
        .unwrap();
    let sessions = std::str::from_utf8(&sessions).unwrap();
    assert!(sessions.contains("<option value=\"adopt\">採用</option>"));
    assert!(sessions.contains("aria-current=\"page\">セッション</a>"));
    assert!(!sessions.contains("data-import-inbox"));
    assert_no_application_english(sessions);

    let configured = app
        .oneshot(
            request("/api/v1/projects/demo/import-inbox")
                .header("x-synapse-local-token", "a".repeat(64))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(configured.status(), StatusCode::OK);
}

/// The exact bytes of one minimal, hand-written archive manifest with no
/// objects/refs/reflog, plus its own precomputed SHA-256 checksum.
///
/// This crate has no `synapse-core` dev-dependency (`Repository::export_archive`
/// is unavailable here), so a `valid` archive fixture is built directly from
/// these fixed, known-good bytes instead. The checksum below was computed
/// once with `sha256sum` over exactly this manifest byte string and is
/// re-verified by `list_archives_manifest_fixture_checksum_is_correct`.
const EMPTY_ARCHIVE_MANIFEST_BYTES: &[u8] =
    br#"{"format":"synapsegit-core-archive-v0.1","objects":[],"refs":[],"reflog":[]}"#;
const EMPTY_ARCHIVE_MANIFEST_CHECKSUM: &str =
    "fd0351641f31506c2ad5e03b9e9ca2efc539b9ab4b30ce8b2e6bde5907a3701f";

/// Write one `valid`-state archive fixture directory named `name` directly
/// under `archive_root`, using the fixed empty-manifest bytes above.
fn write_valid_archive_fixture(archive_root: &Path, name: &str) {
    let archive_path = archive_root.join(name);
    fs::create_dir(&archive_path).unwrap();
    fs::write(
        archive_path.join("manifest.json"),
        EMPTY_ARCHIVE_MANIFEST_BYTES,
    )
    .unwrap();
    fs::write(
        archive_path.join("manifest.sha256"),
        format!("{EMPTY_ARCHIVE_MANIFEST_CHECKSUM}\n"),
    )
    .unwrap();
}

/// The exact bytes of one hand-written archive manifest whose checksum
/// matches and is otherwise well-formed JSON, but whose single object row
/// carries a structurally invalid OID (`"junk"`, matching neither the
/// `kind:hex` blob form nor any other recognized OID shape). Paired with its
/// own precomputed SHA-256 checksum the same way as the empty-manifest
/// fixture above, and re-verified by
/// `list_archives_bad_oid_manifest_fixture_checksum_is_correct`.
///
/// This exercises the `ArchiveManifest::validate` code path that rejects a
/// syntactically well-formed but semantically invalid OID: the manifest
/// checksum matches and the JSON parses, so only structural validation (not
/// the checksum or JSON gates) can catch it. It must be classified `invalid`
/// like every other structural violation `validate` rejects, not
/// `staging_or_unknown`.
const BAD_OID_ARCHIVE_MANIFEST_BYTES: &[u8] = br#"{"format":"synapsegit-core-archive-v0.1","objects":[{"oid":"junk","path":"objects/00000000","byte_length":0,"sha256":"0000000000000000000000000000000000000000000000000000000000000000"}],"refs":[],"reflog":[]}"#;
const BAD_OID_ARCHIVE_MANIFEST_CHECKSUM: &str =
    "137d18faba43b38297f71686ad186937d0a78c50eab51a9a7a1f784fd0d636d7";

/// Write one archive fixture directory named `name` directly under
/// `archive_root` whose manifest checksum matches and JSON parses, but whose
/// sole object row has a structurally invalid OID. See
/// `BAD_OID_ARCHIVE_MANIFEST_BYTES` for why this fixture exists.
fn write_bad_oid_archive_fixture(archive_root: &Path, name: &str) {
    let archive_path = archive_root.join(name);
    fs::create_dir(&archive_path).unwrap();
    fs::write(
        archive_path.join("manifest.json"),
        BAD_OID_ARCHIVE_MANIFEST_BYTES,
    )
    .unwrap();
    fs::write(
        archive_path.join("manifest.sha256"),
        format!("{BAD_OID_ARCHIVE_MANIFEST_CHECKSUM}\n"),
    )
    .unwrap();
}

fn test_app_with_archive_root() -> (TestDirectory, Router, PathBuf) {
    let directory = TestDirectory::new();
    let repository = directory.0.join("repository");
    fs::create_dir(&repository).unwrap();
    let archive_root = directory.0.join("archives");
    fs::create_dir(&archive_root).unwrap();

    write_valid_archive_fixture(&archive_root, "aaa-valid");
    let invalid_path = archive_root.join("bbb-invalid");
    fs::create_dir(&invalid_path).unwrap();
    fs::write(invalid_path.join("manifest.json"), b"{not valid json").unwrap();
    fs::write(
        invalid_path.join("manifest.sha256"),
        format!(
            "{}\n",
            "0".repeat(64) // deliberately wrong: the manifest above never matches
        ),
    )
    .unwrap();
    fs::create_dir(archive_root.join("ccc-staging")).unwrap();

    let service = Arc::new(
        LocalService::new([synapse_local_service::ProjectRegistration::new(
            "demo",
            "Demo project",
            repository,
        )])
        .unwrap()
        .with_archive_root(archive_root.clone())
        .unwrap(),
    );
    let application =
        build_with_identity(service, 43123, "a".repeat(64), "local-test-instance".into());
    (directory, application.into_router(), archive_root)
}

/// A second archive-root test app carrying only the bad-OID fixture, kept
/// separate from `test_app_with_archive_root` so its assertions do not
/// depend on (or perturb) that fixture's fixed three-entry ordering.
fn test_app_with_bad_oid_archive() -> (TestDirectory, Router) {
    let directory = TestDirectory::new();
    let repository = directory.0.join("repository");
    fs::create_dir(&repository).unwrap();
    let archive_root = directory.0.join("archives");
    fs::create_dir(&archive_root).unwrap();

    write_bad_oid_archive_fixture(&archive_root, "ddd-bad-oid");

    let service = Arc::new(
        LocalService::new([synapse_local_service::ProjectRegistration::new(
            "demo",
            "Demo project",
            repository,
        )])
        .unwrap()
        .with_archive_root(archive_root)
        .unwrap(),
    );
    let application =
        build_with_identity(service, 43123, "a".repeat(64), "local-test-instance".into());
    (directory, application.into_router())
}

struct CreatorFixture {
    original_oid: String,
    current_oid: String,
}

struct IncompleteFixture {
    proposal_ref: String,
    proposal_head: String,
    decision_ref: String,
    decision_head: String,
}

fn test_app_with_creator(label: &str) -> (TestDirectory, Router, CreatorFixture) {
    let directory = TestDirectory::new();
    let repository = directory.0.join("repository");
    fs::create_dir(&repository).unwrap();
    let original = directory.0.join("original.png");
    let current = directory.0.join("current.svg");
    let ai_output = directory.0.join("ai-output.gif");
    fs::write(&original, b"\x89PNG\r\n\x1a\nhttp-original").unwrap();
    fs::write(
        &current,
        b"<svg xmlns='http://www.w3.org/2000/svg'><rect/></svg>",
    )
    .unwrap();
    fs::write(&ai_output, b"GIF89ahttp-ai-output").unwrap();
    let receipt = run_creator_session(&CreatorRunOptions {
        repository: repository.clone(),
        session: "render-session".into(),
        original_image: original,
        current_image: current,
        ai_output,
        subject_label: "HTTP fixture".into(),
        creator_name: "Test creator".into(),
        disposition: CreatorDisposition::Adopt,
        rationale: Some("Exercise the local HTTP read endpoints.".into()),
    })
    .unwrap();
    let fixture = CreatorFixture {
        original_oid: receipt.original_blob_oid,
        current_oid: receipt.current_blob_oid,
    };
    let service = Arc::new(
        LocalService::new([synapse_local_service::ProjectRegistration::new(
            "demo", label, repository,
        )])
        .unwrap(),
    );
    let application =
        build_with_identity(service, 43123, "a".repeat(64), "local-test-instance".into());
    (directory, application.into_router(), fixture)
}

#[tokio::test]
async fn project_page_keeps_valid_sessions_visible_when_a_decision_object_is_missing() {
    let (directory, app, _) = test_app_with_creator("Demo project");
    let repository = directory.0.join("repository");
    let original = directory.0.join("missing-decision-original.png");
    let current = directory.0.join("missing-decision-current.png");
    let ai_output = directory.0.join("missing-decision-ai-output.png");
    fs::write(&original, b"\x89PNG\r\n\x1a\nmissing-decision-original").unwrap();
    fs::write(&current, b"\x89PNG\r\n\x1a\nmissing-decision-current").unwrap();
    fs::write(&ai_output, b"GIF89amissing-decision-ai-output").unwrap();
    let broken = run_creator_session(&CreatorRunOptions {
        repository: repository.clone(),
        session: "missing-decision".into(),
        original_image: original,
        current_image: current,
        ai_output,
        subject_label: "Missing decision fixture".into(),
        creator_name: "Test creator".into(),
        disposition: CreatorDisposition::Adopt,
        rationale: Some("The dashboard must isolate this missing object.".into()),
    })
    .unwrap();
    let digest = broken.decision_head.rsplit(':').next().unwrap();
    fs::remove_file(
        repository
            .join("cas/objects/commit")
            .join(&digest[..2])
            .join(&digest[2..]),
    )
    .unwrap();

    let response = app
        .oneshot(request("/projects/demo").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), 2 * 1024 * 1024)
        .await
        .unwrap();
    let page = std::str::from_utf8(&body).unwrap();
    assert!(page.contains("render-session"));
    assert!(page.contains("HTTP fixture"));
    assert!(page.contains("missing-decision"));
    assert!(page.contains("取得できません"));
}

fn test_app_with_incomplete() -> (TestDirectory, Router, IncompleteFixture) {
    test_app_with_incomplete_note(None)
}

/// A proposal published by a process that stopped before review: the
/// restarted service sees it as an incomplete session.
fn test_app_with_incomplete_note(
    note: Option<&synapse_creator::CreatorGenerationNote>,
) -> (TestDirectory, Router, IncompleteFixture) {
    let directory = TestDirectory::new();
    let repository = directory.0.join("repository");
    fs::create_dir(&repository).unwrap();
    let original = directory.0.join("incomplete-original.png");
    let current = directory.0.join("incomplete-current.png");
    let ai_output = directory.0.join("incomplete-ai-output.png");
    fs::write(&original, b"\x89PNG\r\n\x1a\nincomplete-original").unwrap();
    fs::write(&current, b"\x89PNG\r\n\x1a\nincomplete-current").unwrap();
    fs::write(&ai_output, b"\x89PNG\r\n\x1a\nincomplete-ai-output").unwrap();
    let pending = begin_creator_session_with_note(
        &CreatorBeginOptions {
            repository: repository.clone(),
            session: "incomplete-session".into(),
            original_image: original,
            current_image: current,
            ai_output,
            subject_label: "Incomplete HTTP fixture".into(),
            creator_name: "Test creator".into(),
        },
        note,
    )
    .unwrap();
    let receipt = pending.receipt().clone();
    let fixture = IncompleteFixture {
        proposal_ref: receipt.proposal_ref,
        proposal_head: receipt.proposal_head,
        decision_ref: receipt.decision_ref,
        decision_head: receipt.base_head,
    };
    drop(pending);

    let service = Arc::new(
        LocalService::new([synapse_local_service::ProjectRegistration::new(
            "demo",
            "Incomplete project",
            repository,
        )])
        .unwrap(),
    );
    let application =
        build_with_identity(service, 43123, "a".repeat(64), "local-test-instance".into());
    (directory, application.into_router(), fixture)
}

fn request(path: &str) -> axum::http::request::Builder {
    Request::builder().uri(path).header(HOST, "127.0.0.1:43123")
}

fn multipart_body(boundary: &str, parts: &[(&str, &str, &[u8])]) -> Vec<u8> {
    let mut body = Vec::new();
    for (name, content_type, bytes) in parts {
        body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
        body.extend_from_slice(
            format!("Content-Disposition: form-data; name=\"{name}\"; filename=\"{name}.bin\"\r\n")
                .as_bytes(),
        );
        body.extend_from_slice(format!("Content-Type: {content_type}\r\n\r\n").as_bytes());
        body.extend_from_slice(bytes);
        body.extend_from_slice(b"\r\n");
    }
    body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    body
}

fn valid_creator_multipart(boundary: &str) -> Vec<u8> {
    creator_multipart(boundary, "web-review")
}

fn creator_multipart(boundary: &str, session: &str) -> Vec<u8> {
    multipart_body(
        boundary,
        &[
            ("session", "text/plain; charset=utf-8", session.as_bytes()),
            (
                "subject_label",
                "text/plain; charset=utf-8",
                b"Web transport fixture",
            ),
            ("creator_name", "text/plain; charset=utf-8", b"HTTP creator"),
            (
                "original_image",
                "application/octet-stream",
                b"\x89PNG\r\n\x1a\nweb-original",
            ),
            (
                "current_image",
                "application/octet-stream",
                b"<svg xmlns='http://www.w3.org/2000/svg'><rect/></svg>",
            ),
            (
                "ai_output",
                "application/octet-stream",
                b"GIF89aweb-ai-output",
            ),
        ],
    )
}

fn unsafe_api_request(
    path: &str,
    content_type: impl AsRef<str>,
    body: Body,
) -> axum::http::Request<Body> {
    request(path)
        .method("POST")
        .header("x-synapse-local-token", "a".repeat(64))
        .header(ORIGIN, "http://127.0.0.1:43123")
        .header("sec-fetch-site", "same-origin")
        .header(CONTENT_TYPE, content_type.as_ref())
        .body(body)
        .unwrap()
}

#[tokio::test]
async fn presentation_suggestions_require_token_and_return_only_two_public_fields() {
    let (_directory, app, _fixture) = test_app_with_creator("Presentation suggestions");
    let path = "/api/v1/projects/demo/creator-sessions/render-session/presentation-suggestions";
    let denied = app
        .clone()
        .oneshot(request(path).body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(denied.status(), StatusCode::FORBIDDEN);
    let response = app
        .oneshot(
            request(path)
                .header("x-synapse-local-token", "a".repeat(64))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = to_bytes(response.into_body(), 64 * 1024).await.unwrap();
    let value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    let fields = value.as_object().unwrap();
    assert_eq!(fields.len(), 2);
    assert_eq!(value["title"], "HTTP fixture");
    assert_eq!(value["creator_display_name"], "Test creator");
}

async fn assert_problem(response: Response, status: StatusCode, code: &str) {
    assert_eq!(response.status(), status);
    assert_eq!(
        response.headers().get(CONTENT_TYPE).unwrap(),
        "application/problem+json"
    );
    let body = to_bytes(response.into_body(), 64 * 1024).await.unwrap();
    let problem: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(problem["status"], status.as_u16());
    assert_eq!(problem["code"], code);
}

async fn wait_for_terminal_operation(app: &Router, poll_path: &str) -> serde_json::Value {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let response = app
            .clone()
            .oneshot(
                request(poll_path)
                    .header("x-synapse-local-token", "a".repeat(64))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = to_bytes(response.into_body(), 64 * 1024).await.unwrap();
        let status: serde_json::Value = serde_json::from_slice(&body).unwrap();
        if matches!(
            status["state"].as_str(),
            Some("succeeded" | "failed" | "outcome_unknown")
        ) {
            return status;
        }
        if tokio::time::Instant::now() >= deadline {
            panic!("operation did not finish within 10 seconds; last observed status: {status:?}");
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

#[test]
fn browser_write_enhancement_preserves_submitter_before_disabling_controls() {
    let prepare = APP_JS
        .find("prepared = formRequest(form, event.submitter);")
        .expect("the request captures the clicked submitter");
    let disable = APP_JS
        .find("setBusy(form, true);")
        .expect("the form disables controls while busy");
    assert!(prepare < disable);
    assert!(APP_JS.contains("data.append(submitter.name, submitter.value)"));
    assert!(APP_JS.contains("event.submitter?.name === \"disposition\""));
    assert!(APP_JS.contains("window.confirm("));
    assert!(APP_JS.contains("form.hidden = false"));
    assert!(APP_JS.contains("data?.state === \"committed\""));
    assert!(APP_JS.contains("showCommittedReceipt(form, data)"));
    assert!(APP_JS.contains("JSON.stringify(receipt, null, 2)"));
    assert!(APP_JS.contains("!committedWithoutReport && form.dataset.successReload"));
    assert!(APP_JS.contains("async function pollOperation"));
    assert!(
        APP_JS
            .contains("operation.state === \"failed\" || operation.state === \"outcome_unknown\"")
    );
    assert!(APP_JS.contains("data?.state === \"queued\""));
    assert!(APP_JS.contains("form.dataset.confirmMaintenance"));
}

#[test]
fn operation_timestamps_are_rfc3339_and_never_regress() {
    assert_eq!(civil_date_from_unix_days(0), (1970, 1, 1));
    assert_eq!(civil_date_from_unix_days(19_205), (2022, 8, 1));

    let later = UNIX_EPOCH + Duration::new(19_205 * 86_400 + 3_661, 123_456_789);
    let earlier = later - Duration::from_secs(600);
    let before_epoch = UNIX_EPOCH - Duration::from_secs(1);
    let advanced = later + Duration::from_secs(5);
    let mut last_timestamp = None;

    let first = monotonic_operation_timestamp(&mut last_timestamp, later).unwrap();
    assert_eq!(first.len(), 30);
    assert_eq!(&first[4..5], "-");
    assert_eq!(&first[10..11], "T");
    assert!(first.ends_with('Z'));
    assert_eq!(
        monotonic_operation_timestamp(&mut last_timestamp, earlier).unwrap(),
        first
    );
    assert_eq!(
        monotonic_operation_timestamp(&mut last_timestamp, before_epoch).unwrap(),
        first
    );
    assert!(monotonic_operation_timestamp(&mut last_timestamp, advanced).unwrap() > first);
}

#[test]
fn operation_registry_bounds_active_jobs() {
    let registry = OperationRegistry::default();
    let mut first_id = None;
    for index in 0..MAX_ACTIVE_OPERATIONS {
        let accepted = registry
            .reserve(OperationKind::Fsck, format!("project-{index}"))
            .unwrap();
        first_id.get_or_insert(accepted.operation_id);
    }
    assert!(matches!(
        registry.reserve(OperationKind::Fsck, "overflow".into()),
        Err(OperationRegistryError::Capacity)
    ));
    let first_id = first_id.unwrap();
    registry.mark_running(&first_id);
    registry.finish(
        &first_id,
        OperationState::Succeeded,
        Some(OperationResult::Fsck(synapse_local_service::FsckResult {
            clean: true,
            objects_seen: 0,
            objects_verified: 0,
            closure_count: 0,
            issue_count: 0,
        })),
        None,
    );
    assert!(
        registry
            .reserve(OperationKind::Fsck, "replacement".into())
            .is_ok()
    );
}

#[test]
fn operation_registry_evicts_by_admission_order_during_clock_regression() {
    let registry = OperationRegistry::default();
    let observed_at = UNIX_EPOCH + Duration::from_secs(2_000_000_000);
    let mut oldest_id = None;
    let mut second_id = None;
    for index in 0..MAX_OPERATION_ENTRIES {
        let regressed_at = observed_at - Duration::from_secs(index as u64);
        let accepted = registry
            .reserve_at(
                OperationKind::Fsck,
                format!("project-{index}"),
                regressed_at,
            )
            .unwrap();
        if index == 0 {
            oldest_id = Some(accepted.operation_id.clone());
        } else if index == 1 {
            second_id = Some(accepted.operation_id.clone());
        }
        registry.finish_at(
            &accepted.operation_id,
            OperationState::Succeeded,
            None,
            None,
            regressed_at,
        );
    }

    let oldest_id = oldest_id.unwrap();
    let second_id = second_id.unwrap();
    assert!(registry.get(&oldest_id).is_some());
    registry
        .reserve_at(OperationKind::Fsck, "replacement".into(), observed_at)
        .unwrap();
    assert!(registry.get(&oldest_id).is_none());
    assert!(registry.get(&second_id).is_some());
}

#[tokio::test]
async fn operation_remains_queued_until_all_blocking_gates_are_acquired() {
    let directory = TestDirectory::new();
    let repository = directory.0.join("repository");
    fs::create_dir(&repository).unwrap();
    let service = Arc::new(
        LocalService::new([synapse_local_service::ProjectRegistration::new(
            "demo",
            "Demo project",
            repository,
        )])
        .unwrap(),
    );
    let blocking = BlockingGates::new(["demo".to_owned()]);
    let operations = OperationRegistry::default();
    let state = AppState {
        service,
        security: SecurityPolicy::new(43123, "a".repeat(64), "local-test-instance".into()),
        blocking: blocking.clone(),
        uploads: Arc::new(Semaphore::new(MAX_CONCURRENT_CREATOR_UPLOADS)),
        operations: operations.clone(),
    };

    let mut project_permits = Vec::new();
    let project_gate = blocking.projects.get("demo").unwrap().clone();
    for _ in 0..MAX_BLOCKING_OPERATIONS_PER_PROJECT {
        project_permits.push(project_gate.clone().acquire_owned().await.unwrap());
    }
    let mut overall_permits = Vec::new();
    for _ in 0..MAX_BLOCKING_OPERATIONS {
        overall_permits.push(blocking.overall.clone().acquire_owned().await.unwrap());
    }

    let accepted = operations
        .reserve(OperationKind::Fsck, "demo".into())
        .unwrap();
    let operation_id = accepted.operation_id;
    let operations_for_start = operations.clone();
    let start_id = operation_id.clone();
    let operations_for_work = operations.clone();
    let work_id = operation_id.clone();
    let (started_tx, started_rx) = tokio::sync::oneshot::channel();
    let worker = tokio::spawn(run_blocking_after_acquire(
        state,
        Some("demo".into()),
        move || {
            operations_for_start.mark_running(&start_id);
            started_tx.send(()).unwrap();
        },
        move |_| {
            Ok(operations_for_work
                .get(&work_id)
                .is_some_and(|status| status.state == OperationState::Running))
        },
    ));

    tokio::task::yield_now().await;
    assert_eq!(
        operations.get(&operation_id).unwrap().state,
        OperationState::Queued
    );
    project_permits.pop();
    tokio::task::yield_now().await;
    assert_eq!(
        operations.get(&operation_id).unwrap().state,
        OperationState::Queued
    );

    overall_permits.pop();
    tokio::time::timeout(Duration::from_secs(5), started_rx)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        operations.get(&operation_id).unwrap().state,
        OperationState::Running
    );
    assert!(worker.await.unwrap().unwrap());
}

#[tokio::test]
async fn committed_decision_receipt_is_an_http_200_success_body() {
    let commit = format!("commit:sg-oid-v1:sha256:{}", "a".repeat(64));
    let record = format!("record:sg-oid-v1:sha256:{}", "b".repeat(64));
    let blob = format!("blob:sg-oid-v1:sha256:{}", "c".repeat(64));
    let outcome = CreatorDecisionResponse::Committed(Box::new(CommittedCreatorSession {
        state: CommittedState::Committed,
        receipt: CreatorDecisionReceipt {
            session: "receipt-session".into(),
            project_id: "project-id".into(),
            subject_id: "subject-id".into(),
            creator_id: "creator-id".into(),
            agent_id: "agent-id".into(),
            decision_ref: "decision/creator/receipt-session".into(),
            proposal_ref: "proposal/creator-agent/receipt-session".into(),
            base_head: commit.clone(),
            proposal_head: commit.clone(),
            decision_head: commit.clone(),
            original_blob_oid: blob.clone(),
            current_blob_oid: blob.clone(),
            ai_output_blob_oid: blob.clone(),
            capture_profile_oid: record.clone(),
            original_observation_oid: record.clone(),
            current_observation_oid: record.clone(),
            comparison_tool_id: "comparison-tool".into(),
            comparison_tool_actor_oid: record.clone(),
            comparison_analysis_oid: record.clone(),
            comparison_implementation_oid: blob.clone(),
            comparison_configuration_oid: blob,
            byte_identity_outcome: "different".into(),
            comparison_status: "succeeded".into(),
            comparison_comparability: "partial".into(),
            comparison_reason_codes: Vec::new(),
            ai_activity_oid: record.clone(),
            decision_feedback_oid: record,
            disposition: CreatorDecision::Adopt,
        },
        report_available: false,
        inspection_required: true,
    }));

    let response = decision_success_response(outcome);
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), 64 * 1024).await.unwrap();
    let value: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(value["state"], "committed");
    assert_eq!(value["receipt"]["decision_head"], commit);
    assert_eq!(value["report_available"], false);
    assert_eq!(value["inspection_required"], true);
}

#[test]
fn attachment_only_media_uses_download_only_blob_urls() {
    let start = APP_JS
        .find("function installAttachmentDownload")
        .expect("the attachment installer exists");
    let end = APP_JS[start..]
        .find("async function loadApiImage")
        .map(|offset| start + offset)
        .expect("the attachment installer has a bounded source section");
    let installer = &APP_JS[start..end];
    assert!(installer.contains("download.hasAttribute(\"download\")"));
    assert!(installer.contains("download.setAttribute(\"href\", objectUrl)"));
    assert!(installer.contains("window.setTimeout("));
    assert!(!installer.contains("image.src = objectUrl"));
    assert!(APP_JS.contains("type === ATTACHMENT_MEDIA_TYPE"));
    assert!(APP_JS.contains("window.addEventListener(\"pagehide\", releaseImageResources)"));
}

#[test]
fn staging_directory_creation_immediately_establishes_raii_ownership() {
    // This intentionally compiles as a synchronous call: there is no await
    // at which cancellation can detach a successful directory creation
    // from the cleanup owner.
    let directory = StagingDirectory::create_sync().unwrap();
    let path = directory.path.clone();
    assert!(path.is_dir());
    #[cfg(unix)]
    assert_eq!(
        <std::fs::Permissions as std::os::unix::fs::PermissionsExt>::mode(
            &fs::metadata(&path).unwrap().permissions(),
        ) & 0o777,
        0o700
    );
    drop(directory);
    assert!(!path.exists());
}

#[tokio::test]
async fn cancelled_staging_create_drops_the_detached_task_output() {
    let parent = TestDirectory::new();
    let path = parent.0.join("detached-staging");
    let operation_path = path.clone();
    let (created_tx, created_rx) = tokio::sync::oneshot::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    let waiter = tokio::spawn(StagingDirectory::create_with(move || {
        std::fs::create_dir(&operation_path)?;
        let directory = StagingDirectory {
            path: operation_path,
        };
        created_tx.send(()).unwrap();
        release_rx.recv().unwrap();
        Ok(directory)
    }));

    created_rx.await.unwrap();
    assert!(path.is_dir());
    waiter.abort();
    assert!(matches!(waiter.await, Err(error) if error.is_cancelled()));
    release_tx.send(()).unwrap();

    let path_for_poll = path.clone();
    let removed = tokio::task::spawn_blocking(move || {
        for _ in 0..5_000 {
            if !path_for_poll.exists() {
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        !path_for_poll.exists()
    })
    .await
    .unwrap();
    assert!(removed, "detached staging owner did not clean up {path:?}");
}

#[tokio::test]
async fn health_is_public_but_host_and_proxy_headers_fail_closed() {
    let (_directory, app) = test_app();
    let missing_host = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/health")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(missing_host.status(), StatusCode::FORBIDDEN);

    let health = app
        .clone()
        .oneshot(request("/api/v1/health").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(health.status(), StatusCode::OK);
    assert_eq!(health.headers().get("access-control-allow-origin"), None);
    assert_eq!(
        health.headers().get("x-content-type-options").unwrap(),
        "nosniff"
    );

    for proxy_header in ["x-forwarded-host", "x-forwarded-prefix"] {
        let forwarded = app
            .clone()
            .oneshot(
                request("/api/v1/health")
                    .header(proxy_header, "attacker-controlled")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(forwarded.status(), StatusCode::FORBIDDEN, "{proxy_header}");
    }
}

#[tokio::test]
async fn api_requires_the_header_token_and_never_accepts_a_query_token() {
    let (_directory, app) = test_app();
    let missing = app
        .clone()
        .oneshot(request("/api/v1/projects").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(missing.status(), StatusCode::FORBIDDEN);

    let query_only = app
        .clone()
        .oneshot(
            request("/api/v1/projects?token=aaaaaaaa")
                .header("x-synapse-local-token", "a".repeat(64))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(query_only.status(), StatusCode::FORBIDDEN);

    let get_body = app
        .clone()
        .oneshot(
            request("/api/v1/projects")
                .header("x-synapse-local-token", "a".repeat(64))
                .header("content-length", "1")
                .body(Body::from("x"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(get_body.status(), StatusCode::FORBIDDEN);

    let allowed = app
        .oneshot(
            request("/api/v1/projects")
                .header("x-synapse-local-token", "a".repeat(64))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(allowed.status(), StatusCode::OK);
}

#[tokio::test]
async fn incomplete_session_diagnostics_are_read_only_structured_and_rendered() {
    let (directory, app, fixture) = test_app_with_incomplete();
    let diagnostics = app
        .clone()
        .oneshot(
            request("/api/v1/projects/demo/creator-sessions/incomplete-session/diagnostics")
                .header("x-synapse-local-token", "a".repeat(64))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(diagnostics.status(), StatusCode::OK);
    assert_eq!(
        diagnostics.headers().get(CONTENT_TYPE).unwrap(),
        "application/json"
    );
    let diagnostics = to_bytes(diagnostics.into_body(), 64 * 1024).await.unwrap();
    let diagnostic: serde_json::Value = serde_json::from_slice(&diagnostics).unwrap();
    assert_eq!(diagnostic["state"], "incomplete");
    assert_eq!(diagnostic["session"], "incomplete-session");
    assert_eq!(diagnostic["proposal_ref"], fixture.proposal_ref);
    assert_eq!(diagnostic["proposal_head"], fixture.proposal_head);
    assert_eq!(diagnostic["decision_ref"], fixture.decision_ref);
    assert_eq!(diagnostic["decision_head"], fixture.decision_head);
    assert_eq!(diagnostic["automatic_resume_supported"], false);
    assert_eq!(diagnostic["automatic_cleanup_supported"], false);
    assert!(
        diagnostic["recommended_action"]
            .as_str()
            .unwrap()
            .contains("Run fsck")
    );
    assert!(
        !std::str::from_utf8(&diagnostics)
            .unwrap()
            .contains(directory.0.to_str().unwrap())
    );

    let page = app
        .clone()
        .oneshot(
            request("/projects/demo/creator-sessions/incomplete-session")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(page.status(), StatusCode::OK);
    let page = to_bytes(page.into_body(), 2 * 1024 * 1024).await.unwrap();
    let page = std::str::from_utf8(&page).unwrap();
    assert!(page.contains("セッションは未完了です"), "{page}");
    assert!(page.contains("新しいセッションでレビューできます"));
    // This proposal was recorded without a generation note.
    assert!(page.contains("生成メモなし"));
    assert!(!page.contains("data-generation-note"));
    assert!(!page.contains("引き継いだレビューは現在利用できません"));
    assert!(page.contains("data-synapse-comparison"));
    assert!(page.contains("data-synapse-compare-open"));
    assert!(page.contains(&fixture.proposal_ref));
    assert!(page.contains(&fixture.proposal_head));
    assert!(page.contains(&fixture.decision_ref));
    assert!(page.contains(&fixture.decision_head));
    assert!(page.contains("自動再開"));
    assert!(page.contains("自動クリーンアップ"));
    for english in [
        "Automatic resume",
        "Automatic cleanup",
        "Creator session diagnostics",
    ] {
        assert!(!page.contains(english), "{english}");
    }
    assert!(!page.contains(directory.0.to_str().unwrap()));

    for session in ["missing-session", "Invalid-Session"] {
        let response = app
            .clone()
            .oneshot(
                request(&format!(
                    "/api/v1/projects/demo/creator-sessions/{session}/diagnostics"
                ))
                .header("x-synapse-local-token", "a".repeat(64))
                .body(Body::empty())
                .unwrap(),
            )
            .await
            .unwrap();
        assert_problem(response, StatusCode::NOT_FOUND, "creator_session_not_found").await;
    }
}

#[tokio::test]
async fn bounded_fsck_is_confirmed_queued_polled_and_reflected_in_project_status() {
    let (_directory, app) = test_app();
    let start = app
        .clone()
        .oneshot(unsafe_api_request(
            "/api/v1/projects/demo/operations/fsck",
            "application/json",
            Body::from(r#"{"confirm_project_key":"demo"}"#),
        ))
        .await
        .unwrap();
    assert_eq!(start.status(), StatusCode::ACCEPTED);
    let start = to_bytes(start.into_body(), 64 * 1024).await.unwrap();
    let accepted: serde_json::Value = serde_json::from_slice(&start).unwrap();
    assert_eq!(accepted["state"], "queued");
    let operation_id = accepted["operation_id"].as_str().unwrap();
    assert!(valid_operation_id(operation_id));
    let poll_path = accepted["poll_path"].as_str().unwrap();
    assert_eq!(poll_path, format!("/api/v1/operations/{operation_id}"));

    let mut terminal = None;
    for _ in 0..2_000 {
        let response = app
            .clone()
            .oneshot(
                request(poll_path)
                    .header("x-synapse-local-token", "a".repeat(64))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = to_bytes(response.into_body(), 64 * 1024).await.unwrap();
        let status: serde_json::Value = serde_json::from_slice(&body).unwrap();
        if matches!(
            status["state"].as_str(),
            Some("succeeded" | "failed" | "outcome_unknown")
        ) {
            terminal = Some(status);
            break;
        }
        tokio::task::yield_now().await;
    }
    let terminal = terminal.expect("the bounded empty-repository fsck did not finish");
    assert_eq!(terminal["operation_id"], operation_id);
    assert_eq!(terminal["kind"], "fsck");
    assert_eq!(terminal["project_key"], "demo");
    assert_eq!(terminal["state"], "succeeded");
    assert!(terminal["submitted_at"].as_str().unwrap().ends_with('Z'));
    assert!(terminal["completed_at"].as_str().unwrap().ends_with('Z'));
    assert_eq!(terminal["result"]["clean"], true);
    assert_eq!(terminal["result"]["objects_seen"], 0);
    assert_eq!(terminal["result"]["objects_verified"], 0);
    assert_eq!(terminal["result"]["issue_count"], 0);
    assert_eq!(terminal["error"], serde_json::Value::Null);

    let status = app
        .clone()
        .oneshot(
            request("/api/v1/projects/demo/status")
                .header("x-synapse-local-token", "a".repeat(64))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let status = to_bytes(status.into_body(), 64 * 1024).await.unwrap();
    let status: serde_json::Value = serde_json::from_slice(&status).unwrap();
    assert_eq!(status["project"]["capabilities"]["fsck"], true);
    assert_eq!(status["last_fsck"]["clean"], true);

    let page = app
        .clone()
        .oneshot(
            request("/projects/demo/maintenance")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let page = to_bytes(page.into_body(), 2 * 1024 * 1024).await.unwrap();
    let page = std::str::from_utf8(&page).unwrap();
    assert!(page.contains("リポジトリ整合性の確認"));
    assert!(page.contains("name=\"confirm_project_key\""));
    assert!(page.contains("このアプリを起動してからの直近の結果: 問題なし"));
    assert!(!page.contains("アーカイブを書き出す"));
    assert!(!page.contains("アーカイブを復元する"));

    for body in [
        r#"{"confirm_project_key":"other"}"#,
        r#"{"confirm_project_key":"demo","unknown":true}"#,
    ] {
        let rejected = app
            .clone()
            .oneshot(unsafe_api_request(
                "/api/v1/projects/demo/operations/fsck",
                "application/json",
                Body::from(body),
            ))
            .await
            .unwrap();
        assert_problem(rejected, StatusCode::BAD_REQUEST, "local_request_denied").await;
    }

    let lost = app
        .oneshot(
            request(&format!("/api/v1/operations/{}", "f".repeat(64)))
                .header("x-synapse-local-token", "a".repeat(64))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_problem(lost, StatusCode::NOT_FOUND, "operation_state_lost").await;
}

#[tokio::test]
async fn archive_export_is_confirmed_queued_polled_and_no_replace() {
    let (_directory, app, archive_root) = test_app_with_archive_root();
    let start = app
        .clone()
        .oneshot(unsafe_api_request(
            "/api/v1/projects/demo/archive-exports",
            "application/json",
            Body::from(r#"{"archive_name":"nightly","confirm_project_key":"demo"}"#),
        ))
        .await
        .unwrap();
    assert_eq!(start.status(), StatusCode::ACCEPTED);
    let start = to_bytes(start.into_body(), 64 * 1024).await.unwrap();
    let accepted: serde_json::Value = serde_json::from_slice(&start).unwrap();
    assert_eq!(accepted["state"], "queued");
    let operation_id = accepted["operation_id"].as_str().unwrap();
    assert!(valid_operation_id(operation_id));
    let poll_path = accepted["poll_path"].as_str().unwrap();

    let terminal = wait_for_terminal_operation(&app, poll_path).await;
    assert_eq!(terminal["kind"], "archive_export");
    assert_eq!(terminal["project_key"], "demo");
    assert_eq!(terminal["state"], "succeeded");
    assert_eq!(terminal["result"]["archive_name"], "nightly");
    assert_eq!(terminal["result"]["result_kind"], "exported");
    assert_eq!(terminal["result"]["report_equivalence_required"], false);
    assert_eq!(terminal["error"], serde_json::Value::Null);
    assert!(archive_root.join("nightly/manifest.json").is_file());

    let duplicate = app
        .clone()
        .oneshot(unsafe_api_request(
            "/api/v1/projects/demo/archive-exports",
            "application/json",
            Body::from(r#"{"archive_name":"nightly","confirm_project_key":"demo"}"#),
        ))
        .await
        .unwrap();
    assert_problem(duplicate, StatusCode::CONFLICT, "archive_invalid").await;

    for body in [
        r#"{"archive_name":"../outside","confirm_project_key":"demo"}"#,
        r#"{"archive_name":"nightly-2","confirm_project_key":"other"}"#,
        r#"{"archive_name":"nightly-2","confirm_project_key":"demo","unknown":true}"#,
    ] {
        let rejected = app
            .clone()
            .oneshot(unsafe_api_request(
                "/api/v1/projects/demo/archive-exports",
                "application/json",
                Body::from(body),
            ))
            .await
            .unwrap();
        assert_problem(rejected, StatusCode::BAD_REQUEST, "local_request_denied").await;
    }

    let status = app
        .clone()
        .oneshot(
            request("/api/v1/projects/demo/status")
                .header("x-synapse-local-token", "a".repeat(64))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let status = to_bytes(status.into_body(), 64 * 1024).await.unwrap();
    let status: serde_json::Value = serde_json::from_slice(&status).unwrap();
    assert_eq!(status["project"]["capabilities"]["archive_export"], true);
    assert_eq!(status["project"]["capabilities"]["archive_restore"], true);

    let page = app
        .oneshot(
            request("/projects/demo/maintenance")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(page.status(), StatusCode::OK);
    let page = to_bytes(page.into_body(), 2 * 1024 * 1024).await.unwrap();
    let page = std::str::from_utf8(&page).unwrap();
    assert!(page.contains("アーカイブを書き出す"));
    assert!(page.contains("action=\"/api/v1/projects/demo/archive-exports\""));
    assert!(page.contains("data-confirm-maintenance=\"archive-export\""));
    assert!(page.contains("data-success-location=\"/#archives-heading\""));
    assert!(page.contains("name=\"archive_name\""));
    assert!(page.contains("name=\"confirm_project_key\""));
    assert!(page.contains("確認のためプロジェクトキー <code>demo</code> を入力"));
    assert!(!page.contains("project key"));
    assert!(!page.contains(archive_root.to_str().unwrap()));
}

#[tokio::test]
async fn archive_restore_card_requires_an_empty_consistent_dashboard_target() {
    let (directory, app, archive_root) = test_app_with_archive_root();
    let page = app
        .clone()
        .oneshot(
            request("/projects/demo/maintenance")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(page.status(), StatusCode::OK);
    let page = to_bytes(page.into_body(), 2 * 1024 * 1024).await.unwrap();
    let page = std::str::from_utf8(&page).unwrap();
    assert!(page.contains("アーカイブを復元する"));
    assert!(page.contains("action=\"/api/v1/projects/demo/archive-restores\""));
    assert!(page.contains("data-archive-restore=\"true\""));
    assert!(page.contains("name=\"archive_name\""));
    assert!(page.contains("name=\"confirm_target_project_key\""));
    assert!(page.contains("name=\"confirm_empty_target\""));
    assert!(page.contains("value=\"true\""));
    assert!(page.contains("href=\"/#archives-heading\""));
    assert!(page.contains("確認のため復元先のプロジェクトキー <code>demo</code> を入力"));
    assert!(!page.contains("project key"));
    assert!(!page.contains(archive_root.to_str().unwrap()));
    assert!(!page.contains(directory.0.join("repository").to_str().unwrap()));

    let original = directory.0.join("restore-card-original.png");
    let current = directory.0.join("restore-card-current.png");
    let ai_output = directory.0.join("restore-card-ai-output.png");
    fs::write(&original, b"\x89PNG\r\n\x1a\nrestore-card-original").unwrap();
    fs::write(&current, b"\x89PNG\r\n\x1a\nrestore-card-current").unwrap();
    fs::write(&ai_output, b"\x89PNG\r\n\x1a\nrestore-card-ai-output").unwrap();
    run_creator_session(&CreatorRunOptions {
        repository: directory.0.join("repository"),
        session: "restore-card-history".into(),
        original_image: original,
        current_image: current,
        ai_output,
        subject_label: "Restore card history fixture".into(),
        creator_name: "Test creator".into(),
        disposition: CreatorDisposition::Adopt,
        rationale: Some("Make the target ineligible for restore.".into()),
    })
    .unwrap();

    let page = app
        .oneshot(
            request("/projects/demo/maintenance")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(page.status(), StatusCode::OK);
    let page = to_bytes(page.into_body(), 2 * 1024 * 1024).await.unwrap();
    let page = std::str::from_utf8(&page).unwrap();
    assert!(page.contains("このプロジェクトは復元先にできません"));
    assert!(page.contains("別の空のプロジェクトを初期化・登録"));
    assert!(!page.contains("action=\"/api/v1/projects/demo/archive-restores\""));
    assert!(!page.contains("name=\"confirm_empty_target\""));
    assert!(!page.contains(archive_root.to_str().unwrap()));
}

#[tokio::test]
async fn archive_restore_is_confirmed_queued_polled_and_root_scoped() {
    let (_directory, app, _archive_root) = test_app_with_archive_root();
    let start = app
        .clone()
        .oneshot(unsafe_api_request(
            "/api/v1/projects/demo/archive-restores",
            "application/json",
            Body::from(
                r#"{"archive_name":"aaa-valid","confirm_target_project_key":"demo","confirm_empty_target":true}"#,
            ),
        ))
        .await
        .unwrap();
    assert_eq!(start.status(), StatusCode::ACCEPTED);
    let start = to_bytes(start.into_body(), 64 * 1024).await.unwrap();
    let accepted: serde_json::Value = serde_json::from_slice(&start).unwrap();
    assert_eq!(accepted["state"], "queued");
    let operation_id = accepted["operation_id"].as_str().unwrap();
    assert!(valid_operation_id(operation_id));
    let poll_path = accepted["poll_path"].as_str().unwrap();

    let terminal = wait_for_terminal_operation(&app, poll_path).await;
    assert_eq!(terminal["kind"], "archive_restore");
    assert_eq!(terminal["project_key"], "demo");
    assert_eq!(terminal["state"], "succeeded");
    assert_eq!(terminal["result"]["archive_name"], "aaa-valid");
    assert_eq!(terminal["result"]["result_kind"], "restored");
    assert_eq!(terminal["result"]["report_equivalence_required"], true);
    assert_eq!(terminal["error"], serde_json::Value::Null);

    for body in [
        r#"{"archive_name":"aaa-valid","confirm_target_project_key":"other","confirm_empty_target":true}"#,
        r#"{"archive_name":"aaa-valid","confirm_target_project_key":"demo","confirm_empty_target":false}"#,
        r#"{"archive_name":"aaa-valid","confirm_target_project_key":"demo","confirm_empty_target":true,"unknown":true}"#,
    ] {
        let rejected = app
            .clone()
            .oneshot(unsafe_api_request(
                "/api/v1/projects/demo/archive-restores",
                "application/json",
                Body::from(body),
            ))
            .await
            .unwrap();
        assert_problem(rejected, StatusCode::BAD_REQUEST, "local_request_denied").await;
    }

    let missing = app
        .clone()
        .oneshot(unsafe_api_request(
            "/api/v1/projects/demo/archive-restores",
            "application/json",
            Body::from(
                r#"{"archive_name":"missing","confirm_target_project_key":"demo","confirm_empty_target":true}"#,
            ),
        ))
        .await
        .unwrap();
    assert_problem(missing, StatusCode::CONFLICT, "archive_invalid").await;

    let (_directory, no_root) = test_app();
    let unavailable = no_root
        .oneshot(unsafe_api_request(
            "/api/v1/projects/demo/archive-restores",
            "application/json",
            Body::from(
                r#"{"archive_name":"aaa-valid","confirm_target_project_key":"demo","confirm_empty_target":true}"#,
            ),
        ))
        .await
        .unwrap();
    assert_problem(
        unavailable,
        StatusCode::SERVICE_UNAVAILABLE,
        "service_unavailable",
    )
    .await;
}

#[tokio::test]
async fn unsafe_routes_require_browser_security_and_known_writes_reject_invalid_bodies() {
    let (_directory, app) = test_app();
    let no_origin = app
        .clone()
        .oneshot(
            request("/api/v1/projects/demo/creator-sessions")
                .method("POST")
                .header("x-synapse-local-token", "a".repeat(64))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(no_origin.status(), StatusCode::FORBIDDEN);

    let protected_write = app
        .clone()
        .oneshot(
            request("/api/v1/projects/demo/creator-sessions")
                .method("POST")
                .header("x-synapse-local-token", "a".repeat(64))
                .header(ORIGIN, "http://127.0.0.1:43123")
                .header("sec-fetch-site", "same-origin")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(protected_write.status(), StatusCode::BAD_REQUEST);

    for forbidden in [
        "/api/v1/objects",
        "/api/v1/update-ref",
        "/api/v1/authority",
        "/api/v1/projects/demo/commits",
    ] {
        let response = app
            .clone()
            .oneshot(
                request(forbidden)
                    .header("x-synapse-local-token", "a".repeat(64))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{forbidden}");
    }
}

#[tokio::test]
async fn creator_multipart_and_decision_complete_the_two_step_transport_workflow() {
    let (_directory, app) = test_app();
    let boundary = "synapse-success-boundary";
    let upload = app
        .clone()
        .oneshot(unsafe_api_request(
            "/api/v1/projects/demo/creator-sessions",
            format!("multipart/form-data; boundary={boundary}"),
            Body::from(valid_creator_multipart(boundary)),
        ))
        .await
        .unwrap();
    assert_eq!(upload.status(), StatusCode::CREATED);
    assert_eq!(
        upload.headers().get(CONTENT_TYPE).unwrap(),
        "application/json"
    );
    let upload_body = to_bytes(upload.into_body(), 2 * 1024 * 1024).await.unwrap();
    let pending: serde_json::Value = serde_json::from_slice(&upload_body).unwrap();
    assert_eq!(pending["state"], "pending_review");
    assert_eq!(pending["session"], "web-review");
    assert_eq!(pending["server_instance"], "local-test-instance");
    assert_eq!(pending["ai_output_source"], "caller_supplied");
    let review_id = pending["review_id"].as_str().unwrap().to_owned();

    let pending_page = app
        .clone()
        .oneshot(
            request("/projects/demo/creator-sessions/web-review")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(pending_page.status(), StatusCode::OK);
    let pending_html = to_bytes(pending_page.into_body(), 2 * 1024 * 1024)
        .await
        .unwrap();
    let pending_html = std::str::from_utf8(&pending_html).unwrap();
    assert_eq!(pending_html.matches("data-synapse-image ").count(), 3);
    assert_eq!(
        pending_html.matches("data-synapse-image-download").count(),
        3
    );
    assert!(pending_html.contains("download=\"web-review-current.bin\" hidden"));
    assert!(pending_html.contains(
        "AI outputの出どころ: 外部で用意したもの。このアプリや特定のAIモデルが作ったことを示すものではありません。"
    ));
    assert!(pending_html.contains("aria-controls=\"image-comparison\" hidden"));
    assert!(pending_html.contains("data-synapse-compare-zoom"));
    assert_eq!(pending_html.matches("data-synapse-compare-pane").count(), 2);
    assert!(pending_html.contains("name=\"disposition\" value=\"adopt\""));
    assert!(pending_html.contains("name=\"disposition\" value=\"reject\""));
    assert!(pending_html.contains("name=\"disposition\" value=\"defer\""));

    for (role, expected_type, expected_disposition) in [
        ("original", "image/png", "inline"),
        ("current", "application/octet-stream", "attachment"),
        ("ai-output", "image/gif", "inline"),
    ] {
        let image = app
            .clone()
            .oneshot(
                request(&format!(
                    "/api/v1/projects/demo/creator-sessions/web-review/images/{role}"
                ))
                .header("x-synapse-local-token", "a".repeat(64))
                .body(Body::empty())
                .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(image.status(), StatusCode::OK, "{role}");
        assert_eq!(image.headers().get(CONTENT_TYPE).unwrap(), expected_type);
        assert!(
            image
                .headers()
                .get(CONTENT_DISPOSITION)
                .unwrap()
                .to_str()
                .unwrap()
                .starts_with(expected_disposition),
            "{role}"
        );
        assert!(!to_bytes(image.into_body(), 1024).await.unwrap().is_empty());
    }

    let pending_index = app
        .clone()
        .oneshot(request("/").body(Body::empty()).unwrap())
        .await
        .unwrap();
    let pending_index = to_bytes(pending_index.into_body(), 2 * 1024 * 1024)
        .await
        .unwrap();
    let pending_index = std::str::from_utf8(&pending_index).unwrap();
    assert!(pending_index.contains("<dt>レビュー待ち</dt><dd>1</dd>"));

    let decision_body = serde_json::to_vec(&serde_json::json!({
        "review_id": review_id,
        "disposition": "adopt",
        "rationale": "Reviewed through the localhost transport."
    }))
    .unwrap();
    let decision = app
        .clone()
        .oneshot(unsafe_api_request(
            "/api/v1/projects/demo/creator-sessions/web-review/decisions",
            "application/json",
            Body::from(decision_body),
        ))
        .await
        .unwrap();
    assert_eq!(decision.status(), StatusCode::OK);
    let decision_body = to_bytes(decision.into_body(), 2 * 1024 * 1024)
        .await
        .unwrap();
    let complete: serde_json::Value = serde_json::from_slice(&decision_body).unwrap();
    assert_eq!(complete["state"], "complete");
    assert_eq!(complete["report"]["session"], "web-review");
    assert_eq!(complete["report"]["disposition"], "adopt");

    let completed_page = app
        .clone()
        .oneshot(
            request("/projects/demo/creator-sessions/web-review")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(completed_page.status(), StatusCode::OK);
    let completed_html = to_bytes(completed_page.into_body(), 2 * 1024 * 1024)
        .await
        .unwrap();
    let completed_html = std::str::from_utf8(&completed_html).unwrap();
    assert!(
        completed_html.contains("<span class=\"metric__label\">判断</span><strong>採用</strong>")
    );
    assert!(completed_html.contains(">タイムライン</h2>"));
    assert!(
        completed_html.contains("<dt>対象</dt><dd>Web transport fixture</dd>"),
        "{completed_html}"
    );
    assert!(completed_html.contains("<dt>作成者</dt><dd>HTTP creator</dd>"));
    assert!(completed_html.contains("<dt>判断を記録した時刻</dt><dd><time datetime=\"20"));
    // Readable Timeline: labels instead of codes, the decision as the last
    // row, and the stored codes and OIDs only inside the technical details.
    assert!(completed_html.contains("<strong>元の状態を記録</strong>"));
    assert!(completed_html.contains("<strong>人の判断を記録</strong>"));
    assert!(completed_html.contains("記録した時刻（撮影時刻は不明）"));
    assert!(completed_html.contains("<span class=\"badge\">判断</span>"));
    assert!(completed_html.contains(" UTC</time>"));
    assert!(completed_html.contains("<summary>技術的な詳細</summary>"));
    let outside_details = completed_html
        .split("<details class=\"technical-details\">")
        .map(|part| part.split("</details>").last().unwrap_or(part))
        .collect::<String>();
    for code in [
        "original_observation",
        "observation_recorded_at_fallback",
        "activity_recorded_at_fallback",
    ] {
        assert!(!outside_details.contains(code), "{code} outside details");
    }
    assert_eq!(complete["report"]["subject_label"], "Web transport fixture");
    assert_eq!(complete["report"]["creator_name"], "HTTP creator");
    assert!(complete["report"]["decision_recorded_at"].is_string());
    assert!(completed_html.contains("<span class=\"badge\">観測</span>"));
    assert_no_application_english(completed_html);
    assert!(!completed_html.contains("Human reviewが必要です"));

    // English keeps the previous labels and the stored codes.
    let english_page = app
        .oneshot(
            request("/projects/demo/creator-sessions/web-review")
                .header(header::COOKIE, "synapse_local_lang=en")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let english_html = to_bytes(english_page.into_body(), 2 * 1024 * 1024)
        .await
        .unwrap();
    let english_html = std::str::from_utf8(&english_html).unwrap();
    assert!(
        english_html
            .contains("<span class=\"metric__label\">Disposition</span><strong>adopt</strong>")
    );
    assert!(english_html.contains(">Timeline</h2>"));
    assert!(english_html.contains("<strong>Original state recorded</strong>"));
    assert!(english_html.contains("Recording time; the capture time is unknown"));
    assert!(english_html.contains("<summary>Technical details</summary>"));
    assert!(english_html.contains("<span class=\"badge\">observation</span>"));
}

/// Application-supplied labels that were once rendered in English on Japanese
/// pages.  User data, identifiers, and the documented glossary terms (Original,
/// Current, AI output, Ref, Blob, Proposal, Decision, head) are not listed.
const FORMER_ENGLISH_LABELS: &[&str] = &[
    ">Creator session<",
    ">Disposition<",
    ">AI output selected<",
    ">Verified objects<",
    ">Human Decision<",
    ">Human gate<",
    ">Byte identity evidence<",
    ">Status<",
    ">Comparability<",
    ">Adapter<",
    ">Replay ready<",
    ">Timeline<",
    ">Adopt<",
    ">Reject<",
    ">Defer<",
    ">Session<",
    ">Creator name<",
    ">Subject label<",
    ">Original image<",
    ">Current image<",
    ">AI output (caller-supplied)<",
    ">Inbox session<",
    ">Manifest-last inbox<",
    ">Proposal-only import<",
    ">Archive name<",
    ">Rationale（任意）<",
    "aria-label=\"Disposition\"",
    ">event ",
    "<strong>adopt</strong>",
    "<span class=\"badge\">observation</span>",
    "<span class=\"badge\">activity</span>",
];

fn assert_no_application_english(html: &str) {
    assert!(html.contains("<html lang=\"ja\">"));
    for label in FORMER_ENGLISH_LABELS {
        assert!(!html.contains(label), "Japanese page still renders {label}");
    }
}

#[tokio::test]
async fn removed_project_creator_operations_are_retryable_and_do_not_leak_paths() {
    let (directory, app) = test_app();
    let repository = directory.0.join("repository");
    fs::remove_dir_all(&repository).unwrap();
    let boundary = "synapse-removed-begin";
    let begin = app
        .clone()
        .oneshot(unsafe_api_request(
            "/api/v1/projects/demo/creator-sessions",
            format!("multipart/form-data; boundary={boundary}"),
            Body::from(valid_creator_multipart(boundary)),
        ))
        .await
        .unwrap();
    assert_eq!(begin.status(), StatusCode::SERVICE_UNAVAILABLE);
    let begin_body = to_bytes(begin.into_body(), 64 * 1024).await.unwrap();
    let begin_problem: serde_json::Value = serde_json::from_slice(&begin_body).unwrap();
    assert_eq!(begin_problem["code"], "storage_error");
    assert_eq!(begin_problem["retryable"], true);
    assert!(
        !std::str::from_utf8(&begin_body)
            .unwrap()
            .contains(repository.to_str().unwrap())
    );
    assert!(!repository.exists());

    fs::create_dir(&repository).unwrap();
    let service = LocalService::new([synapse_local_service::ProjectRegistration::new(
        "demo",
        "Demo project",
        &repository,
    )])
    .unwrap();
    let application = build_with_identity(
        Arc::new(service),
        43123,
        "a".repeat(64),
        "local-test-instance".into(),
    );
    let app = application.into_router();
    let boundary = "synapse-removed-decision";
    let begin = app
        .clone()
        .oneshot(unsafe_api_request(
            "/api/v1/projects/demo/creator-sessions",
            format!("multipart/form-data; boundary={boundary}"),
            Body::from(valid_creator_multipart(boundary)),
        ))
        .await
        .unwrap();
    assert_eq!(begin.status(), StatusCode::CREATED);
    let begin_body = to_bytes(begin.into_body(), 64 * 1024).await.unwrap();
    let review_id = serde_json::from_slice::<serde_json::Value>(&begin_body).unwrap()["review_id"]
        .as_str()
        .unwrap()
        .to_owned();
    fs::remove_dir_all(&repository).unwrap();
    let decision = app
        .oneshot(unsafe_api_request(
            "/api/v1/projects/demo/creator-sessions/web-review/decisions",
            "application/json",
            Body::from(
                serde_json::to_vec(&serde_json::json!({
                    "review_id": review_id,
                    "disposition": "adopt",
                    "rationale": "Repository was removed."
                }))
                .unwrap(),
            ),
        ))
        .await
        .unwrap();
    assert_eq!(decision.status(), StatusCode::SERVICE_UNAVAILABLE);
    let decision_body = to_bytes(decision.into_body(), 64 * 1024).await.unwrap();
    let decision_problem: serde_json::Value = serde_json::from_slice(&decision_body).unwrap();
    assert_eq!(decision_problem["code"], "storage_error");
    assert_eq!(decision_problem["retryable"], true);
    assert!(
        !std::str::from_utf8(&decision_body)
            .unwrap()
            .contains(repository.to_str().unwrap())
    );
    assert!(!repository.exists());
}

#[tokio::test]
async fn multipart_rejects_duplicate_extra_missing_and_wrong_content_type_fields() {
    let (_directory, app) = test_app();
    let boundary = "synapse-invalid-boundary";
    let content_type = format!("multipart/form-data; boundary={boundary}");
    let cases = [
        multipart_body(
            boundary,
            &[
                ("session", "text/plain; charset=utf-8", b"one"),
                ("session", "text/plain; charset=utf-8", b"two"),
            ],
        ),
        multipart_body(
            boundary,
            &[("unexpected", "text/plain; charset=utf-8", b"value")],
        ),
        multipart_body(
            boundary,
            &[
                ("session", "text/plain; charset=utf-8", b"missing-file"),
                (
                    "subject_label",
                    "text/plain; charset=utf-8",
                    b"Missing fields",
                ),
                ("creator_name", "text/plain; charset=utf-8", b"HTTP creator"),
            ],
        ),
        multipart_body(
            boundary,
            &[("session", "application/octet-stream", b"wrong-type")],
        ),
    ];

    for body in cases {
        let response = app
            .clone()
            .oneshot(unsafe_api_request(
                "/api/v1/projects/demo/creator-sessions",
                &content_type,
                Body::from(body),
            ))
            .await
            .unwrap();
        assert_problem(response, StatusCode::BAD_REQUEST, "local_request_denied").await;
    }

    let extra_content_type = app
        .oneshot(unsafe_api_request(
            "/api/v1/projects/demo/creator-sessions",
            format!("multipart/form-data; boundary={boundary}; charset=utf-8"),
            Body::from(multipart_body(boundary, &[])),
        ))
        .await
        .unwrap();
    assert_problem(
        extra_content_type,
        StatusCode::BAD_REQUEST,
        "local_request_denied",
    )
    .await;
}

#[tokio::test]
async fn multipart_rejects_a_file_larger_than_sixty_four_mib() {
    let (_directory, app) = test_app();
    let boundary = "synapse-oversize-boundary";
    let oversized = vec![b'x'; MAX_CREATOR_FILE_BYTES + 1];
    let body = multipart_body(
        boundary,
        &[("original_image", "application/octet-stream", &oversized)],
    );
    drop(oversized);
    let response = app
        .oneshot(unsafe_api_request(
            "/api/v1/projects/demo/creator-sessions",
            format!("multipart/form-data; boundary={boundary}"),
            Body::from(body),
        ))
        .await
        .unwrap();
    assert_problem(response, StatusCode::PAYLOAD_TOO_LARGE, "resource_limit").await;
}

#[tokio::test]
async fn foreign_origin_is_rejected_before_a_creator_write_is_parsed() {
    let (_directory, app) = test_app();
    let response = app
        .oneshot(
            request("/api/v1/projects/demo/creator-sessions")
                .method("POST")
                .header("x-synapse-local-token", "a".repeat(64))
                .header(ORIGIN, "http://localhost:43123")
                .header("sec-fetch-site", "cross-site")
                .header(
                    CONTENT_TYPE,
                    "multipart/form-data; boundary=foreign-origin-boundary",
                )
                .body(Body::from("not parsed"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_problem(response, StatusCode::FORBIDDEN, "local_request_denied").await;
}

#[tokio::test]
async fn decision_rejects_non_exact_content_type_unknown_fields_and_oversize_json() {
    let (_directory, app) = test_app();
    for (content_type, body, expected_status, expected_code) in [
        (
            "application/json; charset=utf-8",
            Body::from(r#"{"review_id":"abcdefghijklmnopqrstuv","disposition":"defer"}"#),
            StatusCode::BAD_REQUEST,
            "local_request_denied",
        ),
        (
            "application/json",
            Body::from(
                r#"{"review_id":"abcdefghijklmnopqrstuv","disposition":"defer","unknown":true}"#,
            ),
            StatusCode::BAD_REQUEST,
            "local_request_denied",
        ),
        (
            "application/json",
            Body::from(vec![b' '; MAX_DECISION_JSON_BYTES + 1]),
            StatusCode::PAYLOAD_TOO_LARGE,
            "resource_limit",
        ),
    ] {
        let response = app
            .clone()
            .oneshot(unsafe_api_request(
                "/api/v1/projects/demo/creator-sessions/not-pending/decisions",
                content_type,
                body,
            ))
            .await
            .unwrap();
        assert_problem(response, expected_status, expected_code).await;
    }
}

#[tokio::test]
async fn decision_rejects_positional_json_and_duplicate_fields_without_consuming_the_review() {
    let (_directory, app) = test_app();
    let boundary = "synapse-positional-pin-boundary";
    let begin = app
        .clone()
        .oneshot(unsafe_api_request(
            "/api/v1/projects/demo/creator-sessions",
            format!("multipart/form-data; boundary={boundary}"),
            Body::from(valid_creator_multipart(boundary)),
        ))
        .await
        .unwrap();
    assert_eq!(begin.status(), StatusCode::CREATED);
    let pending: serde_json::Value =
        serde_json::from_slice(&to_bytes(begin.into_body(), 64 * 1024).await.unwrap()).unwrap();
    let review_id = pending["review_id"].clone();
    let ai_output_blob_oid = pending["ai_output_blob_oid"].clone();
    let pending_path = "/api/v1/projects/demo/creator-sessions/web-review";
    let decision_path = "/api/v1/projects/demo/creator-sessions/web-review/decisions";
    let valid_annotations = serde_json::json!({
        "format": "synapsegit-creator-decision-pins-v1",
        "pins": [{
            "role": "ai_output",
            "blob_oid": ai_output_blob_oid.clone(),
            "x": 123456,
            "y": 654321,
            "note": "Private pin",
        }],
    });

    // Valid JSON apart from the repeated key, so only duplicate-field
    // rejection can refuse it.
    let duplicate_disposition = format!(
        r#"{{"review_id":{},"disposition":"defer","disposition":"adopt"}}"#,
        serde_json::to_string(&review_id).unwrap()
    );
    assert!(serde_json::from_str::<serde_json::Value>(&duplicate_disposition).is_ok());
    // Without the object check, Serde reads this array as a decision.
    let positional_decision = serde_json::json!([null, review_id, "adopt", null]).to_string();
    assert!(
        serde_json::from_str::<synapse_local_service::CreatorDecisionRequest>(&positional_decision)
            .is_ok()
    );
    for body in [
        duplicate_disposition,
        positional_decision,
        serde_json::json!({
            "review_id": review_id,
            "disposition": "adopt",
            "annotations": [valid_annotations["format"], valid_annotations["pins"]],
        })
        .to_string(),
        serde_json::json!({
            "review_id": review_id,
            "disposition": "adopt",
            "annotations": {
                "format": "synapsegit-creator-decision-pins-v1",
                "pins": [["ai_output", ai_output_blob_oid, 123456, 654321, "Private pin"]],
            },
        })
        .to_string(),
    ] {
        let rejected = app
            .clone()
            .oneshot(unsafe_api_request(
                decision_path,
                "application/json",
                Body::from(body),
            ))
            .await
            .unwrap();
        assert_problem(rejected, StatusCode::BAD_REQUEST, "local_request_denied").await;

        let still_pending = app
            .clone()
            .oneshot(
                request(pending_path)
                    .header("x-synapse-local-token", "a".repeat(64))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(still_pending.status(), StatusCode::OK);
        let still_pending: serde_json::Value = serde_json::from_slice(
            &to_bytes(still_pending.into_body(), 64 * 1024)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(still_pending["state"], "pending_review");
        assert_eq!(still_pending["review_id"], review_id);
        assert_eq!(still_pending["ai_output_blob_oid"], ai_output_blob_oid);
    }

    let complete = app
        .oneshot(unsafe_api_request(
            decision_path,
            "application/json",
            Body::from(
                serde_json::to_vec(&serde_json::json!({
                    "review_id": review_id,
                    "disposition": "adopt",
                    "annotations": valid_annotations.clone(),
                }))
                .unwrap(),
            ),
        ))
        .await
        .unwrap();
    assert_eq!(complete.status(), StatusCode::OK);
    let complete: serde_json::Value =
        serde_json::from_slice(&to_bytes(complete.into_body(), 64 * 1024).await.unwrap()).unwrap();
    assert_eq!(complete["state"], "complete");
    assert_eq!(complete["report"]["annotations"], valid_annotations);
}

#[tokio::test]
async fn other_json_write_requests_reject_positional_bodies() {
    let (_directory, app) = test_app();
    let maintenance_detail =
        "The maintenance JSON is invalid or contains an unknown or duplicate field.";
    // Each array must be one that Serde's derived deserializer would read
    // positionally; otherwise the case would not test the object check.
    fn reads<T: serde::de::DeserializeOwned>(body: &str) -> bool {
        serde_json::from_str::<T>(body).is_ok()
    }
    for (path, body, detail, positional) in [
        (
            "/operations/fsck",
            r#"["demo"]"#,
            maintenance_detail,
            reads::<synapse_local_service::ProjectConfirmation> as fn(&str) -> bool,
        ),
        (
            "/archive-exports",
            r#"["nightly","demo"]"#,
            maintenance_detail,
            reads::<synapse_local_service::ArchiveExportRequest>,
        ),
        (
            "/archive-restores",
            r#"["nightly","demo",true]"#,
            maintenance_detail,
            reads::<synapse_local_service::ArchiveRestoreRequest>,
        ),
        (
            "/creator-sessions/render-session/reuse",
            r#"["confirmation","reuse-check","Creator","Subject"]"#,
            "The reuse request is invalid or contains unknown fields.",
            reads::<ReuseRequest>,
        ),
        (
            "/import-inbox/stages/test-stage/creator-sessions",
            r#"["inbox-check","Subject","Creator",null]"#,
            "The staged import JSON is invalid or contains an unknown or duplicate field.",
            reads::<synapse_local_service::BeginStagedImportInboxRequest>,
        ),
        (
            "/presentation-sidecars",
            r#"["render-session",null,null,null,null,null,null,null,null,null]"#,
            "The presentation JSON is invalid or contains an unknown or duplicate field.",
            reads::<synapse_local_service::PresentationSidecarRequest>,
        ),
    ] {
        assert!(positional(body), "{path} fixture is not a positional body");
        let response = app
            .clone()
            .oneshot(unsafe_api_request(
                &format!("/api/v1/projects/demo{path}"),
                "application/json",
                Body::from(body),
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{path}");
        let problem: serde_json::Value =
            serde_json::from_slice(&to_bytes(response.into_body(), 64 * 1024).await.unwrap())
                .unwrap();
        assert_eq!(problem["code"], "local_request_denied", "{path}");
        assert_eq!(problem["detail"], detail, "{path}");
    }
}

#[test]
fn json_request_bodies_must_be_objects_after_json_whitespace() {
    #[derive(Debug, serde::Deserialize, PartialEq)]
    #[serde(deny_unknown_fields)]
    struct Probe {
        name: String,
    }
    assert_eq!(
        parse_json_object::<Probe>(b" \t\r\n{\"name\":\"a\"}").unwrap(),
        Probe { name: "a".into() }
    );
    for body in [
        &b"[\"a\"]"[..],
        b" [\"a\"]",
        b"null",
        b"\"a\"",
        b"1",
        b"true",
        b"",
        b"   ",
        b"{\"name\":\"a\",\"name\":\"b\"}",
        b"{\"name\":\"a\",\"extra\":1}",
        b"{\"name\":\"a\"} {}",
    ] {
        assert!(
            parse_json_object::<Probe>(body).is_err(),
            "{:?}",
            String::from_utf8_lossy(body)
        );
    }
}

#[tokio::test]
async fn bootstrap_is_non_cacheable_and_contains_only_the_process_token() {
    let (_directory, app) = test_app();
    let response = app
        .oneshot(request("/").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.headers().get(header::CACHE_CONTROL).unwrap(),
        "no-store"
    );
    assert!(response.headers().get("content-security-policy").is_some());
    let body = to_bytes(response.into_body(), 2 * 1024 * 1024)
        .await
        .unwrap();
    let html = std::str::from_utf8(&body).unwrap();
    assert!(html.contains(&"a".repeat(64)));
    assert!(!html.contains("repository_path"));
}

#[tokio::test]
async fn pages_link_the_project_icon_and_it_is_served_as_a_static_svg() {
    let (_directory, app) = test_app();
    let page = app
        .clone()
        .oneshot(request("/").body(Body::empty()).unwrap())
        .await
        .unwrap();
    let html = to_bytes(page.into_body(), 2 * 1024 * 1024).await.unwrap();
    let html = std::str::from_utf8(&html).unwrap();
    assert!(html.contains(r#"<link rel="icon" href="/assets/icon.svg" type="image/svg+xml">"#));
    assert!(html.contains(r#"<img class="brand__mark" src="/assets/icon.svg" alt="""#));

    let response = app
        .oneshot(request("/assets/icon.svg").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.headers().get(CONTENT_TYPE).unwrap(),
        "image/svg+xml"
    );
    assert_eq!(
        response.headers().get(header::CACHE_CONTROL).unwrap(),
        "public, max-age=0, must-revalidate"
    );
    assert_eq!(
        response.headers().get("x-content-type-options").unwrap(),
        "nosniff"
    );
    let body = to_bytes(response.into_body(), 64 * 1024).await.unwrap();
    assert_eq!(body, APP_ICON.as_bytes());
    // A static mark: nothing in it may load, run, or reference anything else.
    for forbidden in [
        "<script",
        "href",
        "url(",
        "<style",
        "<foreignObject",
        "<image",
    ] {
        assert!(!APP_ICON.contains(forbidden), "icon contains {forbidden}");
    }
}

#[test]
fn embedded_icon_matches_the_documented_brand_master() {
    let master =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/assets/brand/synapsegit-icon.svg");
    assert_eq!(
        fs::read(&master).unwrap(),
        APP_ICON.as_bytes(),
        "crates/synapse-local-http/assets/icon.svg must be a byte-identical copy of {}",
        master.display()
    );
}

#[tokio::test]
async fn index_project_and_session_pages_render_with_untrusted_labels_escaped() {
    let injected_label = "Demo <script data-injected>window.pwned=true</script> project";
    let (_directory, app, _fixture) = test_app_with_creator(injected_label);

    for (path, expected_text) in [
        ("/", "制作履歴を、手元で確かめる"),
        ("/projects/demo", "セッション"),
        (
            "/projects/demo/creator-sessions/render-session",
            "ファイル内容の一致確認",
        ),
    ] {
        let response = app
            .clone()
            .oneshot(request(path).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK, "{path}");
        assert_eq!(
            response.headers().get(header::CONTENT_TYPE).unwrap(),
            "text/html; charset=utf-8"
        );
        let body = to_bytes(response.into_body(), 2 * 1024 * 1024)
            .await
            .unwrap();
        let html = std::str::from_utf8(&body).unwrap();
        assert!(html.contains(expected_text), "{path}");
        assert!(html.contains("window.pwned=true"), "{path}");
        assert!(!html.contains("<script data-injected>"), "{path}");
    }
}

#[tokio::test]
async fn reflog_query_accepts_declared_fields_and_rejects_unknown_or_duplicate_fields() {
    let (_directory, app) = test_app();

    for path in [
        "/api/v1/projects/demo/reflog",
        "/api/v1/projects/demo/reflog?limit=1",
        "/api/v1/projects/demo/reflog?ref_name=proposal%2Ffixture&after_event_id=0&limit=20",
    ] {
        let response = app
            .clone()
            .oneshot(
                request(path)
                    .header("x-synapse-local-token", "a".repeat(64))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK, "{path}");
    }

    for path in [
        "/api/v1/projects/demo/reflog?unknown=1",
        "/api/v1/projects/demo/reflog?limit=1&limit=2",
        "/api/v1/projects/demo/reflog?ref_name=refs%2Fone&ref_name=refs%2Ftwo",
        "/api/v1/projects/demo/reflog?after_event_id=01",
    ] {
        let response = app
            .clone()
            .oneshot(
                request(path)
                    .header("x-synapse-local-token", "a".repeat(64))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{path}");
        assert_eq!(
            response.headers().get(header::CONTENT_TYPE).unwrap(),
            "application/problem+json"
        );
    }
}

#[tokio::test]
async fn image_endpoint_sets_verified_media_headers_and_unknown_roles_are_not_found() {
    let (_directory, app, fixture) = test_app_with_creator("Demo project");
    let original = app
        .clone()
        .oneshot(
            request("/api/v1/projects/demo/creator-sessions/render-session/images/original")
                .header("x-synapse-local-token", "a".repeat(64))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(original.status(), StatusCode::OK);
    assert_eq!(
        original.headers().get(header::CONTENT_TYPE).unwrap(),
        "image/png"
    );
    assert_eq!(
        original.headers().get(header::CONTENT_DISPOSITION).unwrap(),
        "inline"
    );
    assert_eq!(
        original
            .headers()
            .get("x-synapse-blob-oid")
            .unwrap()
            .to_str()
            .unwrap(),
        fixture.original_oid.as_str()
    );
    let original_body = to_bytes(original.into_body(), 1024).await.unwrap();
    assert!(original_body.starts_with(b"\x89PNG\r\n\x1a\n"));

    let current = app
        .clone()
        .oneshot(
            request("/api/v1/projects/demo/creator-sessions/render-session/images/current")
                .header("x-synapse-local-token", "a".repeat(64))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(current.status(), StatusCode::OK);
    assert_eq!(
        current.headers().get(header::CONTENT_TYPE).unwrap(),
        "application/octet-stream"
    );
    assert_eq!(
        current.headers().get(header::CONTENT_DISPOSITION).unwrap(),
        "attachment; filename=\"render-session-current.bin\""
    );
    assert_eq!(
        current
            .headers()
            .get("x-synapse-blob-oid")
            .unwrap()
            .to_str()
            .unwrap(),
        fixture.current_oid.as_str()
    );

    let invalid_role = app
        .oneshot(
            request("/api/v1/projects/demo/creator-sessions/render-session/images/thumbnail")
                .header("x-synapse-local-token", "a".repeat(64))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(invalid_role.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        invalid_role.headers().get(header::CONTENT_TYPE).unwrap(),
        "application/problem+json"
    );
}

#[tokio::test]
async fn blocking_gates_bound_known_projects_and_route_unknown_projects_through_global_limit() {
    let known = BlockingGates::new(["demo".to_owned()]);
    let first = known.acquire(Some("demo")).await.unwrap();
    let second = known.acquire(Some("demo")).await.unwrap();
    assert_eq!(known.projects["demo"].available_permits(), 0);
    assert!(matches!(
        known.projects["demo"].clone().try_acquire_owned(),
        Err(tokio::sync::TryAcquireError::NoPermits)
    ));
    drop((first, second));
    assert_eq!(
        known.projects["demo"].available_permits(),
        MAX_BLOCKING_OPERATIONS_PER_PROJECT
    );

    let unknown = BlockingGates::new(["demo".to_owned()]);
    let mut permits = Vec::new();
    for _ in 0..MAX_BLOCKING_OPERATIONS {
        permits.push(unknown.acquire(Some("unknown")).await.unwrap());
    }
    assert_eq!(unknown.overall.available_permits(), 0);
    assert!(matches!(
        unknown.overall.clone().try_acquire_owned(),
        Err(tokio::sync::TryAcquireError::NoPermits)
    ));
    drop(permits);
    assert_eq!(unknown.overall.available_permits(), MAX_BLOCKING_OPERATIONS);
}

// Openapi contract route-parity coverage.
//
// Two complementary mechanisms cover every operation declared in
// `api/local/v1/openapi.json`:
//
//   1. Implemented-route parity (`checked`, asserted below): for every
//      operation NOT in `UNIMPLEMENTED_ARCHIVE_OPERATIONS`, a substituted
//      request must return neither 404 nor 405 — proving the route
//      exists and the method is wired, regardless of what status the
//      business logic itself returns.
//   2. Unimplemented-route 404 contract (`UNIMPLEMENTED_ARCHIVE_OPERATIONS`,
//      asserted below): currently empty because every documented operation is
//      wired. Future designed-but-not-yet-wired operations must be listed here
//      explicitly until their route is implemented.
//
// `startFsck` and `getOperation` both carry openapi's
// `x-synapse-implementation-slice: 7` tag too, but that tag is a
// compound "slice 7" label spanning the implemented fsck/job foundation,
// the now also-implemented read-only archive listing, archive export API, and
// archive restore API. Both routes are genuinely wired
// (`.route("/api/v1/projects/{project_key}/operations/fsck",
// post(api_start_fsck))` and `.route("/api/v1/operations/{operation_id}",
// get(api_operation))`, both above in this file's router construction),
// so this test checks them by `operationId`
// (`UNIMPLEMENTED_ARCHIVE_OPERATIONS`) rather than by the slice tag, and
// includes them in ordinary positive parity coverage below.
//
// Neither mechanism can check the inverse direction: a route registered
// on this axum `Router` but absent from the openapi document is not
// enumerable by reading the `Router` value at runtime (axum exposes no
// route-listing API), so a silent, undocumented router addition would
// not be caught here. That direction would require either a routing
// introspection facility this codebase does not have, or a
// hand-maintained inverse listing that itself could drift; the canary
// test below only proves 404 is distinguishable from a wired route, not
// that every wired route is documented.
const UNIMPLEMENTED_ARCHIVE_OPERATIONS: [&str; 0] = [];

#[tokio::test]
async fn every_documented_openapi_route_matches_its_implementation_status() {
    let spec: serde_json::Value = serde_json::from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../api/local/v1/openapi.json"
    )))
    .expect("api/local/v1/openapi.json is valid JSON");
    let paths = spec["paths"]
        .as_object()
        .expect("openapi document has a paths object");

    // `test_app_with_creator` publishes and adopts `render-session` as a
    // complete session, which the GET routes below substitute in for
    // `{session}` (proven to resolve by the existing read-path tests
    // above). The decisions route instead needs a still-pending review,
    // so a second, undecided session (`web-review`, from
    // `valid_creator_multipart`) is created separately below.
    let (_directory, app, _fixture) = test_app_with_creator("Parity project");

    let boundary = "parity-boundary";
    let begin_response = app
        .clone()
        .oneshot(unsafe_api_request(
            "/api/v1/projects/demo/creator-sessions",
            format!("multipart/form-data; boundary={boundary}"),
            Body::from(valid_creator_multipart(boundary)),
        ))
        .await
        .unwrap();
    assert_eq!(
        begin_response.status(),
        StatusCode::CREATED,
        "fixture setup: beginning a second creator session must succeed"
    );
    let begin_body = to_bytes(begin_response.into_body(), 2 * 1024 * 1024)
        .await
        .unwrap();
    let pending: serde_json::Value = serde_json::from_slice(&begin_body).unwrap();
    let review_id = pending["review_id"].as_str().unwrap().to_owned();

    // A real, currently-registered operation_id for the getOperation
    // substitution below: startFsck reserves the operation
    // synchronously (before the async worker spawns), so it is already
    // visible to an immediate getOperation poll, matching the
    // established pattern in
    // `bounded_fsck_is_confirmed_queued_polled_and_reflected_in_project_status`.
    let fsck_start = app
        .clone()
        .oneshot(unsafe_api_request(
            "/api/v1/projects/demo/operations/fsck",
            "application/json",
            Body::from(r#"{"confirm_project_key":"demo"}"#),
        ))
        .await
        .unwrap();
    assert_eq!(
        fsck_start.status(),
        StatusCode::ACCEPTED,
        "fixture setup: starting fsck for the getOperation substitution must succeed"
    );
    let fsck_start_body = to_bytes(fsck_start.into_body(), 64 * 1024).await.unwrap();
    let fsck_accepted: serde_json::Value = serde_json::from_slice(&fsck_start_body).unwrap();
    let fsck_operation_id = fsck_accepted["operation_id"].as_str().unwrap().to_owned();

    let mut skipped_unimplemented_archive = Vec::new();
    let mut checked = Vec::new();

    for (path_template, methods) in paths {
        let methods = methods
            .as_object()
            .expect("each openapi path entry is an object of methods");
        for (method, operation) in methods {
            let operation_id = operation["operationId"]
                .as_str()
                .expect("every openapi operation declares operationId");

            // The decisions route resolves its target session from the
            // path AND the body's review_id together; every other
            // {session} substitution below only needs a session that
            // resolves at all, so the already-complete `render-session`
            // fixture (proven to resolve by the read-path tests above)
            // is used for those.
            let session_value = if path_template.ends_with("/decisions") {
                "web-review"
            } else {
                "render-session"
            };
            let resolved_path = path_template
                .replace("{projectKey}", "demo")
                .replace("{session}", session_value)
                .replace("{role}", "original")
                .replace("{slug}", "inbox-candidate")
                .replace("{stageId}", &"a".repeat(64))
                .replace("{operationId}", &fsck_operation_id);
            let full_path = format!("/api/v1{resolved_path}");

            if UNIMPLEMENTED_ARCHIVE_OPERATIONS.contains(&operation_id) {
                // Positive assertion, not a mere skip: this operation
                // must currently 404, or the skip list itself is out of
                // date (see the module comment above for why this
                // matters).
                let response = match method.as_str() {
                    "get" => app
                        .clone()
                        .oneshot(
                            request(&full_path)
                                .header("x-synapse-local-token", "a".repeat(64))
                                .body(Body::empty())
                                .unwrap(),
                        )
                        .await
                        .unwrap(),
                    "post" => {
                        let body = serde_json::to_vec(&serde_json::json!({
                            "confirm_project_key": "demo",
                            "archive_name": "nightly"
                        }))
                        .unwrap();
                        app.clone()
                            .oneshot(unsafe_api_request(
                                &full_path,
                                "application/json",
                                Body::from(body),
                            ))
                            .await
                            .unwrap()
                    }
                    other => panic!(
                        "unhandled unimplemented-archive-operation method {other} for \
                         {path_template}; add a substitution branch above"
                    ),
                };
                assert_eq!(
                    response.status(),
                    StatusCode::NOT_FOUND,
                    "{} {full_path} (openapi operationId {operation_id:?}) is listed in \
                     UNIMPLEMENTED_ARCHIVE_OPERATIONS but did not return 404: either it has \
                     been implemented (move it into positive parity coverage above and \
                     remove it from the skip list) or something else changed",
                    method.to_uppercase()
                );
                skipped_unimplemented_archive.push(format!(
                    "{} {path_template} ({operation_id})",
                    method.to_uppercase()
                ));
                continue;
            }

            let response = match method.as_str() {
                "get" => app
                    .clone()
                    .oneshot(
                        request(&full_path)
                            .header("x-synapse-local-token", "a".repeat(64))
                            .body(Body::empty())
                            .unwrap(),
                    )
                    .await
                    .unwrap(),
                "post" if resolved_path.ends_with("/creator-sessions") => {
                    // beginCreatorSession: a fresh session name (not
                    // `render-session` or `web-review`, both already
                    // used above) avoids a duplicate-session business
                    // error standing in for what this assertion checks.
                    let boundary = "parity-route-boundary";
                    let body = multipart_body(
                        boundary,
                        &[
                            (
                                "session",
                                "text/plain; charset=utf-8",
                                b"parity-route-session",
                            ),
                            (
                                "subject_label",
                                "text/plain; charset=utf-8",
                                b"Route parity fixture",
                            ),
                            (
                                "creator_name",
                                "text/plain; charset=utf-8",
                                b"Parity tester",
                            ),
                            (
                                "original_image",
                                "application/octet-stream",
                                b"\x89PNG\r\n\x1a\nparity-original",
                            ),
                            (
                                "current_image",
                                "application/octet-stream",
                                b"<svg xmlns='http://www.w3.org/2000/svg'><rect/></svg>",
                            ),
                            (
                                "ai_output",
                                "application/octet-stream",
                                b"GIF89aparity-ai-output",
                            ),
                        ],
                    );
                    app.clone()
                        .oneshot(unsafe_api_request(
                            &full_path,
                            format!("multipart/form-data; boundary={boundary}"),
                            Body::from(body),
                        ))
                        .await
                        .unwrap()
                }
                "post" if resolved_path.ends_with("/derivations") => app.clone().oneshot(unsafe_api_request(&full_path, "multipart/form-data; boundary=empty", Body::from("--empty--\r\n"))).await.unwrap(),
                "post" if resolved_path.ends_with("/presentation-sidecars") => app.clone().oneshot(unsafe_api_request(&full_path, "application/json", Body::from(r#"{"session":"render-session"}"#))).await.unwrap(),
                "post" if resolved_path.ends_with("/stages") => app.clone().oneshot(unsafe_api_request(&full_path, "application/json", Body::from("{}"))).await.unwrap(),
                "delete" if resolved_path.contains("/import-inbox/stages/") => app
                    .clone()
                    .oneshot(
                        request(&full_path)
                            .method("DELETE")
                            .header("x-synapse-local-token", "a".repeat(64))
                            .header(ORIGIN, "http://127.0.0.1:43123")
                            .header("sec-fetch-site", "same-origin")
                            .body(Body::empty())
                            .unwrap(),
                    )
                    .await
                    .unwrap(),
                "post" if resolved_path.ends_with("/decisions") => {
                    let decision_body = serde_json::to_vec(&serde_json::json!({
                        "review_id": review_id,
                        "disposition": "adopt",
                        "rationale": "Openapi route-parity check."
                    }))
                    .unwrap();
                    app.clone()
                        .oneshot(unsafe_api_request(
                            &full_path,
                            "application/json",
                            Body::from(decision_body),
                        ))
                        .await
                        .unwrap()
                }
                "post" if resolved_path.ends_with("/operations/fsck") => {
                    // startFsck: reuses the confirmation body already
                    // proven valid by the fixture-setup call above; a
                    // second, independent start is fine (each call
                    // reserves its own operation_id).
                    let body = r#"{"confirm_project_key":"demo"}"#;
                    app.clone()
                        .oneshot(unsafe_api_request(
                            &full_path,
                            "application/json",
                            Body::from(body),
                        ))
                        .await
                        .unwrap()
                }
                "post" if resolved_path.ends_with("/archive-exports") => app
                    .clone()
                    .oneshot(unsafe_api_request(
                        &full_path,
                        "application/json",
                        Body::from(r#"{"archive_name":"nightly","confirm_project_key":"demo"}"#),
                    ))
                    .await
                    .unwrap(),
                "post" if resolved_path.ends_with("/archive-restores") => app
                    .clone()
                    .oneshot(unsafe_api_request(
                        &full_path,
                        "application/json",
                        Body::from(
                            r#"{"archive_name":"missing","confirm_target_project_key":"demo","confirm_empty_target":true}"#,
                        ),
                    ))
                    .await
                    .unwrap(),
                "post" if resolved_path.ends_with("/reuse") => app
                    .clone()
                    .oneshot(unsafe_api_request(
                        &full_path,
                        "application/json",
                        Body::from(r#"{"confirmation_id":"0000000000000000000000000000000000000000000000000000000000000000","session":"reuse-check","creator_name":"Creator","subject_label":"Subject"}"#),
                    ))
                    .await
                    .unwrap(),
                other => panic!(
                    "unhandled implemented-operation method {other} for {path_template}; \
                     add a substitution branch above"
                ),
            };

            assert_ne!(
                response.status(),
                StatusCode::NOT_FOUND,
                "{} {full_path} (openapi operationId {operation_id:?}) returned 404: the \
                 route is documented but not wired into the router",
                method.to_uppercase()
            );
            assert_ne!(
                response.status(),
                StatusCode::METHOD_NOT_ALLOWED,
                "{} {full_path} (openapi operationId {operation_id:?}) returned 405: the \
                 path exists but this method is not wired",
                method.to_uppercase()
            );
            checked.push(format!(
                "{} {full_path} ({operation_id})",
                method.to_uppercase()
            ));
        }
    }

    // Sanity bounds so a change to openapi.json's paths silently
    // shrinking the enumerated set (e.g. an accidental truncation)
    // would fail loudly instead of this test quietly checking nothing.
    assert_eq!(
        checked.len(),
        27,
        "expected 27 implemented operations, checked: {checked:?}"
    );
    assert_eq!(
        skipped_unimplemented_archive.len(),
        UNIMPLEMENTED_ARCHIVE_OPERATIONS.len(),
        "expected exactly the {} UNIMPLEMENTED_ARCHIVE_OPERATIONS entries, found: \
         {skipped_unimplemented_archive:?}",
        UNIMPLEMENTED_ARCHIVE_OPERATIONS.len()
    );
}

#[tokio::test]
async fn unregistered_api_path_returns_404_not_403_or_405() {
    // Canary for the route-parity test above: confirms an unregistered
    // path is distinguishable as 404 (not swallowed by the security
    // middleware as 403, nor reported as 405) when the request already
    // satisfies the local browser security policy.
    let (_directory, app) = test_app();
    let response = app
        .oneshot(
            request("/api/v1/nonexistent")
                .header("x-synapse-local-token", "a".repeat(64))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

#[test]
fn list_archives_manifest_fixture_checksum_is_correct() {
    // Guards the hand-computed constant above against a silent copy/paste
    // error: recomputes SHA-256 over the exact fixture bytes with the same
    // minimal algorithm Core's `sha256_hex` wraps, independent of any
    // synapse-core dependency.
    assert_eq!(
        sha256_hex_for_test(EMPTY_ARCHIVE_MANIFEST_BYTES),
        EMPTY_ARCHIVE_MANIFEST_CHECKSUM
    );
}

#[test]
fn list_archives_bad_oid_manifest_fixture_checksum_is_correct() {
    // Same guard as above, for the checksum-valid-but-bad-OID fixture.
    assert_eq!(
        sha256_hex_for_test(BAD_OID_ARCHIVE_MANIFEST_BYTES),
        BAD_OID_ARCHIVE_MANIFEST_CHECKSUM
    );
}

/// Minimal self-contained SHA-256 (FIPS 180-4), used only to independently
/// verify the hand-computed manifest fixture checksum above without adding a
/// `sha2` dev-dependency to this crate.
fn sha256_hex_for_test(input: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let mut message = input.to_vec();
    let bit_len = (input.len() as u64) * 8;
    message.push(0x80);
    while message.len() % 64 != 56 {
        message.push(0);
    }
    message.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in message.chunks(64) {
        let mut w = [0_u32; 64];
        for (index, word) in chunk.chunks(4).enumerate() {
            w[index] = u32::from_be_bytes([word[0], word[1], word[2], word[3]]);
        }
        for index in 16..64 {
            let s0 = w[index - 15].rotate_right(7)
                ^ w[index - 15].rotate_right(18)
                ^ (w[index - 15] >> 3);
            let s1 = w[index - 2].rotate_right(17)
                ^ w[index - 2].rotate_right(19)
                ^ (w[index - 2] >> 10);
            w[index] = w[index - 16]
                .wrapping_add(s0)
                .wrapping_add(w[index - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for index in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[index])
                .wrapping_add(w[index]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }
    h.iter().map(|word| format!("{word:08x}")).collect()
}

#[tokio::test]
async fn get_archives_reports_valid_invalid_and_staging_or_unknown() {
    let (_directory, app, _archive_root) = test_app_with_archive_root();
    let response = app
        .oneshot(
            request("/api/v1/archives")
                .header("x-synapse-local-token", "a".repeat(64))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.headers().get(CONTENT_TYPE).unwrap(),
        "application/json"
    );
    let body = to_bytes(response.into_body(), 64 * 1024).await.unwrap();
    let list: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let archives = list["archives"].as_array().unwrap();
    assert_eq!(archives.len(), 3);
    assert_eq!(archives[0]["archive_name"], "aaa-valid");
    assert_eq!(archives[0]["state"], "valid");
    assert_eq!(
        archives[0]["manifest_checksum"],
        EMPTY_ARCHIVE_MANIFEST_CHECKSUM
    );
    assert_eq!(archives[1]["archive_name"], "bbb-invalid");
    assert_eq!(archives[1]["state"], "invalid");
    assert_eq!(archives[1]["manifest_checksum"], serde_json::Value::Null);
    assert_eq!(archives[2]["archive_name"], "ccc-staging");
    assert_eq!(archives[2]["state"], "staging_or_unknown");
    assert_eq!(archives[2]["manifest_checksum"], serde_json::Value::Null);
}

/// A manifest that checksum-verifies and parses as JSON, but whose sole
/// object row has a structurally invalid OID, must be reported `invalid`
/// (a confirmed structural violation `ArchiveManifest::validate` rejects)
/// rather than `staging_or_unknown` (reserved for archives that could not
/// even be read/parsed/checksum-verified, e.g. mid-export staging).
#[tokio::test]
async fn get_archives_reports_bad_oid_manifest_as_invalid() {
    let (_directory, app) = test_app_with_bad_oid_archive();
    let response = app
        .oneshot(
            request("/api/v1/archives")
                .header("x-synapse-local-token", "a".repeat(64))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), 64 * 1024).await.unwrap();
    let list: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let archives = list["archives"].as_array().unwrap();
    assert_eq!(archives.len(), 1);
    assert_eq!(archives[0]["archive_name"], "ddd-bad-oid");
    assert_eq!(archives[0]["state"], "invalid");
    assert_eq!(archives[0]["manifest_checksum"], serde_json::Value::Null);
}

#[tokio::test]
async fn get_archives_without_a_configured_root_is_an_empty_200() {
    let (_directory, app) = test_app();
    let response = app
        .oneshot(
            request("/api/v1/archives")
                .header("x-synapse-local-token", "a".repeat(64))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), 64 * 1024).await.unwrap();
    let list: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(list, serde_json::json!({"archives": []}));
}

#[tokio::test]
async fn index_page_renders_a_bounded_archives_section() {
    let (_directory, app, archive_root) = test_app_with_archive_root();
    let page = app
        .clone()
        .oneshot(request("/").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(page.status(), StatusCode::OK);
    let page = to_bytes(page.into_body(), 2 * 1024 * 1024).await.unwrap();
    let page = std::str::from_utf8(&page).unwrap();
    assert!(page.contains(">アーカイブ</h2>"));
    assert!(page.contains("aaa-valid"));
    assert!(page.contains("bbb-invalid"));
    assert!(page.contains("ccc-staging"));
    // Each state badge is a localized label; the API keeps the state code.
    assert!(page.contains("data-tone=\"success\">目録は正常</span>"));
    assert!(page.contains("data-tone=\"danger\">目録に問題あり</span>"));
    assert!(page.contains("data-tone=\"warning\">作成途中または不明</span>"));
    assert!(!page.contains(">valid</span>"));
    assert!(!page.contains(">invalid</span>"));
    assert!(
        !page.contains(archive_root.to_str().unwrap()),
        "the rendered dashboard must never leak the server-owned archive root path"
    );

    let page = app
        .oneshot(
            request("/")
                .header(header::COOKIE, "synapse_local_lang=en")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(page.status(), StatusCode::OK);
    let page = to_bytes(page.into_body(), 2 * 1024 * 1024).await.unwrap();
    let page = std::str::from_utf8(&page).unwrap();
    assert!(page.contains("data-tone=\"success\">valid</span>"));
    assert!(page.contains("data-tone=\"danger\">invalid</span>"));
    assert!(page.contains("data-tone=\"warning\">Being written or unknown</span>"));
}

#[tokio::test]
async fn index_page_renders_an_empty_archives_state_without_a_configured_root() {
    let (_directory, app) = test_app();
    let page = app
        .oneshot(request("/").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(page.status(), StatusCode::OK);
    let page = to_bytes(page.into_body(), 2 * 1024 * 1024).await.unwrap();
    let page = std::str::from_utf8(&page).unwrap();
    assert!(page.contains("表示できるアーカイブがありません"));
}

/// If the server-owned archive root becomes unreadable after startup (here,
/// removed out from under a configured `--archive-root`), the dashboard must
/// still return `200` with every other section intact: archive listing
/// degrades independently of the rest of the page into an inline notice in
/// the archives section, rather than turning the whole dashboard into a page
/// failure. See the `run_dashboard`/`index_page` "Archive listing degrades
/// independently of the project dashboard" comment in `handlers.rs`.
#[tokio::test]
async fn index_page_degrades_the_archives_section_when_the_archive_root_is_unreadable() {
    let (_directory, app, archive_root) = test_app_with_archive_root();
    fs::remove_dir_all(&archive_root).unwrap();

    let page = app
        .oneshot(request("/").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(page.status(), StatusCode::OK);
    let page = to_bytes(page.into_body(), 2 * 1024 * 1024).await.unwrap();
    let page = std::str::from_utf8(&page).unwrap();

    // The archives section renders its inline failure notice instead of any
    // archive card or the empty-root state.
    assert!(page.contains("アーカイブの一覧を読み込めません"));
    assert!(!page.contains("aaa-valid"));
    assert!(!page.contains("表示できるarchiveがありません"));

    // The rest of the dashboard, in particular the unrelated projects
    // section, still renders normally.
    assert!(page.contains("プロジェクト"));
    assert!(page.contains("Demo project"));
}

#[tokio::test]
async fn confirmed_source_images_use_header_and_preserve_exact_bytes() {
    let (_directory, app, fixture) = test_app_with_creator("Source preview");
    let preview = app
        .clone()
        .oneshot(
            request("/api/v1/projects/demo/creator-sessions/render-session/derivations")
                .header("x-synapse-local-token", "a".repeat(64))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(preview.status(), StatusCode::OK);
    let preview: serde_json::Value =
        serde_json::from_slice(&to_bytes(preview.into_body(), 65536).await.unwrap()).unwrap();
    let id = preview["confirmation_id"].as_str().unwrap();
    for (role, oid, bytes) in [
        (
            "original",
            fixture.original_oid,
            b"\x89PNG\r\n\x1a\nhttp-original".as_slice(),
        ),
        (
            "current",
            fixture.current_oid,
            b"<svg xmlns='http://www.w3.org/2000/svg'><rect/></svg>".as_slice(),
        ),
    ] {
        let path = format!("/api/v1/projects/demo/creator-sessions/render-session/images/{role}");
        let response = app
            .clone()
            .oneshot(
                request(&path)
                    .header("x-synapse-local-token", "a".repeat(64))
                    .header("x-synapse-source-confirmation", id)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()["x-synapse-blob-oid"], oid);
        assert_eq!(
            to_bytes(response.into_body(), 65536)
                .await
                .unwrap()
                .as_ref(),
            bytes
        );
        let denied = app
            .clone()
            .oneshot(
                request(&path)
                    .header("x-synapse-source-confirmation", id)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(denied.status(), StatusCode::FORBIDDEN);
        let duplicate = app
            .clone()
            .oneshot(
                request(&path)
                    .header("x-synapse-local-token", "a".repeat(64))
                    .header("x-synapse-source-confirmation", id)
                    .header("x-synapse-source-confirmation", id)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(duplicate.status(), StatusCode::BAD_REQUEST);
    }
    let denied = app
        .oneshot(
            request("/api/v1/projects/demo/creator-sessions/render-session/images/ai-output")
                .header("x-synapse-local-token", "a".repeat(64))
                .header("x-synapse-source-confirmation", id)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(denied.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn authenticated_reuse_preview_and_begin_support_interrupted_and_deferred_sources() {
    // A restart-interrupted proposal is usable only through a fresh
    // confirmation, and all three recorded roles are readable through the
    // authenticated preview route before a new review begins.
    let (_directory, app, interrupted) = test_app_with_incomplete();
    let preview_response = app
        .clone()
        .oneshot(
            request("/api/v1/projects/demo/creator-sessions/incomplete-session/reuse")
                .header("x-synapse-local-token", "a".repeat(64))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(preview_response.status(), StatusCode::OK);
    let preview: serde_json::Value = serde_json::from_slice(
        &to_bytes(preview_response.into_body(), 64 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(preview["source"]["kind"], "interrupted_pending");
    assert_eq!(
        preview["source"]["proposal_head"],
        interrupted.proposal_head
    );
    assert_eq!(
        preview["source"]["decision_head"],
        interrupted.decision_head
    );
    let confirmation_id = preview["confirmation_id"].as_str().unwrap();
    for role in ["original", "current", "ai-output"] {
        let response = app
            .clone()
            .oneshot(
                request(&format!(
                    "/api/v1/projects/demo/creator-sessions/incomplete-session/images/{role}"
                ))
                .header("x-synapse-local-token", "a".repeat(64))
                .header("x-synapse-source-confirmation", confirmation_id)
                .body(Body::empty())
                .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK, "{role}");
        assert!(
            !to_bytes(response.into_body(), 64 * 1024)
                .await
                .unwrap()
                .is_empty()
        );
    }
    let created = app
        .clone()
        .oneshot(unsafe_api_request(
            "/api/v1/projects/demo/creator-sessions/incomplete-session/reuse",
            "application/json",
            Body::from(
                serde_json::to_vec(&serde_json::json!({
                    "confirmation_id": confirmation_id,
                    "session": "interrupted-again",
                    "creator_name": "Test creator",
                    "subject_label": "Incomplete HTTP fixture"
                }))
                .unwrap(),
            ),
        ))
        .await
        .unwrap();
    assert_eq!(created.status(), StatusCode::CREATED);
    let created: serde_json::Value =
        serde_json::from_slice(&to_bytes(created.into_body(), 64 * 1024).await.unwrap()).unwrap();
    assert_eq!(created["state"], "pending_review");
    assert_eq!(created["reuse_source"]["kind"], "interrupted_pending");

    // A completed Defer uses the same endpoint, but remains a distinct source
    // kind and still exposes the exact three recorded roles.
    let (_directory, app) = test_app();
    let boundary = "reuse-defer-boundary";
    let upload = app
        .clone()
        .oneshot(unsafe_api_request(
            "/api/v1/projects/demo/creator-sessions",
            format!("multipart/form-data; boundary={boundary}"),
            Body::from(valid_creator_multipart(boundary)),
        ))
        .await
        .unwrap();
    let pending: serde_json::Value =
        serde_json::from_slice(&to_bytes(upload.into_body(), 64 * 1024).await.unwrap()).unwrap();
    let decided = app
        .clone()
        .oneshot(unsafe_api_request(
            "/api/v1/projects/demo/creator-sessions/web-review/decisions",
            "application/json",
            Body::from(
                serde_json::to_vec(&serde_json::json!({
                    "review_id": pending["review_id"],
                    "disposition": "defer",
                    "rationale": "Need another review."
                }))
                .unwrap(),
            ),
        ))
        .await
        .unwrap();
    assert_eq!(decided.status(), StatusCode::OK);
    let preview_response = app
        .clone()
        .oneshot(
            request("/api/v1/projects/demo/creator-sessions/web-review/reuse")
                .header("x-synapse-local-token", "a".repeat(64))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(preview_response.status(), StatusCode::OK);
    let preview: serde_json::Value = serde_json::from_slice(
        &to_bytes(preview_response.into_body(), 64 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(preview["source"]["kind"], "deferred_rereview");
    assert_eq!(preview["deferred_rationale"], "Need another review.");
    let confirmation_id = preview["confirmation_id"].as_str().unwrap();
    for role in ["original", "current", "ai-output"] {
        let response = app
            .clone()
            .oneshot(
                request(&format!(
                    "/api/v1/projects/demo/creator-sessions/web-review/images/{role}"
                ))
                .header("x-synapse-local-token", "a".repeat(64))
                .header("x-synapse-source-confirmation", confirmation_id)
                .body(Body::empty())
                .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK, "{role}");
    }
    let created = app
        .oneshot(unsafe_api_request(
            "/api/v1/projects/demo/creator-sessions/web-review/reuse",
            "application/json",
            Body::from(
                serde_json::to_vec(&serde_json::json!({
                    "confirmation_id": confirmation_id,
                    "session": "deferred-again",
                    "creator_name": "HTTP creator",
                    "subject_label": "Web transport fixture"
                }))
                .unwrap(),
            ),
        ))
        .await
        .unwrap();
    assert_eq!(created.status(), StatusCode::CREATED);
}

#[test]
fn recorded_times_show_utc_seconds_and_keep_the_exact_value() {
    use crate::views::TimeView;
    let view = TimeView::from_recorded("2026-09-30T15:22:45.977791600Z");
    assert_eq!(view.datetime, "2026-09-30T15:22:45.977Z");
    assert_eq!(view.text, "2026-09-30 15:22:45 UTC");
    assert_eq!(view.exact, "2026-09-30T15:22:45.977791600Z");
    assert_eq!(
        TimeView::from_recorded("2026-09-30T15:22:45Z").datetime,
        "2026-09-30T15:22:45Z"
    );
    assert_eq!(
        TimeView::from_recorded("2026-09-30T15:22:45.5Z").datetime,
        "2026-09-30T15:22:45.500Z"
    );
    for value in [
        "yesterday",
        "2026-09-30T15:22:45.Z",
        "2026-09-30T15:22:45+09:00",
        "2026-09-30 15:22:45Z",
        "",
    ] {
        let view = TimeView::from_recorded(value);
        assert!(view.datetime.is_empty(), "{value:?}");
        assert_eq!(view.text, value);
    }
}

#[tokio::test]
async fn ready_inbox_candidates_are_announced_on_the_session_list() {
    let (directory, app) = test_app_with_import_root();
    let page = |path: &'static str| {
        let app = app.clone();
        async move {
            let response = app
                .oneshot(request(path).body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK, "{path}");
            let body = to_bytes(response.into_body(), 2 * 1024 * 1024)
                .await
                .unwrap();
            String::from_utf8(body.to_vec()).unwrap()
        }
    };
    let before = page("/projects/demo").await;
    assert!(!before.contains("data-inbox-ready-count"));
    assert!(!before.contains("data-inbox-ready-notice"));

    for name in ["original", "current", "output"] {
        fs::write(directory.0.join(name), name.as_bytes()).unwrap();
    }
    synapse_creator::put_import_inbox_candidate(&synapse_creator::ImportInboxCandidate {
        inbox_root: &directory.0.join("inbox"),
        slug: "agent-candidate",
        original: &directory.0.join("original"),
        current: &directory.0.join("current"),
        ai_output: &directory.0.join("output"),
        subject_label: "Agent subject",
        creator_name: "Agent",
        generation_note: None,
    })
    .unwrap();
    let after = page("/projects/demo").await;
    assert!(after.contains("<span class=\"badge\" data-inbox-ready-count>1 件</span>"));
    assert!(after.contains("data-inbox-ready-notice><a href=\"/projects/demo/import\">"));

    // Every project page shares the navigation and marks only its own link.
    for (path, current) in [
        ("/projects/demo/import", "取り込む"),
        ("/projects/demo/maintenance", "管理"),
        ("/projects/demo/history", "履歴"),
    ] {
        let html = page(path).await;
        let subnav = html
            .split("<nav class=\"subnav\"")
            .nth(1)
            .and_then(|rest| rest.split("</nav>").next())
            .unwrap();
        assert!(
            subnav.contains(&format!("aria-current=\"page\">{current}")),
            "{path}"
        );
        assert_eq!(subnav.matches("aria-current=\"page\"").count(), 1, "{path}");
        // The breadcrumb ends at the page, under a link back to the session list.
        assert!(
            html.contains(&format!("<li><a href=\"/projects/demo\">Demo project</a></li><li aria-current=\"page\">{current}</li>")),
            "{path}"
        );
    }
    let history = page("/projects/demo/history").await;
    assert!(history.contains("Ref snapshot <code>"));
    assert!(!page("/projects/demo").await.contains("Ref snapshot <code>"));

    // Once the candidate is imported under its suggested name, it no longer
    // counts as waiting, although the inbox directory is unchanged.
    run_creator_session(&CreatorRunOptions {
        repository: directory.0.join("repository"),
        session: "inbox-agent-candidate".into(),
        original_image: directory.0.join("original"),
        current_image: directory.0.join("current"),
        ai_output: directory.0.join("output"),
        subject_label: "Agent subject".into(),
        creator_name: "Agent".into(),
        disposition: CreatorDisposition::Adopt,
        rationale: None,
    })
    .unwrap();
    assert!(
        directory
            .0
            .join("inbox/agent-candidate/manifest.json")
            .exists()
    );
    let imported = page("/projects/demo").await;
    assert!(!imported.contains("data-inbox-ready-count"));
    assert!(!imported.contains("data-inbox-ready-notice"));
}

/// Text a reader sees before opening any "Technical details" block: the page
/// without those blocks, tags, or attribute values.
fn text_outside_technical_details(html: &str) -> String {
    const OPEN: &str = "<details class=\"technical-details\">";
    let mut rest = html;
    let mut kept = String::new();
    while let Some(start) = rest.find(OPEN) {
        kept.push_str(&rest[..start]);
        let end = rest[start..]
            .find("</details>")
            .expect("technical details are closed");
        rest = &rest[start + end + "</details>".len()..];
    }
    kept.push_str(rest);
    let mut text = String::new();
    let mut in_tag = false;
    for character in kept.chars() {
        match character {
            '<' => in_tag = true,
            '>' => {
                in_tag = false;
                text.push(' ');
            }
            _ if !in_tag => text.push(character),
            _ => {}
        }
    }
    text
}

#[tokio::test]
async fn technical_identifiers_are_collapsed_and_limits_stay_visible() {
    let (_directory, app, _fixture) = test_app_with_creator("Demo project");
    let page = |path: String, lang: &'static str| {
        let app = app.clone();
        async move {
            let response = app
                .oneshot(
                    request(&path)
                        .header(header::COOKIE, format!("synapse_local_lang={lang}"))
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK, "{path}");
            let body = to_bytes(response.into_body(), 4 * 1024 * 1024)
                .await
                .unwrap();
            String::from_utf8(body.to_vec()).unwrap()
        }
    };
    for (lang, limits) in [
        (
            "ja",
            [
                "ファイルの内容を比べた結果で、見た目の比較ではありません。",
                "対象と作成者は記録時に入力された表示名で、本人性の証明ではありません。",
                "理由は記録されたテキストで、その内容が正しいことは確認していません。",
                "Deferも含め、記録後にこのセッションの判断を変更・再開する機能はありません。",
            ],
        ),
        (
            "en",
            [
                "This compares file contents; it is not a visual comparison.",
                "The subject and creator are display names entered when recording and do not prove identity.",
                "The rationale is recorded text; its content has not been checked for correctness.",
                "A recorded decision cannot be changed or reopened in this session.",
            ],
        ),
    ] {
        let html = page(
            "/projects/demo/creator-sessions/render-session".to_owned(),
            lang,
        )
        .await;
        let visible = text_outside_technical_details(&html);
        // Every identifier and protocol value is still on the page, but only
        // inside a closed "Technical details" block.
        assert!(html.contains("blob:sg-oid-v1:sha256:"), "{lang}");
        assert!(
            html.contains("synapsegit.observation.byte-identity"),
            "{lang}"
        );
        assert!(!html.contains("<details class=\"technical-details\" open"));
        for technical in ["sg-oid-v1", "sha256:", "synapsegit.observation"] {
            assert!(!visible.contains(technical), "{lang}: {technical}");
        }
        // The limits of what a record proves are never collapsed.
        for limit in limits {
            assert!(visible.contains(limit), "{lang}: {limit}");
        }

        let sessions = page("/projects/demo".to_owned(), lang).await;
        // The list shows shortened heads, such as `commit:sg-oid-v1…`.
        assert!(sessions.contains("sg-oid-v1"), "{lang}");
        assert!(
            !text_outside_technical_details(&sessions).contains("sg-oid-v1"),
            "{lang}"
        );

        let import =
            text_outside_technical_details(&page("/projects/demo/import".to_owned(), lang).await);
        for statement in match lang {
            "ja" => [
                "AI outputはこのアプリが作ったものではありません",
                "外部へは送信しません。",
            ],
            _ => [
                "This app did not make the AI output",
                "Nothing is sent elsewhere.",
            ],
        } {
            assert!(import.contains(statement), "{lang}: {statement}");
        }
        for jargon in ["staging", "caller-supplied", "process-local"] {
            assert!(!import.contains(jargon), "{lang}: {jargon}");
        }
    }
}

#[tokio::test]
async fn generation_tool_and_model_stay_outside_the_collapsed_prompt_and_intent() {
    let (_directory, app, _fixture) = test_app_with_creator("Demo project");
    let page = |path: &'static str, lang: &'static str| {
        let app = app.clone();
        async move {
            let response = app
                .oneshot(
                    request(path)
                        .header(header::COOKIE, format!("synapse_local_lang={lang}"))
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK, "{path}");
            let body = to_bytes(response.into_body(), 4 * 1024 * 1024)
                .await
                .unwrap();
            String::from_utf8(body.to_vec()).unwrap()
        }
    };
    for lang in ["ja", "en"] {
        let m = crate::i18n::Locale::from_code(lang).unwrap().messages();
        for path in [
            "/projects/demo/import",
            "/projects/demo/creator-sessions/render-session/derive",
        ] {
            let html = page(path, lang).await;
            let start = html
                .find("<fieldset class=\"card generation-note\"")
                .expect("generation note group");
            let end = start + html[start..].find("</fieldset>").expect("closed group");
            let group = &html[start..end];
            let (visible, collapsed) = group.split_once("<details>").expect("collapsed part");
            // Tool and model are offered together without opening anything;
            // only prompt and intent stay collapsed.
            for name in ["generation_tool", "generation_model"] {
                assert!(
                    visible.contains(&format!("name=\"{name}\"")),
                    "{lang} {path}"
                );
                assert!(
                    !collapsed.contains(&format!("name=\"{name}\"")),
                    "{lang} {path}"
                );
            }
            for name in ["generation_prompt", "generation_intent"] {
                assert!(
                    collapsed.contains(&format!("name=\"{name}\"")),
                    "{lang} {path}"
                );
            }
            assert!(!group.contains(" required"), "{lang} {path}");
            for text in [
                m.note.heading,
                m.note.tool_label,
                m.note.tool_hint,
                m.note.model_label,
                m.note.model_hint,
                m.note.unknown_hint,
            ] {
                assert!(visible.contains(text), "{lang} {path}: {text}");
            }
            assert!(collapsed.contains(&format!("<summary>{}</summary>", m.note.details_summary)));
            // Every description a field points to exists in the same group.
            for described in group.split("aria-describedby=\"").skip(1) {
                for id in described[..described.find('"').unwrap()].split(' ') {
                    assert!(
                        group.contains(&format!("id=\"{id}\"")),
                        "{lang} {path}: {id}"
                    );
                }
            }
            assert!(visible.contains(
                "aria-describedby=\"generation-model-hint generation-source-unknown generation-model-count\""
            ));
            if lang == "ja" {
                assert_no_application_english(&html);
            }
        }
    }
}

#[tokio::test]
async fn interrupted_session_page_shows_the_generation_note_its_proposal_recorded() {
    let note = synapse_creator::CreatorGenerationNote {
        tool: "Interrupted tool".into(),
        model: "Interrupted model".into(),
        prompt: "Keep the evening light".into(),
        intent: "Compare the outline".into(),
    };
    let (_directory, app, _) = test_app_with_incomplete_note(Some(&note));
    for (cookie, incomplete, no_note) in [
        (
            "synapse_local_lang=ja",
            "セッションは未完了です",
            "生成メモなし",
        ),
        (
            "synapse_local_lang=en",
            "This session is incomplete",
            "No generation note",
        ),
    ] {
        let response = app
            .clone()
            .oneshot(
                request("/projects/demo/creator-sessions/incomplete-session")
                    .header(header::COOKIE, cookie)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = to_bytes(response.into_body(), 4 * 1024 * 1024)
            .await
            .unwrap();
        let page = std::str::from_utf8(&body).unwrap();
        assert!(page.contains(incomplete), "{cookie}");
        assert!(page.contains("data-generation-note"), "{cookie}");
        for value in [
            "Interrupted tool",
            "Interrupted model",
            "Keep the evening light",
            "Compare the outline",
        ] {
            assert!(page.contains(value), "{cookie}: {value}");
        }
        assert!(!page.contains(no_note), "{cookie}");
    }

    // The note stays out of the JSON session API, whose shape is unchanged.
    let api = app
        .clone()
        .oneshot(
            request("/api/v1/projects/demo/creator-sessions/incomplete-session")
                .header("x-synapse-local-token", "a".repeat(64))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(api.status(), StatusCode::OK);
    let api = to_bytes(api.into_body(), 64 * 1024).await.unwrap();
    let api = std::str::from_utf8(&api).unwrap();
    assert!(api.contains(r#""state":"incomplete""#), "{api}");
    for value in [
        "Interrupted tool",
        "Interrupted model",
        "Keep the evening light",
        "Compare the outline",
        "generation_note",
    ] {
        assert!(!api.contains(value), "{value}");
    }

    // The re-review confirmation reads the same record and shows the same note.
    let reuse = app
        .oneshot(
            request("/projects/demo/creator-sessions/incomplete-session/reuse")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(reuse.status(), StatusCode::OK);
    let reuse = to_bytes(reuse.into_body(), 4 * 1024 * 1024).await.unwrap();
    assert!(
        std::str::from_utf8(&reuse)
            .unwrap()
            .contains("Keep the evening light")
    );
}

#[test]
fn incomplete_page_says_no_note_only_after_reading_the_recorded_proposal() {
    use askama::Template as _;

    let read = |unavailable| synapse_local_service::CreatorReuseReferenceContext {
        kind: "interrupted_pending".into(),
        unavailable,
        deferred_rationale: None,
        generation_note: None,
        annotations: None,
    };
    for locale in crate::i18n::Locale::ALL {
        let m = locale.messages();
        let (no_note, could_not_load) = if locale.is_ja() {
            ("生成メモなし", "生成メモを取得できませんでした。")
        } else {
            (
                "No generation note",
                "The generation note could not be loaded.",
            )
        };
        // A failed read and a missing read are both unknown, never "no note".
        // Only a completed read that found nothing may say so.
        for (recorded, expected, absent) in [
            (Some(read(true)), could_not_load, no_note),
            (None, could_not_load, no_note),
            (Some(read(false)), no_note, could_not_load),
        ] {
            let detail = synapse_local_service::CreatorSessionDetail::Incomplete(Box::new(
                synapse_local_service::IncompleteCreatorSession {
                    state: synapse_local_service::IncompleteState::Incomplete,
                    snapshot: synapse_local_service::SnapshotContext {
                        watermark: "sha256:00".into(),
                        ref_count: 2,
                        projection_source_fingerprint: None,
                    },
                    session: "interrupted".into(),
                    recovery_supported: true,
                    reuse_source: None,
                    diagnostic: String::new(),
                },
            ));
            let case = format!("{}: {recorded:?}", locale.code());
            let view = crate::views::SessionPageView::new(
                m,
                "demo",
                "interrupted",
                detail,
                None,
                recorded,
            );
            let html = crate::templates::SessionTemplate::from_view(
                m,
                "token",
                "demo",
                "Demo",
                "interrupted",
                &view,
                &[],
            )
            .render()
            .unwrap();
            assert!(html.contains("generation-note-heading"), "{case}");
            assert!(html.contains(expected), "{case}");
            assert!(!html.contains(absent), "{case}");
            assert!(!html.contains("data-generation-note"), "{case}");
        }
    }
}

#[tokio::test]
async fn incomplete_session_keeps_refs_and_heads_under_technical_details() {
    let (_directory, app, fixture) = test_app_with_incomplete();
    let response = app
        .oneshot(
            request("/projects/demo/creator-sessions/incomplete-session")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let body = to_bytes(response.into_body(), 4 * 1024 * 1024)
        .await
        .unwrap();
    let html = std::str::from_utf8(&body).unwrap();
    let visible = text_outside_technical_details(html);
    for value in [
        &fixture.proposal_ref,
        &fixture.proposal_head,
        &fixture.decision_ref,
    ] {
        assert!(html.contains(value.as_str()));
        assert!(!visible.contains(value.as_str()), "{value}");
    }
    assert!(visible.contains("記録を自動で書き換えたり削除したりはしません。"));
    assert!(visible.contains("自動再開"));
}

#[test]
fn default_name_dates_use_the_utc_calendar_day() {
    let at = |seconds| utc_date(UNIX_EPOCH + Duration::from_secs(seconds));
    assert_eq!(at(0).as_deref(), Some("1970-01-01"));
    assert_eq!(at(951_825_600).as_deref(), Some("2000-02-29"));
    assert_eq!(at(1_797_119_999).as_deref(), Some("2026-12-12"));
    assert_eq!(at(1_797_120_000).as_deref(), Some("2026-12-13"));
    assert_eq!(at(253_402_300_799).as_deref(), Some("9999-12-31"));
    assert_eq!(at(253_402_300_800), None);
}

#[test]
fn suggested_session_names_skip_every_used_name() {
    let date = "2026-12-12";
    assert_eq!(
        suggest_session_name(date, &BTreeSet::new()).as_deref(),
        Some("session-2026-12-12-1")
    );
    let used = BTreeSet::from([
        "session-2026-12-12-1",
        "session-2026-12-12-3",
        "session-2026-12-11-2",
    ]);
    assert_eq!(
        suggest_session_name(date, &used).as_deref(),
        Some("session-2026-12-12-2")
    );
    // More used names than the 200-row session list still yield a free name.
    let used = (1..=250)
        .map(|sequence| format!("session-{date}-{sequence}"))
        .collect::<Vec<_>>();
    let used = used.iter().map(String::as_str).collect::<BTreeSet<_>>();
    assert_eq!(
        suggest_session_name(date, &used).as_deref(),
        Some("session-2026-12-12-251")
    );
}

#[test]
fn suggested_archive_names_skip_existing_archives_and_fit_long_project_keys() {
    let date = "2026-12-12";
    let suggest = |key: &str, existing: &[&str]| {
        suggest_archive_name::<()>(key, date, |name| Ok(!existing.contains(&name))).unwrap()
    };
    assert_eq!(suggest("demo", &[]).as_deref(), Some("demo-2026-12-12"));
    assert_eq!(
        suggest("demo", &["demo-2026-12-12"]).as_deref(),
        Some("demo-2026-12-12-2")
    );
    assert_eq!(
        suggest("demo", &["demo-2026-12-12", "demo-2026-12-12-2"]).as_deref(),
        Some("demo-2026-12-12-3")
    );

    // The longest project key is shortened to make room for the date, and a
    // hyphen left at the cut is dropped instead of doubled.
    let long_key = format!("{}-{}", "a".repeat(52), "b".repeat(11));
    assert_eq!(long_key.len(), 64);
    let first = suggest(&long_key, &[]).unwrap();
    assert_eq!(first, format!("{}-2026-12-12", "a".repeat(52)));
    let second = suggest(&long_key, &[first.as_str()]).unwrap();
    assert!(second.ends_with("-2026-12-12-2"), "{second}");
    for name in [&first, &second] {
        assert!(is_session_slug(name), "{name}");
        assert!(!name.contains("--"), "{name}");
    }

    let mut probes = 0;
    assert_eq!(
        suggest_archive_name::<()>("demo", date, |_| {
            probes += 1;
            Ok(false)
        }),
        Ok(None)
    );
    assert_eq!(probes, MAX_ARCHIVE_NAME_PROBES);
    assert_eq!(
        suggest_archive_name("demo", date, |_| Err("storage_error")),
        Err("storage_error")
    );
}

/// The value of attribute `name` on the `<input>` whose start tag contains
/// `marker`, with the HTML escapes used by the templates undone.
fn input_attribute(html: &str, marker: &str, name: &str) -> Option<String> {
    let at = html.find(marker)?;
    let start = html[..at].rfind("<input")?;
    let tag = &html[start..start + html[start..].find('>')?];
    let value = tag
        .split(&format!(" {name}=\""))
        .nth(1)?
        .split('"')
        .next()?;
    Some(
        value
            .replace("&quot;", "\"")
            .replace("&#34;", "\"")
            .replace("&#39;", "'")
            .replace("&amp;", "&"),
    )
}

fn input_value(html: &str, marker: &str) -> Option<String> {
    input_attribute(html, marker, "value")
}

/// The dated suggestions the page script chooses from.
fn defaults_by_date(html: &str, marker: &str) -> BTreeMap<String, Option<String>> {
    let json = input_attribute(html, marker, "data-defaults-by-date").unwrap();
    if json.is_empty() {
        return BTreeMap::new();
    }
    serde_json::from_str(&json).unwrap()
}

/// Yesterday, today, and tomorrow as UTC dates.
fn utc_dates_around_today() -> Vec<String> {
    let now = std::time::SystemTime::now();
    let day = Duration::from_secs(86_400);
    [now - day, now, now + day]
        .into_iter()
        .map(|time| utc_date(time).unwrap())
        .collect()
}

async fn ok_page_html(app: &Router, path: &str, cookie: Option<&str>) -> String {
    let mut builder = request(path);
    if let Some(cookie) = cookie {
        builder = builder.header(header::COOKIE, cookie);
    }
    let response = app
        .clone()
        .oneshot(builder.body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK, "{path}");
    let body = to_bytes(response.into_body(), 4 * 1024 * 1024)
        .await
        .unwrap();
    String::from_utf8(body.to_vec()).unwrap()
}

const SESSION_INPUT: &str = "id=\"creator-session\"";
const ARCHIVE_INPUT: &str = "id=\"archive-export-name\"";
const JA_DEFAULT_HINT: &str = "提案された名前は、この端末の日付をもとに作られ、このページを開いた時点で使われていなかった名前です。変更できます。";
const EN_DEFAULT_HINT: &str = "The suggested name uses this device&#39;s date and was unused when this page loaded. You can change it.";

#[test]
fn dated_suggestions_cover_the_utc_days_around_now() {
    // 2026-12-12T12:00:00Z
    let now = UNIX_EPOCH + Duration::from_secs(1_797_076_800);
    let suggestions = DatedSuggestions::around(now, |date| {
        Ok::<_, ()>(suggest_session_name(
            date,
            &BTreeSet::from(["session-2026-12-12-1"]),
        ))
    })
    .unwrap();
    assert_eq!(suggestions.value, "session-2026-12-12-2");
    assert_eq!(
        suggestions.by_date,
        BTreeMap::from([
            (
                "2026-12-11".to_owned(),
                Some("session-2026-12-11-1".to_owned())
            ),
            (
                "2026-12-12".to_owned(),
                Some("session-2026-12-12-2".to_owned())
            ),
            (
                "2026-12-13".to_owned(),
                Some("session-2026-12-13-1".to_owned())
            ),
        ])
    );
    assert_eq!(
        suggestions.by_date_json(),
        r#"{"2026-12-11":"session-2026-12-11-1","2026-12-12":"session-2026-12-12-2","2026-12-13":"session-2026-12-13-1"}"#
    );

    // A date whose names are all taken stays in the map as null, so the page
    // can tell it from a date outside these three days.
    let partial = DatedSuggestions::around(now, |date| {
        Ok::<_, ()>((date != "2026-12-12").then(|| format!("demo-{date}")))
    })
    .unwrap();
    assert_eq!(partial.value, "");
    assert_eq!(
        partial.by_date_json(),
        r#"{"2026-12-11":"demo-2026-12-11","2026-12-12":null,"2026-12-13":"demo-2026-12-13"}"#
    );
    assert!(DatedSuggestions::around(now, |_| Err::<Option<String>, _>("storage_error")).is_err());
    assert_eq!(DatedSuggestions::default().by_date_json(), "");
}

#[tokio::test]
async fn import_form_suggests_an_unused_session_name_that_can_be_submitted_unchanged() {
    let (_directory, app) = test_app();
    let dates = utc_dates_around_today();
    let date = dates[1].clone();

    let empty = ok_page_html(&app, "/projects/demo/import", None).await;
    let first = input_value(&empty, SESSION_INPUT).unwrap();
    assert!(empty.contains("data-listed-sessions=\"\""));
    assert!(empty.contains(JA_DEFAULT_HINT));
    assert!(empty.contains("creator-session-default-hint creator-session-exists"));
    assert!(!empty.contains("first-review"));
    let by_date = defaults_by_date(&empty, SESSION_INPUT);

    let boundary = "synapse-default-session-boundary";
    let upload = |session: String| {
        let app = app.clone();
        async move {
            app.oneshot(unsafe_api_request(
                "/api/v1/projects/demo/creator-sessions",
                format!("multipart/form-data; boundary={boundary}"),
                Body::from(creator_multipart(boundary, &session)),
            ))
            .await
            .unwrap()
        }
    };
    let created = upload(first.clone()).await;
    assert_eq!(created.status(), StatusCode::CREATED);

    let next = ok_page_html(&app, "/projects/demo/import", None).await;
    let second = input_value(&next, SESSION_INPUT).unwrap();
    assert_ne!(second, first);
    assert!(next.contains(&format!("data-listed-sessions=\"{first}\"")));
    // The server stays authoritative: the used name is still refused.
    assert_problem(
        upload(first.clone()).await,
        StatusCode::CONFLICT,
        "creator_session_exists",
    )
    .await;
    assert_eq!(upload(second.clone()).await.status(), StatusCode::CREATED);

    let english = ok_page_html(&app, "/projects/demo/import", Some("synapse_local_lang=en")).await;
    assert!(english.contains(EN_DEFAULT_HINT));

    // Exact names need one UTC date across the requests above.
    if utc_dates_around_today() == dates {
        assert_eq!(first, format!("session-{date}-1"));
        assert_eq!(
            by_date,
            dates
                .iter()
                .map(|date| (date.clone(), Some(format!("session-{date}-1"))))
                .collect::<BTreeMap<_, _>>()
        );
        assert_eq!(second, format!("session-{date}-2"));
        assert_eq!(
            input_value(&english, SESSION_INPUT),
            Some(format!("session-{date}-3"))
        );
    }
}

#[tokio::test]
async fn session_suggestion_avoids_sessions_outside_the_listed_two_hundred() {
    let (directory, app, _fixture) = test_app_with_creator("Many sessions");
    let dates = utc_dates_around_today();
    let date = dates[1].clone();
    let taken = format!("session-{date}-1");
    // Point Refs at an existing decision Commit: the listing is Ref-shaped,
    // so this creates rows without running 200 creator sessions. The taken
    // name is written first, so 200 newer rows push it out of the list.
    let mut repository = synapse_core::Repository::open(directory.0.join("repository")).unwrap();
    let head = repository
        .refs()
        .get("decision/creator/render-session")
        .unwrap()
        .unwrap()
        .head;
    let names = std::iter::once(taken.clone())
        .chain((0..200).map(|index| format!("filler-{index:03}")))
        .collect::<Vec<_>>();
    // Strictly increasing times as well as event order: the taken name is
    // the oldest of these rows, whichever the listing sorts by.
    for (index, name) in (0_i64..).zip(&names) {
        repository
            .update_ref(synapse_sqlite::RefUpdate {
                ref_name: &format!("decision/creator/{name}"),
                expected_head: None,
                new_head: &head,
                metadata: synapse_sqlite::ReflogMetadata::at(1_000 + index),
            })
            .unwrap();
    }
    drop(repository);

    let page = ok_page_html(&app, "/projects/demo/import", None).await;
    let listed = input_attribute(&page, SESSION_INPUT, "data-listed-sessions").unwrap();
    let listed = listed.split(' ').collect::<BTreeSet<_>>();
    assert_eq!(listed.len(), 200);
    assert!(!listed.contains(taken.as_str()));
    let suggested = input_value(&page, SESSION_INPUT).unwrap();
    assert_ne!(suggested, taken);
    if utc_dates_around_today() == dates {
        assert_eq!(suggested, format!("session-{date}-2"));
    }
}

#[tokio::test]
async fn export_form_suggests_an_unused_archive_name_and_restore_has_no_fixed_date() {
    let (_directory, app, archive_root) = test_app_with_archive_root();
    let dates = utc_dates_around_today();
    let date = dates[1].clone();

    let page = ok_page_html(&app, "/projects/demo/maintenance", None).await;
    let first = input_value(&page, ARCHIVE_INPUT).unwrap();
    let by_date = defaults_by_date(&page, ARCHIVE_INPUT);
    assert!(!page.contains("nightly-2026-08-26"));
    assert!(page.contains(JA_DEFAULT_HINT));
    // The export field is labelled by its own label; the hints describe it.
    assert!(page.contains("<label for=\"archive-export-name\">"));
    assert_eq!(
        input_attribute(&page, ARCHIVE_INPUT, "aria-describedby").as_deref(),
        Some("archive-export-name-hint archive-export-name-default-hint")
    );
    // The restore input is left for the person to fill from the Archives list.
    let restore = &page[page.find("data-archive-restore=\"true\"").unwrap()..];
    let restore_tag = &restore[restore.find("name=\"archive_name\"").unwrap()..];
    let restore_tag = &restore_tag[..restore_tag.find('>').unwrap()];
    assert!(!restore_tag.contains("value=") && !restore_tag.contains("placeholder="));

    let start = app
        .clone()
        .oneshot(unsafe_api_request(
            "/api/v1/projects/demo/archive-exports",
            "application/json",
            Body::from(format!(
                r#"{{"archive_name":"{first}","confirm_project_key":"demo"}}"#
            )),
        ))
        .await
        .unwrap();
    assert_eq!(start.status(), StatusCode::ACCEPTED);
    let start = to_bytes(start.into_body(), 64 * 1024).await.unwrap();
    let accepted: serde_json::Value = serde_json::from_slice(&start).unwrap();
    let terminal = wait_for_terminal_operation(&app, accepted["poll_path"].as_str().unwrap()).await;
    assert_eq!(terminal["state"], "succeeded");
    assert!(archive_root.join(&first).join("manifest.json").is_file());

    // Any existing entry, including a plain file, makes a name unavailable,
    // matching the export's own no-replace check.
    let second = input_value(
        &ok_page_html(&app, "/projects/demo/maintenance", None).await,
        ARCHIVE_INPUT,
    )
    .unwrap();
    assert_ne!(second, first);
    fs::write(archive_root.join(&second), b"not an archive").unwrap();
    let third = input_value(
        &ok_page_html(&app, "/projects/demo/maintenance", None).await,
        ARCHIVE_INPUT,
    )
    .unwrap();
    assert_ne!(third, second);
    assert_ne!(third, first);

    if utc_dates_around_today() == dates {
        assert_eq!(
            by_date,
            dates
                .iter()
                .map(|date| (date.clone(), Some(format!("demo-{date}"))))
                .collect::<BTreeMap<_, _>>()
        );
        assert_eq!(first, format!("demo-{date}"));
        assert_eq!(second, format!("demo-{date}-2"));
        assert_eq!(third, format!("demo-{date}-3"));
    }
}

#[tokio::test]
async fn export_form_without_a_usable_suggestion_renders_an_empty_name_and_no_hint() {
    let (_directory, app, archive_root) = test_app_with_archive_root();
    let assert_no_value = |page: &str| {
        assert_eq!(input_value(page, ARCHIVE_INPUT).as_deref(), Some(""));
        assert!(page.contains(
            "<span id=\"archive-export-name-default-hint\" class=\"field__hint\" hidden>"
        ));
        assert_eq!(
            input_attribute(page, ARCHIVE_INPUT, "aria-describedby").as_deref(),
            Some("archive-export-name-hint")
        );
    };

    // Every candidate name for all three dates is taken: each date is sent
    // as null, so the page can tell it from a date it was not given.
    let dates = utc_dates_around_today();
    for date in &dates {
        for sequence in 1..=MAX_ARCHIVE_NAME_PROBES {
            let name = if sequence == 1 {
                format!("demo-{date}")
            } else {
                format!("demo-{date}-{sequence}")
            };
            fs::write(archive_root.join(name), b"taken").unwrap();
        }
    }
    let page = ok_page_html(&app, "/projects/demo/maintenance", None).await;
    if utc_dates_around_today() == dates {
        assert_no_value(&page);
        assert_eq!(
            defaults_by_date(&page, ARCHIVE_INPUT),
            dates.iter().map(|date| (date.clone(), None)).collect()
        );
    }

    // A missing archive root suggests nothing rather than every name.
    fs::remove_dir_all(&archive_root).unwrap();
    let page = ok_page_html(&app, "/projects/demo/maintenance", None).await;
    assert_no_value(&page);
    assert!(defaults_by_date(&page, ARCHIVE_INPUT).is_empty());
}

/// Record complete sessions in one project: every `(session, current)` pair
/// shares one Original and gets its own AI output.
fn test_app_with_candidates(sessions: &[(&str, &str)]) -> (TestDirectory, Router) {
    let directory = TestDirectory::new();
    let repository = directory.0.join("repository");
    fs::create_dir(&repository).unwrap();
    let original = directory.0.join("candidate-original.png");
    fs::write(&original, b"\x89PNG\r\n\x1a\ncandidate-original").unwrap();
    for (session, current_bytes) in sessions {
        let current = directory.0.join(format!("{session}-current.png"));
        let ai_output = directory.0.join(format!("{session}-ai-output.gif"));
        fs::write(&current, format!("\x7fPNG {current_bytes}")).unwrap();
        fs::write(&ai_output, format!("GIF89a{session}")).unwrap();
        run_creator_session(&CreatorRunOptions {
            repository: repository.clone(),
            session: (*session).into(),
            original_image: original.clone(),
            current_image: current,
            ai_output,
            subject_label: format!("Mural <{session}>"),
            creator_name: "Test creator".into(),
            disposition: CreatorDisposition::Defer,
            rationale: None,
        })
        .unwrap();
    }
    let service = Arc::new(
        LocalService::new([synapse_local_service::ProjectRegistration::new(
            "demo",
            "Candidate project",
            repository,
        )])
        .unwrap(),
    );
    let application =
        build_with_identity(service, 43123, "a".repeat(64), "local-test-instance".into());
    (directory, application.into_router())
}

async fn page_html(app: &Router, path: &str, cookie: Option<&str>) -> (StatusCode, String) {
    let mut builder = request(path);
    if let Some(cookie) = cookie {
        builder = builder.header(header::COOKIE, cookie);
    }
    let response = app
        .clone()
        .oneshot(builder.body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let body = to_bytes(response.into_body(), 4 * 1024 * 1024)
        .await
        .unwrap();
    (status, String::from_utf8(body.to_vec()).unwrap())
}

fn candidate_order(html: &str) -> Vec<&str> {
    html.split("data-candidate=\"")
        .skip(1)
        .map(|rest| &rest[..rest.find('"').unwrap()])
        .collect()
}

#[tokio::test]
async fn candidate_comparison_shows_only_sessions_with_the_same_references() {
    let (_directory, app) = test_app_with_candidates(&[
        ("candidate-a", "shared"),
        ("candidate-b", "shared"),
        ("candidate-c", "shared"),
        ("other-current", "different"),
    ]);

    let (status, html) = page_html(
        &app,
        "/projects/demo/creator-sessions/candidate-b/candidates",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_no_application_english(&html);
    // The opened session comes first; the others follow the dashboard order.
    let order = candidate_order(&html);
    assert_eq!(order.len(), 3, "{order:?}");
    assert_eq!(order[0], "candidate-b");
    for session in ["candidate-a", "candidate-c"] {
        assert!(order.contains(&session), "{session}");
        assert!(html.contains(&format!(
            "href=\"/projects/demo/creator-sessions/{session}\""
        )));
    }
    assert!(!html.contains("other-current"));
    // Each AI output and the shared references use the existing verified
    // image route and are loaded lazily by the browser.
    for session in ["candidate-a", "candidate-b", "candidate-c"] {
        assert!(html.contains(&format!(
            "data-url=\"/api/v1/projects/demo/creator-sessions/{session}/images/ai-output\""
        )));
        assert!(html.contains(&format!("alt=\"{session}のAI output\"")));
    }
    for role in ["original", "current"] {
        assert!(html.contains(&format!(
            "data-url=\"/api/v1/projects/demo/creator-sessions/candidate-b/images/{role}\""
        )));
    }
    assert!(html.contains("alt=\"candidate-bに記録されたOriginal\""));
    assert_eq!(
        html.matches("data-synapse-image-lazy").count(),
        5,
        "two shared references and three AI outputs"
    );
    // Per-card statuses stay silent; failures are announced by name in one
    // live region, so successful loads are not announced.
    assert_eq!(
        html.matches("data-synapse-image-status class=\"muted\">")
            .count(),
        5
    );
    assert_eq!(html.matches("role=\"status\"").count(), 1);
    // Each failure is announced once: later additions do not re-read earlier ones.
    assert!(html.contains(
        "role=\"status\" aria-atomic=\"false\" aria-relevant=\"additions\" data-synapse-image-failures"
    ));
    assert_eq!(
        html.matches("data-failure-announcer=\"candidate-image-failures\"")
            .count(),
        5
    );
    // References and candidates share one grid, references first.
    let grid = &html[html.find("candidate-grid").unwrap()..];
    assert!(
        grid.find("data-reference=\"Original\"").unwrap() < grid.find("data-candidate=").unwrap()
    );
    // The grouping is labelled unverified, its bounds are stated, and the
    // page offers no write.
    assert!(html.contains("data-candidates-unverified"));
    assert!(html.contains("この選び方は検証していません。"));
    assert!(!html.contains("class=\"notice\" data-tone=\"warning\""));
    assert!(html.contains("最大200件"));
    assert!(html.contains("表示は最大6件"));
    assert!(!html.contains("data-candidate-shown"));
    assert!(!html.contains("<form"));
    assert!(!html.contains("data-synapse-api-form"));
    // Recorded overview fields are shown, with user text escaped.
    assert!(html.contains("Mural &#60;candidate-a&#62;"));
    assert!(!html.contains("Mural <candidate-a>"));
    assert!(html.contains("</span> 保留</p>"));

    let image = app
        .clone()
        .oneshot(
            request("/api/v1/projects/demo/creator-sessions/candidate-a/images/ai-output")
                .header("x-synapse-local-token", "a".repeat(64))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(image.status(), StatusCode::OK);
    let bytes = to_bytes(image.into_body(), 1024).await.unwrap();
    assert_eq!(&bytes[..], b"GIF89acandidate-a");

    let (status, html) = page_html(
        &app,
        "/projects/demo/creator-sessions/candidate-b/candidates",
        Some("synapse_local_lang=en"),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains("<html lang=\"en\">"));
    assert!(html.contains("<h1>Compare candidates</h1>"));
    assert!(html.contains("That choice is not verified."));
    assert!(html.contains("The opened session is compared with at most 200 sessions in the session list, and at most 6 are shown."));
    assert!(html.contains("alt=\"AI output of candidate-a\""));
    assert!(html.contains("alt=\"Original recorded in candidate-b\""));
    assert!(html.contains("Opened session"));

    let (status, html) = page_html(
        &app,
        "/projects/demo/creator-sessions/other-current/candidates",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(candidate_order(&html), ["other-current"]);
    assert!(html.contains("data-candidate-none"));
}

#[tokio::test]
async fn session_page_links_to_candidates_only_when_others_share_its_references() {
    let (_directory, app) = test_app_with_candidates(&[
        ("candidate-a", "shared"),
        ("candidate-b", "shared"),
        ("other-current", "different"),
    ]);
    let (status, html) = page_html(&app, "/projects/demo/creator-sessions/candidate-a", None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains("href=\"/projects/demo/creator-sessions/candidate-a/candidates\""));
    assert!(html.contains("同じOriginal／Currentの候補2件を並べて比較"));
    assert!(html.contains(
        "このセッションと比べるのはセッション一覧の最大200件で、比較画面の表示は最大6件です。"
    ));
    let (_, english) = page_html(
        &app,
        "/projects/demo/creator-sessions/candidate-a",
        Some("synapse_local_lang=en"),
    )
    .await;
    assert!(english.contains("Compare 2 candidates with the same Original and Current"));

    let (status, html) =
        page_html(&app, "/projects/demo/creator-sessions/other-current", None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(!html.contains("/candidates\""));
    assert!(!html.contains("data-candidates-link"));
}

#[tokio::test]
async fn candidate_comparison_rejects_unknown_sessions_and_projects() {
    let (_directory, app) = test_app_with_candidates(&[("candidate-a", "shared")]);
    for path in [
        "/projects/demo/creator-sessions/missing/candidates",
        "/projects/demo/creator-sessions/Not-A-Slug/candidates",
        "/projects/unknown/creator-sessions/candidate-a/candidates",
    ] {
        let (status, html) = page_html(&app, path, None).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
        assert!(html.contains("<html lang=\"ja\">"), "{path}");
        assert!(!html.contains("data-candidate="), "{path}");
    }
}

#[tokio::test]
async fn candidate_comparison_states_how_many_matches_it_does_not_show() {
    let sessions = (0..=synapse_local_service::MAX_CREATOR_CANDIDATES)
        .map(|index| format!("candidate-{index}"))
        .collect::<Vec<_>>();
    let pairs = sessions
        .iter()
        .map(|session| (session.as_str(), "shared"))
        .collect::<Vec<_>>();
    let (_directory, app) = test_app_with_candidates(&pairs);
    let (status, html) = page_html(
        &app,
        "/projects/demo/creator-sessions/candidate-0/candidates",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let order = candidate_order(&html);
    assert_eq!(order.len(), synapse_local_service::MAX_CREATOR_CANDIDATES);
    assert_eq!(order[0], "candidate-0");
    assert!(html.contains("data-candidate-shown"));
    assert!(html.contains("7件のうち6件を表示しています。"));
    let (_, english) = page_html(
        &app,
        "/projects/demo/creator-sessions/candidate-0/candidates",
        Some("synapse_local_lang=en"),
    )
    .await;
    assert!(english.contains("Showing 6 of 7 candidates. The other is named below the images."));
    assert!(english.contains("data-candidate-others>Other matching session: <a "));
    // The one match beyond the cap is named as a plain link.
    let others = &html[html.find("data-candidate-others").unwrap()..];
    assert!(others.starts_with("data-candidate-others>ほかに一致したセッション: <a href=\"/projects/demo/creator-sessions/candidate-1\">candidate-1</a></p>"), "{others:.200}");

    let (status, html) = page_html(&app, "/projects/demo/creator-sessions/candidate-0", None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains("同じOriginal／Currentの候補を並べて比較（7件中6件を表示）"));
    let (_, html) = page_html(
        &app,
        "/projects/demo/creator-sessions/candidate-0",
        Some("synapse_local_lang=en"),
    )
    .await;
    assert!(html.contains("Compare candidates with the same Original and Current (6 of 7 shown)"));
}

fn ref_head(repository: &synapse_core::Repository, name: &str) -> String {
    repository
        .refs()
        .snapshot()
        .unwrap()
        .refs
        .into_iter()
        .find(|reference| reference.name == name)
        .unwrap()
        .head
}

/// Point new sessions' Ref pairs at `heads` (a Proposal and a Decision head),
/// as if each had been recorded from the same references. Creating hundreds of
/// real sessions in a test would take minutes. Each pair gets a strictly
/// later reflog time and event than anything before it.
fn publish_session_copies(
    repository: &mut synapse_core::Repository,
    heads: &(String, String),
    sessions: &[String],
) {
    let mut occurred_at = std::time::SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos() as i64;
    for session in sessions {
        for (prefix, head) in [
            ("proposal/creator-agent", &heads.0),
            ("decision/creator", &heads.1),
        ] {
            occurred_at += 1;
            repository
                .update_ref(synapse_sqlite::RefUpdate {
                    ref_name: &format!("{prefix}/{session}"),
                    expected_head: None,
                    new_head: head,
                    metadata: synapse_sqlite::ReflogMetadata::at(occurred_at),
                })
                .unwrap();
        }
    }
}

#[tokio::test]
async fn candidate_comparison_compares_only_the_session_list_window_and_says_so() {
    let (directory, app) = test_app_with_candidates(&[("opened-oldest", "shared")]);
    let mut repository = synapse_core::Repository::open(directory.0.join("repository")).unwrap();
    let heads = (
        ref_head(&repository, "proposal/creator-agent/opened-oldest"),
        ref_head(&repository, "decision/creator/opened-oldest"),
    );
    // 200 copies newer than the opened session fill the window exactly. Every
    // Ref update gets its own later event, so the window does not depend on
    // tie-breaking.
    let copies = (0..synapse_local_service::MAX_CREATOR_SESSION_SUMMARIES)
        .map(|index| format!("copy-{index:03}"))
        .collect::<Vec<_>>();
    publish_session_copies(&mut repository, &heads, &copies);
    let candidates_path = "/projects/demo/creator-sessions/opened-oldest/candidates";

    // 201 sessions: only the opened one lies outside the 200 rows, so every
    // other session was compared and nothing is reported as skipped.
    let (status, html) = page_html(&app, candidates_path, None).await;
    assert_eq!(status, StatusCode::OK);
    let order = candidate_order(&html);
    assert_eq!(order.len(), synapse_local_service::MAX_CREATOR_CANDIDATES);
    // The opened session comes first although it is outside the window.
    assert_eq!(order[0], "opened-oldest");
    assert!(html.contains("201件のうち6件を表示しています。"));
    assert!(!html.contains("data-candidate-comparison-limited"));

    // 202 sessions: a newer copy pushes the oldest copy out of the window.
    // That matching session is now neither compared, shown, nor counted.
    publish_session_copies(&mut repository, &heads, &["copy-newest".to_owned()]);
    drop(repository);
    let (status, html) = page_html(&app, candidates_path, None).await;
    assert_eq!(status, StatusCode::OK);
    let order = candidate_order(&html);
    assert_eq!(order.len(), synapse_local_service::MAX_CREATOR_CANDIDATES);
    assert_eq!(order[0], "opened-oldest");
    assert_eq!(order[1], "copy-newest");
    assert!(!html.contains("copy-000"));
    // 200 compared rows plus the opened session.
    assert!(html.contains("201件のうち6件を表示しています。"));
    assert!(html.contains("data-candidate-comparison-limited"));
    assert!(html.contains("このプロジェクトには200件を超えるセッションがあるため"));
    // The 195 matches beyond the cap are named; the newest copies are shown.
    let others = &html[html.find("data-candidate-others").unwrap()..];
    let others = &others[..others.find("</p>").unwrap()];
    assert_eq!(others.matches("<a href=").count(), 195);
    assert!(others.contains(">copy-001</a>"));

    let (status, html) =
        page_html(&app, "/projects/demo/creator-sessions/opened-oldest", None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains("同じOriginal／Currentの候補を並べて比較（201件中6件を表示）"));
}

/// Publish a decision Ref for `session` whose head copies the base checkpoint
/// of `source` with a Tree that lacks `missing_entry`. The closure stays
/// valid, so the repository still verifies; only the grouping key is absent.
fn publish_session_without_entry(
    repository: &mut synapse_core::Repository,
    source: &str,
    session: &str,
    missing_entry: &str,
) {
    let read = |repository: &synapse_core::Repository, oid: &str| -> serde_json::Value {
        serde_json::from_slice(&repository.objects().read_raw(oid).unwrap().unwrap()).unwrap()
    };
    let decision = read(
        repository,
        &ref_head(repository, &format!("decision/creator/{source}")),
    );
    let mut base = read(repository, decision["parents"][0].as_str().unwrap());
    let mut tree = read(repository, base["snapshot"].as_str().unwrap());
    tree["entries"]
        .as_object_mut()
        .unwrap()
        .remove(missing_entry)
        .unwrap();
    base["snapshot"] = repository
        .put_object(&serde_json::to_vec(&tree).unwrap())
        .unwrap()
        .oid
        .into();
    let head = repository
        .put_object(&serde_json::to_vec(&base).unwrap())
        .unwrap()
        .oid;
    repository
        .update_ref(synapse_sqlite::RefUpdate {
            ref_name: &format!("decision/creator/{session}"),
            expected_head: None,
            new_head: &head,
            metadata: synapse_sqlite::ReflogMetadata::at(1),
        })
        .unwrap();
}

#[tokio::test]
async fn candidate_cards_show_only_recorded_decisions_and_missing_references_degrade() {
    let (directory, app) =
        test_app_with_candidates(&[("decided-a", "shared"), ("decided-b", "shared")]);
    // An interrupted proposal with the same references has no decision.
    let original = directory.0.join("candidate-original.png");
    let current = directory.0.join("interrupted-current.png");
    let ai_output = directory.0.join("interrupted-ai-output.gif");
    fs::write(&current, "\x7fPNG shared").unwrap();
    fs::write(&ai_output, "GIF89ainterrupted").unwrap();
    drop(
        begin_creator_session(&CreatorBeginOptions {
            repository: directory.0.join("repository"),
            session: "interrupted".into(),
            original_image: original,
            current_image: current,
            ai_output,
            subject_label: "Interrupted candidate".into(),
            creator_name: "Test creator".into(),
        })
        .unwrap(),
    );
    let mut repository = synapse_core::Repository::open(directory.0.join("repository")).unwrap();
    publish_session_without_entry(&mut repository, "decided-a", "no-current", "current.image");
    drop(repository);
    // A review waiting in this process, from the same references.
    let boundary = "candidate-pending";
    let begin = app
        .clone()
        .oneshot(unsafe_api_request(
            "/api/v1/projects/demo/creator-sessions",
            format!("multipart/form-data; boundary={boundary}"),
            Body::from(multipart_body(
                boundary,
                &[
                    ("session", "text/plain; charset=utf-8", b"awaiting"),
                    (
                        "subject_label",
                        "text/plain; charset=utf-8",
                        b"Awaiting review",
                    ),
                    ("creator_name", "text/plain; charset=utf-8", b"HTTP creator"),
                    (
                        "original_image",
                        "application/octet-stream",
                        b"\x89PNG\r\n\x1a\ncandidate-original",
                    ),
                    (
                        "current_image",
                        "application/octet-stream",
                        b"\x7fPNG shared",
                    ),
                    ("ai_output", "application/octet-stream", b"GIF89aawaiting"),
                ],
            )),
        ))
        .await
        .unwrap();
    assert_eq!(begin.status(), StatusCode::CREATED);

    let (status, html) = page_html(
        &app,
        "/projects/demo/creator-sessions/decided-a/candidates",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let order = candidate_order(&html);
    assert_eq!(order.len(), 4, "{order:?}");
    assert!(order.contains(&"interrupted"));
    assert!(order.contains(&"awaiting"));
    assert!(!order.contains(&"no-current"));
    let card = |session: &str| {
        let start = html.find(&format!("data-candidate=\"{session}\"")).unwrap();
        let end = html[start..].find("</figure>").unwrap() + start;
        html[start..end].to_owned()
    };
    let interrupted = card("interrupted");
    assert!(interrupted.contains("未完了"));
    assert!(!interrupted.contains("取得できません</p>"));
    assert!(interrupted.contains("未完了</span></p>"), "{interrupted}");
    assert!(card("decided-b").contains("完了</span> 保留</p>"));
    // A review awaiting a decision has neither a decision nor a time yet,
    // so neither is printed as "unavailable".
    let awaiting = card("awaiting");
    assert!(awaiting.contains("レビュー待ち</span></p>"), "{awaiting}");
    assert!(!awaiting.contains("data-candidate-time"), "{awaiting}");
    assert!(!awaiting.contains("取得できません"), "{awaiting}");
    assert!(interrupted.contains("data-candidate-time"));
    assert!(card("decided-b").contains("data-candidate-time"));

    // Without readable references nothing is grouped, no image is requested,
    // and both pages still render.
    let (status, html) = page_html(
        &app,
        "/projects/demo/creator-sessions/no-current/candidates",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains("data-candidate-references-unavailable"));
    assert!(html.contains("このセッションのOriginalとCurrentを概要から読み取れない"));
    assert!(!html.contains("data-synapse-image"));
    assert!(!html.contains("data-reference"));
    assert!(candidate_order(&html).is_empty());
    let (status, html) = page_html(&app, "/projects/demo/creator-sessions/no-current", None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(!html.contains("data-candidates-link"));
}

#[tokio::test]
async fn dashboard_rows_awaiting_review_show_no_unavailable_decision_or_time() {
    let (_directory, app, _fixture) = test_app_with_creator("Demo project");
    let boundary = "dashboard-awaiting";
    let begin = app
        .clone()
        .oneshot(unsafe_api_request(
            "/api/v1/projects/demo/creator-sessions",
            format!("multipart/form-data; boundary={boundary}"),
            Body::from(valid_creator_multipart(boundary)),
        ))
        .await
        .unwrap();
    assert_eq!(begin.status(), StatusCode::CREATED);

    for (cookie, unavailable, adopt) in [
        (None, "取得できません", "採用"),
        (Some("synapse_local_lang=en"), "Unavailable", "adopt"),
    ] {
        let (status, html) = page_html(&app, "/projects/demo", cookie).await;
        assert_eq!(status, StatusCode::OK);
        let row = |session: &str| {
            html.split("<tr data-creator-session-row")
                .skip(1)
                .map(|row| &row[..row.find("</tr>").unwrap()])
                .find(|row| row.contains(&format!("/creator-sessions/{session}\"")))
                .unwrap()
                .to_owned()
        };
        // The waiting review shows its state alone and "—" for the time; the
        // filter attributes stay usable (state "pending", no disposition).
        let awaiting = row("web-review");
        assert!(
            awaiting.starts_with(" data-state=\"pending\" data-disposition=\"\""),
            "{awaiting}"
        );
        assert!(awaiting.contains("</span></td>"), "{awaiting}");
        assert!(awaiting.contains("<td>—</td>"), "{awaiting}");
        assert!(!awaiting.contains(unavailable), "{awaiting}");
        // A recorded decision and time are still shown.
        let complete = row("render-session");
        assert!(complete.contains("data-disposition=\"adopt\""));
        assert!(
            complete.contains(&format!("</span> {adopt}</td>")),
            "{complete}"
        );
        assert!(complete.contains("data-local-time"));
    }
}
