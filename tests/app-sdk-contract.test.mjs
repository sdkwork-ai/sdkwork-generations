// Exercise the generated HTTP transport and canonical JSON envelopes without
// a paid provider. The real SDK owns auth, request framing, and unwrapping.
import assert from 'node:assert/strict';
import { createRequire } from 'node:module';
import { existsSync, mkdtempSync, readFileSync, readdirSync, rmSync } from 'node:fs';
import { createServer } from 'node:http';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const toolchains = [root, path.resolve(root, '../sdkwork-birdcoder2')];
const require = createRequire(path.join(toolchains.at(-1), 'package.json'));
const esbuildPath = toolchains.flatMap(base => {
  const store = path.join(base, 'node_modules/.pnpm');
  if (!existsSync(store)) return [];
  return readdirSync(store).filter(name => /^esbuild@/.test(name))
    .map(name => path.join(store, name, 'node_modules/esbuild/lib/main.js'));
}).find(file => existsSync(file));
const build = esbuildPath === undefined ? undefined : require(esbuildPath).build;
const sdk = path.join(root, 'sdks/sdkwork-generations-app-sdk');
const generated = path.join(sdk, 'sdkwork-generations-app-sdk-typescript/generated/server-openapi');
const contract = JSON.parse(readFileSync(path.join(sdk, 'openapi/sdkwork-generations-app-api.openapi.json'), 'utf8'));
const commonPath = path.join(root, '../sdkwork-sdk-commons/sdkwork-sdk-common-typescript/src/index.ts');
const utilsDir = path.join(root, '../sdkwork-utils/packages/sdkwork-utils-typescript/src');

const operations = Object.entries(contract.paths).flatMap(([route, item]) => Object.entries(item)
  .filter(([, operation]) => operation?.operationId?.startsWith('generations.'))
  .map(([method, operation]) => [operation.operationId, { route, method, operation }]));

test('all twelve creates and retry use record responses and bounded scoped keys', () => {
  const creates = operations.filter(([, { operation }]) => ['201', '202'].some(status => operation.responses[status]));
  assert.equal(creates.length, 14);
  for (const [operationId, { route, operation }] of creates) {
    assert.equal(operation['x-sdkwork-idempotent'], true, route);
    const key = operation.parameters.find(parameter => parameter.name === 'Idempotency-Key');
    assert.equal(key?.in, 'header', route);
    assert.equal(key?.required, true, route);
    assert.deepEqual(key?.schema, { type: 'string', minLength: 1, maxLength: 128 }, route);
    const response = ['201', '202'].map(status => operation.responses[status]).find(candidate => candidate?.content?.['application/json']);
    const properties = response.content['application/json'].schema.allOf[1].properties.data.properties;
    assert.deepEqual(properties.item, { $ref: '#/components/schemas/GenerationRecord' }, operationId);
  }
});

test('pricing operationType accepts every creation operation name', () => {
  const values = contract.components.schemas.GenerationPricingEstimateRequest.properties.operationType.enum;
  for (const operation of [
    'text_to_image', 'image_edit', 'text_to_video', 'image_to_video', 'video_extend',
    'avatar_video', 'motion_mimicry', 'text_to_music', 'lyrics_to_music', 'sound_effects',
    'speech', 'transcription', 'translation',
  ]) {
    assert.ok(values.includes(operation), `pricing operationType is missing ${operation}`);
  }
  assert.ok(!values.includes('avatar'), 'pricing must not accept the non-canonical avatar alias');
});

test('the generated SDK sends one keyed create, unwraps its record, and retrieves results', async t => {
  if (build === undefined) return t.skip('Install workspace dependencies to run the generated SDK transport regression.')
  const temp = mkdtempSync(path.join(os.tmpdir(), 'sdkwork-generations-contract-'));
  t.after(() => rmSync(temp, { recursive: true, force: true }));
  const calls = [];
  const record = { id: 'g1', tenantId: 't', userId: 'u', modality: 'image', operationType: 'text_to_image', status: 'queued', favorite: false, resultCount: 0, createdAt: '2026-12-20T00:00:00Z', updatedAt: '2026-12-20T00:00:00Z' };
  const pick = id => operations.find(([key]) => key === id)[1];
  const mock = createServer(async (request, response) => {
    const chunks = [];
    for await (const chunk of request) chunks.push(chunk);
    const text = Buffer.concat(chunks).toString('utf8');
    calls.push({ method: request.method, route: request.url, key: request.headers['idempotency-key'], body: request.method === 'POST' ? JSON.parse(text) : null });
    response.writeHead(200, { 'content-type': 'application/json' });
    const data = request.url.split('?')[0] === pick('generations.results.list').route.replace('/{generationId}', `/${record.id}`)
      ? { items: [{ id: 'r1', generationId: record.id, resultType: 'image', resourceSnapshot: { url: 'https://cdn.example/image.png' } }], pageInfo: { mode: 'cursor', hasMore: false } }
      : { item: record };
    response.end(JSON.stringify({ code: 0, data, traceId: 'trace-contract' }));
  });
  await new Promise(resolve => mock.listen(0, '127.0.0.1', resolve));
  t.after(() => new Promise(resolve => mock.close(resolve)));
  // A fresh worktree has no installed SDK dependencies. Resolve only package
  // dependencies for this offline test bundle to the actual sibling sources.
  const alias = {
    name: 'local-sdk-contract-sources',
    setup(builder) {
      builder.onResolve({ filter: /^@sdkwork\/sdk-common$/ }, () => ({ path: commonPath }));
      builder.onResolve({ filter: /^@sdkwork\/utils(?:\/.*)?$/ }, ({ path: target }) => ({
        path: target === '@sdkwork/utils' ? path.join(utilsDir, 'index.ts') : path.join(utilsDir, `${target.slice('@sdkwork/utils/'.length)}.ts`),
      }));
    },
  };
  await build({ entryPoints: [commonPath], outfile: path.join(temp, 'common.mjs'), bundle: true, format: 'esm', platform: 'node', packages: 'external' });
  await build({ entryPoints: [path.join(generated, 'src/index.ts')], outfile: path.join(temp, 'sdk.mjs'), bundle: true, format: 'esm', platform: 'node', packages: 'external', plugins: [alias] });
  const { createClient } = await import(pathToFileURL(path.join(temp, 'sdk.mjs')).href);
  const client = createClient({
    baseUrl: `http://127.0.0.1:${mock.address().port}`, authMode: 'dual-token',
    tokenManager: { getAccessToken: () => 'contract-access', getAuthToken: () => 'contract-auth' },
  });
  const create = pick('generations.images.textToImage');
  const keyParam = create.operation.parameters.find(parameter => parameter.name === 'Idempotency-Key');
  assert.equal(keyParam.name, 'Idempotency-Key');
  const options = { retry: { maxRetries: 0 } };
  const created = await client.generations.images.textToImage({ prompt: 'A lighthouse' }, { idempotencyKey: 'create-contract-key' }, options);
  assert.deepEqual(created, record);
  assert.deepEqual(await client.generations.retrieve(record.id), record);
  const results = await client.generations.results.list(record.id, { pageSize: 100 });
  assert.equal(results.items[0].resourceSnapshot.url, 'https://cdn.example/image.png');
  const createRoute = pick('generations.images.textToImage').route;
  const retrieveRoute = pick('generations.retrieve').route.replace('/{generationId}', `/${record.id}`);
  assert.deepEqual(calls.map(({ method, route, key }) => ({ method, route, key })), [
    { method: 'POST', route: createRoute, key: 'create-contract-key' },
    { method: 'GET', route: retrieveRoute, key: undefined },
    { method: 'GET', route: `${pick('generations.results.list').route.replace('/{generationId}', `/${record.id}`)}?page_size=100`, key: undefined },
  ]);
});
