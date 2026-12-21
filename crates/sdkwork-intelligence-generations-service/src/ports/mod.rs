//! Port interfaces for the generations domain.
//!
//! Ports define the boundaries between the business kernel and external
//! infrastructure (persistence, AI providers, asset catalog). Concrete
//! implementations are injected at the assembly layer.

pub mod admin;
pub mod delivery;
pub mod provider;
pub mod repository;
pub mod speech_catalog;

pub use admin::{GenerationAdminRepository, ListDispatchJobsParams, ListSourceEventsParams};
pub use delivery::{
    DefaultRemoteOnlyDeliveryResolver, GenerationDeliveryFuture, GenerationDeliveryResolveRequest,
    GenerationDeliveryResolver, GenerationDriveDeliveryOutcome, GenerationDriveDeliveryPort,
    UnconfiguredGenerationDriveDeliveryPort,
};
pub use provider::{
    AssetPort, GenerationDispatchOutcome, GenerationProvider, GenerationUsage, GenerationUsageFact,
    GenerationUsagePort, GenerationUsageSource,
};
pub use repository::{
    ActionReservation, CreateGenerationParams, CreationReservation, GenerationOwnerScope,
    GenerationRepository, GenerationResultRepository, ListGenerationsParams, ListResultsParams,
    ListTimelineParams, TimelineRepository, UpdateGenerationAttemptParams,
    UpdateGenerationProviderStateParams,
};
pub use speech_catalog::{
    SpeechCatalogPort, SpeechDefaults, SpeechModelOption, SpeechOptions, SpeechProviderOption,
    SpeechVoiceOption,
};
