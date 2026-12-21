//! In-process executor that copies a `to_drive` generation's provider-hosted
//! results into SDKWork Drive and returns their Drive file identity.
//!
//! It mirrors the agents service's `DriveAssetSaver`: generated media is
//! written through the approved `sdkwork-drive-uploader-service` into the
//! Drive space the storage center pinned in the delivery snapshot (or the
//! AI-generated space when no explicit space was chosen), and the resulting
//! `drive://spaces/{space}/nodes/{node}` identity is returned so the result
//! and its asset record can point at the Drive file instead of the expiring
//! provider URL.

use std::net::IpAddr;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use sdkwork_drive_object_runtime::{DriveObjectStoreRuntime, ProviderAccessIntent};
use sdkwork_drive_storage_contract::DriveObjectStore;
use sdkwork_drive_uploader_service::service::{
    DriveUploaderService, PrepareUploaderUploadCommand, SqlUploaderStore, UploadBytesCommand,
    UploaderActor, UploaderRetention, UploaderTarget,
};
use sdkwork_drive_workspace_service::infrastructure::sql::storage_provider_store::SqlStorageProviderStore;
use sdkwork_drive_workspace_service::ports::storage_provider_store::DriveStorageProviderStore;
use sdkwork_intelligence_generations_service::context::GenerationsRequestContext;
use sdkwork_intelligence_generations_service::domain::delivery::GenerationDeliverySnapshot;
use sdkwork_intelligence_generations_service::domain::models::{GenerationResult, MediaResource};
use sdkwork_intelligence_generations_service::error::GenerationsError;
use sdkwork_intelligence_generations_service::ports::delivery::{
    GenerationDeliveryFuture, GenerationDriveDeliveryOutcome, GenerationDriveDeliveryPort,
};
use tokio_stream::StreamExt;

/// Application identity recorded on every generated-media upload item.
const APP_ID: &str = "sdkwork-generations";
/// App resource type recorded on generated-media uploads.
const APP_RESOURCE_TYPE: &str = "ai_generated";
const SCENE: &str = "ai_generated";
const SOURCE: &str = "sdkwork-generations";
/// Default chunk size aligned with the drive uploader convention.
const DEFAULT_CHUNK_SIZE_BYTES: i64 = 8 * 1024 * 1024;
/// Hard cap on a provider media response (never materialized beyond this).
const MAX_GENERATED_MEDIA_BYTES: usize = 512 * 1024 * 1024;
const MEDIA_FETCH_TIMEOUT: Duration = Duration::from_secs(120);
const MEDIA_FETCH_CONNECT_TIMEOUT: Duration = Duration::from_secs(30);

static MEDIA_FETCH_CLIENT: OnceLock<reqwest::Client> = OnceLock::new();

fn media_fetch_client() -> &'static reqwest::Client {
    MEDIA_FETCH_CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .timeout(MEDIA_FETCH_TIMEOUT)
            .connect_timeout(MEDIA_FETCH_CONNECT_TIMEOUT)
            .redirect(reqwest::redirect::Policy::limited(5))
            .build()
            .expect("media fetch client must build")
    })
}

/// Drive delivery executor backed by the shared database and uploader service.
#[derive(Clone)]
pub struct CloudRouterDriveDeliveryAdapter {
    pool: sqlx::PgPool,
}

impl CloudRouterDriveDeliveryAdapter {
    pub fn new(pool: sqlx::PgPool) -> Self {
        Self { pool }
    }

    async fn resolve_active_object_store(
        &self,
        tenant_id: &str,
    ) -> Result<Arc<dyn DriveObjectStore>, GenerationsError> {
        let provider_store = SqlStorageProviderStore::new(self.pool.clone());
        let providers = provider_store
            .list_storage_providers(tenant_id, None, Some("active"), 0, 1)
            .await
            .map_err(drive_service_error)?;
        let provider = providers.first().ok_or_else(|| {
            GenerationsError::Delivery("no active drive storage provider configured".to_owned())
        })?;
        let runtime = DriveObjectStoreRuntime::new(self.pool.clone());
        runtime
            .resolve(&provider.id, ProviderAccessIntent::Write)
            .await
            .map_err(|error| {
                GenerationsError::Delivery(format!(
                    "drive storage provider resolve failed: {error}"
                ))
            })
    }
}

impl GenerationDriveDeliveryPort for CloudRouterDriveDeliveryAdapter {
    fn deliver<'a>(
        &'a self,
        snapshot: &'a GenerationDeliverySnapshot,
        results: &'a [GenerationResult],
        _context: &'a GenerationsRequestContext,
    ) -> GenerationDeliveryFuture<'a, GenerationDriveDeliveryOutcome> {
        Box::pin(async move {
            let object_store = self
                .resolve_active_object_store(&snapshot.tenant_id)
                .await?;
            let service = DriveUploaderService::new(SqlUploaderStore::new(self.pool.clone()));
            let mut updated = results.to_vec();
            let mut imported_count = 0usize;
            let mut failed_count = 0usize;

            for (index, result) in results.iter().enumerate() {
                let Some(media) = result.resource_snapshot.as_ref() else {
                    failed_count += 1;
                    continue;
                };
                let Some(url) = media_url(media) else {
                    failed_count += 1;
                    continue;
                };
                let bytes = match fetch_resource_bytes(&url).await {
                    Ok(bytes) => bytes,
                    Err(error) => {
                        tracing::warn!(
                            generation_id = %snapshot.generation_id,
                            result_id = %result.id,
                            error = %error,
                            "drive delivery: provider media fetch failed"
                        );
                        failed_count += 1;
                        continue;
                    }
                };
                let upload_token = uuid::Uuid::new_v4().to_string();
                let kind = result_kind(media, &result.result_type);
                let content_type = media
                    .content_type
                    .clone()
                    .or_else(|| media.media_type.clone())
                    .filter(|value| !value.trim().is_empty())
                    .unwrap_or_else(|| default_content_type(&kind).to_owned());
                let prepare = PrepareUploaderUploadCommand {
                    id: format!("upload-{upload_token}"),
                    task_id: format!("task-{upload_token}"),
                    tenant_id: snapshot.tenant_id.clone(),
                    organization_id: Some(snapshot.organization_id.clone()),
                    actor: UploaderActor::User {
                        user_id: snapshot.user_id.clone(),
                    },
                    app_id: APP_ID.to_string(),
                    app_resource_type: APP_RESOURCE_TYPE.to_string(),
                    app_resource_id: snapshot.generation_id.clone(),
                    scene: Some(SCENE.to_string()),
                    source: Some(SOURCE.to_string()),
                    upload_profile_code: upload_profile_for_kind(&kind).to_string(),
                    file_fingerprint: format!(
                        "{APP_ID}:ai-generated:{}:{}:{upload_token}",
                        snapshot.generation_id, result.id
                    ),
                    original_file_name: generated_file_name(snapshot, result, &content_type, &kind),
                    content_type,
                    content_length: bytes.len() as i64,
                    chunk_size_bytes: DEFAULT_CHUNK_SIZE_BYTES,
                    target: uploader_target(snapshot),
                    retention: UploaderRetention::LongTerm,
                    operator_id: snapshot.user_id.clone(),
                    now_epoch_ms: now_epoch_ms(),
                };
                let upload = UploadBytesCommand {
                    prepare,
                    body: bytes,
                    uploaded_at_epoch_ms: now_epoch_ms(),
                };
                match service.upload_bytes(object_store.as_ref(), upload).await {
                    Ok(item) => {
                        if let Some(slot) = updated.get_mut(index) {
                            slot.drive_space_id = Some(item.space_id.clone());
                            slot.drive_node_id = Some(item.node_id.clone());
                            slot.drive_uri = Some(format!(
                                "drive://spaces/{}/nodes/{}",
                                item.space_id, item.node_id
                            ));
                        }
                        imported_count += 1;
                    }
                    Err(error) => {
                        tracing::warn!(
                            generation_id = %snapshot.generation_id,
                            result_id = %result.id,
                            error = %drive_service_message(error),
                            "drive delivery: upload failed; result keeps the provider URL"
                        );
                        failed_count += 1;
                    }
                }
            }

            Ok(GenerationDriveDeliveryOutcome {
                results: updated,
                imported_count,
                failed_count,
            })
        })
    }
}

fn media_url(media: &MediaResource) -> Option<String> {
    [
        media.url.as_deref(),
        media.public_url.as_deref(),
        media.uri.as_deref(),
    ]
    .into_iter()
    .flatten()
    .map(str::trim)
    .find(|value| !value.is_empty())
    .map(str::to_owned)
}

fn result_kind(media: &MediaResource, result_type: &str) -> String {
    media
        .kind
        .as_deref()
        .or(media.media_type.as_deref())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or(result_type)
        .to_ascii_lowercase()
}

fn upload_profile_for_kind(kind: &str) -> &'static str {
    match kind {
        "image" => "image",
        "video" => "video",
        "audio" | "voice" | "music" | "sfx" => "audio",
        "document" => "document",
        _ => "generic",
    }
}

fn default_content_type(kind: &str) -> &'static str {
    match kind {
        "image" => "image/png",
        "video" => "video/mp4",
        "audio" | "voice" | "music" | "sfx" => "audio/mpeg",
        "document" => "text/plain",
        _ => "application/octet-stream",
    }
}

fn file_extension(content_type: &str, kind: &str) -> &'static str {
    let normalized = content_type
        .split(';')
        .next()
        .unwrap_or(content_type)
        .trim()
        .to_ascii_lowercase();
    match normalized.as_str() {
        "image/png" => "png",
        "image/jpeg" | "image/jpg" => "jpg",
        "image/webp" => "webp",
        "image/gif" => "gif",
        "video/mp4" => "mp4",
        "video/webm" => "webm",
        "video/quicktime" => "mov",
        "audio/mpeg" | "audio/mp3" => "mp3",
        "audio/wav" | "audio/x-wav" => "wav",
        "audio/ogg" => "ogg",
        "audio/aac" => "aac",
        "audio/mp4" | "audio/m4a" | "audio/x-m4a" => "m4a",
        "audio/flac" => "flac",
        "text/plain" => "txt",
        _ => match kind {
            "image" => "png",
            "video" => "mp4",
            "audio" | "voice" | "music" | "sfx" => "mp3",
            "document" => "txt",
            _ => "bin",
        },
    }
}

fn sanitize_file_stem(value: &str) -> String {
    let sanitized: String = value
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || character == '-' || character == '_' {
                character
            } else {
                '-'
            }
        })
        .collect();
    sanitized.chars().take(96).collect()
}

fn generated_file_name(
    snapshot: &GenerationDeliverySnapshot,
    result: &GenerationResult,
    content_type: &str,
    kind: &str,
) -> String {
    let extension = file_extension(content_type, kind);
    format!(
        "{}-{}.{extension}",
        sanitize_file_stem(&snapshot.generation_id),
        sanitize_file_stem(&result.id)
    )
}

fn uploader_target(snapshot: &GenerationDeliverySnapshot) -> UploaderTarget {
    let parent_node_id = snapshot
        .drive_folder_node_id
        .clone()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty());
    match snapshot
        .drive_space_id
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        Some(space_id) => UploaderTarget::Space {
            space_id: space_id.to_owned(),
            parent_node_id,
            share_token: None,
        },
        None => UploaderTarget::AiGeneratedSpace { parent_node_id },
    }
}

fn now_epoch_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0)
}

fn drive_service_error(
    error: sdkwork_drive_workspace_service::DriveServiceError,
) -> GenerationsError {
    GenerationsError::Delivery(format!(
        "drive delivery failed: {}",
        drive_service_message(error)
    ))
}

fn drive_service_message(error: sdkwork_drive_workspace_service::DriveServiceError) -> String {
    use sdkwork_drive_workspace_service::DriveServiceError;
    match error {
        DriveServiceError::Validation(message)
        | DriveServiceError::Conflict(message)
        | DriveServiceError::NotFound(message)
        | DriveServiceError::PermissionDenied(message)
        | DriveServiceError::Internal(message) => message,
    }
}

/// Error returned when an outbound URL must not be dialed.
#[derive(Debug, Clone, PartialEq, Eq)]
struct OutboundUrlError(String);

impl std::fmt::Display for OutboundUrlError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

/// Validates an absolute http(s) URL against internal-network space before a
/// provider media fetch, mirroring the agents service's shared SSRF guard.
async fn ensure_outbound_target_is_public(raw: &str) -> Result<reqwest::Url, OutboundUrlError> {
    let url = reqwest::Url::parse(raw)
        .map_err(|error| OutboundUrlError(format!("invalid outbound URL: {error}")))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(OutboundUrlError(
            "outbound URL must use http or https".to_string(),
        ));
    }
    let host = url
        .host_str()
        .ok_or_else(|| OutboundUrlError("outbound URL has no host".to_string()))?;
    if host_is_unreachable_from_server(host).await {
        return Err(OutboundUrlError(format!(
            "outbound URL host {host} is not reachable from the server"
        )));
    }
    Ok(url)
}

async fn host_is_unreachable_from_server(host: &str) -> bool {
    if let Ok(ip) = host_without_brackets(host).parse::<IpAddr>() {
        return is_internal_ip(ip);
    }
    let host = host.to_ascii_lowercase();
    if host == "localhost"
        || host.ends_with(".localhost")
        || host.ends_with(".local")
        || host.ends_with(".internal")
        || host.ends_with(".localdomain")
    {
        return true;
    }
    if let Ok(addresses) = tokio::net::lookup_host((host.as_str(), 0)).await {
        return addresses.map(|address| address.ip()).any(is_internal_ip);
    }
    false
}

fn is_internal_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_broadcast()
                || v4.is_multicast()
        }
        IpAddr::V6(v6) => {
            v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || v6.is_unique_local()
                || v6.is_unicast_link_local()
        }
    }
}

fn host_without_brackets(host: &str) -> &str {
    host.strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
        .unwrap_or(host)
}

/// Fetches provider media bytes with the SSRF guard, bounded timeouts and a
/// hard size cap (never materialized beyond it).
async fn fetch_resource_bytes(url: &str) -> Result<Vec<u8>, OutboundUrlError> {
    let url = ensure_outbound_target_is_public(url).await?;
    let response = media_fetch_client()
        .get(url)
        .send()
        .await
        .map_err(|error| OutboundUrlError(error.to_string()))?;
    if !response.status().is_success() {
        return Err(OutboundUrlError(format!(
            "provider media fetch failed with status {}",
            response.status()
        )));
    }
    if let Some(content_length) = response.content_length() {
        if content_length > MAX_GENERATED_MEDIA_BYTES as u64 {
            return Err(OutboundUrlError(format!(
                "generated media exceeds the maximum size of {MAX_GENERATED_MEDIA_BYTES} bytes"
            )));
        }
    }
    let mut body = Vec::new();
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|error| OutboundUrlError(error.to_string()))?;
        if body.len().saturating_add(chunk.len()) > MAX_GENERATED_MEDIA_BYTES {
            return Err(OutboundUrlError(format!(
                "generated media exceeds the maximum size of {MAX_GENERATED_MEDIA_BYTES} bytes"
            )));
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot() -> GenerationDeliverySnapshot {
        let mut snapshot = GenerationDeliverySnapshot::remote_only_default(
            "gen-1",
            "100001",
            "7",
            "42",
            "image",
            Some("openai".to_owned()),
        );
        snapshot.drive_space_id = Some("space-1".to_owned());
        snapshot.drive_folder_node_id = Some("folder-9".to_owned());
        snapshot
    }

    #[test]
    fn maps_media_kinds_to_upload_profiles_and_extensions() {
        assert_eq!(upload_profile_for_kind("image"), "image");
        assert_eq!(upload_profile_for_kind("video"), "video");
        assert_eq!(upload_profile_for_kind("audio"), "audio");
        assert_eq!(upload_profile_for_kind("voice"), "audio");
        assert_eq!(upload_profile_for_kind("music"), "audio");
        assert_eq!(upload_profile_for_kind("sfx"), "audio");
        assert_eq!(upload_profile_for_kind("other"), "generic");
        assert_eq!(file_extension("image/png", "image"), "png");
        assert_eq!(file_extension("audio/mpeg; charset=x", "audio"), "mp3");
        assert_eq!(file_extension("application/octet-stream", "video"), "mp4");
    }

    #[test]
    fn a_pinned_drive_space_and_folder_become_the_upload_target() {
        let target = uploader_target(&snapshot());
        match target {
            UploaderTarget::Space {
                space_id,
                parent_node_id,
                share_token,
            } => {
                assert_eq!(space_id, "space-1");
                assert_eq!(parent_node_id.as_deref(), Some("folder-9"));
                assert!(share_token.is_none());
            }
            _ => panic!("a pinned drive space must use the Space target"),
        }

        let mut ai = snapshot();
        ai.drive_space_id = None;
        ai.drive_folder_node_id = None;
        assert!(matches!(
            uploader_target(&ai),
            UploaderTarget::AiGeneratedSpace {
                parent_node_id: None
            }
        ));
    }

    #[test]
    fn file_names_are_safe_and_carry_the_media_extension() {
        let result = GenerationResult {
            id: "gen-1:image-abc/../x".to_owned(),
            generation_id: "gen-1".to_owned(),
            result_type: "image".to_owned(),
            drive_space_id: None,
            drive_node_id: None,
            drive_uri: None,
            resource_snapshot: None,
            asset_id: None,
            preview_text: None,
            created_at: "2026-01-01T00:00:00Z".to_owned(),
        };
        let name = generated_file_name(&snapshot(), &result, "image/png", "image");
        assert_eq!(name, "gen-1-gen-1-image-abc----x.png");
        assert!(!name.contains(':'));
        assert!(!name.contains('/'));
    }

    #[test]
    fn internal_hosts_are_rejected_by_the_outbound_guard() {
        assert!(is_internal_ip("127.0.0.1".parse().expect("ip")));
        assert!(is_internal_ip("10.0.0.1".parse().expect("ip")));
        assert!(is_internal_ip("169.254.169.254".parse().expect("ip")));
        assert!(is_internal_ip("::1".parse().expect("ip")));
        assert!(!is_internal_ip("8.8.8.8".parse().expect("ip")));
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        runtime.block_on(async {
            assert!(ensure_outbound_target_is_public("http://127.0.0.1/a.png")
                .await
                .is_err());
            assert!(ensure_outbound_target_is_public("http://localhost/a.png")
                .await
                .is_err());
            assert!(ensure_outbound_target_is_public("file:///etc/passwd")
                .await
                .is_err());
        });
    }
}
