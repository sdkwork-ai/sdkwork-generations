#!/usr/bin/env node
// Companion for standard SDK output until its generated types carry these
// request retry options and create methods return the unwrapped record itself.
import { readFileSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

export function projectGeneratedSdk(directory, openapi) {
  const sourcePath = path.join(directory, 'src/http/client.ts');
  const source = readFileSync(sourcePath, 'utf8');
  if (!source.includes("Pick<HttpRequestOptions, 'signal' | 'timeout'") && !source.includes("'signal' | 'timeout' | 'retry'")) {
    throw new Error('Generated request option shape was not recognised');
  }
  writeFileSync(sourcePath, source
    .replace("Pick<HttpRequestOptions, 'signal' | 'timeout'>", "Pick<HttpRequestOptions, 'signal' | 'timeout' | 'retry'>")
    .replace(/\{ maxRetries: 3, \.\.\.options\.retry \}/, '{ maxRetries: 3, ...(options.retry ?? {}) }'));
  const files = ['generations-api.ts', 'generations-api.js'];
  const retryMethods = new Set(['retry']);
  for (const item of Object.values(openapi.paths)) for (const method of Object.values(item)) {
    if (method?.operationId?.startsWith('generations.') && ['201', '202'].some(status => method.responses?.[status])) {
      retryMethods.add(method.operationId.split('.').at(-1).replace(/[A-Z]/g, letter => letter.toLowerCase()));
    }
  }
  for (const filename of files) {
    const file = path.join(directory, 'src/api', filename);
    let output = readFileSync(file, 'utf8');
    if (filename.endsWith('.ts')) output = output.replace("import type { ApiRequestOptions, HttpClient } from '../http/client';", "import type { HttpClient } from '../http/client';\nimport type { QueryParams, RetryConfig } from '@sdkwork/sdk-common';\ntype ApiRequestOptions = { signal?: AbortSignal; timeout?: number; retry?: Partial<RetryConfig>; };");
    let current = '';
    output = output.replace(/async (\w+)\([^\n]*\{\n/g, (line, name) => { current = name; return line; });
    output = output.replace(/return this\.client\.request\(([^;]+?),\s*\{/, (line) => retryMethods.has(current) && !line.includes('requestOptions?.retry')
      ? line.replace(/(method: ['"]POST['"])/, "$1, ...(requestOptions?.retry !== undefined ? { retry: requestOptions.retry } : {})")
      : line);
    writeFileSync(file, output);
  }
  const ts = path.join(directory, 'src/types/generation-command-response.ts');
  writeFileSync(ts, "import type { GenerationRecord } from './generation-record';\n\nexport type GenerationCommandResponse = GenerationRecord;\n");
  const js = path.join(directory, 'src/types/generation-command-response.js');
  writeFileSync(js, '// GenerationCommandResponse is a type alias of GenerationRecord.\n');
  return retryMethods.size;
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
  const sdk = path.join(root, 'sdks/sdkwork-generations-app-sdk');
  projectGeneratedSdk(path.join(sdk, 'sdkwork-generations-app-sdk-typescript/generated/server-openapi'),
    JSON.parse(readFileSync(path.join(sdk, 'openapi/sdkwork-generations-app-api.openapi.json'), 'utf8')));
}
