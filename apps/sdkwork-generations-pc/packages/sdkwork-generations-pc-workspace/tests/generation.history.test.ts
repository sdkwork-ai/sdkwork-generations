import { describe, expect, it } from "vitest";
import {
  appendSdkworkGenerationArtifactToHistoryItem,
  classifySdkworkGenerationUrlExpiry,
  createSdkworkGenerationPendingHistoryItem,
  getSdkworkGenerationPreviewKind,
  mapSdkworkGenerationArtifactsToHistoryMedia,
  mapSdkworkGenerationModalityToHistoryType,
  mapSdkworkGenerationHistoryTypeToModality,
  readSdkworkGenerationMediaUrl,
  readSdkworkGenerationResultExpiresAt,
  restoreSdkworkGenerationSerializedConfigFromHistoryItem,
  type SdkworkGenerationArtifact,
  type SdkworkGenerationHistoryItem,
  type SdkworkGenerationMediaResource,
} from "../src/react.ts";

describe("sdkwork-generations-pc-workspace history helpers", () => {
  it("maps history item types and preview kinds across text and asset modalities", () => {
    expect(mapSdkworkGenerationModalityToHistoryType(undefined)).toBe("text");
    expect(mapSdkworkGenerationModalityToHistoryType("image")).toBe("images");

    expect(mapSdkworkGenerationHistoryTypeToModality("text")).toBeUndefined();
    expect(mapSdkworkGenerationHistoryTypeToModality("image")).toBe("image");
    expect(mapSdkworkGenerationHistoryTypeToModality("images")).toBe("image");

    expect(getSdkworkGenerationPreviewKind("text")).toBe("text");
    expect(getSdkworkGenerationPreviewKind("images")).toBe("image");
  });

  it("creates pending history items with serialized generation config summaries", () => {
    expect(createSdkworkGenerationPendingHistoryItem({
      createdAt: "2026-05-22T00:00:00Z",
      generationConfig: {
        aspectRatio: "1:1",
        imageCount: 2,
      },
      id: "pending-1",
      prompt: "Create product images",
      selectedModel: "image-model",
      targetType: "image",
    })).toEqual({
      aspectRatio: "1:1",
      createdAt: "2026-05-22T00:00:00Z",
      date: "2026-05-22",
      durationSeconds: undefined,
      generationConfig: {
        aspectRatio: "1:1",
        imageCount: 2,
      },
      id: "pending-1",
      images: [],
      modelCatalogKey: "image-model",
      modelInfo: "image-model",
      outputText: "",
      prompt: "Create product images",
      status: "processing",
      type: "images",
      updatedAt: "2026-05-22T00:00:00Z",
      videos: [],
    });
  });

  it("restores serialized asset config from full config or history-safe summary fields", () => {
    const imageHistory: SdkworkGenerationHistoryItem = {
      date: "2026-05-22",
      id: "image-history",
      images: [
        mediaResource("image", "https://cdn.example/one.png"),
        mediaResource("image", "https://cdn.example/two.png"),
      ],
      prompt: "Two square images",
      type: "images",
    };
    expect(restoreSdkworkGenerationSerializedConfigFromHistoryItem(imageHistory)).toEqual({
      aspectRatio: "1:1",
      durationSeconds: 1,
      imageCount: 2,
      imageMode: {
        aspectRatio: "1:1",
        count: 2,
        quality: "1k",
      },
      quality: "standard",
    });
  });

  it("maps artifacts into history media collections for the requested modality", () => {
    const artifacts: SdkworkGenerationArtifact[] = [
      { modality: "image", asset: mediaResource("image", "https://cdn.example/a.png") },
    ];

    expect(mapSdkworkGenerationArtifactsToHistoryMedia(artifacts, "image")).toEqual({
      asset: mediaResource("image", "https://cdn.example/a.png"),
      durationSeconds: undefined,
      images: [mediaResource("image", "https://cdn.example/a.png")],
      videos: [],
    });
    expect(readSdkworkGenerationMediaUrl(mediaResource("image", "image"))).toBe("image");
    expect(readSdkworkGenerationMediaUrl({
      id: "node-ai-generated-1",
      kind: "image",
      metadata: { scene: "brand_variants" },
      source: "drive",
      uri: "drive://spaces/space-ai-generated-user-user-1/nodes/node-ai-generated-1",
    })).toBe("drive://spaces/space-ai-generated-user-user-1/nodes/node-ai-generated-1");
    expect(readSdkworkGenerationMediaUrl({
      kind: "image",
      source: "drive",
    })).toBeUndefined();
  });

  it("appends streamed artifacts to history items without duplicating existing media", () => {
    const base: SdkworkGenerationHistoryItem = {
      createdAt: "2026-05-22T00:00:00Z",
      date: "2026-05-22",
      id: "pending",
      images: [],
      prompt: "Generate",
      type: "text",
      updatedAt: "2026-05-22T00:00:00Z",
    };
    const imageArtifact: SdkworkGenerationArtifact = {
      asset: mediaResource("image", "https://cdn.example/image.png"),
      modality: "image",
    };
    const withImage = appendSdkworkGenerationArtifactToHistoryItem(base, imageArtifact, {
      updatedAt: "2026-05-22T00:00:01Z",
    });
    expect(withImage).toMatchObject({
      asset: mediaResource("image", "https://cdn.example/image.png"),
      images: [mediaResource("image", "https://cdn.example/image.png")],
      status: "processing",
      type: "images",
      updatedAt: "2026-05-22T00:00:01Z",
    });
    expect(appendSdkworkGenerationArtifactToHistoryItem(withImage, imageArtifact, {
      updatedAt: "2026-05-22T00:00:02Z",
    })).toMatchObject({
      images: [mediaResource("image", "https://cdn.example/image.png")],
      updatedAt: "2026-05-22T00:00:02Z",
    });
  });
});

function mediaResource(
  kind: "image",
  url: string,
  durationSeconds?: number,
): SdkworkGenerationMediaResource {
  return {
    kind,
    source: "external_url",
    url,
    publicUrl: url,
    ...(durationSeconds === undefined ? {} : { durationSeconds }),
  };
}

describe("sdkwork-generations-pc-workspace provider URL expiry", () => {
  const now = Date.parse("2026-12-21T12:00:00Z");

  it("reads the expiry from the result or its resource snapshot", () => {
    expect(
      readSdkworkGenerationResultExpiresAt({
        expiresAt: "2026-12-22T00:00:00Z",
      }),
    ).toBe("2026-12-22T00:00:00Z");
    expect(
      readSdkworkGenerationResultExpiresAt({
        resourceSnapshot: { expiresAt: "2026-12-22T00:00:00Z" },
      }),
    ).toBe("2026-12-22T00:00:00Z");
    expect(
      readSdkworkGenerationResultExpiresAt({
        resourceSnapshot: { access: { expiresAt: "2026-12-22T00:00:00Z" } },
      }),
    ).toBe("2026-12-22T00:00:00Z");
    expect(
      readSdkworkGenerationResultExpiresAt({
        resourceSnapshot: { url: "https://vendor.example/a.png" },
      }),
    ).toBeUndefined();
    expect(readSdkworkGenerationResultExpiresAt(undefined)).toBeUndefined();
  });

  it("classifies valid, expiring (within 24h) and expired URLs", () => {
    expect(classifySdkworkGenerationUrlExpiry(undefined, now)).toBeUndefined();
    expect(classifySdkworkGenerationUrlExpiry("not-a-date", now)).toBeUndefined();
    expect(classifySdkworkGenerationUrlExpiry("2026-12-21T11:59:59Z", now)).toBe("expired");
    expect(classifySdkworkGenerationUrlExpiry("2026-12-21T13:00:00Z", now)).toBe("expiring");
    expect(classifySdkworkGenerationUrlExpiry("2026-12-23T12:00:00Z", now)).toBe("valid");
  });
});
