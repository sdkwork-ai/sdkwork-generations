import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { existsSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";

const testDir = path.dirname(fileURLToPath(import.meta.url));
const repoRoot = path.resolve(testDir, "..");
const skillsRoot = path.join(repoRoot, "skills");

function createHarness() {
  const root = mkdtempSync(path.join(os.tmpdir(), "sdkwork-generations-skills-"));
  const bridge = path.join(root, "bridge.mjs");
  const capture = path.join(root, "requests.jsonl");
  writeFileSync(bridge, [
    "import { appendFileSync } from 'node:fs'",
    "const chunks = []",
    "for await (const chunk of process.stdin) chunks.push(chunk)",
    "const request = JSON.parse(Buffer.concat(chunks).toString('utf8'))",
    `if (process.env.SKILL_TEST_CAPTURE) appendFileSync(process.env.SKILL_TEST_CAPTURE, JSON.stringify(request) + '\\n')`,
    "const operationId = request.target.operationId",
    "if (process.env.SKILL_TEST_MODE === 'auth-required') {",
    "  process.stdout.write(JSON.stringify({ protocolVersion: '1.0', requestId: request.requestId, status: 'auth-required', error: { code: 'iam.login_required', message: 'Sign in to continue.', retryable: false } }))",
    "} else if (operationId === 'generations.retrieve') {",
    "  const status = process.env.SKILL_TEST_MODE === 'running' ? 'queued' : 'succeeded'",
    "  process.stdout.write(JSON.stringify({ protocolVersion: '1.0', requestId: request.requestId, status: 'ok', result: { id: request.input.path.generationId, status } }))",
    "} else if (operationId === 'generations.results.list') {",
    "  process.stdout.write(JSON.stringify({ protocolVersion: '1.0', requestId: request.requestId, status: 'ok', result: { items: [{ id: 'result-1', generationId: request.input.path.generationId, resultType: 'image', resourceSnapshot: { url: 'https://cdn.example.test/result.png', kind: 'image', contentType: 'image/png', width: 1024, height: 1024 } }], pageInfo: { mode: 'cursor', hasMore: false } } }))",
    "} else {",
    "  process.stdout.write(JSON.stringify({ protocolVersion: '1.0', requestId: request.requestId, status: 'ok', result: { generation: { id: 'generation-1', status: 'queued' } } }))",
    "}",
    "",
  ].join("\n"), "utf8");
  return { root, bridge, capture };
}

function run(harness, skill, script, input, extraEnv = {}) {
  return spawnSync(process.execPath, [path.join(skillsRoot, skill, "scripts", script)], {
    cwd: repoRoot,
    encoding: "utf8",
    input: JSON.stringify(input),
    env: {
      ...process.env,
      SDKWORK_CAPABILITY_BIN: harness.bridge,
      SKILL_TEST_CAPTURE: harness.capture,
      ...extraEnv,
    },
    windowsHide: true,
  });
}

function captured(harness) {
  return readFileSync(harness.capture, "utf8").trim().split("\n").filter(Boolean).map((line) => JSON.parse(line));
}

function output(result) {
  assert.equal(result.status, 0, result.stderr || result.stdout);
  return JSON.parse(result.stdout);
}

test("image-generation maps the owning app-api create and returns normalized results", () => {
  const harness = createHarness();
  try {
    const response = output(run(harness, "image-generation", "run.mjs", {
      prompt: "A blue ceramic teapot",
      aspectRatio: "1:1",
      size: "1024x1024",
      imageCount: 2,
      seed: 7,
      idempotencyKey: "image-action-1",
    }));
    assert.equal(response.status, "ok");
    assert.equal(response.result.completed, true);
    assert.equal(response.result.generationId, "generation-1");
    assert.equal(response.result.results[0].url, "https://cdn.example.test/result.png");
    const requests = captured(harness);
    assert.deepEqual(requests.map((request) => request.target.operationId), [
      "generations.images.textToImage",
      "generations.retrieve",
      "generations.results.list",
    ]);
    assert.equal(requests[0].idempotencyKey, "image-action-1");
    assert.deepEqual(requests[0].input.body, {
      prompt: "A blue ceramic teapot",
      parameters: {
        size: "1024x1024",
        seed: 7,
        generationConfig: { aspectRatio: "1:1", imageCount: 2 },
      },
    });
    assert.equal(requests[1].input.path.generationId, "generation-1");
    assert.equal(requests[2].input.query.pageSize, 100);
  } finally {
    rmSync(harness.root, { recursive: true, force: true });
  }
});

test("image-editing requires reference URLs and maps them in user order", () => {
  const harness = createHarness();
  try {
    const invalid = output(run(harness, "image-editing", "run.mjs", { prompt: "Make the background blue" }));
    assert.equal(invalid.status, "invalid-input");
    assert.equal(invalid.error.code, "image.reference_images_required");

    const response = output(run(harness, "image-editing", "run.mjs", {
      prompt: "Keep the bottle and change the background",
      referenceImages: ["https://example.test/one.png", "https://example.test/two.png"],
    }));
    assert.equal(response.status, "ok");
    const create = captured(harness).find((request) => request.target.operationId === "generations.images.imageEdit");
    assert.deepEqual(create.input.body.parameters.referenceImages, [
      { url: "https://example.test/one.png" },
      { url: "https://example.test/two.png" },
    ]);
  } finally {
    rmSync(harness.root, { recursive: true, force: true });
  }
});

test("video-generation selects text or image input and rejects an orphan last frame", () => {
  const harness = createHarness();
  try {
    const text = output(run(harness, "video-generation", "run.mjs", {
      prompt: "A slow dolly through a night market",
      durationSeconds: 5,
      aspectRatio: "16:9",
    }));
    assert.equal(text.status, "ok");
    assert.equal(text.result.operationId, "generations.videos.textToVideo");

    const orphan = output(run(harness, "video-generation", "run.mjs", {
      prompt: "Move toward the product",
      lastFrame: "https://example.test/last.png",
    }));
    assert.equal(orphan.status, "invalid-input");
    assert.equal(orphan.error.code, "video.first_frame_required");

    const image = output(run(harness, "video-generation", "run.mjs", {
      prompt: "Move toward the product",
      referenceImages: ["https://example.test/first.png"],
      lastFrame: "https://example.test/last.png",
      durationSeconds: 5,
    }));
    assert.equal(image.status, "ok");
    assert.equal(image.result.operationId, "generations.videos.imageToVideo");
    const create = captured(harness).filter((request) => request.target.operationId.startsWith("generations.videos.")).at(-1);
    assert.deepEqual(create.input.body.parameters.referenceImages, [{ url: "https://example.test/first.png" }]);
    assert.equal(create.input.body.parameters.imageTail, "https://example.test/last.png");
  } finally {
    rmSync(harness.root, { recursive: true, force: true });
  }
});

test("retrieve continues the returned generation and never creates another one", () => {
  const harness = createHarness();
  try {
    const response = output(run(harness, "image-generation", "retrieve.mjs", {
      generationId: "generation-existing",
      poll: { timeoutSeconds: 1, intervalSeconds: 0.5 },
    }, { SKILL_TEST_MODE: "running" }));
    assert.equal(response.status, "unavailable");
    assert.equal(response.error.code, "generation.still_running");
    assert.equal(response.error.retryable, true);
    assert.equal(response.error.details.generationId, "generation-existing");
    const requests = captured(harness);
    assert.ok(requests.length >= 1);
    assert.ok(requests.every((request) => request.target.operationId === "generations.retrieve"));
  } finally {
    rmSync(harness.root, { recursive: true, force: true });
  }
});

test("authorization failures propagate once and are not converted into retries", () => {
  const harness = createHarness();
  try {
    const response = output(run(harness, "image-generation", "run.mjs", {
      prompt: "A blue ceramic teapot",
    }, { SKILL_TEST_MODE: "auth-required" }));
    assert.equal(response.status, "auth-required");
    assert.equal(response.error.code, "iam.login_required");
    const requests = captured(harness);
    assert.equal(requests.length, 1);
    assert.equal(requests[0].target.operationId, "generations.images.textToImage");
    assert.equal(Object.hasOwn(requests[0], "Authorization"), false);
  } finally {
    rmSync(harness.root, { recursive: true, force: true });
  }
});

test("validation rejects unknown fields before dispatch and a missing bridge still yields an envelope", () => {
  const harness = createHarness();
  try {
    const extra = output(run(harness, "image-generation", "run.mjs", {
      prompt: "A blue ceramic teapot",
      Authorization: "must never be accepted",
    }));
    assert.equal(extra.status, "invalid-input");
    assert.equal(extra.error.code, "skill.unknown_field");

    const missing = output(run(harness, "image-generation", "run.mjs", {
      prompt: "A blue ceramic teapot",
    }, { SDKWORK_CAPABILITY_BIN: path.join(harness.root, "missing-bridge.mjs") }));
    assert.equal(missing.status, "unavailable");
    assert.equal(missing.error.code, "capability.bridge_unavailable");
  } finally {
    rmSync(harness.root, { recursive: true, force: true });
  }
});

test("every generation skill ships an executable run script and request contract", () => {
  const skills = readdirSync(skillsRoot, { withFileTypes: true })
    .filter((entry) => entry.isDirectory())
    .map((entry) => entry.name);
  assert.ok(skills.length >= 4, "expected the three canonical skills and the legacy workflow");
  for (const name of skills) {
    const skillDir = path.join(skillsRoot, name);
    const script = path.join(skillDir, "scripts", "run.mjs");
    assert.ok(existsSync(script), `${name} must ship scripts/run.mjs`);
    assert.ok(existsSync(path.join(skillDir, "references", "request-contract.md")), `${name} must ship references/request-contract.md`);
    const instructions = readFileSync(path.join(skillDir, "SKILL.md"), "utf8");
    assert.match(instructions, /scripts\/run\.mjs/u, `${name} must document its executable entrypoint`);
    assert.match(instructions, /references\/request-contract\.md/u, `${name} must reference its request contract`);
    const help = spawnSync(process.execPath, [script, "--help"], { encoding: "utf8", windowsHide: true });
    assert.equal(help.status, 0, help.stderr || help.stdout);
    assert.match(help.stdout, /JSON/u);
  }
});

test("the existing series and e-commerce workflow uses the same executable create and edit operations", () => {
  const harness = createHarness();
  try {
    const text = output(run(harness, "generations-image-generation", "run.mjs", {
      prompt: "A coherent product hero image",
    }));
    assert.equal(text.status, "ok");
    assert.equal(text.result.operationId, "generations.images.textToImage");
    const edit = output(run(harness, "generations-image-generation", "run.mjs", {
      prompt: "Use the same product, change only the background",
      referenceImages: ["https://example.test/hero.png"],
    }));
    assert.equal(edit.status, "ok");
    assert.equal(edit.result.operationId, "generations.images.imageEdit");
  } finally {
    rmSync(harness.root, { recursive: true, force: true });
  }
});

test("multimodal-generations routes every modality to the expected owning operation", () => {
  const harness = createHarness();
  const cases = [
    ["image.generate", { prompt: "A lighthouse at dawn" }, "generations.images.textToImage"],
    ["image.edit", { prompt: "Change the sky", referenceImages: ["https://example.test/a.png"] }, "generations.images.imageEdit"],
    ["video.generate", { prompt: "A slow push toward the lighthouse" }, "generations.videos.textToVideo"],
    ["video.generate", { prompt: "Animate this frame", referenceImages: ["https://example.test/a.png"] }, "generations.videos.imageToVideo"],
    ["video.avatar", { audioUrl: "https://example.test/voice.mp3", referenceImages: ["https://example.test/face.png"] }, "generations.videos.avatar"],
    ["video.motion", { referenceImages: ["https://example.test/face.png"], referenceVideos: ["https://example.test/motion.mp4"] }, "generations.videos.motionMimicry"],
    ["music.generate", { prompt: "Warm acoustic folk with brushed drums" }, "generations.music.textToMusic"],
    ["music.generate", { lyrics: "One line of a supplied song" }, "generations.music.lyricsToMusic"],
    ["soundEffect.generate", { prompt: "A single wooden door closing", durationSeconds: 1.5 }, "generations.soundEffects.create"],
    ["speech.generate", { text: "Welcome to the studio", voice: "warm" }, "generations.voice.speech"],
    ["audio.transcribe", { audioUrl: "https://example.test/interview.mp3", language: "en" }, "generations.voice.transcription"],
    ["audio.translate", { audioUrl: "https://example.test/interview.mp3" }, "generations.voice.translation"],
  ];
  try {
    for (const [action, fields, operationId] of cases) {
      const before = existsSync(harness.capture) ? captured(harness).length : 0;
      const response = output(run(harness, "multimodal-generations", "run.mjs", { action, ...fields }));
      assert.equal(response.status, "ok", action);
      assert.equal(response.result.action, action);
      const requests = captured(harness).slice(before);
      const create = requests.find((request) => !["generations.retrieve", "generations.results.list"].includes(request.target.operationId));
      assert.equal(create.target.operationId, operationId, action);
    }
  } finally {
    rmSync(harness.root, { recursive: true, force: true });
  }
});

test("multimodal-generations rejects cross-modality fields and invalid modality inputs", () => {
  const harness = createHarness();
  try {
    const cross = output(run(harness, "multimodal-generations", "run.mjs", {
      action: "image.generate",
      prompt: "A lighthouse",
      referenceImages: ["https://example.test/a.png"],
    }));
    assert.equal(cross.status, "invalid-input");
    assert.equal(cross.error.code, "multimodal.field_not_supported");

    const editMissing = output(run(harness, "multimodal-generations", "run.mjs", {
      action: "image.edit",
      prompt: "Change the sky",
    }));
    assert.equal(editMissing.status, "invalid-input");
    assert.equal(editMissing.error.code, "image.reference_images_required");

    const avatarConflict = output(run(harness, "multimodal-generations", "run.mjs", {
      action: "video.avatar",
      prompt: "Say hello",
      audioUrl: "https://example.test/voice.mp3",
      referenceImages: ["https://example.test/face.png"],
    }));
    assert.equal(avatarConflict.status, "invalid-input");
    assert.equal(avatarConflict.error.code, "video.avatar_driver_required");

    const musicMissing = output(run(harness, "multimodal-generations", "run.mjs", {
      action: "music.generate",
    }));
    assert.equal(musicMissing.status, "invalid-input");
    assert.equal(musicMissing.error.code, "music.prompt_or_lyrics_required");

    const unknown = output(run(harness, "multimodal-generations", "run.mjs", { action: "3d.generate" }));
    assert.equal(unknown.status, "invalid-input");
    assert.equal(unknown.error.code, "multimodal.unknown_action");
  } finally {
    rmSync(harness.root, { recursive: true, force: true });
  }
});
