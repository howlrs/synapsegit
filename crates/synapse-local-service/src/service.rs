use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::error::Error;
use std::fmt::{self, Write as _};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::mem;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};
use synapse_core::{
    ArchiveExportLimits, ArchiveInspectionBudget, ArchiveInspectionLimits, ArchiveInspectionState,
    ArchiveRestoreLimits, FsckLimits, Repository, RepositoryError, TombstoneScanLimits,
    inspect_archive_with_budget,
};
use synapse_creator::{
    CREATOR_RESERVED_PENDING_DECISIONS, CreatorBeginOptions,
    CreatorComparisonReport as CoreComparisonReport, CreatorDecisionOptions,
    CreatorDisposition as CoreCreatorDisposition, CreatorError, CreatorPendingDecisionState,
    CreatorPendingReceipt as CorePendingReceipt, CreatorReport as CoreCreatorReport,
    CreatorRunReceipt as CoreRunReceipt, CreatorSessionState as CoreCreatorSessionState,
    CreatorSnapshotReport, CreatorTimelineEntry as CoreTimelineEntry,
    IMPORT_INBOX_MANIFEST_MAX_BYTES, IMPORT_INBOX_MANIFEST_NAME, ImportInboxFile,
    ImportInboxManifest, PendingCreatorSession as CorePendingCreatorSession,
    begin_creator_session_with_note_existing as core_begin,
    begin_creator_session_with_reuse_source_existing, creator_report_from_snapshot,
    creator_reuse_source_context_from_binding, creator_reuse_source_display_from_snapshot,
    creator_reuse_source_from_snapshot, decide_creator_session_with_annotations as core_decide,
    discover_creator_sessions, read_creator_session_overview,
};
use synapse_sqlite::{
    MAX_REF_SNAPSHOT_ENTRIES, MAX_REFLOG_PAGE_ENTRIES, RefArchiveExportLimits, RefSnapshot,
    RefStoreError, ReflogEntry as CoreReflogEntry,
};

use crate::CatalogError;
use crate::catalog::{CatalogEntry, ProjectCatalog, ProjectRegistration, is_slug};
use crate::dto::*;

pub const MAX_PROJECTS: usize = 1_000;
pub const MAX_REFS: usize = MAX_REF_SNAPSHOT_ENTRIES;
pub const MAX_CREATOR_SESSIONS: usize = 50_000;
/// The dashboard reads no more than this many ref-selected rows. Each visible
/// persisted row receives at most six unverified structured CAS reads.
pub const MAX_CREATOR_SESSION_SUMMARIES: usize = 200;
/// The candidate comparison page shows at most this many sessions, including
/// the opened one. Each shown AI output is a separate verified image read.
pub const MAX_CREATOR_CANDIDATES: usize = 6;
pub const IMAGE_RESPONSE_MAX_BYTES: u64 = 64 * 1024 * 1024;
pub const MAX_PENDING_CREATOR_SESSIONS: usize = 64;
pub const MAX_PENDING_CREATOR_SESSIONS_PER_PROJECT: usize = 8;
pub const MAX_IMPORT_INBOX_ITEMS: usize = 256;
pub const MAX_STAGED_IMPORTS: usize = 8;
const CREATOR_PROPOSAL_REF_PREFIX: &str = "proposal/creator-agent/";
const CREATOR_DECISION_REF_PREFIX: &str = "decision/creator/";
const STAGED_IMPORT_TTL: Duration = Duration::from_secs(15 * 60);
/// Server-fixed work ceiling for one HTTP-facing maintenance integrity check.
///
/// These values intentionally live at the service boundary rather than using
/// `FsckLimits::default()` so a Core default change cannot silently expand the
/// work admitted by the localhost application.
pub const MAINTENANCE_FSCK_LIMITS: FsckLimits = FsckLimits {
    max_ref_roots: 100_000,
    max_objects: 100_000,
    max_object_bytes: 1024 * 1024 * 1024 * 1024,
    max_closure_nodes: 1_000_000,
    max_closure_edges: 10_000_000,
    tombstone_scan: TombstoneScanLimits {
        max_record_objects: 100_000,
        max_record_bytes: 1024 * 1024 * 1024,
    },
};
/// Server-fixed work ceiling for one HTTP-facing archive export.
///
/// These values intentionally mirror the current Core local profile without
/// calling `ArchiveExportLimits::default()`, so a future Core default change
/// cannot silently expand work admitted by the localhost transport.
pub const MAINTENANCE_ARCHIVE_EXPORT_LIMITS: ArchiveExportLimits = ArchiveExportLimits {
    max_objects: 100_000,
    max_object_bytes: 1024 * 1024 * 1024 * 1024,
    max_head_validation_nodes: 1_000_000,
    max_head_validation_edges: 10_000_000,
    tombstone_scan: TombstoneScanLimits {
        max_record_objects: 100_000,
        max_record_bytes: 1024 * 1024 * 1024,
    },
    ref_archive: RefArchiveExportLimits {
        max_refs: 100_000,
        max_reflog_entries: 100_000,
        max_text_bytes: 64 * 1024 * 1024,
    },
};
/// Server-fixed work ceiling for one HTTP-facing archive restore.
///
/// These values intentionally mirror the current Core local profile without
/// calling `ArchiveRestoreLimits::default()`, so a future Core default change
/// cannot silently expand work admitted by the localhost transport.
pub const MAINTENANCE_ARCHIVE_RESTORE_LIMITS: ArchiveRestoreLimits = ArchiveRestoreLimits {
    max_objects: 100_000,
    max_object_bytes: 1024 * 1024 * 1024 * 1024,
    max_head_validation_nodes: 1_000_000,
    max_head_validation_edges: 10_000_000,
    tombstone_scan: TombstoneScanLimits {
        max_record_objects: 100_000,
        max_record_bytes: 1024 * 1024 * 1024,
    },
    ref_archive: RefArchiveExportLimits {
        max_refs: 100_000,
        max_reflog_entries: 100_000,
        max_text_bytes: 64 * 1024 * 1024,
    },
};
const _: () = assert!(
    MAX_PENDING_CREATOR_SESSIONS_PER_PROJECT <= CREATOR_RESERVED_PENDING_DECISIONS,
    "service pending capacity must fit the creator decision reservation"
);

/// Resource limits for one HTTP-facing bounded archive listing.
///
/// `max_root_entries` bounds the server-owned archive root's direct entry
/// count before inspection begins; `inspection` supplies one cumulative
/// [`ArchiveInspectionBudget`] shared by every candidate archive in the
/// listing. Kept server-fixed for the same reason as
/// [`MAINTENANCE_FSCK_LIMITS`]: a Core default change must not silently
/// change what the localhost application admits.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ArchiveListLimits {
    /// Maximum number of direct entries read from the archive root,
    /// counting every raw `readdir` entry regardless of whether it is a
    /// slug name, a directory, or ultimately admitted as a candidate
    /// archive.
    pub max_root_entries: usize,
    /// Operation-wide inspection limits shared across all candidate entries.
    pub inspection: ArchiveInspectionLimits,
}

/// Server-fixed work ceiling for one HTTP-facing archive listing.
///
/// `max_root_entries` matches `ArchiveList`'s openapi `maxItems: 100000`
/// (`api/local/v1/openapi.json`), so a root that itself fits within the
/// contractual response size cannot separately be rejected by this ceiling.
/// The inspection object and byte ceilings apply once across the complete
/// listing rather than being replenished for every root entry.
pub const ARCHIVE_LIST_LIMITS: ArchiveListLimits = ArchiveListLimits {
    max_root_entries: 100_000,
    inspection: ArchiveInspectionLimits {
        max_objects: 100_000,
        max_object_bytes: 1024 * 1024 * 1024 * 1024,
    },
};

/// A safe application-facing failure. Nested repository paths, SQL details,
/// and raw dependency errors are intentionally not retained.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ServiceError {
    code: String,
    detail: String,
    retryable: bool,
    diagnostic: Option<String>,
}

impl ServiceError {
    fn new(code: impl Into<String>, detail: impl Into<String>, retryable: bool) -> Self {
        Self {
            code: code.into(),
            detail: detail.into(),
            retryable,
            diagnostic: None,
        }
    }

    /// The local application is stopping and no longer starts repository
    /// work. Nothing was started for the request, so retrying once the
    /// application runs again is safe.
    pub fn stopping() -> Self {
        Self::new(
            "service_unavailable",
            "The local application is stopping; retry after it starts again.",
            true,
        )
    }

    fn with_diagnostic(mut self, diagnostic: impl Into<String>) -> Self {
        self.diagnostic = Some(diagnostic.into());
        self
    }

    fn project_not_found() -> Self {
        Self::new(
            "project_not_found",
            "The requested project was not found.",
            false,
        )
    }

    fn session_not_found() -> Self {
        Self::new(
            "creator_session_not_found",
            "The requested creator session was not found.",
            false,
        )
    }

    fn storage() -> Self {
        Self::new(
            "storage_error",
            "The local project could not be read.",
            true,
        )
    }

    fn review_busy() -> Self {
        Self::new(
            "creator_review_busy",
            "The creator review is already being decided.",
            true,
        )
    }

    fn review_state_lost() -> Self {
        Self::new(
            "creator_review_state_lost",
            "The creator review is not available in this server process.",
            false,
        )
    }

    fn outcome_unknown() -> Self {
        Self::new(
            "creator_outcome_unknown",
            "The creator publication outcome is unknown and will not be retried automatically.",
            false,
        )
    }

    pub fn code(&self) -> &str {
        &self.code
    }

    pub fn detail(&self) -> &str {
        &self.detail
    }

    pub const fn retryable(&self) -> bool {
        self.retryable
    }

    /// Local-only diagnostic context retained for process logging. It can
    /// contain repository paths or nested storage details and must never be
    /// copied into a response.
    pub fn diagnostic(&self) -> Option<&str> {
        self.diagnostic.as_deref()
    }

    pub fn to_problem(&self, status: u16, request_id: impl Into<String>) -> Problem {
        Problem {
            r#type: format!("urn:synapsegit:error:{}", self.code),
            title: problem_title(&self.code).into(),
            status,
            code: self.code.clone(),
            detail: self.detail.clone(),
            request_id: request_id.into(),
            retryable: self.retryable,
        }
    }
}

impl fmt::Display for ServiceError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}: {}", self.code, self.detail)
    }
}

impl Error for ServiceError {}

impl From<CatalogError> for ServiceError {
    fn from(error: CatalogError) -> Self {
        let diagnostic = error.diagnostic().map(str::to_owned);
        let mut service_error = Self::new(
            error.code(),
            error.detail(),
            error.code() == "storage_error",
        );
        service_error.diagnostic = diagnostic;
        service_error
    }
}

#[derive(Default)]
struct PendingRegistry {
    entries: BTreeMap<String, PendingEntry>,
}

struct PendingEntry {
    project_key: String,
    session: String,
    server_instance: String,
    proposal_head: Option<String>,
    subject_label: String,
    creator_name: String,
    source_session: Option<String>,
    state: PendingEntryState,
}

enum PendingEntryState {
    Reserved,
    Ready(Box<ReadyPendingState>),
    Deciding,
    OutcomeUnknown,
}

struct ReadyPendingState {
    pending: CorePendingCreatorSession,
    receipt: CorePendingReceipt,
}

#[derive(Clone)]
struct ReadyPending {
    review_id: String,
    server_instance: String,
    receipt: CorePendingReceipt,
    subject_label: String,
    creator_name: String,
    source_session: Option<String>,
}

impl PendingRegistry {
    #[allow(clippy::too_many_arguments)]
    fn reserve(
        &mut self,
        review_id: String,
        project_key: &str,
        session: &str,
        server_instance: &str,
        subject_label: &str,
        creator_name: &str,
        source_session: Option<&str>,
    ) -> Result<(), ServiceError> {
        if self.entries.len() >= MAX_PENDING_CREATOR_SESSIONS {
            return Err(ServiceError::new(
                "resource_limit",
                format!(
                    "The process already retains {MAX_PENDING_CREATOR_SESSIONS} creator reviews."
                ),
                false,
            ));
        }
        if self
            .entries
            .values()
            .filter(|entry| entry.project_key == project_key)
            .count()
            >= MAX_PENDING_CREATOR_SESSIONS_PER_PROJECT
        {
            return Err(ServiceError::new(
                "resource_limit",
                format!(
                    "The project already retains {MAX_PENDING_CREATOR_SESSIONS_PER_PROJECT} creator reviews."
                ),
                false,
            ));
        }
        if let Some(existing) = self
            .entries
            .values()
            .find(|entry| entry.project_key == project_key && entry.session == session)
        {
            return Err(match &existing.state {
                PendingEntryState::Reserved | PendingEntryState::Deciding => {
                    ServiceError::review_busy()
                }
                PendingEntryState::Ready(_) => ServiceError::new(
                    "creator_session_exists",
                    "A creator session with this name already exists.",
                    false,
                ),
                PendingEntryState::OutcomeUnknown => ServiceError::review_state_lost(),
            });
        }
        if self.entries.contains_key(&review_id) {
            return Err(ServiceError::new(
                "service_unavailable",
                "A creator review identifier could not be allocated.",
                true,
            ));
        }
        self.entries.insert(
            review_id,
            PendingEntry {
                project_key: project_key.to_owned(),
                session: session.to_owned(),
                server_instance: server_instance.to_owned(),
                proposal_head: None,
                subject_label: subject_label.to_owned(),
                creator_name: creator_name.to_owned(),
                source_session: source_session.map(str::to_owned),
                state: PendingEntryState::Reserved,
            },
        );
        Ok(())
    }

    fn consume_committed(&mut self, review_id: &str) {
        self.entries.remove(review_id);
    }
}

/// Exact startup-owned localhost facade.
///
/// Only canonical catalog paths are retained. Read calls open fresh
/// repositories; pending writes retain the creator-owned application instance,
/// whose repository connection remains behind its own synchronization boundary.
pub struct LocalService {
    catalog: ProjectCatalog,
    pending: Mutex<PendingRegistry>,
    last_fsck: Mutex<BTreeMap<String, FsckResult>>,
    project_writers: BTreeMap<String, Mutex<()>>,
    archive_root: Option<PathBuf>,
    source_confirmations: Mutex<BTreeMap<String, SourceConfirmation>>,
    reuse_confirmations: Mutex<BTreeMap<String, ReuseSourceConfirmation>>,
    import_roots: BTreeMap<String, PathBuf>,
    staged_imports: Mutex<BTreeMap<String, StagedImport>>,
}

struct StagedImport {
    project_key: String,
    directory: PathBuf,
    original: PathBuf,
    current: PathBuf,
    output: PathBuf,
    staged_at: Instant,
}

impl Drop for StagedImport {
    fn drop(&mut self) {
        // Staging is process-private and disposable.  This also covers TTL
        // eviction, cancellation, and orderly service shutdown.
        let _ = fs::remove_dir_all(&self.directory);
    }
}

impl Drop for LocalService {
    fn drop(&mut self) {
        let stages = match self.staged_imports.get_mut() {
            Ok(stages) => stages,
            Err(poisoned) => poisoned.into_inner(),
        };
        stages.clear();
    }
}

impl fmt::Debug for LocalService {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("LocalService")
            .field("project_count", &self.catalog.len())
            .field("pending_count", &lock_registry(&self.pending).entries.len())
            .field("last_fsck_count", &lock_last_fsck(&self.last_fsck).len())
            .finish_non_exhaustive()
    }
}

impl LocalService {
    pub fn new(
        registrations: impl IntoIterator<Item = ProjectRegistration>,
    ) -> Result<Self, CatalogError> {
        let catalog = ProjectCatalog::build(registrations)?;
        let project_writers = catalog
            .values()
            .map(|entry| (entry.project_key.clone(), Mutex::new(())))
            .collect();
        Ok(Self {
            catalog,
            pending: Mutex::new(PendingRegistry::default()),
            last_fsck: Mutex::new(BTreeMap::new()),
            project_writers,
            archive_root: None,
            source_confirmations: Mutex::new(BTreeMap::new()),
            reuse_confirmations: Mutex::new(BTreeMap::new()),
            import_roots: BTreeMap::new(),
            staged_imports: Mutex::new(BTreeMap::new()),
        })
    }

    /// Attach a server-owned archive root for read-only archive listing.
    ///
    /// The root is caller-canonicalized configuration input, matching the
    /// exact-catalog project paths: `list_archives` never accepts an
    /// HTTP-supplied path and this builder is the only way to set it. Not
    /// calling this leaves archive listing configured-empty, which
    /// `list_archives` reports as an empty list rather than an error.
    pub fn with_archive_root(mut self, archive_root: PathBuf) -> Result<Self, CatalogError> {
        let archive_root = fs::canonicalize(&archive_root).map_err(|_| {
            CatalogError::new(
                "storage_error",
                "an archive root could not be canonicalized",
            )
        })?;
        if self
            .import_roots
            .values()
            .any(|root| overlaps(root, &archive_root))
        {
            return Err(CatalogError::new(
                "local_request_denied",
                "an archive root must not overlap an import root",
            ));
        }
        self.archive_root = Some(archive_root);
        Ok(self)
    }

    /// Add canonical, startup-owned per-project inbox roots. Roots never cross
    /// the transport boundary and are rejected if they overlap a repository,
    /// archive root, or each other.
    pub fn with_import_roots(
        mut self,
        mut import_roots: BTreeMap<String, PathBuf>,
    ) -> Result<Self, CatalogError> {
        for root in import_roots.values_mut() {
            let metadata = fs::metadata(&*root)
                .map_err(|_| CatalogError::new("storage_error", "an import root is unavailable"))?;
            if !metadata.is_dir() {
                return Err(CatalogError::new(
                    "local_request_denied",
                    "an import root must be a directory",
                ));
            }
            *root = fs::canonicalize(&*root).map_err(|_| {
                CatalogError::new("storage_error", "an import root could not be canonicalized")
            })?;
        }
        for (key, root) in &import_roots {
            self.catalog.get(key).ok_or_else(|| {
                CatalogError::new(
                    "local_request_denied",
                    "--import-root refers to an unregistered project key",
                )
            })?;
            if self
                .catalog
                .values()
                .any(|registered| overlaps(root, registered.repository_path()))
            {
                return Err(CatalogError::new(
                    "local_request_denied",
                    "an import root must not overlap its repository",
                ));
            }
            if let Some(archive) = &self.archive_root {
                if overlaps(root, archive) {
                    return Err(CatalogError::new(
                        "local_request_denied",
                        "an import root must not overlap the archive root",
                    ));
                }
            }
        }
        let roots: Vec<_> = import_roots.values().collect();
        for (index, root) in roots.iter().enumerate() {
            if roots
                .iter()
                .skip(index + 1)
                .any(|other| overlaps(root, other))
            {
                return Err(CatalogError::new(
                    "local_request_denied",
                    "import roots must not overlap",
                ));
            }
        }
        self.import_roots = import_roots;
        Ok(self)
    }

    /// Whether this project has a startup-owned inbox root for the local UI.
    /// The root itself remains server-owned and never crosses the transport
    /// boundary.
    pub fn import_inbox_configured(&self, project_key: &str) -> bool {
        self.import_roots.contains_key(project_key)
    }

    pub fn list_import_inbox(&self, project_key: &str) -> Result<ImportInboxList, ServiceError> {
        self.entry(project_key)?;
        let Some(root) = self.import_roots.get(project_key) else {
            return Err(ServiceError::new(
                "service_unavailable",
                "Import inbox is not configured for this project.",
                false,
            ));
        };
        let mut items = Vec::new();
        let mut inspected_entries = 0_usize;
        for entry in fs::read_dir(root)
            .map_err(|e| ServiceError::storage().with_diagnostic(e.to_string()))?
        {
            inspected_entries += 1;
            if inspected_entries > MAX_IMPORT_INBOX_ITEMS {
                return Err(ServiceError::new(
                    "resource_limit",
                    "The import inbox exceeds the 256 item limit.",
                    false,
                ));
            }
            let entry =
                entry.map_err(|e| ServiceError::storage().with_diagnostic(e.to_string()))?;
            let Some(slug) = entry.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            if !is_slug(&slug) {
                continue;
            }
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if !kind.is_dir() {
                items.push(ImportInboxItem {
                    slug,
                    ready: false,
                    reason: Some("The inbox candidate must be a regular directory.".to_owned()),
                    imported_session: None,
                });
                continue;
            }
            let manifest = entry.path().join("manifest.json");
            if fs::symlink_metadata(&manifest).is_err() {
                continue;
            } // manifest-last: no manifest is still writing
            match inspect_inbox_manifest(root, &slug) {
                Ok(_) => items.push(ImportInboxItem {
                    slug,
                    ready: true,
                    reason: None,
                    imported_session: None,
                }),
                Err(error) => items.push(ImportInboxItem {
                    slug,
                    ready: false,
                    reason: Some(error.detail().to_owned()),
                    imported_session: None,
                }),
            }
        }
        items.sort_by(|a, b| a.slug.cmp(&b.slug));
        if items.iter().any(|item| item.ready) {
            // The inbox is script-owned and stays untouched, so an imported
            // candidate is recognized by the session created under its
            // suggested name. Without a readable repository, nothing is marked.
            let sessions = self
                .open_repository(project_key)
                .and_then(|repository| capture_snapshot(&repository))
                .map(|snapshot| {
                    snapshot
                        .refs
                        .iter()
                        .filter_map(|reference| {
                            creator_session_for_ref(&reference.name).map(str::to_owned)
                        })
                        .collect::<std::collections::BTreeSet<_>>()
                })
                .unwrap_or_default();
            for item in items.iter_mut().filter(|item| item.ready) {
                let session = suggested_inbox_session(&item.slug);
                if sessions.contains(&session) {
                    item.imported_session = Some(session);
                }
            }
        }
        Ok(ImportInboxList { items })
    }

    pub fn stage_import_inbox(
        &self,
        project_key: &str,
        slug: &str,
    ) -> Result<StagedImportInboxPreview, ServiceError> {
        if !is_slug(slug) {
            return Err(ServiceError::new(
                "local_request_denied",
                "The inbox slug must match [a-z][a-z0-9-]{0,63}.",
                false,
            ));
        }
        let root = self.import_roots.get(project_key).ok_or_else(|| {
            ServiceError::new(
                "service_unavailable",
                "Import inbox is not configured for this project.",
                false,
            )
        })?;
        let manifest = inspect_inbox_manifest(root, slug)?;
        let stage_id = random_review_id()?;
        let mut preview = StagedImportInboxPreview {
            stage_id: stage_id.clone(),
            slug: slug.to_owned(),
            session: suggested_inbox_session(slug),
            subject_label: manifest.subject_label,
            creator_name: manifest.creator_name,
            generation_note: manifest.generation_note,
            generation_note_user_declared: true,
            metadata_warnings: Vec::new(),
        };
        let mut stages = lock_stages(&self.staged_imports);
        purge_expired_stages(&mut stages);
        if stages.len() >= MAX_STAGED_IMPORTS {
            return Err(ServiceError::new(
                "resource_limit",
                "The process already retains 8 staged inbox imports.",
                false,
            ));
        }
        let directory = create_staged_import_directory(&stage_id)?;
        let staged = (|| {
            let original_path = directory.join("original.bin");
            let current_path = directory.join("current.bin");
            let output_path = directory.join("ai-output.bin");
            copy_inbox_file(&manifest.directory, &manifest.original, &original_path)?;
            copy_inbox_file(&manifest.directory, &manifest.current, &current_path)?;
            copy_inbox_file(&manifest.directory, &manifest.ai_output, &output_path)?;
            Ok::<_, ServiceError>(StagedImport {
                project_key: project_key.to_owned(),
                directory: directory.clone(),
                original: original_path,
                current: current_path,
                output: output_path,
                staged_at: Instant::now(),
            })
        })();
        let staged = match staged {
            Ok(staged) => staged,
            Err(error) => {
                let _ = fs::remove_dir_all(&directory);
                return Err(error);
            }
        };
        // Inspect the exact staged bytes a later Proposal would record, so the
        // person reviewing a script-written candidate sees the same advisory
        // as for a direct upload.
        preview.metadata_warnings = non_empty_metadata_warnings([
            ("original", &staged.original),
            ("current", &staged.current),
            ("ai_output", &staged.output),
        ]);
        stages.insert(stage_id, staged);
        Ok(preview)
    }

    pub fn staged_import_image(
        &self,
        project_key: &str,
        stage_id: &str,
        role: ImageRole,
    ) -> Result<CreatorImage, ServiceError> {
        let mut stages = lock_stages(&self.staged_imports);
        purge_expired_stages(&mut stages);
        let staged = stages
            .get(stage_id)
            .filter(|s| s.project_key == project_key)
            .ok_or_else(|| {
                ServiceError::new(
                    "local_request_denied",
                    "The staged inbox import is unavailable.",
                    false,
                )
            })?;
        let (path, role_name) = match role {
            ImageRole::Original => (&staged.original, "original"),
            ImageRole::Current => (&staged.current, "current"),
            ImageRole::AiOutput => (&staged.output, "ai-output"),
        };
        let bytes = fs::read(path).map_err(|_| {
            ServiceError::new(
                "service_unavailable",
                "The staged inbox bytes are unavailable.",
                true,
            )
        })?;
        Ok(CreatorImage {
            blob_oid: format!("staged:{stage_id}:{role_name}"),
            media_type: classify_image_media_type(&bytes),
            disposition: if classify_image_media_type(&bytes).is_attachment() {
                ImageDisposition::Attachment
            } else {
                ImageDisposition::Inline
            },
            bytes,
        })
    }

    pub fn begin_staged_import_inbox(
        &self,
        project_key: &str,
        server_instance: &str,
        stage_id: &str,
        request: BeginStagedImportInboxRequest,
    ) -> Result<PendingCreatorSession, ServiceError> {
        if !is_slug(&request.session)
            || request.subject_label.is_empty()
            || request.subject_label.len() > 500
            || request.creator_name.is_empty()
            || request.creator_name.len() > 300
            || request
                .generation_note
                .as_ref()
                .is_some_and(|note| note.validate().is_err())
        {
            return Err(ServiceError::new(
                "usage_error",
                "The staged import metadata is invalid.",
                false,
            ));
        }
        let mut stages = lock_stages(&self.staged_imports);
        purge_expired_stages(&mut stages);
        let belongs_to_project = stages
            .get(stage_id)
            .is_some_and(|staged| staged.project_key == project_key);
        if !belongs_to_project {
            return Err(ServiceError::new(
                "local_request_denied",
                "The staged inbox import is unavailable.",
                false,
            ));
        }
        let staged = stages
            .remove(stage_id)
            .expect("checked staged import exists");
        let begin = BeginCreatorSessionRequest {
            session: request.session,
            original_image: staged.original.clone(),
            current_image: staged.current.clone(),
            ai_output: staged.output.clone(),
            subject_label: request.subject_label,
            creator_name: request.creator_name,
            generation_note: request.generation_note,
        };
        let _writer = self.acquire_project_writer(project_key)?;
        self.begin_creator_session_locked(project_key, server_instance, begin, None, None)
    }

    /// Release a preview the user no longer intends to import.
    pub fn cancel_staged_import_inbox(
        &self,
        project_key: &str,
        stage_id: &str,
    ) -> Result<(), ServiceError> {
        let mut stages = lock_stages(&self.staged_imports);
        purge_expired_stages(&mut stages);
        match stages.get(stage_id) {
            Some(staged) if staged.project_key == project_key => {
                stages.remove(stage_id);
                Ok(())
            }
            _ => Err(ServiceError::new(
                "local_request_denied",
                "The staged inbox import is unavailable.",
                false,
            )),
        }
    }

    pub fn health(&self, server_instance: impl Into<String>) -> HealthResponse {
        HealthResponse::new(server_instance)
    }

    /// How many creator reviews this process holds ready for a decision,
    /// across all projects. Reviews are process-local: when the process
    /// stops, each such session stays incomplete with its proposal saved.
    pub fn reviews_waiting_for_decision(&self) -> usize {
        lock_registry(&self.pending)
            .entries
            .values()
            .filter(|entry| matches!(entry.state, PendingEntryState::Ready(_)))
            .count()
    }

    pub fn list_projects(&self) -> ProjectList {
        ProjectList {
            projects: self
                .catalog
                .values()
                .map(|entry| project_summary(entry, self.archive_root.is_some()))
                .collect(),
        }
    }

    /// Return one catalog project without opening its repository.
    pub fn project(&self, project_key: &str) -> Result<ProjectSummary, ServiceError> {
        Ok(project_summary(
            self.entry(project_key)?,
            self.archive_root.is_some(),
        ))
    }

    pub fn project_status(&self, project_key: &str) -> Result<ProjectStatus, ServiceError> {
        let entry = self.entry(project_key)?;
        let repository = open_repository(entry)?;
        let snapshot = capture_snapshot(&repository)?;
        let mut sessions =
            self.dashboard_sessions_with_pending(&repository, &snapshot, project_key)?;
        // Status is an unverified aggregate just like the dashboard. Keep its
        // existing one-head-read-per-session cost, but isolate unreadable
        // commits instead of preventing every other row from being rendered.
        for session in &mut sessions {
            if session.state == CreatorSessionState::Complete
                && !session.decision_head.as_deref().is_some_and(|head| {
                    read_pending_json(&repository, head).is_ok_and(|commit| {
                        commit
                            .get("commit_kind")
                            .and_then(serde_json::Value::as_str)
                            == Some("decision")
                    })
                })
            {
                session.state = CreatorSessionState::Incomplete;
            }
        }
        let mut counts = CreatorSessionCounts {
            complete: 0,
            pending_review: 0,
            incomplete: 0,
        };
        for session in sessions {
            match session.state {
                CreatorSessionState::Complete => counts.complete += 1,
                CreatorSessionState::PendingReview => counts.pending_review += 1,
                CreatorSessionState::Incomplete => counts.incomplete += 1,
            }
        }
        Ok(ProjectStatus {
            project: project_summary(entry, self.archive_root.is_some()),
            snapshot: snapshot_context(&snapshot, None),
            creator_session_counts: counts,
            projection_state: ProjectionState::NotBuilt,
            last_fsck: lock_last_fsck(&self.last_fsck).get(project_key).cloned(),
        })
    }

    /// Validate the destructive-operation style confirmation before an fsck
    /// job is reserved or dispatched by a transport.
    pub fn validate_fsck_confirmation(
        &self,
        project_key: &str,
        confirmation: &ProjectConfirmation,
    ) -> Result<(), ServiceError> {
        self.entry(project_key)?;
        if confirmation.confirm_project_key != project_key {
            return Err(ServiceError::new(
                "local_request_denied",
                "The project confirmation did not exactly match the requested project.",
                false,
            ));
        }
        Ok(())
    }

    /// Run one bounded, synchronous maintenance fsck for a blocking worker.
    ///
    /// A dirty report is a completed result, not an execution failure. Only
    /// aggregate counts cross the service boundary; issue details and paths
    /// remain inside Core or a [`ServiceError::diagnostic`].
    pub fn run_maintenance_fsck(&self, project_key: &str) -> Result<FsckResult, ServiceError> {
        // Keep creator publication out of the fsck window. Although fsck does
        // not mutate storage, concurrent Ref/CAS publication could otherwise
        // produce a mixed repository image and a misleading dirty result.
        let _writer = self.acquire_project_writer(project_key)?;
        let repository = self.open_repository(project_key)?;
        let report = repository
            .fsck_with_limits(MAINTENANCE_FSCK_LIMITS)
            .map_err(maintenance_fsck_error)?;
        let result = FsckResult {
            clean: report.is_clean(),
            objects_seen: report.objects_seen,
            objects_verified: report.objects_verified,
            closure_count: report.closures.len(),
            issue_count: report.issues.len(),
        };
        lock_last_fsck(&self.last_fsck).insert(project_key.to_owned(), result.clone());
        Ok(result)
    }

    /// Validate an archive export request before a transport reserves a job.
    ///
    /// The request supplies only a logical slug and an exact project
    /// confirmation. The destination remains rooted in server configuration,
    /// and existence is checked again by Core's no-replace publication when
    /// the blocking worker runs.
    pub fn validate_archive_export_request(
        &self,
        project_key: &str,
        request: &ArchiveExportRequest,
    ) -> Result<(), ServiceError> {
        self.entry(project_key)?;
        if request.confirm_project_key != project_key {
            return Err(ServiceError::new(
                "local_request_denied",
                "The project confirmation did not exactly match the requested project.",
                false,
            ));
        }
        if !is_slug(&request.archive_name) {
            return Err(ServiceError::new(
                "local_request_denied",
                "The archive name must match [a-z][a-z0-9-]{0,63}.",
                false,
            ));
        }
        let archive_root = self.archive_root.as_ref().ok_or_else(|| {
            ServiceError::new(
                "service_unavailable",
                "Archive export is unavailable because no archive root is configured.",
                false,
            )
        })?;
        let destination = archive_root.join(&request.archive_name);
        match fs::symlink_metadata(&destination) {
            Ok(_) => Err(ServiceError::new(
                "archive_invalid",
                "The requested archive name already exists.",
                false,
            )),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(ServiceError::new(
                "storage_error",
                "The archive destination could not be inspected.",
                true,
            )
            .with_diagnostic(error.to_string())),
        }
    }

    /// Report whether `archive_name` is free in the server-owned archive root,
    /// using the same no-follow existence test as
    /// [`Self::validate_archive_export_request`].
    ///
    /// This is advisory, for suggesting a name before a request is made: the
    /// export request and Core's no-replace publication still check the name
    /// again, so a name taken in between is refused rather than replaced. A
    /// root that is missing, or is no longer a real directory, is an error
    /// rather than a sign that every name is free.
    pub fn archive_name_available(&self, archive_name: &str) -> Result<bool, ServiceError> {
        if !is_slug(archive_name) {
            return Ok(false);
        }
        let archive_root = self.archive_root.as_ref().ok_or_else(|| {
            ServiceError::new(
                "service_unavailable",
                "Archive export is unavailable because no archive root is configured.",
                false,
            )
        })?;
        let root_unavailable = || {
            ServiceError::new(
                "storage_error",
                "The server-owned archive root is not an accessible directory.",
                true,
            )
        };
        match fs::symlink_metadata(archive_root) {
            Ok(metadata) if metadata.file_type().is_dir() => {}
            Ok(_) => return Err(root_unavailable()),
            Err(error) => return Err(root_unavailable().with_diagnostic(error.to_string())),
        }
        match fs::symlink_metadata(archive_root.join(archive_name)) {
            Ok(_) => Ok(false),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(true),
            Err(error) => Err(ServiceError::new(
                "storage_error",
                "The archive destination could not be inspected.",
                true,
            )
            .with_diagnostic(error.to_string())),
        }
    }

    /// Run one bounded, synchronous no-replace archive export for a blocking
    /// worker. Creator publication and other project writers are excluded for
    /// the complete Ref snapshot and archive publication window.
    pub fn run_archive_export(
        &self,
        project_key: &str,
        archive_name: &str,
    ) -> Result<ArchiveResult, ServiceError> {
        let request = ArchiveExportRequest {
            archive_name: archive_name.to_owned(),
            confirm_project_key: project_key.to_owned(),
        };
        self.validate_archive_export_request(project_key, &request)?;
        let archive_root = self
            .archive_root
            .as_ref()
            .expect("archive root was validated above");
        let destination = archive_root.join(archive_name);
        let _writer = self.acquire_project_writer(project_key)?;
        let mut repository = self.open_repository(project_key)?;
        repository
            .export_archive_with_limits(&destination, MAINTENANCE_ARCHIVE_EXPORT_LIMITS)
            .map_err(archive_export_error)?;
        Ok(ArchiveResult {
            archive_name: archive_name.to_owned(),
            result_kind: ArchiveResultKind::Exported,
            report_equivalence_required: false,
        })
    }

    /// Validate a restore request before a transport reserves a job.
    ///
    /// Both selectors are logical slugs rooted in trusted startup
    /// configuration. A failed earlier restore may have left an exact object
    /// subset, so only Ref/reflog emptiness is rejected here; Core checks the
    /// destination object inventory against the selected archive in the
    /// blocking worker and again publishes Refs last.
    pub fn validate_archive_restore_request(
        &self,
        project_key: &str,
        request: &ArchiveRestoreRequest,
    ) -> Result<(), ServiceError> {
        let entry = self.entry(project_key)?;
        if request.confirm_target_project_key != project_key || !request.confirm_empty_target {
            return Err(ServiceError::new(
                "local_request_denied",
                "The empty-target confirmation did not exactly match the requested project.",
                false,
            ));
        }
        if !is_slug(&request.archive_name) {
            return Err(ServiceError::new(
                "local_request_denied",
                "The archive name must match [a-z][a-z0-9-]{0,63}.",
                false,
            ));
        }
        let archive_root = self.archive_root.as_ref().ok_or_else(|| {
            ServiceError::new(
                "service_unavailable",
                "Archive restore is unavailable because no archive root is configured.",
                false,
            )
        })?;
        let archive = archive_root.join(&request.archive_name);
        match fs::symlink_metadata(&archive) {
            Ok(metadata) if metadata.file_type().is_dir() => {}
            Ok(_) => {
                return Err(ServiceError::new(
                    "archive_invalid",
                    "The requested archive is not available for restore.",
                    false,
                ));
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Err(ServiceError::new(
                    "archive_invalid",
                    "The requested archive is not available for restore.",
                    false,
                ));
            }
            Err(error) => {
                return Err(ServiceError::new(
                    "storage_error",
                    "The archive source could not be inspected.",
                    true,
                )
                .with_diagnostic(error.to_string()));
            }
        }
        let repository = open_repository(entry)?;
        if !repository.refs().is_empty().map_err(ref_store_error)? {
            return Err(ServiceError::new(
                "archive_not_empty",
                "The target project already contains Ref or reflog history.",
                false,
            ));
        }
        Ok(())
    }

    /// Run one bounded archive restore for a blocking worker.
    ///
    /// The project writer lock excludes creator publication for the complete
    /// object-copy and Ref-publication window. Core rechecks target emptiness,
    /// accepts only an exact object subset from the same archive, and restores
    /// all Refs/reflog in its final transaction.
    pub fn run_archive_restore(
        &self,
        project_key: &str,
        archive_name: &str,
    ) -> Result<ArchiveResult, ServiceError> {
        let request = ArchiveRestoreRequest {
            archive_name: archive_name.to_owned(),
            confirm_target_project_key: project_key.to_owned(),
            confirm_empty_target: true,
        };
        self.validate_archive_restore_request(project_key, &request)?;
        let archive_root = self
            .archive_root
            .as_ref()
            .expect("archive root was validated above");
        let archive = archive_root.join(archive_name);
        let _writer = self.acquire_project_writer(project_key)?;
        let mut repository = self.open_repository(project_key)?;
        // Object restore is intentionally resumable rather than transactional:
        // even a failed attempt may have changed the CAS exact subset, so an
        // earlier integrity result is stale as soon as Core begins.
        lock_last_fsck(&self.last_fsck).remove(project_key);
        repository
            .restore_from_with_limits(&archive, MAINTENANCE_ARCHIVE_RESTORE_LIMITS)
            .map_err(archive_restore_error)?;
        Ok(ArchiveResult {
            archive_name: archive_name.to_owned(),
            result_kind: ArchiveResultKind::Restored,
            report_equivalence_required: true,
        })
    }

    /// List server-owned archive-root entries with their bounded inspection
    /// state, using the server-fixed [`ARCHIVE_LIST_LIMITS`] profile.
    pub fn list_archives(&self) -> Result<ArchiveList, ServiceError> {
        self.list_archives_with_limits(ARCHIVE_LIST_LIMITS)
    }

    /// As [`Self::list_archives`], with an explicit limits profile.
    ///
    /// No archive root configured (`with_archive_root` was never called) is
    /// reported as an empty list, not an error: this keeps `GET /archives`
    /// itself always a positive `200` response, matching the openapi
    /// contract and the route-parity test's expectation that every
    /// implemented route is reachable regardless of server configuration.
    /// This also means a configured-but-empty root and an unconfigured root
    /// are indistinguishable from the response alone.
    pub fn list_archives_with_limits(
        &self,
        limits: ArchiveListLimits,
    ) -> Result<ArchiveList, ServiceError> {
        let Some(archive_root) = &self.archive_root else {
            return Ok(ArchiveList {
                archives: Vec::new(),
            });
        };
        let entries = fs::read_dir(archive_root).map_err(|error| {
            ServiceError::new(
                "storage_error",
                "The server-owned archive root could not be read.",
                true,
            )
            .with_diagnostic(error.to_string())
        })?;

        let mut archive_names = Vec::new();
        let mut root_entries_read = 0_usize;
        for entry in entries {
            let entry = entry.map_err(|error| {
                ServiceError::new(
                    "storage_error",
                    "The server-owned archive root could not be read.",
                    true,
                )
                .with_diagnostic(error.to_string())
            })?;
            // Count every raw entry read from the root, independent of
            // whether it is ultimately admitted as a candidate archive.
            // Counting only accepted slug names would make success/failure
            // depend on readdir order whenever accepted and excluded entries
            // coexist near the limit, and would leave non-slug entries
            // unbounded, contradicting this field's doc comment.
            root_entries_read += 1;
            if root_entries_read > limits.max_root_entries {
                return Err(ServiceError::new(
                    "resource_limit",
                    format!(
                        "The archive root exceeds the {} entry limit.",
                        limits.max_root_entries
                    ),
                    false,
                ));
            }
            // A non-slug name (including any dot-prefixed staging directory
            // left behind by a concurrent export), and any entry whose file
            // type is not a directory (including a slug-named plain file or
            // a symlink, which is never followed) is silently excluded
            // rather than reported: it is never a candidate archive under
            // this server's own naming convention.
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            if !is_slug(&name) {
                continue;
            }
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if !file_type.is_dir() {
                continue;
            }
            archive_names.push(name);
        }
        archive_names.sort();

        let mut inspection_budget = ArchiveInspectionBudget::new(limits.inspection);
        let mut archives = Vec::with_capacity(archive_names.len());
        for archive_name in archive_names {
            let archive_path = archive_root.join(&archive_name);
            let (state, manifest_checksum) =
                match inspect_archive_with_budget(&archive_path, &mut inspection_budget) {
                    Ok(inspection) => {
                        let ArchiveInspectionState::Valid { manifest_checksum } = inspection.state;
                        (ArchiveState::Valid, Some(manifest_checksum))
                    }
                    Err(error) if error.code() == "resource_limit" => {
                        return Err(ServiceError::new(
                            "resource_limit",
                            "Archive inspection exceeded the server resource limit.",
                            false,
                        )
                        .with_diagnostic(error.to_string()));
                    }
                    Err(RepositoryError::ArchiveInvalid(_) | RepositoryError::Json(_)) => {
                        (ArchiveState::Invalid, None)
                    }
                    Err(_) => (ArchiveState::StagingOrUnknown, None),
                };
            archives.push(ArchiveSummary {
                archive_name,
                state,
                manifest_checksum,
            });
        }
        Ok(ArchiveList { archives })
    }

    pub fn list_refs(&self, project_key: &str) -> Result<RefList, ServiceError> {
        let repository = self.open_repository(project_key)?;
        let snapshot = capture_snapshot(&repository)?;
        let context = snapshot_context(&snapshot, None);
        let refs = snapshot
            .refs
            .into_iter()
            .map(|reference| RefRecord {
                name: reference.name,
                head: reference.head,
                updated_event_id: reference.updated_event_id.to_string(),
            })
            .collect();
        Ok(RefList {
            snapshot: context,
            refs,
        })
    }

    pub fn list_reflog(
        &self,
        project_key: &str,
        query: ReflogQuery,
    ) -> Result<ReflogPage, ServiceError> {
        validate_reflog_query(&query)?;
        let after_event_id = query
            .after_event_id
            .as_deref()
            .map(parse_event_id)
            .transpose()?;
        let repository = self.open_repository(project_key)?;
        let page = repository
            .refs()
            .read_reflog_page(query.ref_name.as_deref(), after_event_id, query.limit)
            .map_err(ref_store_error)?;
        let context = snapshot_context(&page.snapshot, None);
        Ok(ReflogPage {
            snapshot: context,
            entries: page.entries.into_iter().map(reflog_entry).collect(),
            next_after_event_id: page.next_after_event_id.map(|value| value.to_string()),
        })
    }

    /// Publish one proposal using catalog-fixed repository authority and retain
    /// the exact same-process Human review capability before returning.
    pub fn begin_creator_session(
        &self,
        project_key: &str,
        server_instance: &str,
        request: BeginCreatorSessionRequest,
    ) -> Result<PendingCreatorSession, ServiceError> {
        let _writer = self.acquire_project_writer(project_key)?;
        self.begin_creator_session_locked(project_key, server_instance, request, None, None)
    }

    fn begin_creator_session_locked(
        &self,
        project_key: &str,
        server_instance: &str,
        request: BeginCreatorSessionRequest,
        source: Option<&synapse_creator::CreatorSourceBinding>,
        reuse_source: Option<&synapse_creator::CreatorReuseSourceBinding>,
    ) -> Result<PendingCreatorSession, ServiceError> {
        validate_begin_request(server_instance, &request)?;
        let repository_path = self.entry(project_key)?.repository_path().to_owned();
        let review_id = self.reserve_pending(
            project_key,
            &request.session,
            server_instance,
            &request.subject_label,
            &request.creator_name,
            source
                .map(|binding| binding.session.as_str())
                .or_else(|| reuse_source.map(|binding| binding.session.as_str())),
        )?;

        let repository = match Repository::open_existing(&repository_path).map_err(repository_error)
        {
            Ok(repository) => repository,
            Err(error) => {
                self.remove_reserved(&review_id);
                return Err(error);
            }
        };
        let before = match capture_snapshot(&repository) {
            Ok(snapshot) => snapshot,
            Err(error) => {
                self.remove_reserved(&review_id);
                return Err(error);
            }
        };
        let session = request.session.clone();
        let metadata_warnings = non_empty_metadata_warnings([
            ("original", &request.original_image),
            ("current", &request.current_image),
            ("ai_output", &request.ai_output),
        ]);
        let options = CreatorBeginOptions {
            repository: repository_path,
            session: request.session,
            original_image: request.original_image,
            current_image: request.current_image,
            ai_output: request.ai_output,
            subject_label: request.subject_label,
            creator_name: request.creator_name,
        };
        let outcome = catch_unwind(AssertUnwindSafe(|| match (source, reuse_source) {
            (Some(source), None) => synapse_creator::begin_creator_session_with_source_existing(
                &options,
                request.generation_note.as_ref(),
                source,
            ),
            (None, Some(source)) => {
                begin_creator_session_with_reuse_source_existing(&options, source)
            }
            (None, None) => core_begin(&options, request.generation_note.as_ref()),
            (Some(_), Some(_)) => unreachable!("only one source form is allowed"),
        }));
        let (pending, receipt) = match outcome {
            Ok(Ok(pending)) => {
                let receipt = pending.receipt().clone();
                (pending, receipt)
            }
            Ok(Err(error)) => {
                self.settle_failed_begin(&review_id, project_key, &session, &before);
                return Err(creator_error(error));
            }
            Err(_) => {
                self.mark_outcome_unknown(&review_id);
                return Err(ServiceError::outcome_unknown()
                    .with_diagnostic("creator proposal publication panicked"));
            }
        };
        if !valid_pending_receipt(&receipt, &session) {
            self.mark_outcome_unknown(&review_id);
            return Err(ServiceError::outcome_unknown()
                .with_diagnostic("creator pending receipt did not match the reserved session"));
        }
        self.fill_ready(&review_id, pending, receipt)?;

        // Creator publication uses its own repository handle. Reopen through
        // the catalog before deriving the response so a project removed after
        // publication cannot be represented using the stale preflight handle.
        let repository = self.open_repository(project_key)?;
        let snapshot = capture_snapshot(&repository)?;
        self.ready_pending(project_key, &snapshot)?
            .into_iter()
            .find(|pending| pending.review_id == review_id)
            .map(|pending| {
                pending_session(&repository, &snapshot, pending).map(|mut response| {
                    response.metadata_warnings = metadata_warnings;
                    response
                })
            })
            .transpose()?
            .ok_or_else(|| {
                // This snapshot was taken under the project writer lock after
                // the entry became ready, so a mismatch is an unexpected Ref
                // change. Keep the reported unknown outcome undecidable.
                self.mark_outcome_unknown(&review_id);
                ServiceError::outcome_unknown()
            })
    }

    /// Publish one server-fixed Human decision through the exact pending
    /// application instance named by `review_id`.
    pub fn decide_creator_session(
        &self,
        project_key: &str,
        session: &str,
        server_instance: &str,
        request: CreatorDecisionRequest,
    ) -> Result<CreatorDecisionResponse, ServiceError> {
        if serde_json::to_vec(&request)
            .map_err(|_| {
                ServiceError::new("local_request_denied", "Invalid decision JSON.", false)
            })?
            .len()
            > 8192
        {
            return Err(ServiceError::new(
                "usage_error",
                "The decision JSON exceeds 8 KiB including rationale and pins.",
                false,
            ));
        }
        validate_decision_request(session, &request)?;
        self.entry(project_key)?;
        let _writer = self.acquire_project_writer(project_key)?;
        let repository = self.open_repository(project_key)?;
        let snapshot = capture_snapshot(&repository)?;
        let (mut pending, pending_receipt) = self.claim_ready(
            project_key,
            session,
            server_instance,
            &request.review_id,
            &snapshot,
        )?;
        let decision = CreatorDecisionOptions {
            disposition: core_disposition(request.disposition),
            rationale: request.rationale.filter(|value| !value.is_empty()),
        };
        let outcome = catch_unwind(AssertUnwindSafe(|| {
            core_decide(&mut pending, &decision, request.annotations.as_ref())
        }));
        let run_receipt = match outcome {
            Ok(Ok(receipt)) => receipt,
            Ok(Err(error)) => match pending.decision_state() {
                CreatorPendingDecisionState::Ready => {
                    if self.restore_ready_after_error(
                        &request.review_id,
                        project_key,
                        pending,
                        pending_receipt,
                    ) {
                        return Err(creator_error(error));
                    }
                    return Err(ServiceError::outcome_unknown().with_diagnostic(
                        "creator decision failed before publication, but live Refs changed",
                    ));
                }
                CreatorPendingDecisionState::Consumed => {
                    let Some(completed) = pending.completed_receipt().cloned() else {
                        self.mark_outcome_unknown(&request.review_id);
                        return Err(ServiceError::outcome_unknown().with_diagnostic(
                            "creator decision reported consumed state without a receipt",
                        ));
                    };
                    return self.finish_committed_decision(
                        project_key,
                        session,
                        &request.review_id,
                        &completed,
                        &pending_receipt,
                    );
                }
                CreatorPendingDecisionState::Deciding
                | CreatorPendingDecisionState::OutcomeUnknown => {
                    self.mark_outcome_unknown(&request.review_id);
                    return Err(ServiceError::outcome_unknown().with_diagnostic(error.to_string()));
                }
            },
            Err(_) => {
                self.mark_outcome_unknown(&request.review_id);
                return Err(ServiceError::outcome_unknown()
                    .with_diagnostic("creator Human decision publication panicked"));
            }
        };
        self.finish_committed_decision(
            project_key,
            session,
            &request.review_id,
            &run_receipt,
            &pending_receipt,
        )
    }

    pub fn list_creator_sessions(
        &self,
        project_key: &str,
    ) -> Result<CreatorSessionList, ServiceError> {
        let repository = self.open_repository(project_key)?;
        let snapshot = capture_snapshot(&repository)?;
        let mut sessions = display_session_summaries(self.dashboard_sessions_with_pending(
            &repository,
            &snapshot,
            project_key,
        )?);
        enrich_display_session_summaries(&repository, &mut sessions);
        Ok(CreatorSessionList {
            snapshot: snapshot_context(&snapshot, None),
            sessions,
        })
    }

    pub fn get_creator_session(
        &self,
        project_key: &str,
        session: &str,
    ) -> Result<CreatorSessionDetail, ServiceError> {
        if !is_slug(session) {
            return Err(ServiceError::session_not_found());
        }
        let repository = self.open_repository(project_key)?;
        let snapshot = capture_snapshot(&repository)?;
        self.creator_session_from_snapshot(&repository, &snapshot, project_key, session)
    }

    pub fn creator_session_derivations(
        &self,
        project_key: &str,
        source_session: &str,
    ) -> Result<Vec<String>, ServiceError> {
        let repository = self.open_repository(project_key)?;
        let snapshot = capture_snapshot(&repository)?;
        let ready = self.ready_pending(project_key, &snapshot)?;
        let mut derived = Vec::new();
        for summary in overlay_pending_sessions(discover_dashboard_sessions(&snapshot)?, ready) {
            let source = summary
                .source_session
                .clone()
                .or_else(|| shallow_source_session(&repository, &summary));
            if source.as_deref() == Some(source_session) {
                derived.push(summary.session);
            }
        }
        derived.sort();
        Ok(derived)
    }

    /// Group the sessions that record the same Original and Current Blob OIDs
    /// as `session`, for side-by-side display of their AI outputs.
    ///
    /// The grouping is an unverified overview with the dashboard's bounds: it
    /// compares only the dashboard rows (at most
    /// [`MAX_CREATOR_SESSION_SUMMARIES`]), reads at most a Commit and its Tree
    /// per row, and adds the usual overview fields only to the returned
    /// candidates (at most [`MAX_CREATOR_CANDIDATES`]). It builds no report and
    /// grants no authority; the opened session comes first even when it is
    /// older than the compared rows.
    pub fn creator_session_candidates(
        &self,
        project_key: &str,
        session: &str,
    ) -> Result<CreatorCandidateGroup, ServiceError> {
        let (repository, mut group) =
            self.group_creator_session_candidates(project_key, session)?;
        enrich_display_session_summaries(&repository, &mut group.candidates);
        Ok(group)
    }

    /// Count the sessions [`Self::creator_session_candidates`] would match,
    /// including `session`, without reading the candidates' overview fields.
    ///
    /// The count is the same unverified, bounded hint; it is 1 when the opened
    /// session's references cannot be read.
    pub fn creator_session_candidate_count(
        &self,
        project_key: &str,
        session: &str,
    ) -> Result<usize, ServiceError> {
        Ok(self
            .group_creator_session_candidates(project_key, session)?
            .1
            .matched)
    }

    fn group_creator_session_candidates(
        &self,
        project_key: &str,
        session: &str,
    ) -> Result<(Repository, CreatorCandidateGroup), ServiceError> {
        if !is_slug(session) {
            return Err(ServiceError::session_not_found());
        }
        let repository = self.open_repository(project_key)?;
        let snapshot = capture_snapshot(&repository)?;
        let sessions = self.dashboard_sessions_with_pending(&repository, &snapshot, project_key)?;
        let opened = sessions
            .iter()
            .find(|summary| summary.session == session)
            .cloned()
            .ok_or_else(ServiceError::session_not_found)?;
        // Only a session other than the opened one left outside the compared
        // rows means something was not compared; the opened session itself
        // may sit just outside them.
        let comparison_limited = sessions
            .iter()
            .skip(MAX_CREATOR_SESSION_SUMMARIES)
            .any(|summary| summary.session != session);
        let rows = display_session_summaries(sessions);
        let references = shallow_reference_images(&repository, &opened);
        let references_available = references.is_some();
        let (candidates, other_matches) = match references {
            Some(references) => group_candidates(opened, rows, |row| {
                shallow_reference_images(&repository, row).as_ref() == Some(&references)
            }),
            None => (vec![opened], Vec::new()),
        };
        let group = CreatorCandidateGroup {
            references_available,
            matched: candidates.len() + other_matches.len(),
            candidates,
            other_matches,
            comparison_limited,
        };
        Ok((repository, group))
    }

    /// Build the session detail and, when incomplete, its structured
    /// diagnostic from one exact Ref snapshot for server-rendered views.
    ///
    /// For an incomplete session whose interrupted proposal was verified for
    /// reuse, the third value is the text recorded with that proposal (its
    /// generation note), read from the binding's pinned heads exactly as the
    /// reuse confirmation reads it. It is display data for this page only and
    /// is not part of the `/api/v1` session representation.
    pub fn get_creator_session_with_diagnostic(
        &self,
        project_key: &str,
        session: &str,
    ) -> Result<
        (
            CreatorSessionDetail,
            Option<CreatorSessionDiagnostic>,
            Option<CreatorReuseReferenceContext>,
        ),
        ServiceError,
    > {
        if !is_slug(session) {
            return Err(ServiceError::session_not_found());
        }
        let repository = self.open_repository(project_key)?;
        let snapshot = capture_snapshot(&repository)?;
        // The registry is process-local mutable state, so capture its overlay
        // once and reuse it just like the Ref snapshot. A concurrent decision
        // must not make the detail and diagnostic describe different views.
        let ready_pending = self.ready_pending(project_key, &snapshot)?;
        let detail = creator_session_from_snapshot_with_pending(
            &repository,
            &snapshot,
            session,
            &ready_pending,
        )?;
        let (diagnostic, recorded) = if let CreatorSessionDetail::Incomplete(incomplete) = &detail {
            (
                Some(creator_session_diagnostic_from_snapshot_with_pending(
                    &repository,
                    &snapshot,
                    session,
                    &ready_pending,
                )?),
                incomplete
                    .reuse_source
                    .as_ref()
                    .map(|binding| reuse_reference_context(&repository, binding)),
            )
        } else {
            (None, None)
        };
        Ok((detail, diagnostic, recorded))
    }

    fn creator_session_from_snapshot(
        &self,
        repository: &Repository,
        snapshot: &RefSnapshot,
        project_key: &str,
        session: &str,
    ) -> Result<CreatorSessionDetail, ServiceError> {
        let ready_pending = self.ready_pending(project_key, snapshot)?;
        creator_session_from_snapshot_with_pending(repository, snapshot, session, &ready_pending)
    }

    /// Diagnose the current creator-session Ref shape without recovering,
    /// cleaning up, or mutating authoritative history.
    pub fn get_creator_session_diagnostic(
        &self,
        project_key: &str,
        session: &str,
    ) -> Result<CreatorSessionDiagnostic, ServiceError> {
        if !is_slug(session) {
            return Err(ServiceError::session_not_found());
        }
        let repository = self.open_repository(project_key)?;
        let snapshot = capture_snapshot(&repository)?;
        let ready_pending = self.ready_pending(project_key, &snapshot)?;
        creator_session_diagnostic_from_snapshot_with_pending(
            &repository,
            &snapshot,
            session,
            &ready_pending,
        )
    }

    pub fn get_creator_session_image(
        &self,
        project_key: &str,
        session: &str,
        role: ImageRole,
    ) -> Result<CreatorImage, ServiceError> {
        if !is_slug(session) {
            return Err(ServiceError::session_not_found());
        }
        let repository = self.open_repository(project_key)?;
        let snapshot = capture_snapshot(&repository)?;
        if let Some(pending) = self
            .ready_pending(project_key, &snapshot)?
            .into_iter()
            .find(|pending| pending.receipt.session == session)
        {
            let blob_oid = pending_blob_oid(&repository, &pending.receipt, role)?;
            return load_creator_image(&repository, blob_oid);
        }
        let snapshot_report = match creator_report_from_snapshot(&repository, &snapshot, session) {
            Ok(report) => report,
            Err(CreatorError::SessionIncomplete(_)) => {
                let source = creator_reuse_source_from_snapshot(&repository, &snapshot, session)
                    .map_err(creator_error)?;
                let blob_oid = match role {
                    ImageRole::Original => source.original_blob_oid,
                    ImageRole::Current => source.current_blob_oid,
                    ImageRole::AiOutput => source.ai_output_blob_oid,
                };
                return load_creator_image(&repository, blob_oid);
            }
            Err(CreatorError::SessionNotFound(_)) => {
                return Err(ServiceError::session_not_found());
            }
            Err(error) => return Err(creator_error(error)),
        };
        let blob_oid = match role {
            ImageRole::Original => snapshot_report.report.original_blob_oid,
            ImageRole::Current => snapshot_report.report.current_blob_oid,
            ImageRole::AiOutput => snapshot_report.report.ai_output_blob_oid,
        };
        load_creator_image(&repository, blob_oid)
    }

    fn dashboard_sessions_with_pending(
        &self,
        _repository: &Repository,
        snapshot: &RefSnapshot,
        project_key: &str,
    ) -> Result<Vec<CreatorSessionSummary>, ServiceError> {
        let mut sessions = overlay_pending_sessions(
            discover_dashboard_sessions(snapshot)?,
            self.ready_pending(project_key, snapshot)?,
        );
        sort_ref_shaped_summaries(snapshot, &mut sessions);
        Ok(sessions)
    }

    fn reserve_pending(
        &self,
        project_key: &str,
        session: &str,
        server_instance: &str,
        subject_label: &str,
        creator_name: &str,
        source_session: Option<&str>,
    ) -> Result<String, ServiceError> {
        let review_id = random_review_id()?;
        lock_registry(&self.pending).reserve(
            review_id.clone(),
            project_key,
            session,
            server_instance,
            subject_label,
            creator_name,
            source_session,
        )?;
        Ok(review_id)
    }

    fn remove_reserved(&self, review_id: &str) {
        let mut registry = lock_registry(&self.pending);
        if registry
            .entries
            .get(review_id)
            .is_some_and(|entry| matches!(entry.state, PendingEntryState::Reserved))
        {
            registry.entries.remove(review_id);
        }
    }

    fn mark_outcome_unknown(&self, review_id: &str) {
        if let Some(entry) = lock_registry(&self.pending).entries.get_mut(review_id) {
            entry.state = PendingEntryState::OutcomeUnknown;
        }
    }

    fn settle_failed_begin(
        &self,
        review_id: &str,
        project_key: &str,
        session: &str,
        before: &RefSnapshot,
    ) {
        let unchanged = self
            .open_repository(project_key)
            .and_then(|repository| capture_snapshot(&repository))
            .is_ok_and(|after| session_heads(before, session) == session_heads(&after, session));
        if unchanged {
            self.remove_reserved(review_id);
        } else {
            self.mark_outcome_unknown(review_id);
        }
    }

    fn fill_ready(
        &self,
        review_id: &str,
        pending: CorePendingCreatorSession,
        receipt: CorePendingReceipt,
    ) -> Result<(), ServiceError> {
        let mut registry = lock_registry(&self.pending);
        let Some(entry) = registry.entries.get_mut(review_id) else {
            return Err(ServiceError::outcome_unknown()
                .with_diagnostic("reserved creator review entry disappeared"));
        };
        if !matches!(entry.state, PendingEntryState::Reserved) {
            entry.state = PendingEntryState::OutcomeUnknown;
            return Err(ServiceError::outcome_unknown()
                .with_diagnostic("reserved creator review entry changed state"));
        }
        entry.proposal_head = Some(receipt.proposal_head.clone());
        entry.state = PendingEntryState::Ready(Box::new(ReadyPendingState { pending, receipt }));
        Ok(())
    }

    /// Ready reviews whose heads match `snapshot`, for overlaying a view of it.
    ///
    /// This never changes an entry. Views capture `snapshot` without the
    /// project writer lock, so it can predate a proposal that became ready
    /// before the registry lock was taken; a mismatch here says nothing about
    /// the entry, which is only left out of this view. Writers recheck the
    /// live heads under the writer lock and invalidate there: `claim_ready`,
    /// `restore_ready_after_error`, and the end of the begin that published it.
    fn ready_pending(
        &self,
        project_key: &str,
        snapshot: &RefSnapshot,
    ) -> Result<Vec<ReadyPending>, ServiceError> {
        let registry = lock_registry(&self.pending);
        let mut ready = Vec::new();
        for (review_id, entry) in &registry.entries {
            if entry.project_key != project_key {
                continue;
            }
            let PendingEntryState::Ready(state) = &entry.state else {
                continue;
            };
            let receipt = &state.receipt;
            if entry.proposal_head.as_deref() == Some(receipt.proposal_head.as_str())
                && pending_heads_match(snapshot, receipt)
            {
                ready.push(ReadyPending {
                    review_id: review_id.clone(),
                    server_instance: entry.server_instance.clone(),
                    receipt: receipt.clone(),
                    subject_label: entry.subject_label.clone(),
                    creator_name: entry.creator_name.clone(),
                    source_session: entry.source_session.clone(),
                });
            }
        }
        Ok(ready)
    }

    fn claim_ready(
        &self,
        project_key: &str,
        session: &str,
        server_instance: &str,
        review_id: &str,
        snapshot: &RefSnapshot,
    ) -> Result<(CorePendingCreatorSession, CorePendingReceipt), ServiceError> {
        let mut registry = lock_registry(&self.pending);
        let Some(entry) = registry.entries.get_mut(review_id) else {
            return Err(ServiceError::review_state_lost());
        };
        if entry.project_key != project_key
            || entry.session != session
            || entry.server_instance != server_instance
        {
            return Err(ServiceError::review_state_lost());
        }
        match &entry.state {
            PendingEntryState::Reserved | PendingEntryState::OutcomeUnknown => {
                return Err(ServiceError::review_state_lost());
            }
            PendingEntryState::Deciding => return Err(ServiceError::review_busy()),
            PendingEntryState::Ready(ready)
                if entry.proposal_head.as_deref() != Some(ready.receipt.proposal_head.as_str())
                    || !pending_heads_match(snapshot, &ready.receipt) =>
            {
                entry.state = PendingEntryState::OutcomeUnknown;
                return Err(ServiceError::review_state_lost());
            }
            PendingEntryState::Ready(_) => {}
        }
        match mem::replace(&mut entry.state, PendingEntryState::Deciding) {
            PendingEntryState::Ready(ready) => Ok((ready.pending, ready.receipt)),
            _ => unreachable!("ready creator review changed while registry was locked"),
        }
    }

    fn restore_ready_after_error(
        &self,
        review_id: &str,
        project_key: &str,
        pending: CorePendingCreatorSession,
        receipt: CorePendingReceipt,
    ) -> bool {
        let heads_match = self
            .open_repository(project_key)
            .and_then(|repository| capture_snapshot(&repository))
            .is_ok_and(|snapshot| pending_heads_match(&snapshot, &receipt));
        let mut registry = lock_registry(&self.pending);
        let Some(entry) = registry.entries.get_mut(review_id) else {
            return false;
        };
        if heads_match && matches!(entry.state, PendingEntryState::Deciding) {
            entry.state =
                PendingEntryState::Ready(Box::new(ReadyPendingState { pending, receipt }));
            true
        } else {
            entry.state = PendingEntryState::OutcomeUnknown;
            false
        }
    }

    fn finish_decision(
        &self,
        project_key: &str,
        session: &str,
        review_id: &str,
        run_receipt: &CoreRunReceipt,
        pending_receipt: &CorePendingReceipt,
    ) -> Result<CompleteCreatorSession, ServiceError> {
        let repository = match self.open_repository(project_key) {
            Ok(repository) => repository,
            Err(error) => {
                self.mark_outcome_unknown(review_id);
                return Err(error);
            }
        };
        let snapshot = match capture_snapshot(&repository) {
            Ok(snapshot) => snapshot,
            Err(error) => {
                self.mark_outcome_unknown(review_id);
                return Err(error);
            }
        };
        let snapshot_report = match creator_report_from_snapshot(&repository, &snapshot, session) {
            Ok(report) if completion_matches(run_receipt, pending_receipt, &report) => report,
            Ok(_) => {
                self.mark_outcome_unknown(review_id);
                return Err(ServiceError::outcome_unknown().with_diagnostic(
                    "completed creator report did not match the publication receipt",
                ));
            }
            Err(error) => {
                self.mark_outcome_unknown(review_id);
                return Err(creator_error(error));
            }
        };
        self.consume_deciding(review_id)?;
        Ok(complete_session(&snapshot, snapshot_report))
    }

    fn finish_committed_decision(
        &self,
        project_key: &str,
        session: &str,
        review_id: &str,
        run_receipt: &CoreRunReceipt,
        pending_receipt: &CorePendingReceipt,
    ) -> Result<CreatorDecisionResponse, ServiceError> {
        match self.finish_decision(
            project_key,
            session,
            review_id,
            run_receipt,
            pending_receipt,
        ) {
            Ok(complete) => Ok(CreatorDecisionResponse::Complete(Box::new(complete))),
            Err(_) => {
                // Core returned a committed receipt, so publication outcome is
                // known even when the derived report cannot be rebuilt. Drop
                // the consumed same-process authority and return the durable
                // receipt instead of leaking a registry slot or misreporting
                // a prepublication failure.
                lock_registry(&self.pending).consume_committed(review_id);
                Ok(CreatorDecisionResponse::Committed(Box::new(
                    committed_session(run_receipt),
                )))
            }
        }
    }

    fn consume_deciding(&self, review_id: &str) -> Result<(), ServiceError> {
        let mut registry = lock_registry(&self.pending);
        if registry
            .entries
            .get(review_id)
            .is_some_and(|entry| matches!(entry.state, PendingEntryState::Deciding))
        {
            registry.entries.remove(review_id);
            Ok(())
        } else {
            if let Some(entry) = registry.entries.get_mut(review_id) {
                entry.state = PendingEntryState::OutcomeUnknown;
            }
            Err(ServiceError::outcome_unknown()
                .with_diagnostic("deciding creator review entry changed before consumption"))
        }
    }

    fn entry(&self, project_key: &str) -> Result<&CatalogEntry, ServiceError> {
        self.catalog
            .get(project_key)
            .ok_or_else(ServiceError::project_not_found)
    }

    fn open_repository(&self, project_key: &str) -> Result<Repository, ServiceError> {
        open_repository(self.entry(project_key)?)
    }

    fn acquire_project_writer(
        &self,
        project_key: &str,
    ) -> Result<MutexGuard<'_, ()>, ServiceError> {
        lock_project_writer(&self.project_writers, project_key)
    }
}

fn lock_project_writer<'a>(
    writers: &'a BTreeMap<String, Mutex<()>>,
    project_key: &str,
) -> Result<MutexGuard<'a, ()>, ServiceError> {
    let writer = writers
        .get(project_key)
        .ok_or_else(ServiceError::project_not_found)?;
    Ok(match writer.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    })
}

fn lock_registry(registry: &Mutex<PendingRegistry>) -> MutexGuard<'_, PendingRegistry> {
    match registry.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

fn lock_last_fsck(
    last_fsck: &Mutex<BTreeMap<String, FsckResult>>,
) -> MutexGuard<'_, BTreeMap<String, FsckResult>> {
    match last_fsck.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

fn validate_begin_request(
    server_instance: &str,
    request: &BeginCreatorSessionRequest,
) -> Result<(), ServiceError> {
    if !is_slug(&request.session) {
        return Err(ServiceError::new(
            "usage_error",
            "The creator session name is invalid.",
            false,
        ));
    }
    if request.subject_label.is_empty() || request.subject_label.len() > 500 {
        return Err(ServiceError::new(
            "usage_error",
            "The subject label must contain 1 to 500 UTF-8 bytes.",
            false,
        ));
    }
    if request.creator_name.is_empty() || request.creator_name.len() > 300 {
        return Err(ServiceError::new(
            "usage_error",
            "The creator name must contain 1 to 300 UTF-8 bytes.",
            false,
        ));
    }
    if server_instance.is_empty()
        || server_instance.len() > 300
        || server_instance.chars().any(char::is_control)
    {
        return Err(ServiceError::new(
            "local_request_denied",
            "The trusted server instance binding is invalid.",
            false,
        ));
    }
    Ok(())
}

fn validate_decision_request(
    session: &str,
    request: &CreatorDecisionRequest,
) -> Result<(), ServiceError> {
    if !is_slug(session) {
        return Err(ServiceError::session_not_found());
    }
    if !(22..=128).contains(&request.review_id.len())
        || !request
            .review_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
    {
        return Err(ServiceError::new(
            "local_request_denied",
            "The creator review identifier is invalid.",
            false,
        ));
    }
    if request
        .rationale
        .as_ref()
        .is_some_and(|rationale| rationale.len() > 5_000)
    {
        return Err(ServiceError::new(
            "usage_error",
            "The Human rationale exceeds 5000 UTF-8 bytes.",
            false,
        ));
    }
    Ok(())
}

fn random_review_id() -> Result<String, ServiceError> {
    let mut bytes = [0_u8; 32];
    getrandom::fill(&mut bytes).map_err(|error| {
        ServiceError::new(
            "service_unavailable",
            "A creator review identifier could not be allocated.",
            true,
        )
        .with_diagnostic(format!("operating-system random source failed: {error}"))
    })?;
    let mut review_id = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        write!(&mut review_id, "{byte:02x}").expect("writing to String cannot fail");
    }
    Ok(review_id)
}

/// The on-disk contract is `synapse_creator::ImportInboxManifest`: a producer
/// writes the three files and then publishes the manifest as its final
/// operation.  It is parsed strictly so a newer producer cannot silently change
/// what the local process will import, and `synapse inbox put` writes the same
/// type.
struct CheckedInboxManifest {
    directory: File,
    original: ImportInboxFile,
    current: ImportInboxFile,
    ai_output: ImportInboxFile,
    subject_label: String,
    creator_name: String,
    generation_note: Option<synapse_creator::CreatorGenerationNote>,
}

/// The session name suggested for an inbox candidate: `inbox-<slug>` when it
/// fits the 64-byte session grammar.  A longer slug keeps its first 49 bytes,
/// without trailing hyphens, and gains eight hexadecimal digits of the slug's
/// SHA-256, so every suggestion is a valid session name and distinct slugs
/// with a long shared prefix are still told apart.
/// Bounded metadata advisories for three role files, omitting clean results.
fn non_empty_metadata_warnings(
    files: [(&str, &PathBuf); 3],
) -> Vec<synapse_creator::ImageMetadataWarning> {
    files
        .into_iter()
        .map(|(role, path)| synapse_creator::image_metadata_warning(role, path))
        .filter(|warning| warning.check != synapse_creator::ImageMetadataCheck::NoGpsFound)
        .collect()
}

/// The canonical suggestion shared with `synapse inbox decide`. Callers have
/// already validated the slug with the identical inbox slug grammar.
fn suggested_inbox_session(slug: &str) -> String {
    synapse_creator::suggested_import_inbox_session(slug)
        .expect("inbox slugs are validated before a session is suggested")
}

fn inbox_denied(detail: impl Into<String>) -> ServiceError {
    ServiceError::new("local_request_denied", detail, false)
}

fn inspect_inbox_manifest(root: &Path, slug: &str) -> Result<CheckedInboxManifest, ServiceError> {
    let directory = open_inbox_directory(root, slug)?;
    let mut manifest_file = open_inbox_leaf(&directory, IMPORT_INBOX_MANIFEST_NAME)?;
    let manifest_metadata = manifest_file
        .metadata()
        .map_err(|_| inbox_denied("The inbox manifest metadata could not be read."))?;
    if !manifest_metadata.is_file() || manifest_metadata.len() > IMPORT_INBOX_MANIFEST_MAX_BYTES {
        return Err(inbox_denied(
            "The inbox manifest must be a regular file no larger than 64 KiB.",
        ));
    }
    let bytes = read_exact_bounded(
        &mut manifest_file,
        manifest_metadata.len(),
        IMPORT_INBOX_MANIFEST_MAX_BYTES,
        "The inbox manifest",
    )?;
    let manifest: ImportInboxManifest = serde_json::from_slice(&bytes)
        .map_err(|_| inbox_denied("The inbox manifest is not valid strict JSON."))?;
    manifest
        .validate()
        .map_err(|error| inbox_denied(error.to_string()))?;
    Ok(CheckedInboxManifest {
        directory,
        original: manifest.original,
        current: manifest.current,
        ai_output: manifest.ai_output,
        subject_label: manifest.metadata.subject_label,
        creator_name: manifest.metadata.creator_name,
        generation_note: manifest.metadata.generation_note,
    })
}

#[cfg(unix)]
fn open_inbox_directory(root: &Path, slug: &str) -> Result<File, ServiceError> {
    use rustix::fs::{Mode, OFlags, openat};
    let root =
        File::open(root).map_err(|_| inbox_denied("The import inbox root is unavailable."))?;
    let fd = openat(
        &root,
        slug,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|_| inbox_denied("The inbox candidate must be a regular directory."))?;
    Ok(File::from(fd))
}

#[cfg(not(unix))]
fn open_inbox_directory(_root: &Path, _slug: &str) -> Result<File, ServiceError> {
    Err(inbox_denied(
        "Import inbox no-follow access is unsupported on this platform.",
    ))
}

#[cfg(unix)]
fn open_inbox_leaf(directory: &File, name: &str) -> Result<File, ServiceError> {
    use rustix::fs::{Mode, OFlags, openat};
    // O_NONBLOCK ensures a FIFO can never park a blocking worker before fstat
    // rejects it.  Every opened descriptor is checked as a regular file.
    let fd = openat(
        directory,
        name,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|_| inbox_denied("The inbox path cannot be opened without following links."))?;
    Ok(File::from(fd))
}

#[cfg(not(unix))]
fn open_inbox_leaf(_directory: &File, _name: &str) -> Result<File, ServiceError> {
    Err(inbox_denied(
        "Import inbox no-follow access is unsupported on this platform.",
    ))
}

fn read_exact_bounded(
    file: &mut File,
    expected: u64,
    maximum: u64,
    what: &str,
) -> Result<Vec<u8>, ServiceError> {
    if expected > maximum {
        return Err(inbox_denied(format!("{what} exceeds its byte limit.")));
    }
    let mut bytes = Vec::with_capacity(expected as usize);
    Read::by_ref(file)
        .take(expected.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|_| inbox_denied(format!("{what} could not be read.")))?;
    if bytes.len() as u64 != expected {
        return Err(inbox_denied(format!("{what} changed while it was read.")));
    }
    Ok(bytes)
}

fn copy_inbox_file(
    directory: &File,
    expected: &ImportInboxFile,
    destination: &Path,
) -> Result<(), ServiceError> {
    let mut file = open_inbox_leaf(directory, &expected.name)?;
    let metadata = file
        .metadata()
        .map_err(|_| inbox_denied("The inbox file metadata could not be read."))?;
    if !metadata.is_file()
        || metadata.len() != expected.size
        || metadata.len() > IMAGE_RESPONSE_MAX_BYTES
    {
        return Err(inbox_denied(
            "An inbox file is not the manifest's bounded regular file.",
        ));
    }
    let mut destination = File::create(destination)
        .map_err(|_| inbox_denied("The staged inbox file could not be written."))?;
    let mut hash = Sha256::new();
    let mut remaining = expected.size;
    let mut buffer = [0_u8; 64 * 1024];
    while remaining > 0 {
        let chunk_len = remaining.min(buffer.len() as u64) as usize;
        let count = file
            .read(&mut buffer[..chunk_len])
            .map_err(|_| inbox_denied("An inbox file could not be read."))?;
        if count == 0 {
            return Err(inbox_denied("An inbox file changed while it was read."));
        }
        destination
            .write_all(&buffer[..count])
            .map_err(|_| inbox_denied("The staged inbox file could not be written."))?;
        hash.update(&buffer[..count]);
        remaining -= count as u64;
    }
    let mut extra = [0_u8; 1];
    if file
        .read(&mut extra)
        .map_err(|_| inbox_denied("An inbox file could not be read."))?
        != 0
    {
        return Err(inbox_denied("An inbox file changed while it was read."));
    }
    if let Some(expected_hash) = &expected.sha256 {
        let actual = hash
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        if !actual.eq_ignore_ascii_case(expected_hash) {
            return Err(inbox_denied("An inbox file does not match its SHA-256."));
        }
    }
    Ok(())
}

fn overlaps(left: &Path, right: &Path) -> bool {
    left.starts_with(right) || right.starts_with(left)
}

fn lock_stages(
    stages: &Mutex<BTreeMap<String, StagedImport>>,
) -> MutexGuard<'_, BTreeMap<String, StagedImport>> {
    match stages.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

fn purge_expired_stages(stages: &mut BTreeMap<String, StagedImport>) {
    let expired = stages
        .iter()
        .filter_map(|(id, staged)| {
            (staged.staged_at.elapsed() >= STAGED_IMPORT_TTL).then_some(id.clone())
        })
        .collect::<Vec<_>>();
    for id in expired {
        stages.remove(&id);
    }
}

fn create_staged_import_directory(stage_id: &str) -> Result<PathBuf, ServiceError> {
    let directory = std::env::temp_dir().join(format!("synapse-local-inbox-{stage_id}"));
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(&directory).map_err(|_| {
        ServiceError::new(
            "service_unavailable",
            "The inbox staging directory could not be created.",
            true,
        )
    })?;
    Ok(directory)
}

fn valid_pending_receipt(receipt: &CorePendingReceipt, session: &str) -> bool {
    receipt.session == session
        && receipt.decision_ref == format!("decision/creator/{session}")
        && receipt.proposal_ref == format!("proposal/creator-agent/{session}")
        && !receipt.base_head.is_empty()
        && !receipt.proposal_head.is_empty()
}

fn snapshot_head<'a>(snapshot: &'a RefSnapshot, name: &str) -> Option<&'a str> {
    snapshot
        .refs
        .iter()
        .find(|reference| reference.name == name)
        .map(|reference| reference.head.as_str())
}

fn pending_heads_match(snapshot: &RefSnapshot, receipt: &CorePendingReceipt) -> bool {
    snapshot_head(snapshot, &receipt.decision_ref) == Some(receipt.base_head.as_str())
        && snapshot_head(snapshot, &receipt.proposal_ref) == Some(receipt.proposal_head.as_str())
}

type RefVersion = Option<(String, i64)>;

fn session_heads(snapshot: &RefSnapshot, session: &str) -> (RefVersion, RefVersion) {
    let decision_ref = format!("decision/creator/{session}");
    let proposal_ref = format!("proposal/creator-agent/{session}");
    let version = |name: &str| {
        snapshot
            .refs
            .iter()
            .find(|reference| reference.name == name)
            .map(|reference| (reference.head.clone(), reference.updated_event_id))
    };
    (version(&decision_ref), version(&proposal_ref))
}

fn creator_session_from_snapshot_with_pending(
    repository: &Repository,
    snapshot: &RefSnapshot,
    session: &str,
    ready_pending: &[ReadyPending],
) -> Result<CreatorSessionDetail, ServiceError> {
    if let Some(pending) = ready_pending
        .iter()
        .find(|pending| pending.receipt.session == session)
        .cloned()
    {
        return Ok(CreatorSessionDetail::PendingReview(Box::new(
            pending_session(repository, snapshot, pending)?,
        )));
    }
    match creator_report_from_snapshot(repository, snapshot, session) {
        Ok(snapshot_report) => Ok(CreatorSessionDetail::Complete(Box::new(complete_session(
            snapshot,
            snapshot_report,
        )))),
        Err(CreatorError::SessionIncomplete(_)) => {
            let source = creator_reuse_source_from_snapshot(repository, snapshot, session).ok();
            Ok(CreatorSessionDetail::Incomplete(Box::new(
                incomplete_session(snapshot, session, source),
            )))
        }
        Err(CreatorError::SessionNotFound(_)) => Err(ServiceError::session_not_found()),
        Err(error) => Err(creator_error(error)),
    }
}

fn creator_session_diagnostic_from_snapshot_with_pending(
    repository: &Repository,
    snapshot: &RefSnapshot,
    session: &str,
    ready_pending: &[ReadyPending],
) -> Result<CreatorSessionDiagnostic, ServiceError> {
    let summary = sessions_from_snapshot_with_pending(repository, snapshot, ready_pending)?
        .into_iter()
        .find(|candidate| candidate.session == session)
        .ok_or_else(ServiceError::session_not_found)?;
    Ok(diagnostic_from_fixed_summary(snapshot, summary))
}

fn sessions_from_snapshot_with_pending(
    repository: &Repository,
    snapshot: &RefSnapshot,
    ready_pending: &[ReadyPending],
) -> Result<Vec<CreatorSessionSummary>, ServiceError> {
    let mut sessions = overlay_pending_sessions(
        discover_sessions(repository, snapshot)?,
        ready_pending.to_vec(),
    );
    sort_ref_shaped_summaries(snapshot, &mut sessions);
    Ok(sessions)
}

/// Populate the fixed dashboard page budget from ref-selected objects.
///
/// This intentionally does not construct a report reader or run fsck: project
/// listing must remain useful when a repository has many independent creator
/// sessions. Each persisted row reads at most its Commit, Tree, actor, subject,
/// import Activity, and (for a decision) feedback record. These are unverified
/// display hints only; opening the session still builds the normal verified
/// report before presenting detail.
fn enrich_display_session_summaries(
    repository: &Repository,
    sessions: &mut [CreatorSessionSummary],
) {
    for summary in sessions {
        // Process-local pending receipts already carry the only safe overview
        // fields available before a persisted decision exists.
        if summary.state == CreatorSessionState::PendingReview {
            continue;
        }
        let Some(head) = summary
            .decision_head
            .as_deref()
            .or(summary.proposal_head.as_deref())
        else {
            continue;
        };
        // At most six bounded reads; malformed cells stay unavailable and
        // never grant authority to the overview.
        let overview = read_creator_session_overview(
            repository,
            head,
            summary.state == CreatorSessionState::Complete,
        );
        if overview.incomplete {
            summary.state = CreatorSessionState::Incomplete;
        }
        summary.creator_name = overview.creator_name;
        summary.subject_label = overview.subject_label;
        summary.source_session = overview.source_session;
        summary.disposition = overview.disposition.map(str::to_owned);
        summary.recorded_at = overview.recorded_at;
        summary.recorded_time_basis = overview
            .recorded_time_basis
            .map(|basis| basis.as_str().to_owned());
    }
}

fn sort_ref_shaped_summaries(snapshot: &RefSnapshot, sessions: &mut Vec<CreatorSessionSummary>) {
    let updates = snapshot
        .refs
        .iter()
        .map(|reference| (reference.name.as_str(), reference.updated_event_id))
        .collect::<BTreeMap<_, _>>();
    let mut ranked = mem::take(sessions)
        .into_iter()
        .map(|summary| {
            let sequence = [
                summary.proposal_ref.as_deref(),
                summary.decision_ref.as_deref(),
            ]
            .into_iter()
            .flatten()
            .filter_map(|name| updates.get(name).copied())
            .max()
            .unwrap_or(0);
            (
                session_display_priority(&summary),
                sequence,
                summary.session.clone(),
                summary,
            )
        })
        .collect::<Vec<_>>();
    ranked.sort_by(|left, right| {
        right
            .0
            .cmp(&left.0)
            .then_with(|| right.1.cmp(&left.1))
            .then_with(|| right.2.cmp(&left.2))
    });
    sessions.extend(ranked.into_iter().map(|(_, _, _, summary)| summary));
}

fn session_display_priority(summary: &CreatorSessionSummary) -> u8 {
    match summary.state {
        CreatorSessionState::PendingReview => 2,
        CreatorSessionState::Complete | CreatorSessionState::Incomplete => 0,
    }
}

fn display_session_summaries(
    mut sessions: Vec<CreatorSessionSummary>,
) -> Vec<CreatorSessionSummary> {
    sessions.truncate(MAX_CREATOR_SESSION_SUMMARIES);
    sessions
}

#[cfg(test)]
fn derived_session_names(
    sessions: Vec<CreatorSessionSummary>,
    source_session: &str,
) -> Vec<String> {
    let mut derived = sessions
        .into_iter()
        .filter_map(|summary| {
            (summary.source_session.as_deref() == Some(source_session)).then_some(summary.session)
        })
        .collect::<Vec<_>>();
    derived.sort();
    derived
}

const CREATOR_SOURCE_KEYS: [&str; 2] = [
    "org.synapsegit.creator-source",
    "org.synapsegit.creator-reuse-source",
];

/// Read at most a Commit, its snapshot Tree, and its import Activity. This is
/// intentionally an unverified navigation hint; destination pages rebuild a
/// verified report before showing record detail.
fn shallow_source_session(
    repository: &Repository,
    summary: &CreatorSessionSummary,
) -> Option<String> {
    let head = summary
        .decision_head
        .as_deref()
        .or(summary.proposal_head.as_deref())?;
    let commit = read_pending_json(repository, head).ok()?;
    let tree_oid = commit.get("snapshot")?.as_str()?;
    let tree = read_pending_json(repository, tree_oid).ok()?;
    let activity_oid = tree
        .get("entries")?
        .get("image-import.activity.json")?
        .get("oid")?
        .as_str()?;
    let activity = read_pending_json(repository, activity_oid).ok()?;
    shallow_source_from_activity(&activity)
}

fn shallow_source_from_activity(activity: &serde_json::Value) -> Option<String> {
    let extensions = activity.get("extensions")?;
    CREATOR_SOURCE_KEYS.into_iter().find_map(|key| {
        let session = extensions.get(key)?.get("session")?.as_str()?;
        is_slug(session).then(|| session.to_owned())
    })
}

/// Read the Original and Current Blob OIDs named by a session head's Tree.
///
/// Every creator Commit keeps the base checkpoint's `original.image` and
/// `current.image` entries: the Proposal Tree extends the base Tree, and a
/// Decision selects one of the two. So any head identifies the references a
/// session was created from. This reads at most the Commit and its Tree and is
/// an unverified grouping hint only.
fn shallow_reference_images(
    repository: &Repository,
    summary: &CreatorSessionSummary,
) -> Option<(String, String)> {
    let head = summary
        .decision_head
        .as_deref()
        .or(summary.proposal_head.as_deref())?;
    reference_images_from_head(head, |oid| read_pending_json(repository, oid).ok())
}

/// The object family an OID names, from its lexical prefix only. The store
/// validates the complete OID again before any read.
fn oid_has_kind(oid: &str, kind: &str) -> bool {
    oid.split_once(':')
        .is_some_and(|(prefix, _)| prefix == kind)
}

/// Follow `head` to its Tree through `read`, checking each OID's family
/// before reading it, so a malformed Commit that names a Blob or a Record as
/// its snapshot never makes this hint read that object. The two grouping keys
/// are compared, not read, and must name Blobs.
fn reference_images_from_head(
    head: &str,
    mut read: impl FnMut(&str) -> Option<serde_json::Value>,
) -> Option<(String, String)> {
    if !oid_has_kind(head, "commit") {
        return None;
    }
    let commit = read(head)?;
    if commit.get("object_type")?.as_str()? != "commit" {
        return None;
    }
    let tree_oid = commit.get("snapshot")?.as_str()?;
    if !oid_has_kind(tree_oid, "tree") {
        return None;
    }
    let tree = read(tree_oid)?;
    if tree.get("object_type")?.as_str()? != "tree" {
        return None;
    }
    let entries = tree.get("entries")?.as_object()?;
    let blob = |name: &str| {
        let entry = entries.get(name)?;
        if entry.get("entry_kind")?.as_str()? != "blob" {
            return None;
        }
        let oid = entry.get("oid")?.as_str()?;
        oid_has_kind(oid, "blob").then(|| oid.to_owned())
    };
    Some((blob("original.image")?, blob("current.image")?))
}

/// Put the opened session first, then every other row that `same_references`
/// accepts, in row order, up to [`MAX_CREATOR_CANDIDATES`]. The names of the
/// matching rows beyond the cap are returned separately.
fn group_candidates(
    opened: CreatorSessionSummary,
    rows: Vec<CreatorSessionSummary>,
    mut same_references: impl FnMut(&CreatorSessionSummary) -> bool,
) -> (Vec<CreatorSessionSummary>, Vec<String>) {
    let mut candidates = vec![opened];
    let mut others = Vec::new();
    for row in rows {
        if row.session == candidates[0].session || !same_references(&row) {
            continue;
        }
        if candidates.len() < MAX_CREATOR_CANDIDATES {
            candidates.push(row);
        } else {
            others.push(row.session);
        }
    }
    (candidates, others)
}

fn diagnostic_from_fixed_summary(
    snapshot: &RefSnapshot,
    summary: CreatorSessionSummary,
) -> CreatorSessionDiagnostic {
    let recommended_action = diagnostic_recommended_action(&summary).to_owned();
    CreatorSessionDiagnostic {
        snapshot: snapshot_context(snapshot, None),
        session: summary.session,
        state: summary.state,
        proposal_ref: summary.proposal_ref,
        proposal_head: summary.proposal_head,
        decision_ref: summary.decision_ref,
        decision_head: summary.decision_head,
        automatic_resume_supported: false,
        automatic_cleanup_supported: false,
        recommended_action,
    }
}

fn overlay_pending_sessions(
    mut sessions: Vec<CreatorSessionSummary>,
    pending: Vec<ReadyPending>,
) -> Vec<CreatorSessionSummary> {
    for pending in pending {
        let summary = CreatorSessionSummary {
            session: pending.receipt.session.clone(),
            state: CreatorSessionState::PendingReview,
            proposal_ref: Some(pending.receipt.proposal_ref.clone()),
            proposal_head: Some(pending.receipt.proposal_head.clone()),
            decision_ref: Some(pending.receipt.decision_ref.clone()),
            decision_head: Some(pending.receipt.base_head.clone()),
            subject_label: Some(pending.subject_label),
            creator_name: Some(pending.creator_name),
            disposition: None,
            recorded_at: None,
            recorded_time_basis: None,
            source_session: pending.source_session,
        };
        if let Some(existing) = sessions
            .iter_mut()
            .find(|session| session.session == summary.session)
        {
            *existing = summary;
        } else {
            sessions.push(summary);
        }
    }
    sessions.sort_by(|left, right| left.session.cmp(&right.session));
    sessions
}

fn pending_session(
    repository: &Repository,
    snapshot: &RefSnapshot,
    pending: ReadyPending,
) -> Result<PendingCreatorSession, ServiceError> {
    let receipt = pending.receipt;
    let reuse_reference = receipt
        .reuse_source
        .as_ref()
        .map(|binding| reuse_reference_context(repository, binding));
    Ok(PendingCreatorSession {
        state: PendingReviewState::PendingReview,
        snapshot: snapshot_context(snapshot, None),
        server_instance: pending.server_instance,
        review_id: pending.review_id,
        session: receipt.session,
        project_id: receipt.project_id,
        subject_id: receipt.subject_id,
        proposal_ref: receipt.proposal_ref,
        proposal_head: receipt.proposal_head,
        original_blob_oid: receipt.original_blob_oid,
        current_blob_oid: receipt.current_blob_oid,
        ai_output_blob_oid: receipt.ai_output_blob_oid,
        ai_output_source: "caller_supplied".into(),
        generation_note: receipt.generation_note,
        source: receipt.source,
        reuse_source: receipt.reuse_source,
        reuse_reference,
        comparison: comparison_evidence(receipt.comparison),
        metadata_warnings: Vec::new(),
    })
}

/// Read the reference-only text recorded under a reuse binding's pinned heads,
/// the same read the reuse confirmation uses. Current source Refs are never
/// consulted.
fn reuse_reference_context(
    repository: &Repository,
    binding: &synapse_creator::CreatorReuseSourceBinding,
) -> CreatorReuseReferenceContext {
    match creator_reuse_source_context_from_binding(repository, binding) {
        Ok((deferred_rationale, generation_note, annotations)) => CreatorReuseReferenceContext {
            kind: binding.kind.clone(),
            unavailable: false,
            deferred_rationale,
            generation_note,
            annotations,
        },
        // Reference text is deliberately non-authoritative.  Surface an
        // unavailable state instead of substituting current source Refs.
        Err(_) => CreatorReuseReferenceContext {
            kind: binding.kind.clone(),
            unavailable: true,
            deferred_rationale: None,
            generation_note: None,
            annotations: None,
        },
    }
}

fn core_disposition(decision: CreatorDecision) -> CoreCreatorDisposition {
    match decision {
        CreatorDecision::Adopt => CoreCreatorDisposition::Adopt,
        CreatorDecision::Reject => CoreCreatorDisposition::Reject,
        CreatorDecision::Defer => CoreCreatorDisposition::Defer,
    }
}

fn creator_disposition(disposition: CoreCreatorDisposition) -> CreatorDecision {
    match disposition {
        CoreCreatorDisposition::Adopt => CreatorDecision::Adopt,
        CoreCreatorDisposition::Reject => CreatorDecision::Reject,
        CoreCreatorDisposition::Defer => CreatorDecision::Defer,
    }
}

fn completion_matches(
    receipt: &CoreRunReceipt,
    pending: &CorePendingReceipt,
    snapshot_report: &CreatorSnapshotReport,
) -> bool {
    let report = &snapshot_report.report;
    receipt.session == pending.session
        && receipt.session == report.session
        && receipt.project_id == pending.project_id
        && receipt.project_id == report.project_id
        && receipt.subject_id == pending.subject_id
        && receipt.subject_id == report.subject_id
        && receipt.creator_id == pending.creator_id
        && receipt.creator_id == report.creator_id
        && receipt.agent_id == pending.agent_id
        && receipt.agent_id == report.agent_id
        && receipt.decision_ref == pending.decision_ref
        && receipt.decision_ref == report.decision_ref
        && receipt.proposal_ref == pending.proposal_ref
        && receipt.proposal_ref == report.proposal_ref
        && receipt.base_head == pending.base_head
        && receipt.base_head == report.base_head
        && receipt.proposal_head == pending.proposal_head
        && receipt.proposal_head == report.proposal_head
        && receipt.decision_head == report.decision_head
        && receipt.original_blob_oid == pending.original_blob_oid
        && receipt.original_blob_oid == report.original_blob_oid
        && receipt.current_blob_oid == pending.current_blob_oid
        && receipt.current_blob_oid == report.current_blob_oid
        && receipt.ai_output_blob_oid == pending.ai_output_blob_oid
        && receipt.ai_output_blob_oid == report.ai_output_blob_oid
        && receipt.capture_profile_oid == pending.capture_profile_oid
        && receipt.original_observation_oid == pending.original_observation_oid
        && receipt.current_observation_oid == pending.current_observation_oid
        && receipt.comparison_tool_id == pending.comparison.tool_id
        && receipt.comparison_tool_actor_oid == pending.comparison.tool_actor_oid
        && receipt.comparison_analysis_oid == pending.comparison.analysis_oid
        && receipt.comparison_implementation_oid == pending.comparison.implementation_oid
        && receipt.comparison_configuration_oid == pending.comparison.configuration_oid
        && receipt.ai_activity_oid == pending.ai_activity_oid
        && report.comparison.as_ref().is_some_and(|comparison| {
            comparison.analysis_oid == receipt.comparison_analysis_oid
                && comparison.tool_id == receipt.comparison_tool_id
                && comparison.tool_actor_oid == receipt.comparison_tool_actor_oid
                && comparison.implementation_oid == receipt.comparison_implementation_oid
                && comparison.configuration_oid == receipt.comparison_configuration_oid
        })
        && receipt.disposition == report.disposition
}

fn pending_blob_oid(
    repository: &Repository,
    receipt: &CorePendingReceipt,
    role: ImageRole,
) -> Result<String, ServiceError> {
    let (head, entry_name, expected_oid) = match role {
        ImageRole::Original => (
            &receipt.base_head,
            "original.image",
            &receipt.original_blob_oid,
        ),
        ImageRole::Current => (
            &receipt.base_head,
            "current.image",
            &receipt.current_blob_oid,
        ),
        ImageRole::AiOutput => (
            &receipt.proposal_head,
            "ai-proposal.image",
            &receipt.ai_output_blob_oid,
        ),
    };
    verify_pending_tree_entry(repository, head, entry_name, expected_oid)?;
    Ok(expected_oid.clone())
}

fn verify_pending_tree_entry(
    repository: &Repository,
    head: &str,
    entry_name: &str,
    expected_oid: &str,
) -> Result<(), ServiceError> {
    let commit = read_pending_json(repository, head)?;
    let tree_oid = commit
        .get("snapshot")
        .and_then(serde_json::Value::as_str)
        .filter(|_| {
            commit
                .get("object_type")
                .and_then(serde_json::Value::as_str)
                == Some("commit")
        })
        .ok_or_else(pending_lineage_invalid)?;
    let tree = read_pending_json(repository, tree_oid)?;
    let entry = tree
        .get("entries")
        .and_then(serde_json::Value::as_object)
        .and_then(|entries| entries.get(entry_name))
        .and_then(serde_json::Value::as_object)
        .filter(|_| tree.get("object_type").and_then(serde_json::Value::as_str) == Some("tree"))
        .ok_or_else(pending_lineage_invalid)?;
    if entry.get("entry_kind").and_then(serde_json::Value::as_str) != Some("blob")
        || entry.get("oid").and_then(serde_json::Value::as_str) != Some(expected_oid)
    {
        return Err(pending_lineage_invalid());
    }
    Ok(())
}

fn read_pending_json(
    repository: &Repository,
    oid: &str,
) -> Result<serde_json::Value, ServiceError> {
    let bytes = repository
        .objects()
        .read_raw(oid)
        .map_err(|error| pending_lineage_invalid().with_diagnostic(error.to_string()))?
        .ok_or_else(pending_lineage_invalid)?;
    serde_json::from_slice(&bytes)
        .map_err(|error| pending_lineage_invalid().with_diagnostic(error.to_string()))
}

fn pending_lineage_invalid() -> ServiceError {
    ServiceError::new(
        "creator_report_invalid",
        "The pending creator image is not reachable from its retained proposal lineage.",
        false,
    )
}

fn load_creator_image(
    repository: &Repository,
    blob_oid: String,
) -> Result<CreatorImage, ServiceError> {
    let bytes = repository
        .objects()
        .read_verified_blob_limited(&blob_oid, IMAGE_RESPONSE_MAX_BYTES)
        .map_err(|error| {
            let diagnostic = error.to_string();
            let service_error = match error.code() {
                Some(code) if code.as_str() == "resource_limit" => ServiceError::new(
                    code.as_str(),
                    "The creator image exceeds the 64 MiB response limit.",
                    false,
                ),
                Some(code) => ServiceError::new(
                    code.as_str(),
                    "The creator image failed verified storage validation.",
                    false,
                ),
                None => ServiceError::storage(),
            };
            service_error.with_diagnostic(diagnostic)
        })?
        .ok_or_else(|| {
            ServiceError::new(
                "creator_report_invalid",
                "The creator image is absent from verified storage.",
                false,
            )
        })?;
    let media_type = classify_image_media_type(&bytes);
    Ok(CreatorImage {
        blob_oid,
        media_type,
        disposition: if media_type.is_attachment() {
            ImageDisposition::Attachment
        } else {
            ImageDisposition::Inline
        },
        bytes,
    })
}

fn repository_error(error: RepositoryError) -> ServiceError {
    let diagnostic = error.to_string();
    let unavailable = matches!(error, RepositoryError::RepositoryNotFound(_));
    let code = if unavailable {
        "storage_error".to_owned()
    } else {
        error.code().to_owned()
    };
    let retryable = unavailable || code == "storage_error";
    ServiceError::new(
        code,
        "The local project could not be opened for a creator operation.",
        retryable,
    )
    .with_diagnostic(diagnostic)
}

fn maintenance_fsck_error(error: RepositoryError) -> ServiceError {
    let diagnostic = error.to_string();
    let service_error = match error.code() {
        "resource_limit" => ServiceError::new(
            "resource_limit",
            "The integrity check exceeded the server resource limit.",
            false,
        ),
        "storage_error" => ServiceError::new(
            "storage_error",
            "The integrity check could not read local project storage.",
            true,
        ),
        _ => ServiceError::new(
            "fsck_failed",
            "The integrity check could not be completed.",
            false,
        ),
    };
    service_error.with_diagnostic(diagnostic)
}

fn archive_export_error(error: RepositoryError) -> ServiceError {
    let diagnostic = error.to_string();
    let service_error = match error {
        RepositoryError::ArchiveDestinationExists(_) => ServiceError::new(
            "archive_invalid",
            "The requested archive name already exists.",
            false,
        ),
        error if error.code() == "resource_limit" => ServiceError::new(
            "resource_limit",
            "The archive export exceeded the server resource limit.",
            false,
        ),
        error if error.code() == "storage_error" => ServiceError::new(
            "storage_error",
            "The archive export could not access local storage.",
            true,
        ),
        _ => ServiceError::new(
            "archive_invalid",
            "The local project could not be exported as a valid archive.",
            false,
        ),
    };
    service_error.with_diagnostic(diagnostic)
}

fn archive_restore_error(error: RepositoryError) -> ServiceError {
    let diagnostic = error.to_string();
    let code = error.code();
    let service_error = match code {
        "archive_not_empty" => ServiceError::new(
            "archive_not_empty",
            "The target project is not empty or contains unrelated objects.",
            false,
        ),
        "resource_limit" => ServiceError::new(
            "resource_limit",
            "The archive restore exceeded the server resource limit.",
            false,
        ),
        "storage_error" => ServiceError::new(
            "storage_error",
            "The archive restore could not access local storage.",
            true,
        ),
        "archive_invalid"
        | "oid_mismatch"
        | "closure_missing"
        | "reference_type_mismatch"
        | "schema_invalid" => ServiceError::new(
            code,
            "The selected archive failed restore validation.",
            false,
        ),
        _ => ServiceError::new(
            "archive_invalid",
            "The selected archive could not be restored.",
            false,
        ),
    };
    service_error.with_diagnostic(diagnostic)
}

pub fn snapshot_watermark(snapshot: &RefSnapshot) -> String {
    let mut hasher = Sha256::new();
    hash_field(&mut hasher, b"synapse-local-ref-snapshot-v1");
    for reference in &snapshot.refs {
        hash_field(&mut hasher, b"ref");
        hash_field(&mut hasher, reference.name.as_bytes());
        hash_field(&mut hasher, reference.head.as_bytes());
        hash_field(&mut hasher, &reference.updated_event_id.to_be_bytes());
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(64);
    for byte in digest {
        write!(&mut hex, "{byte:02x}").expect("writing to String cannot fail");
    }
    format!("sha256:{hex}")
}

pub fn classify_image_media_type(bytes: &[u8]) -> ImageMediaType {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        ImageMediaType::Png
    } else if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        ImageMediaType::Jpeg
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        ImageMediaType::Gif
    } else if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        ImageMediaType::WebP
    } else {
        ImageMediaType::OctetStream
    }
}

fn project_summary(entry: &CatalogEntry, archive_operations: bool) -> ProjectSummary {
    let mut capabilities = ProjectCapabilities::creator_workflow();
    capabilities.archive_export = archive_operations;
    capabilities.archive_restore = archive_operations;
    ProjectSummary {
        project_key: entry.project_key.clone(),
        display_label: entry.display_label.clone(),
        state: ProjectState::Ready,
        capabilities,
    }
}

fn open_repository(entry: &CatalogEntry) -> Result<Repository, ServiceError> {
    entry.open_repository().map_err(ServiceError::from)
}

fn capture_snapshot(repository: &Repository) -> Result<RefSnapshot, ServiceError> {
    repository
        .refs()
        .snapshot_limited(MAX_REFS)
        .map_err(ref_store_error)
}

fn snapshot_context(
    snapshot: &RefSnapshot,
    projection_source_fingerprint: Option<String>,
) -> SnapshotContext {
    SnapshotContext {
        watermark: snapshot_watermark(snapshot),
        ref_count: snapshot.refs.len(),
        projection_source_fingerprint,
    }
}

fn discover_sessions(
    repository: &Repository,
    snapshot: &RefSnapshot,
) -> Result<Vec<CreatorSessionSummary>, ServiceError> {
    Ok(
        discover_creator_sessions(repository, snapshot, MAX_CREATOR_SESSIONS)
            .map_err(creator_error)?
            .into_iter()
            .map(|session| CreatorSessionSummary {
                session: session.session,
                state: match session.state {
                    CoreCreatorSessionState::Complete => CreatorSessionState::Complete,
                    CoreCreatorSessionState::Incomplete => CreatorSessionState::Incomplete,
                },
                proposal_ref: session.proposal_ref,
                proposal_head: session.proposal_head,
                decision_ref: session.decision_ref,
                decision_head: session.decision_head,
                subject_label: None,
                creator_name: None,
                disposition: None,
                recorded_at: None,
                recorded_time_basis: None,
                source_session: None,
            })
            .collect(),
    )
}

/// Return the creator session that a Ref belongs to, using the Ref grammar of
/// the dashboard listing and of creator publication.
///
/// Creator publication refuses a session name while either its proposal or
/// its decision Ref exists, so every name returned here for a captured Ref
/// snapshot is already used. This is an advisory read of one snapshot: a name
/// reserved by an in-flight upload has no Ref yet, and the write path remains
/// the authority on whether a name is free.
pub fn creator_session_for_ref(ref_name: &str) -> Option<&str> {
    ref_name
        .strip_prefix(CREATOR_PROPOSAL_REF_PREFIX)
        .or_else(|| ref_name.strip_prefix(CREATOR_DECISION_REF_PREFIX))
        .filter(|session| is_slug(session))
}

fn discover_dashboard_sessions(
    snapshot: &RefSnapshot,
) -> Result<Vec<CreatorSessionSummary>, ServiceError> {
    #[derive(Default)]
    struct Heads {
        proposal_ref: Option<String>,
        proposal_head: Option<String>,
        decision_ref: Option<String>,
        decision_head: Option<String>,
    }

    // Listing is deliberately a Ref-shaped operation. A malformed or missing
    // Commit must leave its own row incomplete/unavailable, rather than making
    // every unrelated session fail before the bounded overview can render.
    let mut sessions = BTreeMap::<String, Heads>::new();
    for reference in &snapshot.refs {
        let (prefix, proposal) = if reference.name.starts_with(CREATOR_PROPOSAL_REF_PREFIX) {
            (CREATOR_PROPOSAL_REF_PREFIX, true)
        } else if reference.name.starts_with(CREATOR_DECISION_REF_PREFIX) {
            (CREATOR_DECISION_REF_PREFIX, false)
        } else {
            continue;
        };
        let Some(session) = reference
            .name
            .strip_prefix(prefix)
            .filter(|session| is_slug(session))
        else {
            // A ref name outside the session grammar is not a dashboard row.
            continue;
        };
        if !sessions.contains_key(session) && sessions.len() == MAX_CREATOR_SESSIONS {
            return Err(ServiceError::new(
                "resource_limit",
                format!("creator session count exceeds max_sessions {MAX_CREATOR_SESSIONS}"),
                false,
            ));
        }
        let heads = sessions.entry(session.to_owned()).or_default();
        if proposal {
            heads.proposal_ref = Some(reference.name.clone());
            heads.proposal_head = Some(reference.head.clone());
        } else {
            heads.decision_ref = Some(reference.name.clone());
            heads.decision_head = Some(reference.head.clone());
        }
    }
    Ok(sessions
        .into_iter()
        .map(|(session, heads)| CreatorSessionSummary {
            state: if heads.proposal_head.is_some() && heads.decision_head.is_some() {
                CreatorSessionState::Complete
            } else {
                CreatorSessionState::Incomplete
            },
            session,
            proposal_ref: heads.proposal_ref,
            proposal_head: heads.proposal_head,
            decision_ref: heads.decision_ref,
            decision_head: heads.decision_head,
            subject_label: None,
            creator_name: None,
            disposition: None,
            recorded_at: None,
            recorded_time_basis: None,
            source_session: None,
        })
        .collect())
}

fn complete_session(
    snapshot: &RefSnapshot,
    snapshot_report: CreatorSnapshotReport,
) -> CompleteCreatorSession {
    let CreatorSnapshotReport {
        report,
        projection_source_fingerprint,
    } = snapshot_report;
    CompleteCreatorSession {
        state: CompleteState::Complete,
        report: creator_report(
            snapshot_context(snapshot, Some(projection_source_fingerprint)),
            report,
        ),
    }
}

fn committed_session(receipt: &CoreRunReceipt) -> CommittedCreatorSession {
    CommittedCreatorSession {
        state: CommittedState::Committed,
        receipt: CreatorDecisionReceipt {
            session: receipt.session.clone(),
            project_id: receipt.project_id.clone(),
            subject_id: receipt.subject_id.clone(),
            creator_id: receipt.creator_id.clone(),
            agent_id: receipt.agent_id.clone(),
            decision_ref: receipt.decision_ref.clone(),
            proposal_ref: receipt.proposal_ref.clone(),
            base_head: receipt.base_head.clone(),
            proposal_head: receipt.proposal_head.clone(),
            decision_head: receipt.decision_head.clone(),
            original_blob_oid: receipt.original_blob_oid.clone(),
            current_blob_oid: receipt.current_blob_oid.clone(),
            ai_output_blob_oid: receipt.ai_output_blob_oid.clone(),
            capture_profile_oid: receipt.capture_profile_oid.clone(),
            original_observation_oid: receipt.original_observation_oid.clone(),
            current_observation_oid: receipt.current_observation_oid.clone(),
            comparison_tool_id: receipt.comparison_tool_id.clone(),
            comparison_tool_actor_oid: receipt.comparison_tool_actor_oid.clone(),
            comparison_analysis_oid: receipt.comparison_analysis_oid.clone(),
            comparison_implementation_oid: receipt.comparison_implementation_oid.clone(),
            comparison_configuration_oid: receipt.comparison_configuration_oid.clone(),
            byte_identity_outcome: receipt.byte_identity_outcome.as_str().into(),
            comparison_status: receipt.comparison_status.as_str().into(),
            comparison_comparability: receipt.comparison_comparability.as_str().into(),
            comparison_reason_codes: receipt.comparison_reason_codes.clone(),
            ai_activity_oid: receipt.ai_activity_oid.clone(),
            decision_feedback_oid: receipt.decision_feedback_oid.clone(),
            disposition: creator_disposition(receipt.disposition),
        },
        report_available: false,
        inspection_required: true,
    }
}

fn incomplete_session(
    snapshot: &RefSnapshot,
    session: &str,
    reuse_source: Option<synapse_creator::CreatorReuseSourceBinding>,
) -> IncompleteCreatorSession {
    IncompleteCreatorSession {
        state: IncompleteState::Incomplete,
        snapshot: snapshot_context(snapshot, None),
        session: session.to_owned(),
        recovery_supported: reuse_source.is_some(),
        reuse_source,
        diagnostic: "The current creator Refs do not form a complete validated session. Automatic resume, cleanup, and history mutation are not supported.".into(),
    }
}

fn diagnostic_recommended_action(summary: &CreatorSessionSummary) -> &'static str {
    match summary.state {
        CreatorSessionState::Complete => "The session is complete. No recovery action is required.",
        CreatorSessionState::PendingReview => {
            "Complete the pending Human review in this running localhost process. Do not restart or reconstruct authority from the displayed Ref heads."
        }
        CreatorSessionState::Incomplete => match (
            summary.proposal_head.is_some(),
            summary.decision_head.is_some(),
        ) {
            (true, true) => {
                "Run fsck and inspect both creator Refs. Their current heads do not form a complete validated session; if work must continue, start a new session with a different name."
            }
            (true, false) => {
                "Run fsck and inspect the proposal Ref. Same-process review authority is unavailable; if work must continue, start a new session with a different name."
            }
            (false, true) => {
                "Run fsck and inspect the decision Ref. The matching proposal history is unavailable; if work must continue, start a new session with a different name."
            }
            (false, false) => {
                "Run fsck and inspect the current creator Refs. Automatic resume and cleanup are not supported."
            }
        },
    }
}

fn creator_report(snapshot: SnapshotContext, report: CoreCreatorReport) -> CreatorReport {
    let proposal_attributed_to_agent = report.agent_id.clone();
    let reviewed_by_human = report.creator_id.clone();
    CreatorReport {
        snapshot,
        session: report.session,
        project_id: report.project_id,
        subject_id: report.subject_id,
        subject_label: report.subject_label,
        creator_id: report.creator_id,
        creator_name: report.creator_name,
        agent_id: report.agent_id,
        decision_ref: report.decision_ref,
        proposal_ref: report.proposal_ref,
        decision_head: report.decision_head,
        decision_recorded_at: report.decision_recorded_at,
        proposal_head: report.proposal_head,
        base_head: report.base_head,
        base_snapshot: report.base_snapshot,
        proposal_snapshot: report.proposal_snapshot,
        decision_snapshot: report.decision_snapshot,
        disposition: report.disposition.as_cli_str().into(),
        selected_ai_output: report.selected_ai_output,
        proposal_attributed_to_agent,
        ai_output_source: "caller_supplied".into(),
        reviewed_by_human,
        rationale: report.rationale,
        rationale_source: report
            .rationale_source
            .map(|source| source.as_str().to_owned()),
        annotations: report.annotations,
        annotations_unavailable: report.annotations_unavailable,
        generation_note: report.generation_note,
        source: report.source,
        reuse_source: report.reuse_source,
        original_blob_oid: report.original_blob_oid,
        current_blob_oid: report.current_blob_oid,
        ai_output_blob_oid: report.ai_output_blob_oid,
        comparison: report.comparison.map(comparison_evidence),
        timeline: report.timeline.into_iter().map(timeline_entry).collect(),
        fsck_objects: report.fsck_objects,
    }
}

fn comparison_evidence(report: CoreComparisonReport) -> ComparisonEvidence {
    ComparisonEvidence {
        analysis_oid: report.analysis_oid,
        tool_id: report.tool_id,
        tool_actor_oid: report.tool_actor_oid,
        adapter_id: report.adapter_id,
        adapter_version: report.adapter_version,
        implementation_oid: report.implementation_oid,
        configuration_oid: report.configuration_oid,
        status: report.status,
        comparability: report.comparability,
        outcome: report.outcome,
        reason_codes: report.reason_codes,
        warnings: report.warnings,
        base_observation_oid: report.base_observation_oid,
        target_observation_oid: report.target_observation_oid,
        base_media_oid: report.base_media_oid,
        target_media_oid: report.target_media_oid,
        replay_ready: report.replay_ready,
        reachable_from: report.reachable_from,
    }
}

fn timeline_entry(entry: CoreTimelineEntry) -> TimelineEntry {
    TimelineEntry {
        oid: entry.oid,
        stage: entry.stage.into(),
        kind: entry.kind.into(),
        entity_id: entry.entity_id,
        ordering_time: entry.ordering_time,
        time_basis: entry.time_basis.into(),
        reachable_from: entry.reachable_from,
    }
}

fn reflog_entry(entry: CoreReflogEntry) -> ReflogEntry {
    ReflogEntry {
        event_id: entry.id.to_string(),
        ref_name: entry.ref_name,
        old_head: entry.old_head,
        new_head: entry.new_head,
        occurred_at_unix_nanos: entry.occurred_at_unix_nanos.to_string(),
        actor: entry.actor,
        message: entry.message,
    }
}

fn validate_reflog_query(query: &ReflogQuery) -> Result<(), ServiceError> {
    if !(1..=MAX_REFLOG_PAGE_ENTRIES).contains(&query.limit) {
        return Err(ServiceError::new(
            "resource_limit",
            format!("The reflog page limit must be between 1 and {MAX_REFLOG_PAGE_ENTRIES}."),
            false,
        ));
    }
    if query
        .ref_name
        .as_ref()
        .is_some_and(|name| name.is_empty() || name.len() > 500)
    {
        return Err(ServiceError::new(
            "local_request_denied",
            "The reflog Ref filter must contain 1 to 500 UTF-8 bytes.",
            false,
        ));
    }
    Ok(())
}

fn parse_event_id(value: &str) -> Result<i64, ServiceError> {
    if value.is_empty()
        || (value.len() > 1 && value.starts_with('0'))
        || !value.bytes().all(|byte| byte.is_ascii_digit())
    {
        return Err(ServiceError::new(
            "local_request_denied",
            "after_event_id must be a canonical non-negative decimal integer.",
            false,
        ));
    }
    value.parse().map_err(|_| {
        ServiceError::new(
            "local_request_denied",
            "after_event_id is outside the supported range.",
            false,
        )
    })
}

fn ref_store_error(error: RefStoreError) -> ServiceError {
    let diagnostic = error.to_string();
    let code = error.code();
    let detail = match code {
        "resource_limit" => "The requested read exceeds a configured resource limit.",
        "path_segment_invalid" | "schema_invalid" => "The read request is invalid.",
        _ => "The local Ref store could not be read.",
    };
    ServiceError::new(code, detail, code == "storage_error").with_diagnostic(diagnostic)
}

fn creator_error(error: CreatorError) -> ServiceError {
    let diagnostic = error.to_string();
    let unavailable = matches!(
        error,
        CreatorError::Repository(RepositoryError::RepositoryNotFound(_))
    );
    let code = if unavailable {
        "storage_error".to_owned()
    } else {
        error.code().to_owned()
    };
    let detail = match code.as_str() {
        "usage_error" => "The creator request is invalid.",
        "creator_session_exists" => "The creator session already exists.",
        "creator_session_not_found" => "The requested creator session was not found.",
        "creator_session_incomplete" => "The creator session is incomplete.",
        "resource_limit" => "The creator operation exceeded a configured resource limit.",
        "creator_report_invalid" => "The creator session report could not be validated.",
        "creator_implementation_unrecognized" => {
            "The creator session was recorded by a SynapseGit build this version does not recognize."
        }
        "fsck_failed" => "Creator session integrity validation failed.",
        "ref_conflict" | "stale_base" => "The creator session changed before publication.",
        "authentication_required"
        | "project_access_denied"
        | "execution_permit_invalid"
        | "execution_failed"
        | "configuration_invalid" => "The creator application denied the operation.",
        "service_unavailable" | "storage_error" => {
            "The creator operation could not access local service state."
        }
        _ => "The creator operation failed.",
    };
    let retryable = unavailable || matches!(code.as_str(), "storage_error" | "service_unavailable");
    ServiceError::new(code, detail, retryable).with_diagnostic(diagnostic)
}

fn hash_field(hasher: &mut Sha256, bytes: &[u8]) {
    hasher.update((bytes.len() as u64).to_be_bytes());
    hasher.update(bytes);
}

fn problem_title(code: &str) -> &'static str {
    match code {
        "project_not_found" => "Project not found",
        "creator_session_not_found" => "Creator session not found",
        "creator_session_exists" => "Creator session already exists",
        "creator_session_incomplete" => "Creator session incomplete",
        "creator_report_invalid" => "Creator report invalid",
        "creator_implementation_unrecognized" => "Creator implementation unrecognized",
        "creator_review_busy" => "Creator review busy",
        "creator_review_state_lost" => "Creator review state lost",
        "creator_outcome_unknown" => "Creator outcome unknown",
        "fsck_failed" => "Integrity check failed",
        "archive_invalid" => "Archive invalid",
        "resource_limit" => "Resource limit exceeded",
        "usage_error" => "Invalid creator request",
        "local_request_denied" => "Local request denied",
        "service_unavailable" => "Local service unavailable",
        "storage_error" => "Local storage failed",
        _ => "Local operation failed",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn summary(
        session: String,
        recorded_at: Option<String>,
        source: Option<&str>,
    ) -> CreatorSessionSummary {
        CreatorSessionSummary {
            session,
            state: CreatorSessionState::Complete,
            proposal_ref: None,
            proposal_head: None,
            decision_ref: None,
            decision_head: None,
            subject_label: Some("subject".into()),
            creator_name: Some("creator".into()),
            disposition: Some("defer".into()),
            recorded_at,
            recorded_time_basis: Some("recorded ordering time".into()),
            source_session: source.map(str::to_owned),
        }
    }

    #[test]
    fn dashboard_cap_keeps_the_newest_two_hundred_and_reverse_links_are_not_capped() {
        let mut summaries = (0..=200)
            .map(|index| {
                summary(
                    format!("session-{index:03}"),
                    Some(format!("2026-01-01T00:00:{index:03}Z")),
                    Some("source"),
                )
            })
            .collect::<Vec<_>>();
        // Without Ref event values the deterministic tie breaker is session.
        summaries.push(summary(
            "zz-old".into(),
            Some("2020-01-01T00:00:00Z".into()),
            Some("source"),
        ));
        sort_ref_shaped_summaries(&RefSnapshot::default(), &mut summaries);
        let displayed = display_session_summaries(summaries.clone());
        assert_eq!(displayed.len(), MAX_CREATOR_SESSION_SUMMARIES);
        assert_eq!(displayed[0].session, "zz-old");
        assert!(displayed.iter().any(|row| row.session == "zz-old"));
        let derived = derived_session_names(summaries.clone(), "source");
        assert_eq!(derived.len(), 202);
        assert!(derived.iter().any(|session| session == "zz-old"));

        let mut pending = summaries.clone();
        let mut live = summary("live-review".into(), None, None);
        live.state = CreatorSessionState::PendingReview;
        pending.push(live);
        sort_ref_shaped_summaries(&RefSnapshot::default(), &mut pending);
        assert_eq!(display_session_summaries(pending)[0].session, "live-review");

        let mut incomplete = summaries;
        let mut restarted = summary("zz-restarted".into(), None, None);
        restarted.state = CreatorSessionState::Incomplete;
        incomplete.push(restarted);
        sort_ref_shaped_summaries(&RefSnapshot::default(), &mut incomplete);
        assert!(
            display_session_summaries(incomplete)
                .iter()
                .any(|row| row.session == "zz-restarted")
        );
    }

    #[test]
    fn candidates_put_the_opened_session_first_and_name_matches_beyond_the_cap() {
        let rows = (0..10)
            .map(|index| summary(format!("row-{index}"), None, None))
            .collect::<Vec<_>>();
        let same = |row: &CreatorSessionSummary| row.session != "row-1";
        let names = |rows: &[CreatorSessionSummary]| {
            rows.iter()
                .map(|row| row.session.clone())
                .collect::<Vec<_>>()
        };
        // The opened session is older than every compared row.
        let opened = summary("opened".into(), None, None);
        let (candidates, others) = group_candidates(opened, rows.clone(), same);
        assert_eq!(candidates.len(), MAX_CREATOR_CANDIDATES);
        assert_eq!(
            names(&candidates),
            ["opened", "row-0", "row-2", "row-3", "row-4", "row-5"]
        );
        assert_eq!(others, ["row-6", "row-7", "row-8", "row-9"]);

        // An opened row inside the compared rows is neither repeated nor
        // listed again, and the comparison is never asked about itself.
        let opened = rows[3].clone();
        let (candidates, others) = group_candidates(opened, rows.clone(), |row| {
            assert_ne!(row.session, "row-3");
            same(row)
        });
        assert_eq!(candidates[0].session, "row-3");
        assert_eq!(candidates.len() + others.len(), 9);
        assert!(!names(&candidates[1..]).contains(&"row-3".to_owned()));
        assert!(!others.contains(&"row-3".to_owned()));

        let (candidates, others) = group_candidates(rows[0].clone(), rows.clone(), |_| false);
        assert_eq!(candidates.len(), 1);
        assert!(others.is_empty());
    }

    #[test]
    fn reference_images_check_each_oid_family_before_reading_it() {
        let oid = |kind: &str, fill: char| {
            format!("{kind}:sg-oid-v1:sha256:{}", fill.to_string().repeat(64))
        };
        let commit =
            |snapshot: &str| serde_json::json!({ "object_type": "commit", "snapshot": snapshot });
        let tree = |original: &str, current: &str| {
            serde_json::json!({
                "object_type": "tree",
                "entries": {
                    "original.image": { "entry_kind": "blob", "oid": original },
                    "current.image": { "entry_kind": "blob", "oid": current },
                },
            })
        };
        let resolve = |head: &str, objects: &BTreeMap<String, serde_json::Value>| {
            let mut reads = Vec::new();
            let references = reference_images_from_head(head, |oid| {
                reads.push(oid.to_owned());
                objects.get(oid).cloned()
            });
            (references, reads)
        };
        let head = oid("commit", 'a');
        let tree_oid = oid("tree", 'b');
        let original = oid("blob", 'c');
        let current = oid("blob", 'd');
        let valid = BTreeMap::from([
            (head.clone(), commit(&tree_oid)),
            (tree_oid.clone(), tree(&original, &current)),
        ]);
        let (references, reads) = resolve(&head, &valid);
        assert_eq!(references, Some((original.clone(), current.clone())));
        assert_eq!(reads, [head.clone(), tree_oid.clone()]);

        // A head or snapshot of the wrong family is skipped without reading
        // it, so a large Blob named there is never loaded.
        let large_blob = oid("blob", 'e');
        for (opened, objects) in [
            (large_blob.clone(), BTreeMap::new()),
            (
                head.clone(),
                BTreeMap::from([(head.clone(), commit(&large_blob))]),
            ),
            (
                head.clone(),
                BTreeMap::from([(head.clone(), commit(&oid("record", 'f')))]),
            ),
        ] {
            let (references, reads) = resolve(&opened, &objects);
            assert_eq!(references, None);
            assert!(
                reads.iter().all(|read| oid_has_kind(read, "commit")),
                "{reads:?}"
            );
        }

        // Grouping keys must name Blobs and both must be present.
        for broken in [
            tree(&oid("commit", 'c'), &current),
            tree(&original, &oid("tree", 'd')),
            serde_json::json!({
                "object_type": "tree",
                "entries": { "original.image": { "entry_kind": "blob", "oid": original } },
            }),
        ] {
            let objects = BTreeMap::from([
                (head.clone(), commit(&tree_oid)),
                (tree_oid.clone(), broken),
            ]);
            assert_eq!(resolve(&head, &objects).0, None);
        }
    }

    #[test]
    fn diagnostic_uses_the_fixed_session_overlay() {
        let fixed_summary = CreatorSessionSummary {
            session: "session".into(),
            state: CreatorSessionState::Incomplete,
            proposal_ref: Some("proposal/creator-agent/session".into()),
            proposal_head: Some("proposal-head".into()),
            decision_ref: Some("decision/creator/session".into()),
            decision_head: Some("decision-head".into()),
            subject_label: None,
            creator_name: None,
            disposition: None,
            recorded_at: None,
            recorded_time_basis: None,
            source_session: None,
        };
        // A later process-local registry view may describe the same Ref
        // snapshot differently, but an aggregate read must keep using the
        // overlay it captured before building either response component.
        let later_summary = CreatorSessionSummary {
            state: CreatorSessionState::PendingReview,
            ..fixed_summary.clone()
        };

        let diagnostic =
            diagnostic_from_fixed_summary(&RefSnapshot::default(), fixed_summary.clone());

        assert_eq!(diagnostic.state, fixed_summary.state);
        assert_ne!(diagnostic.state, later_summary.state);
        assert_eq!(diagnostic.proposal_head, fixed_summary.proposal_head);
        assert_eq!(diagnostic.decision_head, fixed_summary.decision_head);
        assert!(diagnostic.recommended_action.contains("Run fsck"));
    }

    #[test]
    fn suggested_inbox_session_is_always_a_session_name() {
        assert_eq!(
            suggested_inbox_session("north-wall-2"),
            "inbox-north-wall-2"
        );
        let longest_unchanged = format!("a{}", "b".repeat(57));
        assert_eq!(
            suggested_inbox_session(&longest_unchanged),
            format!("inbox-{longest_unchanged}")
        );
        for slug in [
            format!("a{}", "b".repeat(58)),
            format!("a{}", "-".repeat(63)),
            format!("a{}", "9".repeat(63)),
        ] {
            let session = suggested_inbox_session(&slug);
            assert!(is_slug(&session), "{session}");
            assert!(session.starts_with("inbox-a"), "{session}");
            assert!(!session.contains("--"), "{session}");
        }
        let shared = "c".repeat(60);
        assert_ne!(
            suggested_inbox_session(&format!("{shared}-one")),
            suggested_inbox_session(&format!("{shared}-two"))
        );
    }

    #[test]
    fn image_signatures_are_conservative() {
        assert_eq!(
            classify_image_media_type(b"\x89PNG\r\n\x1a\nrest"),
            ImageMediaType::Png
        );
        assert_eq!(
            classify_image_media_type(&[0xff, 0xd8, 0xff, 0xe0]),
            ImageMediaType::Jpeg
        );
        assert_eq!(classify_image_media_type(b"GIF89a"), ImageMediaType::Gif);
        assert_eq!(
            classify_image_media_type(b"RIFF\0\0\0\0WEBPdata"),
            ImageMediaType::WebP
        );
        assert_eq!(
            classify_image_media_type(b"<svg xmlns='http://www.w3.org/2000/svg'/>"),
            ImageMediaType::OctetStream
        );
    }

    #[test]
    fn event_ids_require_canonical_decimal_form() {
        assert_eq!(parse_event_id("0").unwrap(), 0);
        assert_eq!(parse_event_id("9223372036854775807").unwrap(), i64::MAX);
        for invalid in ["", "00", "01", "-1", "+1", "1 ", "9223372036854775808"] {
            assert_eq!(
                parse_event_id(invalid).unwrap_err().code(),
                "local_request_denied"
            );
        }
    }

    #[test]
    fn service_shared_state_is_send_and_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<LocalService>();
    }

    #[test]
    fn project_writer_gate_serializes_same_project_without_blocking_another() {
        let writers = BTreeMap::from([
            ("alpha".to_owned(), Mutex::new(())),
            ("beta".to_owned(), Mutex::new(())),
        ]);
        let first = lock_project_writer(&writers, "alpha").unwrap();
        std::thread::scope(|scope| {
            let (attempted_tx, attempted_rx) = std::sync::mpsc::channel();
            let (acquired_tx, acquired_rx) = std::sync::mpsc::channel();
            let writers_ref = &writers;
            scope.spawn(move || {
                attempted_tx.send(()).unwrap();
                let _second = lock_project_writer(writers_ref, "alpha").unwrap();
                acquired_tx.send(()).unwrap();
            });

            attempted_rx.recv().unwrap();
            assert_eq!(
                acquired_rx.try_recv(),
                Err(std::sync::mpsc::TryRecvError::Empty)
            );
            let other_project = lock_project_writer(&writers, "beta").unwrap();
            drop(other_project);
            drop(first);
            acquired_rx.recv().unwrap();
        });
    }

    #[test]
    fn creator_disposition_conversion_is_exhaustive() {
        for disposition in [
            CreatorDecision::Adopt,
            CreatorDecision::Reject,
            CreatorDecision::Defer,
        ] {
            assert_eq!(
                creator_disposition(core_disposition(disposition)),
                disposition
            );
        }
    }

    #[test]
    fn committed_fallback_releases_the_consumed_review_slot() {
        let mut registry = PendingRegistry::default();
        registry
            .reserve(
                "review-one".into(),
                "project",
                "session-one",
                "server",
                "subject",
                "creator",
                None,
            )
            .unwrap();
        registry.consume_committed("review-one");
        assert!(registry.entries.is_empty());
        registry
            .reserve(
                "review-two".into(),
                "project",
                "session-two",
                "server",
                "subject",
                "creator",
                None,
            )
            .unwrap();
    }

    #[test]
    fn committed_fallback_keeps_the_receipt_when_the_project_is_removed() {
        let repository = std::env::temp_dir().join(format!(
            "synapse-local-service-committed-fallback-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&repository);
        fs::create_dir(&repository).unwrap();
        let service =
            LocalService::new([ProjectRegistration::new("project", "Project", &repository)])
                .unwrap();
        lock_registry(&service.pending)
            .reserve(
                "review".into(),
                "project",
                "session",
                "server",
                "subject",
                "creator",
                None,
            )
            .unwrap();

        let pending = CorePendingReceipt {
            source: None,
            reuse_source: None,
            generation_note: None,
            session: "session".into(),
            project_id: "project-id".into(),
            subject_id: "subject-id".into(),
            creator_id: "creator-id".into(),
            agent_id: "agent-id".into(),
            decision_ref: "decision/creator/session".into(),
            proposal_ref: "proposal/creator-agent/session".into(),
            base_head: "base".into(),
            proposal_head: "proposal".into(),
            original_blob_oid: "original".into(),
            current_blob_oid: "current".into(),
            ai_output_blob_oid: "ai-output".into(),
            capture_profile_oid: "profile".into(),
            original_observation_oid: "original-observation".into(),
            current_observation_oid: "current-observation".into(),
            comparison: CoreComparisonReport {
                analysis_oid: "analysis".into(),
                tool_id: "tool".into(),
                tool_actor_oid: "tool-actor".into(),
                adapter_id: "adapter".into(),
                adapter_version: "v1".into(),
                implementation_oid: "implementation".into(),
                configuration_oid: "configuration".into(),
                status: "not_run".into(),
                comparability: "incomparable".into(),
                outcome: "not_compared".into(),
                reason_codes: Vec::new(),
                warnings: Vec::new(),
                base_observation_oid: "original-observation".into(),
                target_observation_oid: "current-observation".into(),
                base_media_oid: "original".into(),
                target_media_oid: "current".into(),
                replay_ready: false,
                reachable_from: Vec::new(),
            },
            ai_activity_oid: "activity".into(),
        };
        let receipt = CoreRunReceipt {
            session: pending.session.clone(),
            project_id: pending.project_id.clone(),
            subject_id: pending.subject_id.clone(),
            creator_id: pending.creator_id.clone(),
            agent_id: pending.agent_id.clone(),
            decision_ref: pending.decision_ref.clone(),
            proposal_ref: pending.proposal_ref.clone(),
            base_head: pending.base_head.clone(),
            proposal_head: pending.proposal_head.clone(),
            decision_head: "decision".into(),
            original_blob_oid: pending.original_blob_oid.clone(),
            current_blob_oid: pending.current_blob_oid.clone(),
            ai_output_blob_oid: pending.ai_output_blob_oid.clone(),
            capture_profile_oid: pending.capture_profile_oid.clone(),
            original_observation_oid: pending.original_observation_oid.clone(),
            current_observation_oid: pending.current_observation_oid.clone(),
            comparison_tool_id: "tool".into(),
            comparison_tool_actor_oid: "tool-actor".into(),
            comparison_analysis_oid: "analysis".into(),
            comparison_implementation_oid: "implementation".into(),
            comparison_configuration_oid: "configuration".into(),
            byte_identity_outcome: synapse_creator::ByteIdentityOutcome::NotCompared,
            comparison_status: synapse_creator::AnalysisStatus::NotRun,
            comparison_comparability: synapse_creator::AnalysisComparability::Incomparable,
            comparison_reason_codes: Vec::new(),
            ai_activity_oid: pending.ai_activity_oid.clone(),
            decision_feedback_oid: "feedback".into(),
            disposition: CoreCreatorDisposition::Adopt,
        };

        fs::remove_dir_all(&repository).unwrap();
        let response = service
            .finish_committed_decision("project", "session", "review", &receipt, &pending)
            .unwrap();
        let CreatorDecisionResponse::Committed(committed) = response else {
            panic!("removed project must retain the committed receipt");
        };
        assert!(!committed.report_available);
        assert!(committed.inspection_required);
        assert_eq!(committed.receipt.decision_head, "decision");
        assert!(lock_registry(&service.pending).entries.is_empty());
        assert!(!repository.exists());
    }

    /// A real repository and service. Pages capture their Ref snapshot
    /// without the project writer lock and read the pending registry
    /// afterwards, so a test can stand in for one by capturing a snapshot,
    /// letting writers run, and only then building the page from it.
    struct PageRaceFixture {
        root: PathBuf,
        service: LocalService,
    }

    impl PageRaceFixture {
        fn new(name: &str) -> Self {
            static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            // Publication refuses symlinked parents such as macOS `/var`.
            let parent = std::env::temp_dir().canonicalize().unwrap();
            // Only a directory this fixture created is ever removed: an
            // existing path, including a symlink, is skipped, never reused.
            let root = (0..64)
                .find_map(|_| {
                    let candidate = parent.join(format!(
                        "synapse-local-service-{name}-{}-{}",
                        std::process::id(),
                        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
                    ));
                    match fs::create_dir(&candidate) {
                        Ok(()) => Some(candidate),
                        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => None,
                        Err(error) => panic!("test directory could not be created: {error}"),
                    }
                })
                .expect("a fresh test directory name is available");
            fs::create_dir(root.join("repository")).unwrap();
            let service = LocalService::new([ProjectRegistration::new(
                "project",
                "Project",
                root.join("repository"),
            )])
            .unwrap();
            Self { root, service }
        }

        fn begin(&self, session: &str) -> PendingCreatorSession {
            let image = |role: &str, bytes: &[u8]| {
                let path = self.root.join(format!("{session}-{role}"));
                fs::write(&path, bytes).unwrap();
                path
            };
            self.service
                .begin_creator_session(
                    "project",
                    "server",
                    BeginCreatorSessionRequest {
                        generation_note: None,
                        session: session.into(),
                        subject_label: "subject".into(),
                        creator_name: "creator".into(),
                        original_image: image("original.png", b"\x89PNG\r\n\x1a\noriginal"),
                        current_image: image("current.bin", b"current"),
                        ai_output: image("ai-output.gif", b"GIF89aai-output"),
                    },
                )
                .unwrap()
        }

        fn snapshot(&self) -> RefSnapshot {
            capture_snapshot(&self.service.open_repository("project").unwrap()).unwrap()
        }

        /// The rows the session list and project status build from `snapshot`.
        fn page(&self, snapshot: &RefSnapshot) -> Vec<CreatorSessionSummary> {
            let repository = self.service.open_repository("project").unwrap();
            self.service
                .dashboard_sessions_with_pending(&repository, snapshot, "project")
                .unwrap()
        }

        fn adopt(
            &self,
            session: &str,
            review_id: &str,
        ) -> Result<CreatorDecisionResponse, ServiceError> {
            self.service.decide_creator_session(
                "project",
                session,
                "server",
                CreatorDecisionRequest {
                    annotations: None,
                    review_id: review_id.into(),
                    disposition: CreatorDecision::Adopt,
                    rationale: None,
                },
            )
        }
    }

    impl Drop for PageRaceFixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    fn page_state(rows: &[CreatorSessionSummary], session: &str) -> Option<CreatorSessionState> {
        rows.iter()
            .find(|row| row.session == session)
            .map(|row| row.state)
    }

    #[test]
    fn a_page_read_while_an_import_finishes_keeps_the_new_review_decidable() {
        let fixture = PageRaceFixture::new("page-before-import");
        // The page captures its snapshot, then the import publishes its Refs
        // and becomes ready before the page reads the pending registry.
        let page_snapshot = fixture.snapshot();
        let pending = fixture.begin("imported");
        let page = fixture.page(&page_snapshot);
        assert_eq!(page_state(&page, "imported"), None);

        let next_page = page_state(&fixture.page(&fixture.snapshot()), "imported");
        let decided = fixture.adopt("imported", &pending.review_id);
        assert!(
            matches!(decided, Ok(CreatorDecisionResponse::Complete(_))),
            "a page view must not cost the creator the review: {:?}",
            decided.err().map(|error| error.code().to_owned())
        );
        assert_eq!(next_page, Some(CreatorSessionState::PendingReview));
    }

    #[test]
    fn a_page_read_after_the_decision_committed_cannot_bring_the_review_back() {
        let fixture = PageRaceFixture::new("page-after-decision");
        let pending = fixture.begin("decided");
        // The page captures its snapshot while the review is ready and reads
        // the registry only after the decision has committed and consumed it.
        let page_snapshot = fixture.snapshot();
        fixture.adopt("decided", &pending.review_id).unwrap();
        let page = fixture.page(&page_snapshot);
        assert_ne!(
            page_state(&page, "decided"),
            Some(CreatorSessionState::PendingReview)
        );
        assert!(lock_registry(&fixture.service.pending).entries.is_empty());
        assert_eq!(
            page_state(&fixture.page(&fixture.snapshot()), "decided"),
            Some(CreatorSessionState::Complete)
        );
        assert_eq!(
            fixture
                .adopt("decided", &pending.review_id)
                .unwrap_err()
                .code(),
            "creator_review_state_lost"
        );
    }

    #[test]
    fn pending_registry_enforces_project_and_process_capacity() {
        let mut registry = PendingRegistry::default();
        for project in 0..8 {
            for session in 0..MAX_PENDING_CREATOR_SESSIONS_PER_PROJECT {
                registry
                    .reserve(
                        format!("review-{project}-{session}"),
                        &format!("project-{project}"),
                        &format!("session-{session}"),
                        "server-instance",
                        "subject",
                        "creator",
                        None,
                    )
                    .unwrap();
            }
            if project == 0 {
                let error = registry
                    .reserve(
                        "project-over-limit".into(),
                        "project-0",
                        "session-over-limit",
                        "server-instance",
                        "subject",
                        "creator",
                        None,
                    )
                    .unwrap_err();
                assert_eq!(error.code(), "resource_limit");
                assert_eq!(registry.entries.len(), 8);
            }
        }
        assert_eq!(registry.entries.len(), MAX_PENDING_CREATOR_SESSIONS);
        let error = registry
            .reserve(
                "process-over-limit".into(),
                "project-over-limit",
                "session",
                "server-instance",
                "subject",
                "creator",
                None,
            )
            .unwrap_err();
        assert_eq!(error.code(), "resource_limit");
        assert_eq!(registry.entries.len(), MAX_PENDING_CREATOR_SESSIONS);
    }
}

#[derive(Clone)]
struct SourceConfirmation {
    project_key: String,
    server_instance: String,
    source: synapse_creator::CreatorSourceBinding,
}

#[derive(Clone)]
struct ReuseSourceConfirmation {
    project_key: String,
    server_instance: String,
    source: synapse_creator::CreatorReuseSourceBinding,
}

impl LocalService {
    /// Confirm either a durable Defer or a restart-interrupted proposal for a
    /// new, independent Human review. Active in-process reviews are excluded.
    pub fn prepare_creator_reuse_source(
        &self,
        project_key: &str,
        session: &str,
        server_instance: &str,
    ) -> Result<CreatorReuseSourcePreview, ServiceError> {
        let repository = self.open_repository(project_key)?;
        let snapshot = capture_snapshot(&repository)?;
        if self
            .ready_pending(project_key, &snapshot)?
            .iter()
            .any(|p| p.receipt.session == session)
        {
            return Err(ServiceError::review_state_lost());
        }
        let (
            source,
            creator_name,
            subject_label,
            deferred_rationale,
            source_generation_note,
            source_annotations,
        ) = creator_reuse_source_display_from_snapshot(&repository, &snapshot, session)
            .map_err(creator_error)?;
        let mut confirmations = self
            .reuse_confirmations
            .lock()
            .map_err(|_| ServiceError::storage())?;
        confirmations
            .retain(|_, entry| entry.project_key != project_key || entry.source.session != session);
        if confirmations.len() >= 64
            || confirmations
                .values()
                .filter(|e| e.project_key == project_key)
                .count()
                >= 16
        {
            return Err(ServiceError::new(
                "resource_limit",
                "Too many source confirmations are retained in this process.",
                false,
            ));
        }
        let confirmation_id = random_review_id()?;
        confirmations.insert(
            confirmation_id.clone(),
            ReuseSourceConfirmation {
                project_key: project_key.into(),
                server_instance: server_instance.into(),
                source: source.clone(),
            },
        );
        Ok(CreatorReuseSourcePreview {
            confirmation_id,
            source,
            creator_name,
            subject_label,
            deferred_rationale,
            source_generation_note,
            source_annotations,
        })
    }

    pub fn begin_reuse_creator_session(
        &self,
        project_key: &str,
        source_session: &str,
        server_instance: &str,
        request: BeginReuseCreatorSessionRequest,
    ) -> Result<PendingCreatorSession, ServiceError> {
        self.entry(project_key)?;
        let _writer = self.acquire_project_writer(project_key)?;
        let confirmation = self
            .reuse_confirmations
            .lock()
            .map_err(|_| ServiceError::storage())?
            .get(&request.confirmation_id)
            .cloned()
            .ok_or_else(stale_source_confirmation)?;
        if confirmation.project_key != project_key
            || confirmation.server_instance != server_instance
            || confirmation.source.session != source_session
        {
            return Err(stale_source_confirmation());
        }
        let repository = self.open_repository(project_key)?;
        let snapshot = capture_snapshot(&repository)?;
        if self
            .ready_pending(project_key, &snapshot)?
            .iter()
            .any(|p| p.receipt.session == source_session)
        {
            return Err(ServiceError::review_state_lost());
        }
        let fresh = creator_reuse_source_from_snapshot(&repository, &snapshot, source_session)
            .map_err(creator_error)?;
        if fresh != confirmation.source {
            return Err(stale_source_confirmation());
        }
        let staging = SourceImageStaging::new()?;
        staging.write(
            "original",
            &load_creator_image(&repository, fresh.original_blob_oid.clone())?.bytes,
        )?;
        staging.write(
            "current",
            &load_creator_image(&repository, fresh.current_blob_oid.clone())?.bytes,
        )?;
        staging.write(
            "ai-output",
            &load_creator_image(&repository, fresh.ai_output_blob_oid.clone())?.bytes,
        )?;
        let outcome = self.begin_creator_session_locked(
            project_key,
            server_instance,
            BeginCreatorSessionRequest {
                generation_note: None,
                session: request.session,
                creator_name: request.creator_name,
                subject_label: request.subject_label,
                original_image: staging.0.join("original"),
                current_image: staging.0.join("current"),
                ai_output: staging.0.join("ai-output"),
            },
            None,
            Some(&confirmation.source),
        );
        if outcome.is_ok() {
            self.reuse_confirmations
                .lock()
                .map_err(|_| ServiceError::storage())?
                .remove(&request.confirmation_id);
        }
        outcome
    }

    pub fn get_creator_reuse_source_image(
        &self,
        project_key: &str,
        session: &str,
        server_instance: &str,
        confirmation_id: &str,
        role: ImageRole,
    ) -> Result<CreatorImage, ServiceError> {
        let confirmation = self
            .reuse_confirmations
            .lock()
            .map_err(|_| ServiceError::storage())?
            .get(confirmation_id)
            .cloned()
            .ok_or_else(stale_source_confirmation)?;
        if confirmation.project_key != project_key
            || confirmation.server_instance != server_instance
            || confirmation.source.session != session
        {
            return Err(stale_source_confirmation());
        }
        let repository = self.open_repository(project_key)?;
        let snapshot = capture_snapshot(&repository)?;
        if self
            .ready_pending(project_key, &snapshot)?
            .iter()
            .any(|p| p.receipt.session == session)
        {
            return Err(ServiceError::review_state_lost());
        }
        if creator_reuse_source_from_snapshot(&repository, &snapshot, session)
            .map_err(creator_error)?
            != confirmation.source
        {
            return Err(stale_source_confirmation());
        }
        let oid = match role {
            ImageRole::Original => confirmation.source.original_blob_oid,
            ImageRole::Current => confirmation.source.current_blob_oid,
            ImageRole::AiOutput => confirmation.source.ai_output_blob_oid,
        };
        load_creator_image(&repository, oid)
    }
}

impl LocalService {
    /// Capture one verified complete source for an explicit, same-process derivation.
    pub fn prepare_creator_source(
        &self,
        project_key: &str,
        session: &str,
        server_instance: &str,
    ) -> Result<CreatorSourcePreview, ServiceError> {
        let repository = self.open_repository(project_key)?;
        let snapshot = capture_snapshot(&repository)?;
        let report = creator_report_from_snapshot(&repository, &snapshot, session)
            .map_err(creator_error)?
            .report;
        if report.source_depth >= synapse_creator::CREATOR_MAX_SOURCE_DEPTH {
            return Err(ServiceError::new(
                "resource_limit",
                "This session reached the maximum derivation depth.",
                false,
            ));
        }
        let source = synapse_creator::CreatorSourceBinding::from_report(&report);
        let (creator_name, subject_label) = source_display_names(&repository, &report)?;
        let mut confirmations = self
            .source_confirmations
            .lock()
            .map_err(|_| ServiceError::storage())?;
        if let Some((confirmation_id, _)) = confirmations.iter().find(|(_, entry)| {
            entry.project_key == project_key
                && entry.server_instance == server_instance
                && entry.source == source
        }) {
            return Ok(CreatorSourcePreview {
                confirmation_id: confirmation_id.clone(),
                source,
                creator_name,
                subject_label,
            });
        }
        // Refreshing a source replaces its stale preview without accumulating entries.
        confirmations
            .retain(|_, entry| entry.project_key != project_key || entry.source.session != session);
        if confirmations.len() >= 64
            || confirmations
                .values()
                .filter(|entry| entry.project_key == project_key)
                .count()
                >= 16
        {
            return Err(ServiceError::new(
                "resource_limit",
                "Too many source confirmations are retained in this process.",
                false,
            ));
        }
        let confirmation_id = random_review_id()?;
        confirmations.insert(
            confirmation_id.clone(),
            SourceConfirmation {
                project_key: project_key.into(),
                server_instance: server_instance.into(),
                source: source.clone(),
            },
        );
        Ok(CreatorSourcePreview {
            confirmation_id,
            source,
            creator_name,
            subject_label,
        })
    }

    /// Revalidate the confirmation and copy only the source's exact reference bytes.
    pub fn begin_derived_creator_session(
        &self,
        project_key: &str,
        source_session: &str,
        server_instance: &str,
        request: BeginDerivedCreatorSessionRequest,
    ) -> Result<PendingCreatorSession, ServiceError> {
        self.entry(project_key)?;
        let _writer = self.acquire_project_writer(project_key)?;
        let confirmation = self
            .source_confirmations
            .lock()
            .map_err(|_| ServiceError::storage())?
            .get(&request.confirmation_id)
            .cloned()
            .ok_or_else(stale_source_confirmation)?;
        if confirmation.project_key != project_key
            || confirmation.server_instance != server_instance
            || confirmation.source.session != source_session
        {
            return Err(stale_source_confirmation());
        }
        let repository = self.open_repository(project_key)?;
        let snapshot = capture_snapshot(&repository)?;
        let report = creator_report_from_snapshot(&repository, &snapshot, source_session)
            .map_err(creator_error)?
            .report;
        if synapse_creator::CreatorSourceBinding::from_report(&report) != confirmation.source {
            return Err(stale_source_confirmation());
        }
        let staging = SourceImageStaging::new()?;
        staging.write(
            "original",
            &load_creator_image(&repository, report.original_blob_oid)?.bytes,
        )?;
        staging.write(
            "current",
            &load_creator_image(&repository, report.current_blob_oid)?.bytes,
        )?;
        let outcome = self.begin_creator_session_locked(
            project_key,
            server_instance,
            BeginCreatorSessionRequest {
                generation_note: request.generation_note,
                session: request.session,
                creator_name: request.creator_name,
                subject_label: request.subject_label,
                original_image: staging.0.join("original"),
                current_image: staging.0.join("current"),
                ai_output: request.ai_output,
            },
            Some(&confirmation.source),
            None,
        );
        if outcome.is_ok() {
            self.source_confirmations
                .lock()
                .map_err(|_| ServiceError::storage())?
                .remove(&request.confirmation_id);
        }
        outcome
    }
}

fn stale_source_confirmation() -> ServiceError {
    ServiceError::new(
        "local_request_denied",
        "The source confirmation is stale or unavailable. Open the source confirmation page again.",
        false,
    )
}

fn source_display_names(
    repository: &Repository,
    report: &CoreCreatorReport,
) -> Result<(String, String), ServiceError> {
    let tree = read_pending_json(repository, &report.base_snapshot)?;
    let read = |entry: &str,
                expected_id: &str,
                record_type: &str,
                field: &str|
     -> Result<String, ServiceError> {
        let oid = tree["entries"][entry]["oid"]
            .as_str()
            .ok_or_else(pending_lineage_invalid)?;
        let record = read_pending_json(repository, oid)?;
        if record["record_type"].as_str() != Some(record_type)
            || record["entity_id"].as_str() != Some(expected_id)
        {
            return Err(pending_lineage_invalid());
        }
        Ok(record["payload"][field]
            .as_str()
            .unwrap_or_default()
            .to_owned())
    };
    Ok((
        read(
            "creator.actor.json",
            &report.creator_id,
            "actor",
            "display_name",
        )?,
        read("subject.json", &report.subject_id, "subject", "label")?,
    ))
}

struct SourceImageStaging(PathBuf);

impl SourceImageStaging {
    fn new() -> Result<Self, ServiceError> {
        for _ in 0..8 {
            let path =
                std::env::temp_dir().join(format!("synapse-source-images-{}", random_review_id()?));
            let mut builder = fs::DirBuilder::new();
            #[cfg(unix)]
            std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
            match builder.create(&path) {
                Ok(()) => return Ok(Self(path)),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(_) => return Err(ServiceError::storage()),
            }
        }
        Err(ServiceError::storage())
    }
    fn write(&self, role: &str, bytes: &[u8]) -> Result<(), ServiceError> {
        use std::io::Write as _;
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut file = options
            .open(self.0.join(role))
            .map_err(|_| ServiceError::storage())?;
        file.write_all(bytes).map_err(|_| ServiceError::storage())?;
        file.flush().map_err(|_| ServiceError::storage())
    }
}

impl Drop for SourceImageStaging {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

impl LocalService {
    /// Read a preview's fixed Original/Current; a changed source is rejected, never substituted.
    pub fn get_creator_source_image(
        &self,
        project_key: &str,
        session: &str,
        server_instance: &str,
        confirmation_id: &str,
        role: ImageRole,
    ) -> Result<CreatorImage, ServiceError> {
        self.entry(project_key)?;
        let confirmation = self
            .source_confirmations
            .lock()
            .map_err(|_| ServiceError::storage())?
            .get(confirmation_id)
            .cloned()
            .ok_or_else(stale_source_confirmation)?;
        if confirmation.project_key != project_key
            || confirmation.server_instance != server_instance
            || confirmation.source.session != session
        {
            return Err(stale_source_confirmation());
        }
        let repository = self.open_repository(project_key)?;
        let snapshot = capture_snapshot(&repository)?;
        let report = creator_report_from_snapshot(&repository, &snapshot, session)
            .map_err(creator_error)?
            .report;
        if synapse_creator::CreatorSourceBinding::from_report(&report) != confirmation.source {
            return Err(stale_source_confirmation());
        }
        let oid = match role {
            ImageRole::Original => confirmation.source.original_blob_oid,
            ImageRole::Current => confirmation.source.current_blob_oid,
            ImageRole::AiOutput => return Err(stale_source_confirmation()),
        };
        load_creator_image(&repository, oid)
    }
}

impl LocalService {
    /// Read the two explicitly public-text suggestions from a freshly
    /// reconstructed complete session. The report reconstruction verifies the
    /// exact creator Ref graph before any value is returned.
    pub fn presentation_suggestions(
        &self,
        project_key: &str,
        session: &str,
    ) -> Result<crate::PresentationSuggestions, ServiceError> {
        if !is_slug(session) {
            return Err(ServiceError::session_not_found());
        }
        let repository = self.open_repository(project_key)?;
        let snapshot = capture_snapshot(&repository)?;
        let report = creator_report_from_snapshot(&repository, &snapshot, session)
            .map_err(creator_error)?
            .report;
        let public_text =
            |value: Option<String>| value.filter(|value| !value.is_empty() && value.len() <= 300);
        Ok(crate::PresentationSuggestions {
            creator_display_name: public_text(report.creator_name),
            title: public_text(report.subject_label),
        })
    }

    /// Validate fresh publication text. No source-private fields are copied and
    /// no Core objects, Refs, sidecar paths or external resources are written.
    pub fn prepare_presentation_sidecar(
        &self,
        project_key: &str,
        request: crate::PresentationSidecarRequest,
    ) -> Result<crate::PresentationSidecar, ServiceError> {
        let repository = self.open_repository(project_key)?;
        let snapshot = capture_snapshot(&repository)?;
        let report = creator_report_from_snapshot(&repository, &snapshot, &request.session)
            .map_err(creator_error)?
            .report;
        if report.source.is_some() || report.reuse_source.is_some() {
            return Err(ServiceError::new(
                "local_request_denied",
                "参照画像を再利用した派生セッションは公開形式v1に未対応です。通常のセッションを選択してください。",
                false,
            ));
        }
        let optional = |value: Option<String>| value.filter(|text| !text.is_empty());
        let input = synapse_publication::PresentationInput {
            title: optional(request.title),
            summary: optional(request.summary),
            creator_display_name: optional(request.creator_display_name),
            proposal_agent_display_name: optional(request.proposal_agent_display_name),
            sessions: BTreeMap::from([(
                request.session,
                synapse_publication::SessionPresentationInput {
                    title: optional(request.session_title),
                    public_decision_note: optional(request.public_decision_note),
                    original_caption: optional(request.original_caption),
                    current_caption: optional(request.current_caption),
                    proposal_caption: optional(request.proposal_caption),
                },
            )]),
        };
        let toml = synapse_publication::serialize_presentation(&input).map_err(|error| {
            // Validator messages contain field names and limits, never submitted values.
            ServiceError::new("local_request_denied", error.to_string(), false)
        })?;
        Ok(crate::PresentationSidecar { toml })
    }
}
