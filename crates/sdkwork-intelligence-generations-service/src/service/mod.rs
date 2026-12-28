//! Service module root.

pub mod admin;
pub mod generations_service;
pub mod handlers;
pub mod speech_options;

pub use generations_service::{
    build_app_routes, GenerationsService, GenerationsServiceState, PendingReconciliationReport,
};

#[cfg(test)]
mod lifecycle_tests;
#[cfg(test)]
mod creation_tests;
