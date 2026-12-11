use askama::Template;
use axum::Json;
use axum::body::{Body, to_bytes};
use axum::extract::{
    FromRequest, Multipart, OriginalUri, Path, RawQuery, Request as AxumRequest, State,
};
use axum::http::header::{CONTENT_DISPOSITION, CONTENT_LENGTH, CONTENT_TYPE};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{Html, IntoResponse, Response};
use serde::de::DeserializeOwned;
use synapse_local_service::{
    ArchiveExportRequest, ArchiveRestoreRequest, ArchiveResultKind,
    BeginReuseCreatorSessionRequest, BeginStagedImportInboxRequest, CreatorDecisionRequest,
    CreatorDecisionResponse, CreatorImage, HealthResponse, ImageRole, LocalService,
    MAX_CREATOR_CANDIDATES, MAX_CREATOR_SESSION_SUMMARIES, OperationKind, OperationResult,
    OperationState, Problem as ServiceProblem, ProjectConfirmation, ReflogQuery, ServiceError,
};

use crate::i18n::{Locale, Messages};
use crate::problem::problem_response;
use crate::staging::{StagedCreatorUpload, StagedDerivedUpload};
use crate::state::{AppState, BlockingError, OperationRegistryError};
use crate::templates::{
    CandidatesTemplate, DeriveTemplate, ErrorTemplate, IndexTemplate, ProjectTemplate,
    ReuseTemplate, SessionTemplate,
};
use crate::views::{
    ArchiveView, CandidateView, HttpFailure, ImageView, ProjectCardView, RefView, ReflogView,
    SessionPageView, SessionSummaryView, archive_checksum_preview, archive_state_label,
    archive_state_tone, candidate_decision_text, project_state_label, project_state_tone,
};

pub(crate) const MAX_DECISION_JSON_BYTES: usize = 8 * 1024;
pub(crate) const MAX_STAGED_IMPORT_JSON_BYTES: usize = 20 * 1024;
const MAX_MAINTENANCE_JSON_BYTES: usize = 8 * 1024;

pub(crate) async fn api_health(State(state): State<AppState>) -> Json<HealthResponse> {
    Json(HealthResponse::new(state.security.server_instance()))
}

pub(crate) async fn api_projects(
    State(state): State<AppState>,
) -> Json<synapse_local_service::ProjectList> {
    Json(state.service.list_projects())
}

pub(crate) async fn api_archives(State(state): State<AppState>) -> Response {
    // Archive listing scans a server-owned archive root, not a project
    // repository, so it has no per-project blocking gate key to acquire.
    match run_blocking(state.clone(), None, |service| service.list_archives()).await {
        Ok(archives) => Json(archives).into_response(),
        Err(BlockingError::Service(error)) => failure_response(HttpFailure::service(&state, error)),
        Err(BlockingError::Task) => failure_response(HttpFailure::internal(
            &state,
            "The archive listing task failed.",
        )),
    }
}

pub(crate) async fn api_project_status(
    State(state): State<AppState>,
    Path(project_key): Path<String>,
) -> Response {
    let gate_key = project_key.clone();
    api_blocking(state.clone(), gate_key, move |service| {
        service.project_status(&project_key)
    })
    .await
}

pub(crate) async fn api_project_refs(
    State(state): State<AppState>,
    Path(project_key): Path<String>,
) -> Response {
    let gate_key = project_key.clone();
    api_blocking(state.clone(), gate_key, move |service| {
        service.list_refs(&project_key)
    })
    .await
}

pub(crate) async fn api_project_reflog(
    State(state): State<AppState>,
    Path(project_key): Path<String>,
    RawQuery(raw_query): RawQuery,
) -> Response {
    let query = match parse_query::<ReflogQuery>(raw_query.as_deref()) {
        Ok(query) => query,
        Err(detail) => {
            return failure_response(HttpFailure::request(&state, "local_request_denied", detail));
        }
    };
    let gate_key = project_key.clone();
    api_blocking(state.clone(), gate_key, move |service| {
        service.list_reflog(&project_key, query)
    })
    .await
}

pub(crate) async fn api_creator_sessions(
    State(state): State<AppState>,
    Path(project_key): Path<String>,
) -> Response {
    let gate_key = project_key.clone();
    api_blocking(state.clone(), gate_key, move |service| {
        service.list_creator_sessions(&project_key)
    })
    .await
}

pub(crate) async fn api_begin_creator_session(
    State(state): State<AppState>,
    Path(project_key): Path<String>,
    request: AxumRequest,
) -> Response {
    if !is_exact_multipart_content_type(request.headers()) {
        return failure_response(HttpFailure::request(
            &state,
            "local_request_denied",
            "The request Content-Type must be multipart/form-data with exactly one boundary.",
        ));
    }
    let upload_permit = match state.uploads.clone().acquire_owned().await {
        Ok(permit) => permit,
        Err(_) => {
            return failure_response(HttpFailure::internal(
                &state,
                "The upload concurrency gate is unavailable.",
            ));
        }
    };
    let multipart = match Multipart::from_request(request, &state).await {
        Ok(multipart) => multipart,
        Err(_) => {
            return failure_response(HttpFailure::request(
                &state,
                "local_request_denied",
                "The multipart boundary is invalid.",
            ));
        }
    };
    let staged = match StagedCreatorUpload::from_multipart(multipart).await {
        Ok(staged) => staged,
        Err(error) => return failure_response(error.into_http_failure(&state)),
    };

    let gate_key = project_key.clone();
    let server_instance = state.security.server_instance().to_owned();
    match run_blocking(state.clone(), Some(gate_key), move |service| {
        // Staging is deliberately owned by the detached blocking closure. If
        // the client disconnects while Creator is publishing, the directory
        // remains alive until the service has completed publication and
        // retained the pending review capability.
        let StagedCreatorUpload {
            _directory,
            request,
        } = staged;
        let _upload_permit = upload_permit;
        let result = service.begin_creator_session(&project_key, &server_instance, request);
        drop(_directory);
        result
    })
    .await
    {
        Ok(pending) => (StatusCode::CREATED, Json(pending)).into_response(),
        Err(BlockingError::Service(error)) => failure_response(HttpFailure::service(&state, error)),
        Err(BlockingError::Task) => failure_response(HttpFailure::internal(
            &state,
            "The creator proposal task failed.",
        )),
    }
}

pub(crate) async fn api_begin_derived_creator_session(
    State(state): State<AppState>,
    Path((project_key, session)): Path<(String, String)>,
    request: AxumRequest,
) -> Response {
    if !is_exact_multipart_content_type(request.headers()) {
        return failure_response(HttpFailure::request(
            &state,
            "local_request_denied",
            "The request Content-Type must be multipart/form-data with exactly one boundary.",
        ));
    }
    let upload_permit = match state.uploads.clone().acquire_owned().await {
        Ok(permit) => permit,
        Err(_) => {
            return failure_response(HttpFailure::internal(
                &state,
                "The upload concurrency gate is unavailable.",
            ));
        }
    };
    let multipart = match Multipart::from_request(request, &state).await {
        Ok(multipart) => multipart,
        Err(_) => {
            return failure_response(HttpFailure::request(
                &state,
                "local_request_denied",
                "The multipart boundary is invalid.",
            ));
        }
    };
    let staged = match StagedDerivedUpload::from_multipart(multipart).await {
        Ok(staged) => staged,
        Err(error) => return failure_response(error.into_http_failure(&state)),
    };

    let gate_key = project_key.clone();
    let server_instance = state.security.server_instance().to_owned();
    match run_blocking(state.clone(), Some(gate_key), move |service| {
        // Staging is deliberately owned by the detached blocking closure. If
        // the client disconnects while Creator is publishing, the directory
        // remains alive until the service has completed publication and
        // retained the pending review capability.
        let StagedDerivedUpload {
            _directory,
            request,
        } = staged;
        let _upload_permit = upload_permit;
        let result = service.begin_derived_creator_session(
            &project_key,
            &session,
            &server_instance,
            request,
        );
        drop(_directory);
        result
    })
    .await
    {
        Ok(pending) => (StatusCode::CREATED, Json(pending)).into_response(),
        Err(BlockingError::Service(error)) => failure_response(HttpFailure::service(&state, error)),
        Err(BlockingError::Task) => failure_response(HttpFailure::internal(
            &state,
            "The creator proposal task failed.",
        )),
    }
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct ReuseRequest {
    confirmation_id: String,
    session: String,
    creator_name: String,
    subject_label: String,
}

pub(crate) async fn api_creator_reuse(
    State(state): State<AppState>,
    Path((project_key, session)): Path<(String, String)>,
    request: AxumRequest,
) -> Response {
    if !is_exact_json_content_type(request.headers()) {
        return failure_response(HttpFailure::request(
            &state,
            "local_request_denied",
            "The request Content-Type must be exactly application/json.",
        ));
    }
    let body = match to_bytes(request.into_body(), MAX_DECISION_JSON_BYTES).await {
        Ok(value) => value,
        Err(_) => {
            return failure_response(HttpFailure::limit(
                &state,
                "The reuse request exceeds the 8 KiB wire limit.",
            ));
        }
    };
    let request = match serde_json::from_slice::<ReuseRequest>(&body) {
        Ok(value) => value,
        Err(_) => {
            return failure_response(HttpFailure::request(
                &state,
                "local_request_denied",
                "The reuse request is invalid or contains unknown fields.",
            ));
        }
    };
    let instance = state.security.server_instance().to_owned();
    let gate_key = project_key.clone();
    match run_blocking(state.clone(), Some(gate_key), move |service| {
        service.begin_reuse_creator_session(
            &project_key,
            &session,
            &instance,
            BeginReuseCreatorSessionRequest {
                confirmation_id: request.confirmation_id,
                session: request.session,
                creator_name: request.creator_name,
                subject_label: request.subject_label,
            },
        )
    })
    .await
    {
        Ok(pending) => (StatusCode::CREATED, Json(pending)).into_response(),
        Err(BlockingError::Service(error)) => failure_response(HttpFailure::service(&state, error)),
        Err(BlockingError::Task) => failure_response(HttpFailure::internal(
            &state,
            "The creator reuse task failed.",
        )),
    }
}

pub(crate) async fn api_decide_creator_session(
    State(state): State<AppState>,
    Path((project_key, session)): Path<(String, String)>,
    request: AxumRequest,
) -> Response {
    if !is_exact_json_content_type(request.headers()) {
        return failure_response(HttpFailure::request(
            &state,
            "local_request_denied",
            "The request Content-Type must be exactly application/json.",
        ));
    }
    let body = match to_bytes(request.into_body(), MAX_DECISION_JSON_BYTES).await {
        Ok(body) => body,
        Err(_) => {
            return failure_response(HttpFailure::limit(
                &state,
                "The decision request exceeds the 8 KiB wire limit.",
            ));
        }
    };
    let decision = match serde_json::from_slice::<CreatorDecisionRequest>(&body) {
        Ok(decision) => decision,
        Err(_) => {
            return failure_response(HttpFailure::request(
                &state,
                "local_request_denied",
                "The decision JSON is invalid or contains an unknown or duplicate field.",
            ));
        }
    };

    let gate_key = project_key.clone();
    let server_instance = state.security.server_instance().to_owned();
    match run_blocking(state.clone(), Some(gate_key), move |service| {
        service.decide_creator_session(&project_key, &session, &server_instance, decision)
    })
    .await
    {
        Ok(outcome) => decision_success_response(outcome),
        Err(BlockingError::Service(error)) => failure_response(HttpFailure::service(&state, error)),
        Err(BlockingError::Task) => failure_response(HttpFailure::internal(
            &state,
            "The creator decision task failed.",
        )),
    }
}

pub(crate) fn decision_success_response(outcome: CreatorDecisionResponse) -> Response {
    Json(outcome).into_response()
}

pub(crate) async fn api_start_fsck(
    State(state): State<AppState>,
    Path(project_key): Path<String>,
    request: AxumRequest,
) -> Response {
    if !is_exact_json_content_type(request.headers()) {
        return failure_response(HttpFailure::request(
            &state,
            "local_request_denied",
            "The request Content-Type must be exactly application/json.",
        ));
    }
    let body = match to_bytes(request.into_body(), MAX_MAINTENANCE_JSON_BYTES).await {
        Ok(body) => body,
        Err(_) => {
            return failure_response(HttpFailure::limit(
                &state,
                "The maintenance request exceeds the 8 KiB wire limit.",
            ));
        }
    };
    let confirmation = match serde_json::from_slice::<ProjectConfirmation>(&body) {
        Ok(confirmation) => confirmation,
        Err(_) => {
            return failure_response(HttpFailure::request(
                &state,
                "local_request_denied",
                "The maintenance JSON is invalid or contains an unknown or duplicate field.",
            ));
        }
    };
    if let Err(error) = state
        .service
        .validate_fsck_confirmation(&project_key, &confirmation)
    {
        return failure_response(HttpFailure::service(&state, error));
    }

    let accepted = match state
        .operations
        .reserve(OperationKind::Fsck, project_key.clone())
    {
        Ok(accepted) => accepted,
        Err(OperationRegistryError::Capacity) => {
            return failure_response(HttpFailure {
                status: StatusCode::TOO_MANY_REQUESTS,
                code: "resource_limit".into(),
                title: "Maintenance capacity reached".into(),
                detail: "The process-local maintenance operation registry is full.".into(),
                request_id: state.security.request_id(),
                retryable: true,
            });
        }
        Err(OperationRegistryError::Entropy | OperationRegistryError::Clock) => {
            return failure_response(HttpFailure::internal(
                &state,
                "The maintenance operation could not be reserved.",
            ));
        }
    };

    let operation_id = accepted.operation_id.clone();
    let worker_state = state.clone();
    tokio::spawn(async move {
        let gate_key = project_key.clone();
        let running_operations = worker_state.operations.clone();
        let running_operation_id = operation_id.clone();
        let outcome = run_blocking_after_acquire(
            worker_state.clone(),
            Some(gate_key),
            move || running_operations.mark_running(&running_operation_id),
            move |service| service.run_maintenance_fsck(&project_key),
        )
        .await;
        match outcome {
            Ok(result) => worker_state.operations.finish(
                &operation_id,
                OperationState::Succeeded,
                Some(OperationResult::Fsck(result)),
                None,
            ),
            Err(BlockingError::Service(error)) => worker_state.operations.finish(
                &operation_id,
                OperationState::Failed,
                None,
                Some(service_operation_problem(&worker_state, error)),
            ),
            Err(BlockingError::Task) => worker_state.operations.finish(
                &operation_id,
                OperationState::OutcomeUnknown,
                None,
                Some(operation_problem(
                    &worker_state,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "storage_error",
                    "The integrity-check worker stopped before its final state was recorded.",
                    false,
                )),
            ),
        }
    });

    (StatusCode::ACCEPTED, Json(accepted)).into_response()
}

pub(crate) async fn api_start_archive_export(
    State(state): State<AppState>,
    Path(project_key): Path<String>,
    request: AxumRequest,
) -> Response {
    if !is_exact_json_content_type(request.headers()) {
        return failure_response(HttpFailure::request(
            &state,
            "local_request_denied",
            "The request Content-Type must be exactly application/json.",
        ));
    }
    let body = match to_bytes(request.into_body(), MAX_MAINTENANCE_JSON_BYTES).await {
        Ok(body) => body,
        Err(_) => {
            return failure_response(HttpFailure::limit(
                &state,
                "The maintenance request exceeds the 8 KiB wire limit.",
            ));
        }
    };
    let export = match serde_json::from_slice::<ArchiveExportRequest>(&body) {
        Ok(export) => export,
        Err(_) => {
            return failure_response(HttpFailure::request(
                &state,
                "local_request_denied",
                "The maintenance JSON is invalid or contains an unknown or duplicate field.",
            ));
        }
    };
    if let Err(error) = state
        .service
        .validate_archive_export_request(&project_key, &export)
    {
        return failure_response(HttpFailure::service(&state, error));
    }

    let accepted = match state
        .operations
        .reserve(OperationKind::ArchiveExport, project_key.clone())
    {
        Ok(accepted) => accepted,
        Err(OperationRegistryError::Capacity) => {
            return failure_response(HttpFailure {
                status: StatusCode::TOO_MANY_REQUESTS,
                code: "resource_limit".into(),
                title: "Maintenance capacity reached".into(),
                detail: "The process-local maintenance operation registry is full.".into(),
                request_id: state.security.request_id(),
                retryable: true,
            });
        }
        Err(OperationRegistryError::Entropy | OperationRegistryError::Clock) => {
            return failure_response(HttpFailure::internal(
                &state,
                "The maintenance operation could not be reserved.",
            ));
        }
    };

    let operation_id = accepted.operation_id.clone();
    let archive_name = export.archive_name;
    let worker_state = state.clone();
    tokio::spawn(async move {
        let gate_key = project_key.clone();
        let running_operations = worker_state.operations.clone();
        let running_operation_id = operation_id.clone();
        let outcome = run_blocking_after_acquire(
            worker_state.clone(),
            Some(gate_key),
            move || running_operations.mark_running(&running_operation_id),
            move |service| service.run_archive_export(&project_key, &archive_name),
        )
        .await;
        match outcome {
            Ok(result) => {
                debug_assert_eq!(result.result_kind, ArchiveResultKind::Exported);
                worker_state.operations.finish(
                    &operation_id,
                    OperationState::Succeeded,
                    Some(OperationResult::Archive(result)),
                    None,
                );
            }
            Err(BlockingError::Service(error)) => worker_state.operations.finish(
                &operation_id,
                OperationState::Failed,
                None,
                Some(service_operation_problem(&worker_state, error)),
            ),
            Err(BlockingError::Task) => worker_state.operations.finish(
                &operation_id,
                OperationState::OutcomeUnknown,
                None,
                Some(operation_problem(
                    &worker_state,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "storage_error",
                    "The archive-export worker stopped before its final state was recorded.",
                    false,
                )),
            ),
        }
    });

    (StatusCode::ACCEPTED, Json(accepted)).into_response()
}

pub(crate) async fn api_start_archive_restore(
    State(state): State<AppState>,
    Path(project_key): Path<String>,
    request: AxumRequest,
) -> Response {
    if !is_exact_json_content_type(request.headers()) {
        return failure_response(HttpFailure::request(
            &state,
            "local_request_denied",
            "The request Content-Type must be exactly application/json.",
        ));
    }
    let body = match to_bytes(request.into_body(), MAX_MAINTENANCE_JSON_BYTES).await {
        Ok(body) => body,
        Err(_) => {
            return failure_response(HttpFailure::limit(
                &state,
                "The maintenance request exceeds the 8 KiB wire limit.",
            ));
        }
    };
    let restore = match serde_json::from_slice::<ArchiveRestoreRequest>(&body) {
        Ok(restore) => restore,
        Err(_) => {
            return failure_response(HttpFailure::request(
                &state,
                "local_request_denied",
                "The maintenance JSON is invalid or contains an unknown or duplicate field.",
            ));
        }
    };
    if let Err(error) = state
        .service
        .validate_archive_restore_request(&project_key, &restore)
    {
        return failure_response(HttpFailure::service(&state, error));
    }

    let accepted = match state
        .operations
        .reserve(OperationKind::ArchiveRestore, project_key.clone())
    {
        Ok(accepted) => accepted,
        Err(OperationRegistryError::Capacity) => {
            return failure_response(HttpFailure {
                status: StatusCode::TOO_MANY_REQUESTS,
                code: "resource_limit".into(),
                title: "Maintenance capacity reached".into(),
                detail: "The process-local maintenance operation registry is full.".into(),
                request_id: state.security.request_id(),
                retryable: true,
            });
        }
        Err(OperationRegistryError::Entropy | OperationRegistryError::Clock) => {
            return failure_response(HttpFailure::internal(
                &state,
                "The maintenance operation could not be reserved.",
            ));
        }
    };

    let operation_id = accepted.operation_id.clone();
    let archive_name = restore.archive_name;
    let worker_state = state.clone();
    tokio::spawn(async move {
        let gate_key = project_key.clone();
        let running_operations = worker_state.operations.clone();
        let running_operation_id = operation_id.clone();
        let outcome = run_blocking_after_acquire(
            worker_state.clone(),
            Some(gate_key),
            move || running_operations.mark_running(&running_operation_id),
            move |service| service.run_archive_restore(&project_key, &archive_name),
        )
        .await;
        match outcome {
            Ok(result) => {
                debug_assert_eq!(result.result_kind, ArchiveResultKind::Restored);
                worker_state.operations.finish(
                    &operation_id,
                    OperationState::Succeeded,
                    Some(OperationResult::Archive(result)),
                    None,
                );
            }
            Err(BlockingError::Service(error)) => worker_state.operations.finish(
                &operation_id,
                OperationState::Failed,
                None,
                Some(service_operation_problem(&worker_state, error)),
            ),
            Err(BlockingError::Task) => worker_state.operations.finish(
                &operation_id,
                OperationState::OutcomeUnknown,
                None,
                Some(operation_problem(
                    &worker_state,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "storage_error",
                    "The archive-restore worker stopped before its final state was recorded.",
                    false,
                )),
            ),
        }
    });

    (StatusCode::ACCEPTED, Json(accepted)).into_response()
}

pub(crate) async fn api_operation(
    State(state): State<AppState>,
    Path(operation_id): Path<String>,
) -> Response {
    if valid_operation_id(&operation_id)
        && let Some(status) = state.operations.get(&operation_id)
    {
        return Json(status).into_response();
    }
    failure_response(HttpFailure {
        status: StatusCode::NOT_FOUND,
        code: "operation_state_lost".into(),
        title: "Operation state unavailable".into(),
        detail: "The process-local maintenance operation state is unavailable.".into(),
        request_id: state.security.request_id(),
        retryable: false,
    })
}

pub(crate) fn valid_operation_id(operation_id: &str) -> bool {
    (22..=128).contains(&operation_id.len())
        && operation_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}

fn single_content_type(headers: &HeaderMap) -> Option<&str> {
    let mut values = headers.get_all(CONTENT_TYPE).iter();
    let value = values.next()?;
    if values.next().is_some() {
        return None;
    }
    value.to_str().ok()
}

fn is_exact_multipart_content_type(headers: &HeaderMap) -> bool {
    let Some(value) = single_content_type(headers) else {
        return false;
    };
    let Ok(media_type) = value.parse::<mime::Mime>() else {
        return false;
    };
    if media_type.type_() != mime::MULTIPART || media_type.subtype() != mime::FORM_DATA {
        return false;
    }
    let mut parameters = media_type.params();
    matches!(
        parameters.next(),
        Some((name, value)) if name == mime::BOUNDARY && !value.as_str().is_empty()
    ) && parameters.next().is_none()
}

fn is_exact_json_content_type(headers: &HeaderMap) -> bool {
    single_content_type(headers)
        .and_then(|value| value.parse::<mime::Mime>().ok())
        .is_some_and(|media_type| media_type == mime::APPLICATION_JSON)
}

pub(crate) fn has_exact_part_content_type(headers: &HeaderMap, expected: &mime::Mime) -> bool {
    single_content_type(headers)
        .and_then(|value| value.parse::<mime::Mime>().ok())
        .is_some_and(|media_type| media_type == *expected)
}

pub(crate) async fn api_creator_session(
    State(state): State<AppState>,
    Path((project_key, session)): Path<(String, String)>,
) -> Response {
    let gate_key = project_key.clone();
    api_blocking(state.clone(), gate_key, move |service| {
        service.get_creator_session(&project_key, &session)
    })
    .await
}

pub(crate) async fn api_creator_session_diagnostics(
    State(state): State<AppState>,
    Path((project_key, session)): Path<(String, String)>,
) -> Response {
    let gate_key = project_key.clone();
    api_blocking(state.clone(), gate_key, move |service| {
        service.get_creator_session_diagnostic(&project_key, &session)
    })
    .await
}

pub(crate) async fn api_creator_image(
    State(state): State<AppState>,
    Path((project_key, session, role)): Path<(String, String, String)>,
    headers: HeaderMap,
) -> Response {
    let values: Vec<_> = headers
        .get_all("x-synapse-source-confirmation")
        .iter()
        .collect();
    let confirmation = match values.as_slice() {
        [] => None,
        [value] => match value.to_str() {
            Ok(value)
                if value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit()) =>
            {
                Some(value.to_owned())
            }
            _ => {
                return failure_response(HttpFailure::request(
                    &state,
                    "local_request_denied",
                    "The source confirmation header is invalid.",
                ));
            }
        },
        _ => {
            return failure_response(HttpFailure::request(
                &state,
                "local_request_denied",
                "The source confirmation header must occur once.",
            ));
        }
    };
    let server_instance = state.security.server_instance().to_owned();
    let Some(role) = ImageRole::parse(&role) else {
        return failure_response(HttpFailure::not_found(
            &state,
            "The requested creator image role was not found.",
        ));
    };
    let role_name = match role {
        ImageRole::Original => "original",
        ImageRole::Current => "current",
        ImageRole::AiOutput => "ai-output",
    };
    let session_for_read = session.clone();
    let gate_key = project_key.clone();
    match run_blocking(
        state.clone(),
        Some(gate_key),
        move |service| match confirmation {
            Some(id) => service
                .get_creator_source_image(
                    &project_key,
                    &session_for_read,
                    &server_instance,
                    &id,
                    role,
                )
                .or_else(|_| {
                    service.get_creator_reuse_source_image(
                        &project_key,
                        &session_for_read,
                        &server_instance,
                        &id,
                        role,
                    )
                }),
            None => service.get_creator_session_image(&project_key, &session_for_read, role),
        },
    )
    .await
    {
        Ok(image) => image_response(image, &session, role_name),
        Err(BlockingError::Service(error)) => failure_response(HttpFailure::service(&state, error)),
        Err(BlockingError::Task) => failure_response(HttpFailure::internal(
            &state,
            "The creator image read task failed.",
        )),
    }
}

pub(crate) async fn api_import_inbox(
    State(state): State<AppState>,
    Path(project_key): Path<String>,
) -> Response {
    let gate_key = project_key.clone();
    api_blocking(state, gate_key, move |service| {
        service.list_import_inbox(&project_key)
    })
    .await
}

pub(crate) async fn api_stage_import_inbox(
    State(state): State<AppState>,
    Path((project_key, slug)): Path<(String, String)>,
) -> Response {
    let gate_key = project_key.clone();
    match run_blocking(state.clone(), Some(gate_key), move |service| {
        service.stage_import_inbox(&project_key, &slug)
    })
    .await
    {
        Ok(preview) => (StatusCode::CREATED, Json(preview)).into_response(),
        Err(BlockingError::Service(error)) => failure_response(HttpFailure::service(&state, error)),
        Err(BlockingError::Task) => failure_response(HttpFailure::internal(
            &state,
            "The inbox staging task failed.",
        )),
    }
}

pub(crate) async fn api_staged_import_image(
    State(state): State<AppState>,
    Path((project_key, stage_id, role)): Path<(String, String, String)>,
) -> Response {
    let Some(role) = ImageRole::parse(&role) else {
        return failure_response(HttpFailure::not_found(
            &state,
            "The requested staged image role was not found.",
        ));
    };
    let role_name = match role {
        ImageRole::Original => "original",
        ImageRole::Current => "current",
        ImageRole::AiOutput => "ai-output",
    };
    let gate_key = project_key.clone();
    let stage_id_for_read = stage_id.clone();
    match run_blocking(state.clone(), Some(gate_key), move |service| {
        service.staged_import_image(&project_key, &stage_id_for_read, role)
    })
    .await
    {
        Ok(image) => image_response(image, &stage_id, role_name),
        Err(BlockingError::Service(error)) => failure_response(HttpFailure::service(&state, error)),
        Err(BlockingError::Task) => failure_response(HttpFailure::internal(
            &state,
            "The staged image read task failed.",
        )),
    }
}

pub(crate) async fn api_cancel_staged_import_inbox(
    State(state): State<AppState>,
    Path((project_key, stage_id)): Path<(String, String)>,
) -> Response {
    let gate_key = project_key.clone();
    match run_blocking(state.clone(), Some(gate_key), move |service| {
        service.cancel_staged_import_inbox(&project_key, &stage_id)
    })
    .await
    {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(BlockingError::Service(error)) => failure_response(HttpFailure::service(&state, error)),
        Err(BlockingError::Task) => failure_response(HttpFailure::internal(
            &state,
            "The staged inbox cancellation task failed.",
        )),
    }
}

pub(crate) async fn api_begin_staged_import_inbox(
    State(state): State<AppState>,
    Path((project_key, stage_id)): Path<(String, String)>,
    request: AxumRequest,
) -> Response {
    if !is_exact_json_content_type(request.headers()) {
        return failure_response(HttpFailure::request(
            &state,
            "local_request_denied",
            "The request Content-Type must be exactly application/json.",
        ));
    }
    let body = match to_bytes(request.into_body(), MAX_STAGED_IMPORT_JSON_BYTES).await {
        Ok(body) => body,
        Err(_) => {
            return failure_response(HttpFailure::limit(
                &state,
                "The staged import request exceeds the 20 KiB wire limit.",
            ));
        }
    };
    let request = match serde_json::from_slice::<BeginStagedImportInboxRequest>(&body) {
        Ok(request) => request,
        Err(_) => {
            return failure_response(HttpFailure::request(
                &state,
                "local_request_denied",
                "The staged import JSON is invalid or contains an unknown or duplicate field.",
            ));
        }
    };
    let server_instance = state.security.server_instance().to_owned();
    let gate_key = project_key.clone();
    match run_blocking(state.clone(), Some(gate_key), move |service| {
        service.begin_staged_import_inbox(&project_key, &server_instance, &stage_id, request)
    })
    .await
    {
        Ok(pending) => (StatusCode::CREATED, Json(pending)).into_response(),
        Err(BlockingError::Service(error)) => failure_response(HttpFailure::service(&state, error)),
        Err(BlockingError::Task) => failure_response(HttpFailure::internal(
            &state,
            "The staged inbox proposal task failed.",
        )),
    }
}

async fn api_blocking<T, F>(state: AppState, project_key: String, operation: F) -> Response
where
    T: serde::Serialize + Send + 'static,
    F: FnOnce(&LocalService) -> Result<T, ServiceError> + Send + 'static,
{
    match run_blocking(state.clone(), Some(project_key), operation).await {
        Ok(value) => Json(value).into_response(),
        Err(BlockingError::Service(error)) => failure_response(HttpFailure::service(&state, error)),
        Err(BlockingError::Task) => {
            failure_response(HttpFailure::internal(&state, "The local read task failed."))
        }
    }
}

async fn run_blocking<T, F>(
    state: AppState,
    project_key: Option<String>,
    operation: F,
) -> Result<T, BlockingError>
where
    T: Send + 'static,
    F: FnOnce(&LocalService) -> Result<T, ServiceError> + Send + 'static,
{
    run_blocking_after_acquire(state, project_key, || {}, operation).await
}

pub(crate) async fn run_blocking_after_acquire<T, S, F>(
    state: AppState,
    project_key: Option<String>,
    on_started: S,
    operation: F,
) -> Result<T, BlockingError>
where
    T: Send + 'static,
    S: FnOnce() + Send + 'static,
    F: FnOnce(&LocalService) -> Result<T, ServiceError> + Send + 'static,
{
    let permit = state.blocking.acquire(project_key.as_deref()).await?;
    let service = state.service;
    // Queued maintenance operations transition only after both gates are
    // held, immediately before their synchronous work is dispatched.
    on_started();
    tokio::task::spawn_blocking(move || {
        // The permit deliberately lives in the blocking closure. Dropping the
        // handler future detaches the blocking task but cannot release either
        // gate before the synchronous Repository/SQLite operation finishes.
        let _permit = permit;
        operation(&service)
    })
    .await
    .map_err(|_| BlockingError::Task)?
    .map_err(BlockingError::Service)
}

fn parse_query<T: DeserializeOwned>(query: Option<&str>) -> Result<T, &'static str> {
    serde_urlencoded::from_str(query.unwrap_or_default())
        .map_err(|_| "The request query is invalid or contains an unknown field.")
}

fn image_response(image: CreatorImage, session: &str, role: &str) -> Response {
    let content_type = image.media_type.content_type();
    let disposition = if image.media_type.is_attachment() {
        format!("attachment; filename=\"{session}-{role}.bin\"")
    } else {
        "inline".to_owned()
    };
    let byte_len = image.bytes.len();
    let mut response = Response::new(Body::from(image.bytes));
    *response.status_mut() = StatusCode::OK;
    let headers = response.headers_mut();
    headers.insert(CONTENT_TYPE, HeaderValue::from_static(content_type));
    headers.insert(
        CONTENT_LENGTH,
        HeaderValue::from_str(&byte_len.to_string())
            .expect("a decimal usize is a valid header value"),
    );
    headers.insert(
        CONTENT_DISPOSITION,
        HeaderValue::from_str(&disposition)
            .expect("validated slugs produce a valid Content-Disposition"),
    );
    headers.insert(
        "x-synapse-blob-oid",
        HeaderValue::from_str(&image.blob_oid).expect("a validated OID is a valid header value"),
    );
    response
}

pub(crate) async fn index_page(State(state): State<AppState>, locale: Locale) -> Response {
    let m = locale.messages();
    let projects = state.service.list_projects();
    let mut cards = Vec::with_capacity(projects.projects.len());
    for project in projects.projects {
        let project_key = project.project_key;
        let gate_key = project_key.clone();
        let status = match run_blocking(state.clone(), Some(gate_key), move |service| {
            service.project_status(&project_key)
        })
        .await
        {
            Ok(status) => status,
            Err(BlockingError::Service(error)) => {
                return page_failure(&state, m, HttpFailure::service(&state, error));
            }
            Err(BlockingError::Task) => {
                return page_failure(
                    &state,
                    m,
                    HttpFailure::internal(&state, "The project dashboard could not be built."),
                );
            }
        };
        let project = status.project;
        cards.push(ProjectCardView {
            key: project.project_key,
            label: project.display_label,
            state_label: project_state_label(m, project.state),
            tone: project_state_tone(project.state),
            ref_count: status.snapshot.ref_count,
            complete_sessions: status.creator_session_counts.complete,
            pending_sessions: status.creator_session_counts.pending_review,
            incomplete_sessions: status.creator_session_counts.incomplete,
        });
    }

    // Archive listing degrades independently of the project dashboard: an
    // archive-root read failure (for example a resource_limit from too many
    // root entries) must not turn the whole project dashboard into a page
    // failure, since archives are server-wide state unrelated to any one
    // project's availability. A failure renders as an inline notice in the
    // archives section instead.
    let (archives, archives_error) =
        match run_blocking(state.clone(), None, |service| service.list_archives()).await {
            Ok(list) => (
                list.archives
                    .into_iter()
                    .map(|archive| ArchiveView {
                        archive_name: archive.archive_name,
                        state_label: archive_state_label(m, archive.state),
                        tone: archive_state_tone(archive.state),
                        checksum_preview: archive_checksum_preview(
                            archive.manifest_checksum.as_deref(),
                        ),
                    })
                    .collect::<Vec<_>>(),
                None,
            ),
            Err(BlockingError::Service(error)) => {
                (Vec::new(), Some(HttpFailure::service(&state, error).detail))
            }
            Err(BlockingError::Task) => (
                Vec::new(),
                Some("The archive listing task failed.".to_owned()),
            ),
        };

    render_template(
        &state,
        m,
        IndexTemplate {
            m,
            page_title: m.index.page_title,
            token: state.security.token(),
            projects: &cards,
            archives: &archives,
            archives_error: archives_error.as_deref(),
        },
    )
}

pub(crate) async fn project_page(
    State(state): State<AppState>,
    locale: Locale,
    Path(project_key): Path<String>,
) -> Response {
    project_tab_page(state, locale, project_key, "sessions").await
}

pub(crate) async fn project_import_page(
    State(state): State<AppState>,
    locale: Locale,
    Path(project_key): Path<String>,
) -> Response {
    project_tab_page(state, locale, project_key, "import").await
}

pub(crate) async fn project_maintenance_page(
    State(state): State<AppState>,
    locale: Locale,
    Path(project_key): Path<String>,
) -> Response {
    project_tab_page(state, locale, project_key, "maintenance").await
}

pub(crate) async fn project_history_page(
    State(state): State<AppState>,
    locale: Locale,
    Path(project_key): Path<String>,
) -> Response {
    project_tab_page(state, locale, project_key, "history").await
}

/// One project page: the session list, import, maintenance, or history.
/// Every page reads the same consistent dashboard snapshot.
async fn project_tab_page(
    state: AppState,
    locale: Locale,
    project_key: String,
    tab: &'static str,
) -> Response {
    let m = locale.messages();
    let key = project_key.clone();
    let dashboard = match run_dashboard(state.clone(), project_key).await {
        Ok(dashboard) => dashboard,
        Err(DashboardError::Service(error)) => {
            return page_failure(&state, m, HttpFailure::service(&state, error));
        }
        Err(DashboardError::Changed) => {
            return page_failure(
                &state,
                m,
                HttpFailure {
                    status: StatusCode::CONFLICT,
                    code: "ref_conflict".into(),
                    title: "Project changed during read".into(),
                    detail:
                        "The project changed while the dashboard was being built. Reload the page."
                            .into(),
                    request_id: state.security.request_id(),
                    retryable: true,
                },
            );
        }
        Err(DashboardError::Task) => {
            return page_failure(
                &state,
                m,
                HttpFailure::internal(&state, "The project dashboard read task failed."),
            );
        }
    };
    let refs = dashboard
        .refs
        .refs
        .into_iter()
        .map(|reference| RefView {
            name: reference.name,
            head: reference.head,
            event_id: reference.updated_event_id,
        })
        .collect::<Vec<_>>();
    let reflog = dashboard
        .reflog
        .entries
        .into_iter()
        .map(|entry| ReflogView {
            event_id: entry.event_id,
            ref_name: entry.ref_name,
            new_head: entry.new_head,
            message: entry
                .message
                .unwrap_or_else(|| m.project.no_reflog_message.into()),
        })
        .collect::<Vec<_>>();
    let sessions = dashboard
        .sessions
        .sessions
        .into_iter()
        .map(|session| SessionSummaryView::new(m, session))
        .collect::<Vec<_>>();
    let fsck_supported = dashboard.status.project.capabilities.fsck;
    let archive_export_supported = dashboard.status.project.capabilities.archive_export;
    let archive_restore_supported = dashboard.status.project.capabilities.archive_restore;
    let import_inbox_supported = state.service.import_inbox_configured(&key);
    // `run_dashboard` has already established that these views came from one
    // snapshot. A target is eligible for the browser workflow only when its
    // visible Ref and reflog histories are both empty. The restore worker
    // remains authoritative and repeats its own checks before copying data.
    let archive_restore_target_ready = refs.is_empty() && reflog.is_empty();
    let has_last_fsck = dashboard.status.last_fsck.is_some();
    let last_fsck_clean = dashboard
        .status
        .last_fsck
        .as_ref()
        .is_some_and(|result| result.clean);
    let last_fsck_objects = dashboard
        .status
        .last_fsck
        .as_ref()
        .map_or(0, |result| result.objects_verified);
    let last_fsck_issues = dashboard
        .status
        .last_fsck
        .as_ref()
        .map_or(0, |result| result.issue_count);
    let project_label = dashboard.status.project.display_label;
    let watermark = dashboard.status.snapshot.watermark;
    render_template(
        &state,
        m,
        ProjectTemplate {
            m,
            page_title: &project_label,
            token: state.security.token(),
            project_key: &key,
            project_label: &project_label,
            tab,
            inbox_ready: dashboard.inbox_ready,
            watermark: &watermark,
            complete_sessions: dashboard.status.creator_session_counts.complete,
            pending_sessions: dashboard.status.creator_session_counts.pending_review,
            incomplete_sessions: dashboard.status.creator_session_counts.incomplete,
            fsck_supported,
            archive_export_supported,
            archive_restore_supported,
            import_inbox_supported,
            archive_restore_target_ready,
            has_last_fsck,
            last_fsck_clean,
            last_fsck_objects,
            last_fsck_issues,
            refs: &refs,
            reflog: &reflog,
            sessions: &sessions,
        },
    )
}

struct Dashboard {
    status: synapse_local_service::ProjectStatus,
    refs: synapse_local_service::RefList,
    reflog: synapse_local_service::ReflogPage,
    sessions: synapse_local_service::CreatorSessionList,
    /// Ready import-inbox candidates; zero when no inbox is configured or the
    /// listing is unavailable, which never fails the page.
    inbox_ready: usize,
}

async fn run_dashboard(state: AppState, project_key: String) -> Result<Dashboard, DashboardError> {
    let gate_key = project_key.clone();
    run_blocking(state, Some(gate_key), move |service| {
        for _ in 0..3 {
            let status = service.project_status(&project_key)?;
            let refs = service.list_refs(&project_key)?;
            let after = refs
                .refs
                .iter()
                .filter_map(|reference| reference.updated_event_id.parse::<i64>().ok())
                .max()
                .map(|last| last.saturating_sub(20).max(0).to_string());
            let reflog = service.list_reflog(
                &project_key,
                ReflogQuery {
                    after_event_id: after,
                    limit: 20,
                    ..ReflogQuery::default()
                },
            )?;
            let sessions = service.list_creator_sessions(&project_key)?;
            let watermark = &status.snapshot.watermark;
            if refs.snapshot.watermark == *watermark
                && reflog.snapshot.watermark == *watermark
                && sessions.snapshot.watermark == *watermark
            {
                let inbox_ready = if service.import_inbox_configured(&project_key) {
                    service.list_import_inbox(&project_key).map_or(0, |list| {
                        list.items
                            .iter()
                            .filter(|item| item.ready && item.imported_session.is_none())
                            .count()
                    })
                } else {
                    0
                };
                return Ok(Some(Dashboard {
                    status,
                    refs,
                    reflog,
                    sessions,
                    inbox_ready,
                }));
            }
        }
        Ok(None)
    })
    .await
    .map_err(|error| match error {
        BlockingError::Service(error) => DashboardError::Service(error),
        BlockingError::Task => DashboardError::Task,
    })?
    .ok_or(DashboardError::Changed)
}

enum DashboardError {
    Service(ServiceError),
    Changed,
    Task,
}

pub(crate) async fn session_page(
    State(state): State<AppState>,
    locale: Locale,
    Path((project_key, session)): Path<(String, String)>,
) -> Response {
    let m = locale.messages();
    let project_key_for_read = project_key.clone();
    let session_for_read = session.clone();
    let gate_key = project_key.clone();
    let (project_label, detail, diagnostic, derived_sessions, candidate_count) =
        match run_blocking(state.clone(), Some(gate_key), move |service| {
            let project = service.project_status(&project_key_for_read)?.project;
            let (detail, diagnostic) = service
                .get_creator_session_with_diagnostic(&project.project_key, &session_for_read)?;
            let derived_sessions =
                service.creator_session_derivations(&project.project_key, &session_for_read)?;
            // The comparison link is an optional unverified hint: a failed
            // grouping read hides the link instead of failing the verified page.
            let candidate_count = service
                .creator_session_candidate_count(&project.project_key, &session_for_read)
                .unwrap_or(0);
            Ok((
                project.display_label,
                detail,
                diagnostic,
                derived_sessions,
                candidate_count,
            ))
        })
        .await
        {
            Ok(value) => value,
            Err(BlockingError::Service(error)) => {
                return page_failure(&state, m, HttpFailure::service(&state, error));
            }
            Err(BlockingError::Task) => {
                return page_failure(
                    &state,
                    m,
                    HttpFailure::internal(&state, "The creator session page could not be built."),
                );
            }
        };

    let view = SessionPageView::new(m, &project_key, &session, detail, diagnostic);
    let candidates_link = if candidate_count > 1 {
        m.candidates_link(candidate_count, MAX_CREATOR_CANDIDATES)
    } else {
        String::new()
    };
    render_template(
        &state,
        m,
        SessionTemplate {
            m,
            page_title: &session,
            token: state.security.token(),
            project_key: &project_key,
            project_label: &project_label,
            session: &session,
            complete: view.complete,
            pending: view.pending,
            show_evidence: view.show_evidence,
            state_label: &view.state_label,
            state_tone: &view.state_tone,
            state_description: &view.state_description,
            ai_output_source: &view.ai_output_source,
            review_id: &view.review_id,
            decision_url: &view.decision_url,
            disposition: &view.disposition,
            decision_outcome: &view.decision_outcome,
            rationale: &view.rationale,
            subject_label: &view.subject_label,
            creator_name: &view.creator_name,
            decision_recorded_at: &view.decision_recorded_at,
            generation_note: &view.generation_note,
            source: view.source.as_ref(),
            reuse_source: view.reuse_source.as_ref(),
            reuse_available: view.reuse_available,
            reuse_reference: view.reuse_reference.as_ref(),
            annotations: &view.annotations,
            annotations_json: &view.annotations_json,
            annotations_unavailable: view.annotations_unavailable,
            selected: &view.selected,
            fsck_objects: view.fsck_objects,
            images: &view.images,
            has_comparison: view.has_comparison,
            comparison_outcome: &view.comparison_outcome,
            comparison_warning: &view.comparison_warning,
            comparison_status: &view.comparison_status,
            comparison_comparability: &view.comparison_comparability,
            comparison_adapter: &view.comparison_adapter,
            comparison_replay: &view.comparison_replay,
            timeline: &view.timeline,
            diagnostic: &view.diagnostic,
            diagnostic_proposal_ref: &view.diagnostic_proposal_ref,
            diagnostic_proposal_head: &view.diagnostic_proposal_head,
            diagnostic_decision_ref: &view.diagnostic_decision_ref,
            diagnostic_decision_head: &view.diagnostic_decision_head,
            report_proposal_head: &view.report_proposal_head,
            report_decision_head: &view.report_decision_head,
            derived_sessions: &derived_sessions,
            candidates_link: &candidates_link,
        },
    )
}

/// Show the AI outputs of sessions that record the same Original and Current
/// as `session`. The grouping is unverified and read-only; every image comes
/// from its own session's verified image route, loaded lazily by the browser.
pub(crate) async fn candidates_page(
    State(state): State<AppState>,
    locale: Locale,
    Path((project_key, session)): Path<(String, String)>,
) -> Response {
    let m = locale.messages();
    let project_key_for_read = project_key.clone();
    let session_for_read = session.clone();
    let (project_label, group) =
        match run_blocking(state.clone(), Some(project_key.clone()), move |service| {
            // The grouping validates the session name before any read. The
            // label comes from the startup catalog, not a project-wide scan.
            let group =
                service.creator_session_candidates(&project_key_for_read, &session_for_read)?;
            let project = service.project(&project_key_for_read)?;
            Ok((project.display_label, group))
        })
        .await
        {
            Ok(value) => value,
            Err(BlockingError::Service(error)) => {
                return page_failure(&state, m, HttpFailure::service(&state, error));
            }
            Err(BlockingError::Task) => {
                return page_failure(
                    &state,
                    m,
                    HttpFailure::internal(&state, "The candidate comparison could not be built."),
                );
            }
        };

    let image_url = |candidate: &str, role: &str| {
        format!("/api/v1/projects/{project_key}/creator-sessions/{candidate}/images/{role}")
    };
    let references = ["original", "current"]
        .into_iter()
        .map(|role| ImageView {
            label: m.role_label(role),
            alt: m.candidate_reference_alt(role, &session),
            url: image_url(&session, role),
            oid: String::new(),
            download_name: format!("{session}-{role}.bin"),
        })
        .collect::<Vec<_>>();
    let shown = group.candidates.len();
    let candidates = group
        .candidates
        .into_iter()
        .map(|summary| CandidateView {
            opened: summary.session == session,
            image_url: image_url(&summary.session, "ai-output"),
            image_alt: m.candidate_output_alt(&summary.session),
            decision_text: candidate_decision_text(m, &summary),
            summary: SessionSummaryView::new(m, summary),
        })
        .collect::<Vec<_>>();
    let limits = m.candidates_limits(MAX_CREATOR_SESSION_SUMMARIES, MAX_CREATOR_CANDIDATES);
    let shown_note = if group.matched > shown {
        m.candidates_shown(shown, group.matched)
    } else {
        String::new()
    };
    let comparison_note = if group.comparison_limited {
        m.candidates_comparison_limited(MAX_CREATOR_SESSION_SUMMARIES)
    } else {
        String::new()
    };
    render_template(
        &state,
        m,
        CandidatesTemplate {
            m,
            page_title: m.candidates.page_title,
            token: state.security.token(),
            project_key: &project_key,
            project_label: &project_label,
            session: &session,
            references_available: group.references_available,
            references: &references,
            candidates: &candidates,
            limits: &limits,
            shown_note: &shown_note,
            comparison_note: &comparison_note,
        },
    )
}

pub(crate) async fn not_found(
    State(state): State<AppState>,
    locale: Locale,
    OriginalUri(uri): OriginalUri,
) -> Response {
    let failure = HttpFailure::not_found(&state, "The requested local resource was not found.");
    if uri.path().starts_with("/api/v1") {
        failure_response(failure)
    } else {
        page_failure(&state, locale.messages(), failure)
    }
}

pub(crate) async fn method_not_allowed(
    State(state): State<AppState>,
    locale: Locale,
    OriginalUri(uri): OriginalUri,
) -> Response {
    let failure = HttpFailure {
        status: StatusCode::METHOD_NOT_ALLOWED,
        code: "local_request_denied".into(),
        title: "Method not allowed".into(),
        detail: "This local resource does not support the requested method.".into(),
        request_id: state.security.request_id(),
        retryable: false,
    };
    if uri.path().starts_with("/api/v1") {
        failure_response(failure)
    } else {
        page_failure(&state, locale.messages(), failure)
    }
}

fn service_operation_problem(state: &AppState, error: ServiceError) -> ServiceProblem {
    let failure = HttpFailure::service(state, error);
    ServiceProblem {
        r#type: format!("urn:synapsegit:error:{}", failure.code),
        title: failure.title,
        status: failure.status.as_u16(),
        code: failure.code,
        detail: failure.detail,
        request_id: failure.request_id,
        retryable: failure.retryable,
    }
}

fn operation_problem(
    state: &AppState,
    status: StatusCode,
    code: &str,
    detail: &str,
    retryable: bool,
) -> ServiceProblem {
    ServiceProblem {
        r#type: format!("urn:synapsegit:error:{code}"),
        title: status
            .canonical_reason()
            .unwrap_or("Local application error")
            .into(),
        status: status.as_u16(),
        code: code.into(),
        detail: detail.into(),
        request_id: state.security.request_id(),
        retryable,
    }
}

fn failure_response(failure: HttpFailure) -> Response {
    problem_response(
        failure.status,
        &failure.code,
        &failure.title,
        &failure.detail,
        failure.request_id,
        failure.retryable,
    )
}

/// Render an HTML error page. The heading and summary are localized from the
/// stable status and code; the server's English detail is shown unchanged.
fn page_failure(state: &AppState, m: &'static Messages, failure: HttpFailure) -> Response {
    let status_text = failure.status.as_u16().to_string();
    let heading = m.error_heading(failure.status);
    let template = ErrorTemplate {
        m,
        page_title: heading,
        token: state.security.token(),
        status: &status_text,
        heading,
        summary: m.error_summary(&failure.code),
        detail: &failure.detail,
        request_id: &failure.request_id,
    };
    match template.render() {
        Ok(html) => (failure.status, Html(html)).into_response(),
        Err(_) => failure_response(failure),
    }
}

fn render_template(state: &AppState, m: &'static Messages, template: impl Template) -> Response {
    match template.render() {
        Ok(html) => Html(html).into_response(),
        Err(_) => page_failure(
            state,
            m,
            HttpFailure::internal(state, "The local page could not be rendered."),
        ),
    }
}

pub(crate) async fn api_creator_source(
    State(state): State<AppState>,
    Path((project_key, session)): Path<(String, String)>,
) -> Response {
    let gate_key = project_key.clone();
    let instance = state.security.server_instance().to_owned();
    api_blocking(state.clone(), gate_key, move |service| {
        service.prepare_creator_source(&project_key, &session, &instance)
    })
    .await
}

pub(crate) async fn api_creator_reuse_source(
    State(state): State<AppState>,
    Path((project_key, session)): Path<(String, String)>,
) -> Response {
    let instance = state.security.server_instance().to_owned();
    let gate_key = project_key.clone();
    api_blocking(state.clone(), gate_key, move |service| {
        service.prepare_creator_reuse_source(&project_key, &session, &instance)
    })
    .await
}

pub(crate) async fn derive_page(
    State(state): State<AppState>,
    locale: Locale,
    Path((project_key, session)): Path<(String, String)>,
) -> Response {
    let m = locale.messages();
    let key = project_key.clone();
    let source = session.clone();
    let instance = state.security.server_instance().to_owned();
    let (label, preview) = match run_blocking(state.clone(), Some(key.clone()), move |service| {
        let label = service.project_status(&key)?.project.display_label;
        let preview = service.prepare_creator_source(&key, &source, &instance)?;
        Ok((label, preview))
    })
    .await
    {
        Ok(value) => value,
        Err(BlockingError::Service(error)) => {
            return page_failure(&state, m, HttpFailure::service(&state, error));
        }
        Err(BlockingError::Task) => {
            return page_failure(
                &state,
                m,
                HttpFailure::internal(&state, "The source preview could not be built."),
            );
        }
    };
    render_template(
        &state,
        m,
        DeriveTemplate {
            m,
            page_title: m.derive.page_title,
            token: state.security.token(),
            project_key: &project_key,
            project_label: &label,
            preview: &preview,
        },
    )
}

pub(crate) async fn reuse_page(
    State(state): State<AppState>,
    locale: Locale,
    Path((project_key, session)): Path<(String, String)>,
) -> Response {
    let m = locale.messages();
    let key = project_key.clone();
    let source = session.clone();
    let instance = state.security.server_instance().to_owned();
    let (label, preview) = match run_blocking(state.clone(), Some(key.clone()), move |service| {
        Ok((
            service.project_status(&key)?.project.display_label,
            service.prepare_creator_reuse_source(&key, &source, &instance)?,
        ))
    })
    .await
    {
        Ok(value) => value,
        Err(BlockingError::Service(error)) => {
            return page_failure(&state, m, HttpFailure::service(&state, error));
        }
        Err(BlockingError::Task) => {
            return page_failure(
                &state,
                m,
                HttpFailure::internal(&state, "The reuse preview could not be built."),
            );
        }
    };
    render_template(
        &state,
        m,
        ReuseTemplate {
            m,
            page_title: m.reuse.page_title,
            token: state.security.token(),
            project_key: &project_key,
            project_label: &label,
            preview: &preview,
        },
    )
}

pub(crate) async fn presentation_page(
    State(state): State<AppState>,
    locale: Locale,
    Path(project_key): Path<String>,
) -> Response {
    let m = locale.messages();
    let key = project_key.clone();
    let (label, sessions) = match run_blocking(state.clone(), Some(key.clone()), move |service| {
        let label = service.project_status(&key)?.project.display_label;
        let sessions = service
            .list_creator_sessions(&key)?
            .sessions
            .into_iter()
            .filter(|session| session.state == synapse_local_service::CreatorSessionState::Complete)
            .map(|session| session.session)
            .collect::<Vec<_>>();
        Ok((label, sessions))
    })
    .await
    {
        Ok(value) => value,
        Err(BlockingError::Service(error)) => {
            return page_failure(&state, m, HttpFailure::service(&state, error));
        }
        Err(BlockingError::Task) => {
            return page_failure(
                &state,
                m,
                HttpFailure::internal(&state, "The session list could not be loaded."),
            );
        }
    };
    render_template(
        &state,
        m,
        crate::templates::PresentationTemplate {
            m,
            page_title: m.presentation.page_title,
            token: state.security.token(),
            project_key: &project_key,
            project_label: &label,
            sessions: &sessions,
        },
    )
}

pub(crate) async fn api_presentation_sidecar(
    State(state): State<AppState>,
    Path(project_key): Path<String>,
    request: AxumRequest,
) -> Response {
    if !is_exact_json_content_type(request.headers()) {
        return failure_response(HttpFailure::request(
            &state,
            "local_request_denied",
            "The request Content-Type must be exactly application/json.",
        ));
    }
    let body = match to_bytes(request.into_body(), 128 * 1024).await {
        Ok(body) => body,
        Err(_) => {
            return failure_response(HttpFailure::limit(
                &state,
                "The presentation request exceeds the 128 KiB wire limit.",
            ));
        }
    };
    let input =
        match serde_json::from_slice::<synapse_local_service::PresentationSidecarRequest>(&body) {
            Ok(input) => input,
            Err(_) => {
                return failure_response(HttpFailure::request(
                    &state,
                    "local_request_denied",
                    "The presentation JSON is invalid or contains an unknown or duplicate field.",
                ));
            }
        };
    let key = project_key.clone();
    api_blocking(state.clone(), key, move |service| {
        service.prepare_presentation_sidecar(&project_key, input)
    })
    .await
}

/// Return the narrowly scoped public-text suggestions for a selected session.
/// Local-request authentication is enforced by the application middleware.
pub(crate) async fn api_presentation_suggestions(
    State(state): State<AppState>,
    Path((project_key, session)): Path<(String, String)>,
) -> Response {
    let gate_key = project_key.clone();
    api_blocking(state.clone(), gate_key, move |service| {
        service.presentation_suggestions(&project_key, &session)
    })
    .await
}
