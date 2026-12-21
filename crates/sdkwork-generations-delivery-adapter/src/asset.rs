//! Adapter that persists generation results into the caller's asset catalog
//! (`sdkwork-assets`) through the generated **Rust** app-api SDK.
//!
//! The generated media stays where the vendor published it; this adapter adds a
//! caller-scoped **virtual reference asset** whose `resourceSnapshot` points at
//! the vendor media and whose `ai` block records the vendor/model/task
//! provenance. The verified dual-token pair of the creating caller is the only
//! credential on this hop (`APP_SDK_INTEGRATION_SPEC.md` §5.2.1), so the asset
//! always lands in the creating user's own catalog and never in a deployment
//! account.
//!
//! The hop uses `sdkwork-assets-app-sdk-generated-rust` rather than a hand-built
//! HTTP client so the request/response shape is generated from the authored
//! OpenAPI contract (`SDK_SPEC.md`), and base-URL resolution goes through the
//! shared `service_base_url` component (`APP_SDK_INTEGRATION_SPEC.md` §5.2).

use std::time::Duration;

use sdkwork_assets_app_sdk_generated_rust::models::{
    CreateAssetCollectionItemRequest, CreateAssetRequest,
};
use sdkwork_assets_app_sdk_generated_rust::{SdkworkAppClient, SdkworkConfig};
use sdkwork_intelligence_generations_service::context::GenerationsRequestContext;
use sdkwork_intelligence_generations_service::domain::models::{
    GenerationRecord, GenerationResult, MediaResource, SaveGenerationResultToAssetsRequest,
};
use sdkwork_intelligence_generations_service::error::GenerationsError;
use sdkwork_intelligence_generations_service::ports::provider::AssetPort;
use sdkwork_utils_rust::service_base_url::registry_base_url_or;

/// Registry service name that owns the `/app/v3/api/assets` surface.
///
/// The surface belongs to **`sdkwork-assets`**, not to `cloudrouter`: the cloud
/// gateway registers each dependency surface under its workspace, short name, and
/// `serviceId` (`sdkwork-assets`, `assets`, `sdkwork-assets-app-api`). Historically
/// this adapter looked the URL up as `"cloudrouter"`, which can only ever resolve
/// when assets and cloudrouter share one origin — the assumption that made the
/// registry lookup miss while the hand-built path still "worked" against a
/// co-hosted gateway.
pub const ASSETS_REGISTRY_SERVICE: &str = "sdkwork-assets";

/// Explicit app-api origin override; when unset the `sdkwork-assets` registry
/// entry is used.
pub const APP_API_BASE_URL_ENV: &str = "SDKWORK_GENERATIONS_CLOUDROUTER_APP_API_BASE_URL";
/// Authored topology key for the platform API gateway origin.
///
/// Every `etc/topology/cloud.*.env` declares it; standalone profiles declare none.
pub const PLATFORM_API_GATEWAY_URL_ENV: &str = "SDKWORK_GENERATIONS_PLATFORM_API_GATEWAY_HTTP_URL";
/// Asset catalog creation path on the app-api surface.
pub const CREATE_ASSET_PATH: &str = "/app/v3/api/assets";
/// Collection membership path prefix on the app-api surface.
pub const COLLECTION_ITEMS_PATH_PREFIX: &str = "/app/v3/api/assets/collections";
/// Owner domain recorded on every asset this adapter creates.
pub const ASSET_SOURCE_DOMAIN: &str = "generations";
/// Source resource type recorded on every asset this adapter creates.
pub const ASSET_SOURCE_RESOURCE_TYPE: &str = "generation_result";

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(15);
const ASSET_SCENE: &str = "generation";
const ASSET_SOURCE: &str = "generations";
const MAX_TITLE_LENGTH: usize = 120;

/// Persists generation results as caller-scoped asset catalog entries.
#[derive(Clone)]
pub struct CloudRouterGenerationAssetPort {
    timeout: Duration,
    /// Registry-first base URL, with the configured value as degradation.
    configured_base_url: String,
}

impl CloudRouterGenerationAssetPort {
    /// Builds the adapter from the environment.
    ///
    /// # Errors
    ///
    /// Fails when neither `SDKWORK_GENERATIONS_CLOUDROUTER_APP_API_BASE_URL`, a
    /// healthy `sdkwork-assets` registry entry, nor the authored
    /// `SDKWORK_GENERATIONS_PLATFORM_API_GATEWAY_HTTP_URL` yields a base URL.
    pub fn from_env() -> Result<Self, GenerationsError> {
        let configured = std::env::var(APP_API_BASE_URL_ENV).unwrap_or_default();
        // Precedence (§5.2): explicit per-surface override > healthy registry
        // instance > authored topology URL. The authored platform-gateway origin
        // is the tier every cloud profile actually declares; without it this
        // adapter could only ever resolve against a dedicated override.
        let authored = normalize(Some(configured)).or_else(authored_platform_gateway_url);
        let base_url =
            registry_base_url_or(ASSETS_REGISTRY_SERVICE, authored.as_deref().unwrap_or(""));
        if base_url.trim().is_empty() {
            return Err(GenerationsError::Asset(format!(
                "asset catalog base URL is not configured; set {APP_API_BASE_URL_ENV} or \
                 {PLATFORM_API_GATEWAY_URL_ENV}, or make a healthy `{ASSETS_REGISTRY_SERVICE}` \
                 instance discoverable in the HTTP service registry"
            )));
        }
        Self::with_base_url(base_url, DEFAULT_TIMEOUT)
    }

    /// Builds the adapter against an explicit origin (tests, pinned hosts).
    ///
    /// # Errors
    ///
    /// Returns [`GenerationsError::Asset`] when the SDK client cannot be built.
    pub fn with_base_url(
        base_url: impl Into<String>,
        timeout: Duration,
    ) -> Result<Self, GenerationsError> {
        // Build one client up front so a malformed origin fails at composition
        // time rather than on the first save. The probe context carries no
        // credentials on purpose: client construction does not require any.
        let adapter = Self {
            timeout,
            configured_base_url: base_url.into().trim().trim_end_matches('/').to_owned(),
        };
        adapter.client(&GenerationsRequestContext::from_parts(
            String::new(),
            String::new(),
            String::new(),
        ))?;
        Ok(adapter)
    }

    /// Builds an SDK client bound to the currently resolved target and the
    /// caller's verified dual tokens.
    ///
    /// `APP_SDK_INTEGRATION_SPEC.md` §5.2.1: a caller-scoped hop carries that
    /// caller's pair and nothing else. §5.4: the client is built per call because
    /// the generated client stores per-instance tokens; pooling it would risk
    /// replaying one caller's credentials to another.
    fn client(
        &self,
        context: &GenerationsRequestContext,
    ) -> Result<SdkworkAppClient, GenerationsError> {
        let base_url = registry_base_url_or(ASSETS_REGISTRY_SERVICE, &self.configured_base_url);
        let mut config = SdkworkConfig::new(base_url);
        config.timeout_ms = self.timeout.as_millis().min(u128::from(u64::MAX)) as u64;
        let client = SdkworkAppClient::new(config).map_err(|error| {
            GenerationsError::Asset(format!("asset catalog SDK client init failed: {error}"))
        })?;
        let credentials = context.caller();
        if let Some(access_token) = credentials.access_token() {
            client.set_access_token(access_token);
        }
        if let Some(auth_token) = credentials.auth_token() {
            // Set last: generated clients clear a stale API key in
            // `set_access_token`, and only the token setters leave both halves
            // of the pair on the wire (§5.2.1 "Wire order").
            client.set_auth_token(auth_token);
        }
        Ok(client)
    }

    async fn create_asset(
        &self,
        context: &GenerationsRequestContext,
        generation: &GenerationRecord,
        result: &GenerationResult,
        media: &MediaResource,
        request: &SaveGenerationResultToAssetsRequest,
    ) -> Result<sdkwork_assets_app_sdk_generated_rust::models::AssetItem, GenerationsError> {
        if context.caller().is_empty() {
            return Err(GenerationsError::Asset(
                "asset catalog requires the creating caller's credentials".to_owned(),
            ));
        }
        let title = asset_title(request, generation);
        // A result copied into SDKWork Drive owns a Drive file node: the asset
        // record links that file id (driveNodeId) instead of a virtual
        // reference. A result that was never copied keeps the virtual
        // reference with the provider URL + expiresAt snapshot.
        let drive_node_id = normalize(result.drive_node_id.clone());
        let virtual_reference = drive_node_id.is_none().then(|| {
            serde_json::json!({
                "driveSpaceId": result.drive_space_id,
                "title": title,
                "sourceDomain": ASSET_SOURCE_DOMAIN,
                "sourceResourceType": ASSET_SOURCE_RESOURCE_TYPE,
                "sourceResourceId": result.id,
                "resourceSnapshot": resource_snapshot(generation, media, request),
            })
        });
        let body = CreateAssetRequest {
            drive_node_id,
            virtual_reference,
            title: Some(title),
            description: generation.prompt_preview.clone(),
            scene: Some(ASSET_SCENE.to_owned()),
            source: Some(ASSET_SOURCE.to_owned()),
            tags: request.tags.clone(),
        };
        let client = self.client(context)?;
        let item = client.assets().create(&body).await.map_err(|error| {
            report_sdk_outcome(&error);
            GenerationsError::Asset(format!("asset catalog create request failed: {error}"))
        })?;
        if item.asset_id.trim().is_empty() {
            return Err(GenerationsError::Asset(
                "asset catalog create response carries no asset".to_owned(),
            ));
        }
        Ok(item)
    }

    /// Adds the new asset to the requested collection.
    ///
    /// Membership is a secondary concern: the asset already exists, so a
    /// rejected membership never fails the save.
    async fn add_to_collection(
        &self,
        context: &GenerationsRequestContext,
        collection_id: &str,
        asset_id: &str,
    ) -> Result<(), GenerationsError> {
        let client = self.client(context)?;
        let body = CreateAssetCollectionItemRequest {
            asset_id: asset_id.to_owned(),
            // Append at the end of the collection: generation results arrive in
            // completion order, so the newest result belongs last.
            sort_order: None,
        };
        client
            .assets()
            .asset_collection_items_create(collection_id, &body)
            .await
            .map_err(|error| {
                report_sdk_outcome(&error);
                GenerationsError::Asset(format!(
                    "asset collection membership request failed: {error}"
                ))
            })?;
        Ok(())
    }
}

/// Reports one SDK call outcome to the registry (`APP_SDK_INTEGRATION_SPEC.md` §5.4).
///
/// A transport failure means the target did not answer, so it feeds target
/// demotion; a 4xx/5xx or an `ApiStatus` code proves the target answered and must
/// **not** demote it. Success resets the failure streak.
fn report_sdk_outcome(error: &sdkwork_assets_app_sdk_generated_rust::SdkworkError) {
    use sdkwork_assets_app_sdk_generated_rust::SdkworkError;
    use sdkwork_utils_rust::service_base_url::{
        report_current_registry_failure, report_current_registry_success,
    };

    if matches!(error, SdkworkError::Http(_)) {
        report_current_registry_failure(ASSETS_REGISTRY_SERVICE, &error.to_string());
    } else {
        report_current_registry_success(ASSETS_REGISTRY_SERVICE);
    }
}

#[async_trait::async_trait]
impl AssetPort for CloudRouterGenerationAssetPort {
    async fn save_generation_result(
        &self,
        generation: &GenerationRecord,
        result: &GenerationResult,
        request: &SaveGenerationResultToAssetsRequest,
        context: &GenerationsRequestContext,
    ) -> Result<GenerationResult, GenerationsError> {
        let media = result.resource_snapshot.as_ref().ok_or_else(|| {
            GenerationsError::Asset(format!(
                "generation result {} carries no media snapshot to save",
                result.id
            ))
        })?;
        let asset = self
            .create_asset(context, generation, result, media, request)
            .await?;
        if let Some(collection_id) = normalize(request.collection_id.clone()) {
            if let Err(error) = self
                .add_to_collection(context, &collection_id, &asset.asset_id)
                .await
            {
                tracing::warn!(
                    generation_id = %generation.id,
                    result_id = %result.id,
                    asset_id = %asset.asset_id,
                    collection_id = %collection_id,
                    error = %error,
                    "asset catalog: created the asset but could not add it to the collection"
                );
            }
        }

        let mut saved = result.clone();
        saved.asset_id = Some(asset.asset_id.clone());
        if saved.drive_node_id.is_none() {
            saved.drive_node_id = normalize(Some(asset.drive_node_id));
        }
        if saved.drive_space_id.is_none() {
            saved.drive_space_id = normalize(Some(asset.drive_space_id));
        }
        if saved.drive_uri.is_none() {
            saved.drive_uri = asset.drive_uri.and_then(|value| normalize(Some(value)));
        }
        Ok(saved)
    }
}

fn normalize(value: Option<String>) -> Option<String> {
    value
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

/// Reads the authored platform gateway origin from the environment.
fn authored_platform_gateway_url() -> Option<String> {
    normalize(std::env::var(PLATFORM_API_GATEWAY_URL_ENV).ok())
}

fn asset_title(
    request: &SaveGenerationResultToAssetsRequest,
    generation: &GenerationRecord,
) -> String {
    let title = normalize(request.title.clone())
        .or_else(|| normalize(generation.prompt_preview.clone()))
        .unwrap_or_else(|| format!("generation {}", generation.id));
    title.chars().take(MAX_TITLE_LENGTH).collect()
}

/// Maps a generations [`MediaResource`] onto the asset catalog wire snapshot.
fn resource_snapshot(
    generation: &GenerationRecord,
    media: &MediaResource,
    request: &SaveGenerationResultToAssetsRequest,
) -> serde_json::Value {
    let mut snapshot = serde_json::json!({
        "kind": media_kind(media.kind.as_deref()),
        "source": media_source(media.source.as_deref()),
        "title": asset_title(request, generation),
    });
    // `serde_json::json!` with a literal object always yields an object; the
    // guard only keeps this path panic-free (RUST_CODE_SPEC forbids `expect`).
    let Some(object) = snapshot.as_object_mut() else {
        return snapshot;
    };
    insert_optional(object, "id", normalize(media.media_resource_id.clone()));
    insert_optional(object, "url", normalize(media.url.clone()));
    insert_optional(object, "publicUrl", normalize(media.public_url.clone()));
    insert_optional(object, "uri", normalize(media.uri.clone()));
    insert_optional(object, "expiresAt", normalize(media.expires_at.clone()));
    insert_optional(
        object,
        "mimeType",
        normalize(
            media
                .content_type
                .clone()
                .or_else(|| media.media_type.clone()),
        ),
    );
    if let Some(size_bytes) = media.size_bytes {
        object.insert(
            "sizeBytes".to_owned(),
            serde_json::Value::String(size_bytes.to_string()),
        );
    }
    if let Some(width) = media.width {
        object.insert("width".to_owned(), serde_json::Value::from(width));
    }
    if let Some(height) = media.height {
        object.insert("height".to_owned(), serde_json::Value::from(height));
    }
    if let Some(duration_ms) = media.duration_ms {
        object.insert(
            "durationSeconds".to_owned(),
            serde_json::Value::from(duration_ms as f64 / 1000.0),
        );
    }
    if let Some(checksum) = normalize(media.checksum_sha256.clone()) {
        object.insert(
            "checksum".to_owned(),
            serde_json::json!({ "algorithm": "sha256", "value": checksum }),
        );
    }
    let mut provenance = serde_json::json!({
        "provenance": "generated",
        "generationTaskId": generation.id,
    });
    if let Some(provider) = normalize(generation.source_provider.clone()) {
        provenance["provider"] = serde_json::Value::String(provider);
    }
    if let Some(model) = generation_model(generation, media) {
        provenance["model"] = serde_json::Value::String(model);
    }
    object.insert("ai".to_owned(), provenance);
    object.insert(
        "metadata".to_owned(),
        serde_json::json!({
            "generationId": generation.id,
            "resultId": result_id(generation, media),
            "modality": generation.modality.to_string(),
            "operationType": generation.operation_type,
        }),
    );
    snapshot
}

fn insert_optional(
    object: &mut serde_json::Map<String, serde_json::Value>,
    key: &str,
    value: Option<String>,
) {
    if let Some(value) = value {
        object.insert(key.to_owned(), serde_json::Value::String(value));
    }
}

fn result_id(generation: &GenerationRecord, media: &MediaResource) -> String {
    normalize(media.media_resource_id.clone())
        .unwrap_or_else(|| format!("{}/result", generation.id))
}

/// Media kind on the asset wire; `music`/`sfx` collapse onto `audio`.
fn media_kind(kind: Option<&str>) -> &'static str {
    match kind
        .map(|value| value.trim().to_ascii_lowercase())
        .as_deref()
    {
        Some("image") => "image",
        Some("video") => "video",
        Some("audio" | "music" | "sfx" | "speech" | "voice") => "audio",
        Some("document") => "document",
        Some("archive") => "archive",
        Some("model") => "model",
        _ => "other",
    }
}

/// Media source on the asset wire; only catalog enum values are forwarded.
fn media_source(source: Option<&str>) -> &'static str {
    match source
        .map(|value| value.trim().to_ascii_lowercase())
        .as_deref()
    {
        Some("drive") => "drive",
        Some("data_url") => "data_url",
        Some("provider_asset") => "provider_asset",
        Some("generated") => "generated",
        _ => "external_url",
    }
}

/// Model of the generating vendor, read from the media snapshot metadata the
/// provider adapters attach to a result.
fn generation_model(generation: &GenerationRecord, media: &MediaResource) -> Option<String> {
    let from_metadata = media
        .metadata
        .as_ref()
        .and_then(|value| value.get("model"))
        .and_then(serde_json::Value::as_str)
        .and_then(|value| normalize(Some(value.to_owned())));
    from_metadata
        .or_else(|| normalize(generation.source_job_id.clone()).filter(|value| value.contains('/')))
}

#[cfg(test)]
mod tests {
    use std::net::SocketAddr;
    use std::time::Duration;

    use sdkwork_intelligence_generations_service::context::GenerationsRequestContext;
    use sdkwork_intelligence_generations_service::domain::models::{
        GenerationModality, GenerationRecord, GenerationResult, GenerationStatus, MediaResource,
        SaveGenerationResultToAssetsRequest,
    };
    use sdkwork_utils_rust::caller_identity::CallerCredentials;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::*;

    fn caller() -> CallerCredentials {
        CallerCredentials::new(
            Some("caller-auth-token".to_owned()),
            Some("caller-access-token".to_owned()),
        )
    }

    fn context(caller: CallerCredentials) -> GenerationsRequestContext {
        GenerationsRequestContext::from_parts(
            "100001".to_owned(),
            "42".to_owned(),
            "trace-1".to_owned(),
        )
        .with_caller(caller)
    }

    fn generation() -> GenerationRecord {
        GenerationRecord {
            id: "gen-1".to_owned(),
            tenant_id: "100001".to_owned(),
            organization_id: Some("7".to_owned()),
            conversation_id: None,
            user_id: "42".to_owned(),
            modality: GenerationModality::Image,
            operation_type: "text_to_image".to_owned(),
            source_provider: Some("openai".to_owned()),
            source_job_id: None,
            prompt_preview: Some("a lighthouse at dusk".to_owned()),
            status: GenerationStatus::Succeeded,
            favorite: false,
            result_count: 1,
            created_at: "2026-01-01T00:00:00Z".to_owned(),
            updated_at: "2026-01-01T00:00:00Z".to_owned(),
        }
    }

    fn result() -> GenerationResult {
        GenerationResult {
            id: "res-1".to_owned(),
            generation_id: "gen-1".to_owned(),
            result_type: "image".to_owned(),
            drive_space_id: None,
            drive_node_id: None,
            drive_uri: None,
            resource_snapshot: Some(MediaResource {
                media_resource_id: Some("media-1".to_owned()),
                kind: Some("image".to_owned()),
                source: Some("generated".to_owned()),
                url: Some("https://vendor.example/out.png".to_owned()),
                public_url: Some("https://cdn.example/out.png".to_owned()),
                uri: None,
                media_type: Some("image/png".to_owned()),
                content_type: Some("image/png".to_owned()),
                width: Some(1024),
                height: Some(1024),
                duration_ms: None,
                size_bytes: Some(2048),
                checksum_sha256: Some("abc123".to_owned()),
                metadata: None,
                expires_at: None,
            }),
            asset_id: None,
            preview_text: None,
            created_at: "2026-01-01T00:00:01Z".to_owned(),
        }
    }

    fn request(collection: Option<&str>) -> SaveGenerationResultToAssetsRequest {
        SaveGenerationResultToAssetsRequest {
            tenant_id: "100001".to_owned(),
            collection_id: collection.map(str::to_owned),
            title: None,
            tags: Some(vec!["playground".to_owned()]),
        }
    }

    /// Serves `responses.len()` HTTP requests on one origin and captures them.
    async fn serve(
        responses: &'static [(&'static str, &'static str)],
    ) -> (String, tokio::task::JoinHandle<Vec<String>>) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.expect("listener");
        let addr: SocketAddr = listener.local_addr().expect("addr");
        let handle = tokio::spawn(async move {
            let mut captured = Vec::new();
            for (status_line, body) in responses {
                let (mut socket, _) = listener.accept().await.expect("accept");
                let mut buffer = Vec::new();
                let mut chunk = [0u8; 4096];
                let content_length = loop {
                    let read = socket.read(&mut chunk).await.expect("read");
                    if read == 0 {
                        break 0usize;
                    }
                    buffer.extend_from_slice(&chunk[..read]);
                    if let Some(position) = buffer.windows(4).position(|w| w == b"\r\n\r\n") {
                        let head = String::from_utf8_lossy(&buffer[..position]).to_string();
                        break head
                            .lines()
                            .find_map(|line| {
                                let (name, value) = line.split_once(':')?;
                                name.trim()
                                    .eq_ignore_ascii_case("content-length")
                                    .then(|| value.trim().parse::<usize>().ok())?
                            })
                            .unwrap_or(0);
                    }
                };
                while buffer.len() < content_length {
                    let read = socket.read(&mut chunk).await.expect("read body");
                    if read == 0 {
                        break;
                    }
                    buffer.extend_from_slice(&chunk[..read]);
                }
                captured.push(String::from_utf8_lossy(&buffer).to_string());
                let response = format!(
                    "{status_line}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                socket.write_all(response.as_bytes()).await.expect("write");
                socket.flush().await.expect("flush");
            }
            captured
        });
        (format!("http://{addr}"), handle)
    }

    const CREATED_ASSET: &str = r#"{"code":0,"data":{"item":{"assetId":"asset-1","driveNodeId":"node-1","driveSpaceId":"space-1","driveUri":"drive://space-1/node-1","assetKind":"image","nodeType":"virtual_reference","title":"a lighthouse at dusk","lifecycleStatus":"active","createdAt":"2026-01-01T00:00:02Z","updatedAt":"2026-01-01T00:00:02Z"}},"traceId":"trace-1"}"#;

    #[tokio::test]
    async fn a_port_without_a_caller_fails_closed() {
        let port = CloudRouterGenerationAssetPort::with_base_url(
            "http://127.0.0.1:1",
            Duration::from_millis(200),
        )
        .expect("port");
        let callerless = GenerationsRequestContext::from_parts(
            "100001".to_owned(),
            "42".to_owned(),
            "trace-1".to_owned(),
        );
        let error = port
            .save_generation_result(&generation(), &result(), &request(None), &callerless)
            .await
            .expect_err("a caller-less save must fail closed");
        assert!(matches!(error, GenerationsError::Asset(_)), "{error}");
    }

    #[tokio::test]
    async fn saves_the_snapshot_and_returns_the_asset_identity() {
        let (base_url, server) = serve(&[("HTTP/1.1 201 Created", CREATED_ASSET)]).await;
        let port = CloudRouterGenerationAssetPort::with_base_url(base_url, Duration::from_secs(5))
            .expect("port");
        let saved = port
            .save_generation_result(&generation(), &result(), &request(None), &context(caller()))
            .await
            .expect("saved result");

        assert_eq!(saved.asset_id.as_deref(), Some("asset-1"));
        assert_eq!(saved.drive_node_id.as_deref(), Some("node-1"));
        assert_eq!(saved.drive_space_id.as_deref(), Some("space-1"));
        assert_eq!(saved.drive_uri.as_deref(), Some("drive://space-1/node-1"));
        assert_eq!(saved.id, "res-1", "the result identity is preserved");

        let captured = server.await.expect("server").remove(0);
        let lower = captured.to_ascii_lowercase();
        assert!(lower.starts_with("post /app/v3/api/assets "), "{captured}");
        assert!(lower.contains("authorization: bearer caller-auth-token"));
        assert!(lower.contains("access-token: caller-access-token"));
        assert!(!lower.contains("x-api-key"));
        let payload: serde_json::Value =
            serde_json::from_str(captured.split("\r\n\r\n").nth(1).expect("request body"))
                .expect("json body");
        let reference = &payload["virtualReference"];
        assert_eq!(reference["sourceDomain"], "generations");
        assert_eq!(reference["sourceResourceType"], "generation_result");
        assert_eq!(reference["sourceResourceId"], "res-1");
        let snapshot = &reference["resourceSnapshot"];
        assert_eq!(snapshot["kind"], "image");
        assert_eq!(snapshot["source"], "generated");
        assert_eq!(snapshot["url"], "https://vendor.example/out.png");
        assert_eq!(snapshot["publicUrl"], "https://cdn.example/out.png");
        assert_eq!(snapshot["mimeType"], "image/png");
        assert_eq!(snapshot["sizeBytes"], "2048");
        assert_eq!(snapshot["checksum"]["algorithm"], "sha256");
        assert_eq!(snapshot["ai"]["provenance"], "generated");
        assert_eq!(snapshot["ai"]["provider"], "openai");
        assert_eq!(snapshot["ai"]["generationTaskId"], "gen-1");
        assert_eq!(snapshot["metadata"]["operationType"], "text_to_image");
        assert_eq!(payload["scene"], "generation");
        assert_eq!(payload["source"], "generations");
        assert_eq!(payload["title"], "a lighthouse at dusk");
        assert!(
            payload.get("tenantId").is_none(),
            "the tenant is server-authoritative"
        );
        assert!(
            payload.get("userId").is_none(),
            "the user is server-authoritative"
        );
    }

    #[tokio::test]
    async fn a_drive_synced_result_links_the_asset_to_its_drive_file_id() {
        let (base_url, server) = serve(&[("HTTP/1.1 201 Created", CREATED_ASSET)]).await;
        let port = CloudRouterGenerationAssetPort::with_base_url(base_url, Duration::from_secs(5))
            .expect("port");
        let mut synced = result();
        synced.drive_node_id = Some("drive-file-node-9".to_owned());
        synced.drive_space_id = Some("space-9".to_owned());
        synced.drive_uri = Some("drive://spaces/space-9/nodes/drive-file-node-9".to_owned());
        let saved = port
            .save_generation_result(&generation(), &synced, &request(None), &context(caller()))
            .await
            .expect("saved result");
        assert_eq!(saved.asset_id.as_deref(), Some("asset-1"));
        assert_eq!(saved.drive_node_id.as_deref(), Some("drive-file-node-9"));
        assert_eq!(saved.drive_space_id.as_deref(), Some("space-9"));

        let captured = server.await.expect("server").remove(0);
        let payload: serde_json::Value =
            serde_json::from_str(captured.split("\r\n\r\n").nth(1).expect("request body"))
                .expect("json body");
        assert_eq!(payload["driveNodeId"], "drive-file-node-9");
        assert!(
            payload.get("virtualReference").is_none(),
            "a drive-synced result must link the drive file, not a provider URL virtual reference"
        );
    }

    #[tokio::test]
    async fn a_collection_membership_is_added_after_the_asset_exists() {
        let (base_url, server) = serve(&[
            ("HTTP/1.1 201 Created", CREATED_ASSET),
            (
                "HTTP/1.1 201 Created",
                r#"{"code":0,"data":{"item":{"collectionId":"col-1","assetId":"asset-1"}}}"#,
            ),
        ])
        .await;
        let port = CloudRouterGenerationAssetPort::with_base_url(base_url, Duration::from_secs(5))
            .expect("port");
        let saved = port
            .save_generation_result(
                &generation(),
                &result(),
                &request(Some("col-1")),
                &context(caller()),
            )
            .await
            .expect("saved result");
        assert_eq!(saved.asset_id.as_deref(), Some("asset-1"));

        let captured = server.await.expect("server");
        assert_eq!(
            captured.len(),
            2,
            "the asset and the membership are two calls"
        );
        let membership = captured[1].to_ascii_lowercase();
        assert!(
            membership.contains("/app/v3/api/assets/collections/col-1/items"),
            "{membership}"
        );
        assert!(captured[1].contains(r#""assetId":"asset-1""#));
    }

    #[tokio::test]
    async fn a_rejected_membership_does_not_lose_the_saved_asset() {
        let (base_url, server) = serve(&[
            ("HTTP/1.1 201 Created", CREATED_ASSET),
            (
                "HTTP/1.1 404 Not Found",
                r#"{"code":40401,"title":"missing"}"#,
            ),
        ])
        .await;
        let port = CloudRouterGenerationAssetPort::with_base_url(base_url, Duration::from_secs(5))
            .expect("port");
        let saved = port
            .save_generation_result(
                &generation(),
                &result(),
                &request(Some("col-404")),
                &context(caller()),
            )
            .await
            .expect("the asset is still saved");
        assert_eq!(saved.asset_id.as_deref(), Some("asset-1"));
        server.await.expect("server");
    }

    #[tokio::test]
    async fn a_rejected_create_is_reported_as_an_asset_error() {
        let (base_url, server) = serve(&[(
            "HTTP/1.1 503 Service Unavailable",
            r#"{"code":50301,"title":"unavailable"}"#,
        )])
        .await;
        let port = CloudRouterGenerationAssetPort::with_base_url(base_url, Duration::from_secs(5))
            .expect("port");
        let error = port
            .save_generation_result(&generation(), &result(), &request(None), &context(caller()))
            .await
            .expect_err("a rejected create is an error");
        assert!(matches!(error, GenerationsError::Asset(_)), "{error}");
        server.await.expect("server");
    }

    #[tokio::test]
    async fn a_payload_less_response_is_an_error() {
        let (base_url, server) =
            serve(&[("HTTP/1.1 201 Created", r#"{"code":0,"data":null}"#)]).await;
        let port = CloudRouterGenerationAssetPort::with_base_url(base_url, Duration::from_secs(5))
            .expect("port");
        let error = port
            .save_generation_result(&generation(), &result(), &request(None), &context(caller()))
            .await
            .expect_err("missing payload is an error");
        assert!(matches!(error, GenerationsError::Asset(_)), "{error}");
        server.await.expect("server");
    }

    #[tokio::test]
    async fn a_result_without_media_cannot_be_saved() {
        let port = CloudRouterGenerationAssetPort::with_base_url(
            "http://127.0.0.1:1",
            Duration::from_millis(100),
        )
        .expect("port");
        let mut bare = result();
        bare.resource_snapshot = None;
        let error = port
            .save_generation_result(&generation(), &bare, &request(None), &context(caller()))
            .await
            .expect_err("a media-less result is an error");
        assert!(matches!(error, GenerationsError::Asset(_)), "{error}");
    }

    #[test]
    fn music_and_sfx_results_are_saved_as_audio() {
        let generation = GenerationRecord {
            modality: GenerationModality::Music,
            ..generation()
        };
        let mut media = result();
        let snapshot = media.resource_snapshot.as_mut().expect("snapshot");
        snapshot.kind = Some("music".to_owned());
        snapshot.duration_ms = Some(30_000);
        let value = resource_snapshot(&generation, snapshot, &request(None));
        assert_eq!(value["kind"], "audio");
        assert_eq!(value["durationSeconds"], 30.0);
    }

    #[test]
    fn an_unknown_media_source_falls_back_to_the_url_family() {
        let generation = generation();
        let mut media = result();
        let snapshot = media.resource_snapshot.as_mut().expect("snapshot");
        snapshot.source = Some("vendor".to_owned());
        let value = resource_snapshot(&generation, snapshot, &request(None));
        assert_eq!(value["source"], "external_url");
    }

    #[test]
    fn a_media_metadata_model_reaches_the_provenance_block() {
        let generation = generation();
        let mut media = result();
        let snapshot = media.resource_snapshot.as_mut().expect("snapshot");
        snapshot.metadata = Some(serde_json::json!({ "model": "gpt-image-1" }));
        let value = resource_snapshot(&generation, snapshot, &request(None));
        assert_eq!(value["ai"]["model"], "gpt-image-1");
    }

    /// The asset catalog is owned by `sdkwork-assets`, not `cloudrouter`.
    ///
    /// `sdkwork-cloudrouter`'s app-api OpenAPI declares no `/app/v3/api/assets`
    /// path at all, so looking this surface up as `cloudrouter` could only ever
    /// resolve when the two happened to share an origin — the defect that made a
    /// registry-resolved save unreachable.
    #[test]
    fn the_asset_surface_resolves_through_the_assets_owner() {
        assert_eq!(ASSETS_REGISTRY_SERVICE, "sdkwork-assets");
        assert!(
            CREATE_ASSET_PATH.starts_with("/app/v3/api/assets"),
            "the creation path is the one sdkwork-assets owns"
        );
        assert!(
            COLLECTION_ITEMS_PATH_PREFIX.starts_with("/app/v3/api/assets"),
            "collection membership lives on the same owned surface"
        );
    }
}
