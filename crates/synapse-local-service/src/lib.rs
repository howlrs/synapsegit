//! Trusted transport-neutral facade for the SynapseGit localhost application.
//!
//! This crate owns the exact startup project catalog and the versioned DTOs
//! consumed by transports. Creator writes are limited to catalog-fixed
//! begin/decide use cases, and repository paths remain inside the service
//! boundary.

#![forbid(unsafe_code)]

mod catalog;
mod dto;
mod service;

pub use catalog::{CatalogError, ProjectRegistration};
pub use dto::*;
pub use service::{
    ARCHIVE_LIST_LIMITS, ArchiveListLimits, IMAGE_RESPONSE_MAX_BYTES, LocalService,
    MAINTENANCE_ARCHIVE_EXPORT_LIMITS, MAINTENANCE_ARCHIVE_RESTORE_LIMITS, MAINTENANCE_FSCK_LIMITS,
    MAX_CREATOR_CANDIDATES, MAX_CREATOR_SESSION_SUMMARIES, MAX_CREATOR_SESSIONS,
    MAX_PENDING_CREATOR_SESSIONS, MAX_PENDING_CREATOR_SESSIONS_PER_PROJECT, MAX_PROJECTS, MAX_REFS,
    ServiceError, creator_session_for_ref,
};
pub use synapse_creator::{
    CreatorAnnotations, CreatorGenerationNote, CreatorImageRole, CreatorPin,
    CreatorReuseSourceBinding, CreatorSourceBinding,
};
