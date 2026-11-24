//! Cloud Router app-api adapter that persists generation results into the
//! caller's asset catalog (`sdkwork-assets`).
//!
//! The generated media stays where the vendor published it; this adapter adds a
//! caller-scoped **virtual reference asset** whose `resourceSnapshot` points at
//! the vendor media and whose `ai` block records the vendor/model/task
//! provenance. The verified dual-token pair of the creating caller is the only
//! credential on this hop (`APP_SDK_INTEGRATION_SPEC.md` §5.2.1), so the asset
//! always lands in the creating user's own catalog and never in a deployment
//! account.

use std::time::Duration;

use reqwest::Client;
use sdkwork_intelligence_generations_service::context::GenerationsRequestContext;
use sdkwork_intelligence_generations_service::domain::models::{
    GenerationRecord, GenerationResult, MediaResource, SaveGenerationResultToAssetsRequest,
};
use sdkwork_intelligence_generations_service::error::GenerationsError;
use sdkwork_intelligence_generations_service::ports::provider::AssetPort;
use sdkwork_utils_rust::service_base_url::registry_base_url_or;

/// Explicit app-api origin override; when unset the `cloudrouter` registry entry
/// is used (the app-api is served from the same origin as the open-api).
pub const APP_API_BASE_URL_ENV: &str = "SDKWORK_GENERATIONS_CLOUDROUTER_APP_API_BASE_URL";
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
    client: Client,
    /// Registry-first base URL, with the configured value as degradation.
    configured_base_url: String,
}

impl CloudRouterGenerationAssetPort {
    /// Builds the adapter from the environment.
    ///
    /// # Errors
    ///
    /// Fails when neither `SDKWORK_GENERATIONS_CLOUDROUTER_APP_API_BASE_URL` nor a
    /// healthy `cloudrouter` registry entry yields a base URL.
    pub fn from_env() -> Result<Self, GenerationsError> {
        let configured = std::env::var(APP_API_BASE_URL_ENV).unwrap_or_default();
        let base_url = registry_base_url_or("cloudrouter", configured.trim());
        if base_url.trim().is_empty() {
            return Err(GenerationsError::Asset(format!(
                "asset catalog base URL is not configured; set {APP_API_BASE_URL_ENV} or a healthy `cloudrouter` registry entry"
            )));
        }
        Self::with_base_url(base_url, DEFAULT_TIMEOUT)
    }

    /// Builds the adapter against an explicit origin (tests, pinned hosts).
    ///
    /// # Errors
    ///
    /// Returns [`GenerationsError::Asset`] when the HTTP client cannot be built.
    pub fn with_base_url(
        base_url: impl Into<String>,
        timeout: Duration,
    ) -> Result<Self, GenerationsError> {
        let client = Client::builder()
            .timeout(timeout)
            .build()
            .map_err(|error| {
                GenerationsError::Asset(format!("asset catalog HTTP client init failed: {error}"))
            })?;
        Ok(Self {
            client,
            configured_base_url: base_url.into().trim().trim_end_matches('/').to_owned(),
        })
    }

    fn endpoint(&self, path: &str) -> String {
        let base_url = registry_base_url_or("cloudrouter", &self.configured_base_url);
        format!("{}{path}", base_url.trim_end_matches('/'))
    }

    async fn create_asset(
        &self,
        context: &GenerationsRequestContext,
        generation: &GenerationRecord,
        result: &GenerationResult,
        media: &MediaResource,
        request: &SaveGenerationResultToAssetsRequest,
    ) -> Result<AssetItem, GenerationsError> {
        if context.caller().is_empty() {
            return Err(GenerationsError::Asset(
                "asset catalog requires the creating caller's credentials".to_owned(),
            ));
        }
        let title = asset_title(request, generation);
        let body = serde_json::json!({
            "title": title,
            "description": generation.prompt_preview,
            "scene": ASSET_SCENE,
            "source": ASSET_SOURCE,
            "tags": request.tags,
            "virtualReference": {
                "driveSpaceId": result.drive_space_id,
                "title": title,
                "sourceDomain": ASSET_SOURCE_DOMAIN,
                "sourceResourceType": ASSET_SOURCE_RESOURCE_TYPE,
                "sourceResourceId": result.id,
                "resourceSnapshot": resource_snapshot(generation, media, request),
            },
        });
        let mut http_request = self
            .client
            .post(self.endpoint(CREATE_ASSET_PATH))
            .json(&body);
        for (name, value) in context.caller().wire_headers() {
            http_request = http_request.header(name, value);
        }
        let response = http_request.send().await.map_err(|error| {
            GenerationsError::Asset(format!("asset catalog create request failed: {error}"))
        })?;
        let status = response.status();
        if !status.is_success() {
            return Err(GenerationsError::Asset(format!(
                "asset catalog create answered http status {}",
                status.as_u16()
            )));
        }
        let envelope: AssetEnvelope = response.json().await.map_err(|error| {
            GenerationsError::Asset(format!("asset catalog create response is invalid: {error}"))
        })?;
        if envelope.code != 0 {
            return Err(GenerationsError::Asset(format!(
                "asset catalog create answered code {}",
                envelope.code
            )));
        }
        let data = envelope.data.ok_or_else(|| {
            GenerationsError::Asset("asset catalog create response carries no payload".to_owned())
        })?;
        data.item
            .filter(|item| !item.asset_id.trim().is_empty())
            .ok_or_else(|| {
                GenerationsError::Asset("asset catalog create response carries no asset".to_owned())
            })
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
        let path = format!("{COLLECTION_ITEMS_PATH_PREFIX}/{collection_id}/items");
        let mut http_request = self
            .client
            .post(self.endpoint(&path))
            .json(&serde_json::json!({ "assetId": asset_id }));
        for (name, value) in context.caller().wire_headers() {
            http_request = http_request.header(name, value);
        }
        let response = http_request.send().await.map_err(|error| {
            GenerationsError::Asset(format!(
                "asset collection membership request failed: {error}"
            ))
        })?;
        let status = response.status();
        if !status.is_success() {
            return Err(GenerationsError::Asset(format!(
                "asset collection membership answered http status {}",
                status.as_u16()
            )));
        }
        Ok(())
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
            saved.drive_node_id = normalize(asset.drive_node_id);
        }
        if saved.drive_space_id.is_none() {
            saved.drive_space_id = normalize(asset.drive_space_id);
        }
        if saved.drive_uri.is_none() {
            saved.drive_uri = normalize(asset.drive_uri);
        }
        Ok(saved)
    }
}

/// Asset item returned by `POST /app/v3/api/assets`.
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct AssetItem {
    asset_id: String,
    #[serde(default)]
    drive_node_id: Option<String>,
    #[serde(default)]
    drive_space_id: Option<String>,
    #[serde(default)]
    drive_uri: Option<String>,
}

#[derive(serde::Deserialize)]
struct AssetEnvelope {
    #[serde(default)]
    code: i64,
    #[serde(default)]
    data: Option<AssetData>,
}

#[derive(serde::Deserialize)]
struct AssetData {
    #[serde(default)]
    item: Option<AssetItem>,
}

fn normalize(value: Option<String>) -> Option<String> {
    value
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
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
}
