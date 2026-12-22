//! API assembly for sdkwork-generations.
//! Application bootstrap lives in `bootstrap.rs`; route inventory is in `assembly-manifest.json`.
// SDKWORK-ASSEMBLY-LIB-CUSTOM

mod admin_repository;
mod bootstrap;
mod generated;

pub use bootstrap::{
    app_api_route_manifest, assemble_api_router, assemble_api_router_with_pool,
    assemble_api_router_with_pool_and_pricing, assemble_app_api_contribution,
    bootstrap_database_from_env, served_router_with_pool, served_router_with_pool_and_pricing,
    web_module, web_module_with_pool, web_module_with_pool_and_pricing, ApiAssembly,
};
pub use bootstrap::{
    GenerationPricingError, GenerationPricingEstimate, GenerationPricingEstimateLine,
    GenerationPricingEstimateRequest, GenerationPricingPort, GenerationPricingScope,
};

pub fn assembly_route_count() -> usize {
    generated::ROUTE_CRATE_COUNT
}
