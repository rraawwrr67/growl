pub mod config;
pub mod duplicate;
pub mod event;
pub mod policy;

pub use config::{AntiSpamConfig, TierLimits};
pub use duplicate::{assess_duplicate, DuplicateAssessment, DuplicateKind, ProductFingerprint};
pub use event::{
    AntiSpamError, AntiSpamEvent, AntiSpamEventDraft, AntiSpamEventType, AntiSpamPayload,
    ComplaintStatus, ProductRelation, ReasonCode, ANTISPAM_SCHEMA_VERSION,
};
pub use policy::{
    check_publication, limits_for, tier_at, CatalogStatus, LimitDecision, PublicationUsage,
    PublisherHistory, PublisherTier,
};
