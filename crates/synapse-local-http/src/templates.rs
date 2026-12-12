use askama::Template;
use axum::http::header::CONTENT_TYPE;
use axum::response::{IntoResponse, Response};

use crate::i18n::Messages;
use crate::views::{
    ArchiveView, CandidatesPageView, ImageView, ProjectCardView, RefView, ReflogView,
    SessionPageView, SessionSummaryView, TimelineView,
};

pub(crate) const APP_CSS: &str = include_str!("../assets/app.css");
pub(crate) const APP_JS: &str = include_str!("../assets/app.js");
// Byte-identical copy of docs/assets/brand/synapsegit-icon.svg, kept inside the
// crate because the container build context excludes docs/.
pub(crate) const APP_ICON: &str = include_str!("../assets/icon.svg");

pub(crate) async fn css_asset() -> Response {
    ([(CONTENT_TYPE, "text/css; charset=utf-8")], APP_CSS).into_response()
}

pub(crate) async fn js_asset() -> Response {
    ([(CONTENT_TYPE, "text/javascript; charset=utf-8")], APP_JS).into_response()
}

pub(crate) async fn icon_asset() -> Response {
    ([(CONTENT_TYPE, "image/svg+xml")], APP_ICON).into_response()
}

#[derive(Template)]
#[template(path = "index.html")]
pub(crate) struct IndexTemplate<'a> {
    pub(crate) m: &'static Messages,
    pub(crate) page_title: &'a str,
    pub(crate) token: &'a str,
    pub(crate) projects: &'a [ProjectCardView],
    pub(crate) archives: &'a [ArchiveView],
    pub(crate) archives_error: Option<&'a str>,
}

#[derive(Template)]
#[template(path = "project.html")]
pub(crate) struct ProjectTemplate<'a> {
    pub(crate) m: &'static Messages,
    pub(crate) page_title: &'a str,
    pub(crate) token: &'a str,
    pub(crate) project_key: &'a str,
    pub(crate) project_label: &'a str,
    /// One of `sessions`, `import`, `maintenance`, or `history`.
    pub(crate) tab: &'static str,
    /// Ready import-inbox candidates, shown on the Import link.
    pub(crate) inbox_ready: usize,
    pub(crate) watermark: &'a str,
    pub(crate) complete_sessions: usize,
    pub(crate) pending_sessions: usize,
    pub(crate) incomplete_sessions: usize,
    pub(crate) fsck_supported: bool,
    pub(crate) archive_export_supported: bool,
    pub(crate) archive_restore_supported: bool,
    pub(crate) import_inbox_supported: bool,
    pub(crate) archive_restore_target_ready: bool,
    pub(crate) has_last_fsck: bool,
    pub(crate) last_fsck_clean: bool,
    pub(crate) last_fsck_objects: usize,
    pub(crate) last_fsck_issues: usize,
    pub(crate) refs: &'a [RefView],
    pub(crate) reflog: &'a [ReflogView],
    pub(crate) sessions: &'a [SessionSummaryView],
    /// Suggested unused session name for today's UTC date; empty when none.
    /// The default-name hint is shown only when this is non-empty, until the
    /// page script picks the device's date.
    pub(crate) session_default: &'a str,
    /// JSON map from `YYYY-MM-DD` to a suggested session name or `null`, for
    /// the page script to pick the device's date; empty when none.
    pub(crate) session_defaults_by_date: &'a str,
    /// Space-separated names of the listed sessions, for the Import form's
    /// already-used notice.
    pub(crate) listed_sessions: &'a str,
    /// Suggested unused archive name for today's UTC date; empty when none.
    pub(crate) archive_default: &'a str,
    /// JSON map from `YYYY-MM-DD` to a suggested archive name or `null`;
    /// empty when none.
    pub(crate) archive_defaults_by_date: &'a str,
}

#[derive(Template)]
#[template(path = "session.html")]
pub(crate) struct SessionTemplate<'a> {
    pub(crate) m: &'static Messages,
    pub(crate) page_title: &'a str,
    pub(crate) token: &'a str,
    pub(crate) project_key: &'a str,
    pub(crate) project_label: &'a str,
    pub(crate) session: &'a str,
    pub(crate) complete: bool,
    pub(crate) pending: bool,
    pub(crate) show_evidence: bool,
    pub(crate) state_label: &'a str,
    pub(crate) state_tone: &'a str,
    pub(crate) state_description: &'a str,
    pub(crate) ai_output_source: &'a str,
    pub(crate) review_id: &'a str,
    pub(crate) decision_url: &'a str,
    pub(crate) disposition: &'a str,
    pub(crate) decision_outcome: &'a str,
    pub(crate) rationale: &'a str,
    pub(crate) subject_label: &'a str,
    pub(crate) creator_name: &'a str,
    pub(crate) decision_recorded_at: &'a crate::views::TimeView,
    pub(crate) generation_note: &'a str,
    pub(crate) generation_note_unavailable: bool,
    pub(crate) source: Option<&'a synapse_local_service::CreatorSourceBinding>,
    pub(crate) reuse_source: Option<&'a synapse_local_service::CreatorReuseSourceBinding>,
    pub(crate) reuse_available: bool,
    pub(crate) reuse_reference: Option<&'a synapse_local_service::CreatorReuseReferenceContext>,
    pub(crate) annotations: &'a [synapse_local_service::CreatorPin],
    pub(crate) annotations_json: &'a str,
    pub(crate) annotations_unavailable: bool,
    pub(crate) selected: &'a str,
    pub(crate) fsck_objects: usize,
    pub(crate) images: &'a [ImageView],
    pub(crate) has_comparison: bool,
    pub(crate) comparison_outcome: &'a str,
    pub(crate) comparison_warning: &'a str,
    pub(crate) comparison_status: &'a str,
    pub(crate) comparison_comparability: &'a str,
    pub(crate) comparison_adapter: &'a str,
    pub(crate) comparison_replay: &'a str,
    pub(crate) timeline: &'a [TimelineView],
    pub(crate) diagnostic: &'a str,
    pub(crate) diagnostic_proposal_ref: &'a str,
    pub(crate) diagnostic_proposal_head: &'a str,
    pub(crate) diagnostic_decision_ref: &'a str,
    pub(crate) diagnostic_decision_head: &'a str,
    pub(crate) report_proposal_head: &'a str,
    pub(crate) report_decision_head: &'a str,
    pub(crate) derived_sessions: &'a [String],
    /// The comparison link text; empty unless another session records the
    /// same Original and Current in the unverified overview.
    pub(crate) candidates_link: &'a str,
    pub(crate) candidates_hint: &'a str,
}

impl<'a> SessionTemplate<'a> {
    /// The one mapping from a session view to its page, shared by the handler
    /// and the rendering tests.
    pub(crate) fn from_view(
        m: &'static Messages,
        token: &'a str,
        project_key: &'a str,
        project_label: &'a str,
        session: &'a str,
        view: &'a SessionPageView,
        derived_sessions: &'a [String],
    ) -> Self {
        Self {
            m,
            page_title: session,
            token,
            project_key,
            project_label,
            session,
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
            generation_note_unavailable: view.generation_note_unavailable,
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
            derived_sessions,
            // The comparison link comes from the unverified grouping, not the
            // verified view; the session page handler sets it when it applies.
            candidates_link: "",
            candidates_hint: "",
        }
    }
}

#[derive(Template)]
#[template(path = "error.html")]
pub(crate) struct ErrorTemplate<'a> {
    pub(crate) m: &'static Messages,
    pub(crate) page_title: &'a str,
    pub(crate) token: &'a str,
    pub(crate) status: &'a str,
    pub(crate) heading: &'a str,
    pub(crate) summary: &'a str,
    pub(crate) detail: &'a str,
    pub(crate) request_id: &'a str,
}

#[derive(Template)]
#[template(path = "derive.html")]
pub(crate) struct DeriveTemplate<'a> {
    pub(crate) m: &'static Messages,
    pub(crate) page_title: &'a str,
    pub(crate) token: &'a str,
    pub(crate) project_key: &'a str,
    pub(crate) project_label: &'a str,
    pub(crate) preview: &'a synapse_local_service::CreatorSourcePreview,
}

#[derive(Template)]
#[template(path = "reuse.html")]
pub(crate) struct ReuseTemplate<'a> {
    pub(crate) m: &'static Messages,
    pub(crate) page_title: &'a str,
    pub(crate) token: &'a str,
    pub(crate) project_key: &'a str,
    pub(crate) project_label: &'a str,
    pub(crate) preview: &'a synapse_local_service::CreatorReuseSourcePreview,
}

#[derive(Template)]
#[template(path = "candidates.html")]
pub(crate) struct CandidatesTemplate<'a> {
    pub(crate) m: &'static Messages,
    pub(crate) page_title: &'a str,
    pub(crate) token: &'a str,
    pub(crate) project_key: &'a str,
    pub(crate) project_label: &'a str,
    pub(crate) session: &'a str,
    pub(crate) view: &'a CandidatesPageView,
}

#[derive(Template)]
#[template(path = "presentation.html")]
pub(crate) struct PresentationTemplate<'a> {
    pub(crate) m: &'static Messages,
    pub(crate) page_title: &'a str,
    pub(crate) token: &'a str,
    pub(crate) project_key: &'a str,
    pub(crate) project_label: &'a str,
    pub(crate) sessions: &'a [String],
}
