//! Proves the media gateway never derives a loopback origin
//! (`APP_SDK_INTEGRATION_SPEC.md` §5.2 "Forbidden loopback derivation").
//!
//! These cases run in one test to keep process env mutation serialized: the
//! resolver reads `SDKWORK_DEPLOYMENT_PROFILE` from the environment and the
//! service registry slot is process-global.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use sdkwork_generations_provider_adapter::{CloudRouterMediaGateway, GatewaySettings};
use sdkwork_utils_rust::service_base_url::{
    install_http_service_registry, HttpServiceRegistry, RegistryHttpTarget,
};

struct StaticRegistry {
    target: AtomicBool,
}

impl HttpServiceRegistry for StaticRegistry {
    fn resolve_http(&self, service: &str) -> Option<RegistryHttpTarget> {
        if service != "cloudrouter" || !self.target.load(Ordering::SeqCst) {
            return None;
        }
        Some(RegistryHttpTarget {
            service: "cloudrouter".to_owned(),
            instance_id: "registry-media-1".to_owned(),
            base_url: "https://registry-only.example.com".to_owned(),
        })
    }

    fn report_failure(&self, _target: &RegistryHttpTarget, _reason: &str) {}

    fn report_success(&self, _target: &RegistryHttpTarget) {}
}

fn empty_settings(base_url: &str) -> GatewaySettings {
    GatewaySettings {
        base_url: base_url.to_owned(),
        api_key: None,
        auth_token: None,
        access_token: None,
    }
}

#[test]
fn media_gateway_never_falls_back_to_a_loopback_origin() {
    // The app-scoped key is what this application's `etc/` topology actually emits
    // (ENVIRONMENT_SPEC.md §5.1.2).
    std::env::set_var("SDKWORK_GENERATIONS_DEPLOYMENT_PROFILE", "cloud");
    std::env::remove_var("SDKWORK_DEPLOYMENT_PROFILE");
    // The authored platform-gateway tier is exercised separately below; start
    // without it so the "nothing resolves" case is honest.
    std::env::remove_var("SDKWORK_GENERATIONS_PLATFORM_API_GATEWAY_HTTP_URL");

    // 1. No registry target and no authored URL: the constructor must fail with
    //    the actionable diagnostic instead of dialling 127.0.0.1.
    let registry = Arc::new(StaticRegistry {
        target: AtomicBool::new(false),
    });
    assert!(
        install_http_service_registry(registry.clone()),
        "the registry slot is process-global and this test binary owns it"
    );

    let unresolved = CloudRouterMediaGateway::new(&empty_settings(""));
    let error = match unresolved {
        Ok(_) => panic!("an unset base URL must not build a client"),
        Err(error) => error.to_string(),
    };
    assert!(
        error.contains("SDKWORK_GENERATIONS_MEDIA_GATEWAY_BASE_URL"),
        "the diagnostic must name the setting, got: {error}"
    );
    assert!(
        error.contains("No loopback origin is derived"),
        "the diagnostic must state the loopback policy, got: {error}"
    );

    // 2. `from_env` with nothing configured yields an empty authored value — no
    //    compiled-in loopback default survives.
    assert_eq!(super_authored_value_is_blank(), "");

    // 3. A registry target alone is sufficient — the production path.
    registry.target.store(true, Ordering::SeqCst);
    let via_registry =
        CloudRouterMediaGateway::new(&empty_settings("")).expect("the registry target resolves");
    assert_eq!(via_registry.base_url(), "https://registry-only.example.com");

    // 4. Explicit override precedence: `SDKWORK_GENERATIONS_MEDIA_GATEWAY_BASE_URL`
    //    is the documented per-surface escape hatch (§5.2 tier 1), so it wins
    //    over a healthy registry target. The registry remains the production
    //    path when no override is configured (case 3 above).
    let both = CloudRouterMediaGateway::new(&empty_settings("https://authored.example.com"))
        .expect("both sources resolve");
    assert_eq!(
        both.base_url(),
        "https://authored.example.com",
        "the explicit media gateway override wins over the registry"
    );

    // 5. Authored topology tier: `SDKWORK_GENERATIONS_PLATFORM_API_GATEWAY_HTTP_URL`
    //    is declared by every cloud profile and must be honoured when the registry
    //    has no healthy target and no dedicated override is set.
    registry.target.store(false, Ordering::SeqCst);
    std::env::set_var(
        "SDKWORK_GENERATIONS_PLATFORM_API_GATEWAY_HTTP_URL",
        "https://api-dev.sdkwork.com",
    );
    let via_authored =
        CloudRouterMediaGateway::new(&empty_settings("")).expect("the authored topology resolves");
    assert_eq!(
        via_authored.base_url(),
        "https://api-dev.sdkwork.com",
        "the authored platform-gateway key is the fallback tier"
    );
    std::env::remove_var("SDKWORK_GENERATIONS_PLATFORM_API_GATEWAY_HTTP_URL");

    // 6. The standalone profile still resolves its media gateway through the
    //    HTTP service registry (the gateway registers its in-process CloudRouter
    //    open-api surface before dependency assemblies build clients). With no
    //    registry target and no authored fallback it reports the missing setting
    //    rather than inventing a loopback origin.
    std::env::set_var("SDKWORK_GENERATIONS_DEPLOYMENT_PROFILE", "standalone");
    let unresolved = match CloudRouterMediaGateway::new(&empty_settings("")) {
        Ok(_) => panic!("standalone without registry or authored origin must not build a client"),
        Err(error) => error.to_string(),
    };
    assert!(
        unresolved.contains("SDKWORK_GENERATIONS_MEDIA_GATEWAY_BASE_URL")
            && unresolved.contains("No loopback origin is derived"),
        "the standalone diagnostic must name the missing setting without inventing a loopback origin, got: {unresolved}"
    );
}

/// Reads what `GatewaySettings::from_env` produces for an unset base URL.
fn super_authored_value_is_blank() -> String {
    // The variable is absent in the test environment; assert the blank default
    // rather than a loopback literal.
    let previous = std::env::var("SDKWORK_GENERATIONS_MEDIA_GATEWAY_BASE_URL").ok();
    std::env::remove_var("SDKWORK_GENERATIONS_MEDIA_GATEWAY_BASE_URL");
    let settings = GatewaySettings::from_env();
    if let Some(previous) = previous {
        std::env::set_var("SDKWORK_GENERATIONS_MEDIA_GATEWAY_BASE_URL", previous);
    }
    settings.base_url
}
