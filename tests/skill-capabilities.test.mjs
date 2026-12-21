// Canonical multimodal skill and wrapper contract tests. The bridge fixture is
// intentionally local: it checks routing, argument mapping, and error handling,
// not a vendor or real network account.
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { existsSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const skillRoot = path.join(root, 'skills', 'multimodal-generations');

function fixture() {
  const directory = mkdtempSync(path.join(os.tmpdir(), 'generations-multimodal-skill-'));
  const bridge = path.join(directory, 'bridge.mjs');
  const capture = path.join(directory, 'requests.jsonl');
  writeFileSync(bridge, [
    "import { appendFileSync } from 'node:fs'",
    "const chunks = []",
    "for await (const chunk of process.stdin) chunks.push(chunk)",
    "const request = JSON.parse(Buffer.concat(chunks).toString('utf8'))",
    "appendFileSync(process.env.SKILL_TEST_CAPTURE, JSON.stringify(request) + '\\n')",
    "const send = result => process.stdout.write(JSON.stringify({ protocolVersion: '1.0', requestId: request.requestId, ...result }))",
    "const op = request.target.operationId",
    "if (process.env.SKILL_TEST_MODE === 'auth-required') send({ status: 'auth-required', error: { code: 'iam.login_required', message: 'Sign in to continue.', retryable: false } });",
    "else if (op === 'generations.retrieve') send({ status: 'ok', result: { id: request.input.path.generationId, status: process.env.SKILL_TEST_MODE === 'running' ? 'queued' : 'succeeded' } });",
    "else if (op === 'generations.results.list') send({ status: 'ok', result: { items: [{ id: 'result-1', generationId: request.input.path.generationId, resultType: 'image', resourceSnapshot: { url: 'https://cdn.example.test/result.png', kind: 'image', contentType: 'image/png', width: 1024, height: 1024 } }], pageInfo: { mode: 'cursor', hasMore: false } } });",
    "else if (op === 'generations.voice.options') send({ status: 'ok', result: { defaults: { vendor: 'openai', model: 'gpt-4o-mini-tts', voiceId: 'alloy', voiceCatalogKey: 'openai/alloy' }, providers: [{ vendor: 'openai', default: true, models: [{ catalogKey: 'openai/gpt-4o-mini-tts', model: 'gpt-4o-mini-tts', default: true, voiceIds: ['alloy'] }] }, { vendor: 'elevenlabs', default: false, models: [{ catalogKey: 'elevenlabs/eleven_multilingual_v2', model: 'eleven_multilingual_v2', default: true, voiceIds: [] }] }], voices: [{ id: 'openai/alloy', catalogKey: 'openai/alloy', voiceId: 'alloy', displayName: 'Alloy', vendorCode: 'openai', vendor: 'openai', voiceKind: 'builtin', provisioningMode: 'static', boundModels: ['openai/gpt-4o-mini-tts'], defaultForModels: ['openai/gpt-4o-mini-tts'], selectable: true, dynamicLibrary: false }, { id: 'elevenlabs/_catalog_dynamic', catalogKey: 'elevenlabs/_catalog_dynamic', voiceId: '_catalog_dynamic', displayName: 'ElevenLabs Voice Library', vendorCode: 'elevenlabs', vendor: 'elevenlabs', voiceKind: 'neural', provisioningMode: 'vendor_api', boundModels: ['elevenlabs/eleven_multilingual_v2'], defaultForModels: ['elevenlabs/eleven_multilingual_v2'], selectable: false, dynamicLibrary: true }] } });",
    "else send({ status: 'ok', result: { id: 'generation-1', status: 'queued' } });",
  ].join('\n'));
  return { directory, bridge, capture };
}

function run(context, script, input, extra = {}) {
  return spawnSync(process.execPath, [path.join(skillRoot, 'scripts', script)], {
    cwd: root, encoding: 'utf8', input: JSON.stringify(input), windowsHide: true,
    env: { ...process.env, SDKWORK_CAPABILITY_BIN: context.bridge, SKILL_TEST_CAPTURE: context.capture, DSH_SDKWORK_CAPABILITY_URL: '', DSH_SDKWORK_CAPABILITY_TOKEN: '', ...extra },
  });
}

function captured(context) {
  return existsSync(context.capture)
    ? readFileSync(context.capture, 'utf8').trim().split('\n').filter(Boolean).map(line => JSON.parse(line))
    : [];
}

function output(result) {
  assert.equal(result.status, 0, result.stderr || result.stdout);
  return JSON.parse(result.stdout);
}

function withFixture(run) {
  const context = fixture();
  try { run(context); } finally { rmSync(context.directory, { recursive: true, force: true }); }
}

test('a standalone skill ships executable scripts, request contract, and manifest', () => {
  assert.match(readFileSync(path.join(skillRoot, 'SKILL.md'), 'utf8'), /scripts\/run\.mjs/);
  assert.match(readFileSync(path.join(skillRoot, 'SKILL.md'), 'utf8'), /scripts\/manage\.mjs/);
  assert.match(readFileSync(path.join(skillRoot, 'SKILL.md'), 'utf8'), /references\/operations\.md/);
  assert.match(readFileSync(path.join(skillRoot, 'references', 'request-contract.md'), 'utf8'), /image\.generate/);
  const manifest = JSON.parse(readFileSync(path.join(skillRoot, 'skill.manifest.json'), 'utf8'));
  assert.equal(manifest.scope, 'product');
  assert.ok(manifest.files.some(file => file.path === 'references/poster.md'));
  assert.ok(manifest.files.some(file => file.path === 'references/operations.md'));
  for (const script of ['run.mjs', 'retrieve.mjs', 'manage.mjs']) {
    const help = spawnSync(process.execPath, [path.join(skillRoot, 'scripts', script), '--help'], { encoding: 'utf8' });
    assert.equal(help.status, 0, help.stderr || help.stdout);
  }
});

test('all eleven multimodal creation actions select the exact owning operation and carry their parameters', () => {
  withFixture(context => {
    const cases = [
      ['image.generate', { prompt: 'Poster', aspectRatio: '4:5', imageCount: 2, size: '1024x1024', quality: 'high', seed: 7 }, 'generations.images.textToImage'],
      ['image.edit', { prompt: 'Change the sky', referenceImages: ['https://example.test/a.png', 'https://example.test/b.png'], imageCount: 2, quality: 'high', seed: 7 }, 'generations.images.imageEdit'],
      ['video.generate', { prompt: 'A slow push', resolution: '1080p' }, 'generations.videos.textToVideo'],
      ['video.generate', { prompt: 'Animate a frame', referenceImages: ['https://example.test/a.png'], lastFrame: 'https://example.test/b.png', generationMode: 'first_last_frame', audio: false }, 'generations.videos.imageToVideo'],
      ['video.extend', { prompt: 'Continue the scene', referenceVideos: ['https://example.test/source.mp4'], referenceImages: ['https://example.test/frame.png'], durationSeconds: 4, aspectRatio: '16:9' }, 'generations.videos.videoExtend'],
      ['video.avatar', { audioUrl: 'https://example.test/voice.mp3', referenceImages: ['https://example.test/face.png'], language: 'en' }, 'generations.videos.avatar'],
      ['video.motion', { referenceImages: ['https://example.test/face.png'], referenceVideos: ['https://example.test/motion.mp4'] }, 'generations.videos.motionMimicry'],
      ['music.generate', { prompt: 'Warm folk', tags: 'acoustic', durationSeconds: 20, isInstrumental: false, lyricsOptimizer: true }, 'generations.music.textToMusic'],
      ['music.generate', { lyrics: 'One line of a supplied song', title: 'Song' }, 'generations.music.lyricsToMusic'],
      ['soundEffect.generate', { prompt: 'A door closing', durationSeconds: 1.5, loop: true, promptInfluence: 0.4 }, 'generations.soundEffects.create'],
      ['speech.generate', { text: 'Welcome', vendor: 'elevenlabs', voice: 'warm', voiceId: 'voice-id', speed: 1.1, responseFormat: 'wav' }, 'generations.voice.speech'],
      ['audio.transcribe', { audioUrl: 'https://example.test/interview.mp3', language: 'en', prompt: 'Names: BirdCoder' }, 'generations.voice.transcription'],
      ['audio.translate', { audioUrl: 'https://example.test/interview.mp3', language: 'en' }, 'generations.voice.translation'],
    ];
    for (const [action, fields, operationId] of cases) {
      const before = captured(context).length;
      const response = output(run(context, 'run.mjs', { action, ...fields }));
      assert.equal(response.status, 'ok', action);
      assert.equal(response.result.action, action);
      assert.equal(response.result.idempotencyKey === undefined, false, action);
      const requests = captured(context).slice(before);
      const create = requests.find(request => !['generations.retrieve', 'generations.results.list'].includes(request.target.operationId));
      assert.equal(create.target.operationId, operationId, action);
      assert.deepEqual(requests.map(request => request.target.operationId), [operationId, 'generations.retrieve', 'generations.results.list'], action);
    }
  });
});

test('speech.generate forwards the selected speech vendor', () => {
  withFixture(context => {
    const response = output(run(context, 'run.mjs', {
      action: 'speech.generate',
      text: 'Welcome to SDKWork',
      vendor: 'minimax',
      voiceId: 'voice-id',
    }));
    assert.equal(response.status, 'ok');
    const create = captured(context)[0];
    assert.equal(create.target.operationId, 'generations.voice.speech');
    assert.equal(create.input.body.parameters.vendor, 'minimax');
    assert.equal(create.input.body.parameters.voiceId, 'voice-id');
  });
});

test('speech.options reads provider, model, voice, and default choices with local filters', () => {
  withFixture(context => {
    const all = output(run(context, 'run.mjs', { action: 'speech.options' }));
    assert.equal(all.status, 'ok');
    assert.equal(all.result.action, 'speech.options');
    assert.equal(all.result.defaults.voiceId, 'alloy');
    assert.deepEqual(all.result.providers.map(provider => provider.vendor), ['openai', 'elevenlabs']);
    assert.deepEqual(all.result.voices.map(voice => voice.voiceId), ['alloy']);

    const elevenlabs = output(run(context, 'run.mjs', {
      action: 'speech.options',
      vendor: 'elevenlabs',
      includeDynamic: true,
    }));
    assert.deepEqual(elevenlabs.result.providers.map(provider => provider.vendor), ['elevenlabs']);
    assert.equal(elevenlabs.result.voices.length, 1);
    assert.equal(elevenlabs.result.voices[0].voiceId, '_catalog_dynamic');
    assert.equal(elevenlabs.result.voices[0].selectable, false);

    const filtered = output(run(context, 'run.mjs', {
      action: 'speech.options',
      model: 'eleven_multilingual_v2',
      includeDynamic: true,
    }));
    assert.deepEqual(filtered.result.providers.map(provider => provider.vendor), ['elevenlabs']);
    assert.equal(filtered.result.voices[0].voiceId, '_catalog_dynamic');
    const requests = captured(context);
    assert.equal(requests.length, 3);
    for (const request of requests) {
      assert.equal(request.target.operationId, 'generations.voice.options');
      assert.deepEqual(request.input, {});
    }
  });
});

test('translation carries the provided audio URL and optional format to the correct mutation', () => {
  withFixture(context => {
    const reply = output(run(context, 'run.mjs', { action: 'audio.translate', audioUrl: 'https://example.test/clip.wav', language: 'zh', prompt: 'Names', responseFormat: 'json' }));
    assert.equal(reply.result.operationId, 'generations.voice.translation');
    const create = captured(context)[0];
    assert.equal(create.input.body.prompt, 'Names');
    assert.deepEqual(create.input.body.parameters, { audioUrl: 'https://example.test/clip.wav', language: 'zh', responseFormat: 'json' });
  });
});

test('video structured references preserve their user order and audio role', () => {
  withFixture(context => {
    const response = output(run(context, 'run.mjs', { action: 'video.generate', prompt: 'A campfire', watermark: true, referenceAssets: ['video', 'https://example.test/motion.mp4', 'audio', 'https://example.test/speech.mp3', 'last_frame', 'https://example.test/end.png', 'first_frame', 'https://example.test/start.png'] }));
    assert.equal(response.status, 'ok');
    const request = captured(context)[0];
    assert.equal(request.target.operationId, 'generations.videos.imageToVideo', 'a tagged first frame selects image-to-video');
    const create = request.input.body.parameters;
    assert.deepEqual(create.referenceAssets, [{ role: 'video', url: 'https://example.test/motion.mp4' }, { role: 'audio', url: 'https://example.test/speech.mp3' }, { role: 'last_frame', url: 'https://example.test/end.png' }, { role: 'first_frame', url: 'https://example.test/start.png' }]);
    assert.equal(create.imageTail, 'https://example.test/end.png');
    assert.equal(create.watermark, true);
  });
});

test('sound effect parameters use the generationConfig keys the adapters read', () => {
  withFixture(context => {
    const response = output(run(context, 'run.mjs', {
      action: 'soundEffect.generate',
      prompt: 'Rain on a tin roof',
      durationSeconds: 1.5,
      loop: true,
      promptInfluence: 0.4,
      responseFormat: 'mp3',
      vendor: 'elevenlabs',
    }));
    assert.equal(response.status, 'ok');
    const create = captured(context)[0];
    assert.equal(create.target.operationId, 'generations.soundEffects.create');
    assert.deepEqual(create.input.body.parameters, {
      vendor: 'elevenlabs',
      responseFormat: 'mp3',
      generationConfig: { durationSeconds: 1.5, loop: true, promptInfluence: 0.4 },
    });
  });
});

test('sound effect vendors pass through and an async sound effect polls the original generation', () => {
  for (const vendor of ['kling', 'vidu', 'stability_ai']) {
    withFixture(context => {
      const response = output(run(context, 'run.mjs', {
        action: 'soundEffect.generate',
        prompt: 'A distant thunder roll',
        vendor,
      }));
      assert.equal(response.status, 'ok', vendor);
      assert.equal(response.result.generationId, 'generation-1', vendor);
      const requests = captured(context);
      const creates = requests.filter(request => request.target.operationId === 'generations.soundEffects.create');
      assert.equal(creates.length, 1, `${vendor} must create once`);
      assert.equal(creates[0].input.body.parameters.vendor, vendor);
      assert.ok(requests.some(request => request.target.operationId === 'generations.retrieve'
        && request.input.path.generationId === 'generation-1'), `${vendor} must poll the created generation`);
    });
  }
});

test('a timed-out create is reported still running and is not submitted a second time', () => {
  withFixture(context => {
    const response = output(run(context, 'run.mjs', {
      action: 'video.generate',
      prompt: 'A paper plane over a city',
      vendor: 'kling',
      poll: { timeoutSeconds: 1, intervalSeconds: 0.5 },
    }, { SKILL_TEST_MODE: 'running' }));
    assert.equal(response.status, 'unavailable');
    assert.equal(response.error.code, 'generation.still_running');
    assert.equal(response.error.retryable, true);
    assert.equal(response.error.details.generationId, 'generation-1');
    const creates = captured(context).filter(request => request.target.operationId === 'generations.videos.textToVideo');
    assert.equal(creates.length, 1, 'a timeout must not submit a fresh create');
  });
});

test('speech voice tuning and music encoding controls map to command parameters', () => {
  withFixture(context => {
    const music = output(run(context, 'run.mjs', {
      action: 'music.generate',
      prompt: 'Warm folk',
      audioUrl: 'https://example.test/reference.wav',
      sampleRate: 44100,
      audioBitrate: 128,
      audioFormat: 'mp3',
    }));
    assert.equal(music.status, 'ok');
    assert.deepEqual(captured(context)[0].input.body.parameters, {
      audioUrl: 'https://example.test/reference.wav',
      sampleRate: 44100,
      audioBitrate: 128,
      audioFormat: 'mp3',
    });

    const before = captured(context).length;
    const speech = output(run(context, 'run.mjs', {
      action: 'speech.generate',
      text: 'Welcome to SDKWork',
      language: 'en',
      seed: 42,
      stability: 0.4,
      similarity: 0.8,
      style: 0.25,
    }));
    assert.equal(speech.status, 'ok');
    assert.deepEqual(captured(context)[before].input.body.parameters, {
      language: 'en',
      seed: 42,
      stability: 0.4,
      similarity: 0.8,
      style: 0.25,
    });
  });
});

test('image generate and edit carry literal image controls, masks, and ordered references', () => {
  withFixture(context => {
    const generated = output(run(context, 'run.mjs', {
      action: 'image.generate',
      prompt: 'A studio poster for a ceramic studio',
      size: '1536x1024',
      aspectRatio: '3:2',
      resolution: '2K',
      imageCount: 2,
      quality: 'high',
      style: 'vivid',
      watermark: true,
      seed: 7,
      negativePrompt: 'blurry, watermark',
      background: 'transparent',
      moderation: 'low',
      outputFormat: 'webp',
      responseFormat: 'url',
    }));
    assert.equal(generated.status, 'ok');
    const generateRequest = captured(context)[0];
    assert.equal(generateRequest.target.operationId, 'generations.images.textToImage');
    assert.deepEqual(generateRequest.input.body.parameters, {
      size: '1536x1024',
      style: 'vivid',
      watermark: true,
      seed: 7,
      negativePrompt: 'blurry, watermark',
      background: 'transparent',
      moderation: 'low',
      outputFormat: 'webp',
      responseFormat: 'url',
      generationConfig: { aspectRatio: '3:2', resolution: '2K', imageCount: 2, quality: 'high' },
    });

    const before = captured(context).length;
    const edited = output(run(context, 'run.mjs', {
      action: 'image.edit',
      prompt: 'Replace the background and keep the product unchanged',
      referenceImages: ['https://example.test/product.png', 'https://example.test/backdrop.png'],
      mask: 'https://example.test/mask.png',
      inputFidelity: 'high',
      imageCount: 2,
      aspectRatio: '4:3',
      resolution: '1K',
      quality: 'high',
      size: '1536x1024',
      seed: 9,
      negativePrompt: 'text, extra fingers',
      background: 'opaque',
      moderation: 'auto',
      outputFormat: 'png',
      responseFormat: 'b64_json',
    }));
    assert.equal(edited.status, 'ok');
    const editRequest = captured(context)[before];
    assert.equal(editRequest.target.operationId, 'generations.images.imageEdit');
    assert.deepEqual(editRequest.input.body.parameters, {
      size: '1536x1024',
      seed: 9,
      negativePrompt: 'text, extra fingers',
      background: 'opaque',
      moderation: 'auto',
      outputFormat: 'png',
      responseFormat: 'b64_json',
      mask: 'https://example.test/mask.png',
      inputFidelity: 'high',
      referenceImages: [
        { url: 'https://example.test/product.png' },
        { url: 'https://example.test/backdrop.png' },
      ],
      generationConfig: { aspectRatio: '4:3', resolution: '1K', imageCount: 2, quality: 'high' },
    });
  });
});

test('validation happens before dispatch; only the explicit actions are available', () => {
  withFixture(context => {
    for (const [fields, code] of [
      [{ action: 'image.generate', prompt: 'Lighthouse', referenceImages: ['https://example.test/a.png'] }, 'multimodal.field_not_supported'],
      [{ action: 'image.generate', prompt: 'Lighthouse', mask: 'https://example.test/mask.png' }, 'multimodal.field_not_supported'],
      [{ action: 'image.edit', prompt: 'Change the sky' }, 'image.reference_images_required'],
      [{ action: 'video.avatar', prompt: 'Say hello', audioUrl: 'https://example.test/voice.mp3', referenceImages: ['https://example.test/face.png'] }, 'video.avatar_driver_required'],
      [{ action: 'music.generate' }, 'music.prompt_or_lyrics_required'],
      [{ action: 'speech.generate', text: 'Hello', stability: 2 }, 'skill.invalid_field'],
      [{ action: 'video.generate', prompt: 'Lighthouse', lastFrame: 'https://example.test/end.png' }, 'video.first_frame_required'],
      [{ action: 'video.generate', prompt: 'Lighthouse', referenceAssets: ['last_frame', 'https://example.test/end.png'] }, 'video.first_frame_required'],
      [{ action: 'video.extend', prompt: 'Continue the scene' }, 'video.reference_videos_required'],
      [{ action: 'video.extend', prompt: 'Continue the scene', referenceVideos: ['https://example.test/source.mp4'], lastFrame: 'https://example.test/end.png' }, 'multimodal.field_not_supported'],
      [{ action: 'video.generate', prompt: 'Lighthouse', referenceAssets: ['audio'] }, 'multimodal.invalid_field'],
      [{ action: '3d.generate' }, 'multimodal.unknown_action'],
      [{ action: 'image.generate', prompt: 'Lighthouse', idempotencyKey: 'x'.repeat(129) }, 'multimodal.invalid_idempotency_key'],
    ]) {
      const response = output(run(context, 'run.mjs', fields));
      assert.equal(response.status, 'invalid-input');
      assert.equal(response.error.code, code);
    }
    assert.equal(captured(context).length, 0);
  });
});

test('management actions map to every remaining app-api operation', () => {
  withFixture(context => {
    const read = [
      ['generation.list', { pageSize: 20, status: 'failed', modality: 'video', operationType: 'video_extend', q: 'lighthouse', conversationId: 'conversation-1' }, 'generations.list', request => {
        assert.deepEqual(request.input, { query: { pageSize: 20, status: 'failed', modality: 'video', operationType: 'video_extend', q: 'lighthouse', conversationId: 'conversation-1' } });
      }],
      ['generation.timeline', { generationId: 'generation-1', pageSize: 10, cursor: 'cursor-1' }, 'generations.timeline.list', request => {
        assert.deepEqual(request.input, { path: { generationId: 'generation-1' }, query: { cursor: 'cursor-1', pageSize: 10 } });
      }],
      ['pricing.estimate', { modality: 'image', operationType: 'text_to_image', model: 'gpt-image-2', prompt: 'A lighthouse', parameters: { generationConfig: { aspectRatio: '1:1' } } }, 'generations.pricing.estimate', request => {
        assert.deepEqual(request.input, { body: { modality: 'image', operationType: 'text_to_image', model: 'gpt-image-2', prompt: 'A lighthouse', parameters: { generationConfig: { aspectRatio: '1:1' } } } });
      }],
    ];
    for (const [action, fields, operationId, inspect] of read) {
      const before = captured(context).length;
      const response = output(run(context, 'manage.mjs', { action, ...fields }));
      assert.equal(response.status, 'ok', action);
      const requests = captured(context).slice(before);
      assert.equal(requests.length, 1, action);
      assert.equal(requests[0].target.operationId, operationId, action);
      assert.equal(Object.hasOwn(requests[0], 'idempotencyKey'), false, action);
      inspect(requests[0]);
    }

    const mutations = [
      ['generation.cancel', { generationId: 'generation-1', reason: 'No longer needed' }, 'generations.cancel', request => {
        assert.deepEqual(request.input, { path: { generationId: 'generation-1' }, body: { reason: 'No longer needed' } });
      }],
      ['generation.retry', { generationId: 'generation-1' }, 'generations.retry', request => {
        assert.deepEqual(request.input, { path: { generationId: 'generation-1' } });
      }],
      ['generation.favorite', { generationId: 'generation-1', favorite: true }, 'generations.favorite', request => {
        assert.deepEqual(request.input, { path: { generationId: 'generation-1' }, body: { favorite: true } });
      }],
      ['generation.saveToAssets', { generationId: 'generation-1', resultId: 'result-1', collectionId: 'collection-1', title: 'Poster', tags: ['launch'] }, 'generations.results.saveToAssets', request => {
        assert.deepEqual(request.input, { path: { generationId: 'generation-1', resultId: 'result-1' }, body: { collectionId: 'collection-1', title: 'Poster', tags: ['launch'] } });
      }],
    ];
    for (const [action, fields, operationId, inspect] of mutations) {
      const before = captured(context).length;
      const response = output(run(context, 'manage.mjs', { action, ...fields }));
      assert.equal(response.status, 'ok', action);
      const requests = captured(context).slice(before);
      assert.equal(requests.length, 1, action);
      assert.equal(requests[0].target.operationId, operationId, action);
      assert.ok(typeof requests[0].idempotencyKey === 'string' && requests[0].idempotencyKey.length > 0, action);
      inspect(requests[0]);
    }
  });
});

test('management validation and idempotency stay local', () => {
  withFixture(context => {
    for (const [fields, code] of [
      [{ action: 'generation.favorite', generationId: 'generation-1' }, 'skill.missing_field'],
      [{ action: 'generation.list', idempotencyKey: 'key-1' }, 'multimodal.field_not_supported'],
      [{ action: 'generation.timeline' }, 'generation.id_required'],
      [{ action: 'generation.saveToAssets', generationId: 'generation-1' }, 'generation.result_id_required'],
      [{ action: 'pricing.estimate' }, 'pricing.modality_required'],
      [{ action: 'generation.unknown' }, 'multimodal.unknown_action'],
    ]) {
      const response = output(run(context, 'manage.mjs', fields));
      assert.equal(response.status, 'invalid-input');
      assert.equal(response.error.code, code);
    }
    assert.equal(captured(context).length, 0);
  });
});

test('retrieve continues the original generation and does not create another job', () => {
  withFixture(context => {
    const response = output(run(context, 'retrieve.mjs', { generationId: 'existing', poll: { timeoutSeconds: 1, intervalSeconds: 0.5 } }, { SKILL_TEST_MODE: 'running' }));
    assert.equal(response.status, 'unavailable');
    assert.equal(response.error.code, 'generation.still_running');
    assert.equal(response.error.retryable, true);
    assert.equal(response.error.details.generationId, 'existing');
    assert.ok(captured(context).length >= 1);
    assert.ok(captured(context).every(request => request.target.operationId === 'generations.retrieve'));
  });
});

test('authorization failure is reported once with no automatic retry', () => {
  withFixture(context => {
    const response = output(run(context, 'run.mjs', { action: 'image.generate', prompt: 'Ceramic teapot' }, { SKILL_TEST_MODE: 'auth-required' }));
    assert.equal(response.status, 'auth-required');
    assert.equal(response.error.code, 'iam.login_required');
    assert.equal(captured(context).length, 1);
    assert.equal(Object.hasOwn(captured(context)[0], 'Authorization'), false);
  });
});

test('missing bridge produces a typed failure and the delivered artifact is not invented', () => {
  withFixture(context => {
    const response = output(run(context, 'run.mjs', { action: 'image.generate', prompt: 'Ceramic teapot' }, { SDKWORK_CAPABILITY_BIN: path.join(context.directory, 'missing.mjs') }));
    assert.equal(response.status, 'unavailable');
    assert.equal(response.error.code, 'capability.bridge_unavailable');
    assert.equal(captured(context).length, 0);
  });
});

test('new media vendors pass through without being rejected or rewritten', () => {
  const cases = [
    ['image.generate', { prompt: 'A canal at dawn', vendor: 'runway' }, 'runway'],
    ['image.generate', { prompt: 'A canal at dawn', vendor: 'zhipu' }, 'zhipu'],
    ['video.generate', { prompt: 'A paper plane', vendor: 'luma_ai' }, 'luma_ai'],
    ['video.generate', { prompt: 'A paper plane', vendor: 'pixverse' }, 'pixverse'],
    ['music.generate', { prompt: 'Warm folk', vendor: 'stability_ai' }, 'stability_ai'],
    ['speech.generate', { text: 'Welcome', vendor: 'alibaba', voiceId: 'Cherry' }, 'alibaba'],
    ['speech.generate', { text: 'Welcome', vendor: 'bytedance', voiceId: 'zh_female_cancan_mars' }, 'bytedance'],
  ];
  for (const [action, input, vendor] of cases) {
    withFixture(context => {
      const response = output(run(context, 'run.mjs', { ...input, action }));
      assert.equal(response.status, 'ok', `${action} ${vendor}`);
      const create = captured(context).find(request => request.target.operationId !== 'generations.retrieve' && request.target.operationId !== 'generations.results.list');
      assert.ok(create, `${action} ${vendor} create request captured`);
      assert.equal(create.input.body.parameters.vendor, vendor, `${action} ${vendor}`);
    });
  }
});
