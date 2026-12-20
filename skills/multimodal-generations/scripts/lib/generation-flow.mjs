import { randomUUID } from 'node:crypto'

import {
  PROTOCOL_VERSION,
  invokeCapability,
  localError,
} from './capability-bridge.mjs'

export const GENERATIONS_SDK = '@sdkwork/generations-app-sdk'
const SETTLED = new Set(['succeeded', 'failed', 'canceled', 'requires_action'])

export class InputError extends Error {
  constructor(code, message, details) {
    super(message)
    this.code = code
    this.details = details
  }
}

function isObject(value) {
  return value !== null && typeof value === 'object' && !Array.isArray(value)
}

export function readInputObject(raw, allowedKeys) {
  if (!isObject(raw)) throw new InputError('skill.input_must_be_object', 'Standard input must be one JSON object.')
  for (const key of Object.keys(raw)) {
    if (!allowedKeys.includes(key)) {
      throw new InputError('skill.unknown_field', `Unknown input field: ${key}`, { field: key })
    }
  }
  return raw
}

export function requiredText(input, key, code = 'skill.missing_field') {
  const value = input[key]
  if (typeof value !== 'string' || value.trim() === '') {
    throw new InputError(code, `${key} must be a non-empty string.`, { field: key })
  }
  return value.trim()
}

export function optionalText(input, key) {
  const value = input[key]
  if (value === undefined) return undefined
  if (typeof value !== 'string') {
    throw new InputError('skill.invalid_field', `${key} must be a string.`, { field: key })
  }
  const trimmed = value.trim()
  return trimmed === '' ? undefined : trimmed
}

export function optionalNumber(input, key, { integer = false, minimum = 0, maximum } = {}) {
  const value = input[key]
  if (value === undefined) return undefined
  if (typeof value !== 'number' || !Number.isFinite(value) || (integer && !Number.isInteger(value)) || value < minimum || (maximum !== undefined && value > maximum)) {
    throw new InputError('skill.invalid_field', `${key} is outside its allowed numeric range.`, { field: key })
  }
  return value
}

export function optionalTextArray(input, key) {
  const value = input[key]
  if (value === undefined) return []
  if (!Array.isArray(value) || value.some((entry) => typeof entry !== 'string' || entry.trim() === '')) {
    throw new InputError('skill.invalid_field', `${key} must be an array of non-empty strings.`, { field: key })
  }
  return value.map((entry) => entry.trim())
}

export function pollOptions(input) {
  const value = input.poll
  if (value === undefined) return { timeoutSeconds: 120, intervalSeconds: 2 }
  if (!isObject(value)) throw new InputError('skill.invalid_field', 'poll must be an object.', { field: 'poll' })
  for (const key of Object.keys(value)) {
    if (key !== 'timeoutSeconds' && key !== 'intervalSeconds') {
      throw new InputError('skill.unknown_field', `Unknown poll field: ${key}`, { field: `poll.${key}` })
    }
  }
  return {
    timeoutSeconds: optionalNumber(value, 'timeoutSeconds', { minimum: 1, maximum: 600 }) ?? 120,
    intervalSeconds: optionalNumber(value, 'intervalSeconds', { minimum: 0.5, maximum: 15 }) ?? 2,
  }
}

function success(result) {
  return { protocolVersion: PROTOCOL_VERSION, requestId: randomUUID(), status: 'ok', result }
}

/// Read speech providers, models, voices and backend defaults from the owning
/// Generations app-api operation.
export async function readSpeechOptions() {
  const response = await invokeCapability({
    sdk: GENERATIONS_SDK,
    operationId: 'generations.voice.options',
    input: {},
  })
  if (response.status !== 'ok') return response
  const result = response.result
  if (!isObject(result) || !isObject(result.defaults)
    || !Array.isArray(result.providers) || !Array.isArray(result.voices)) {
    return localError('failed', 'generation.invalid_options', 'The speech options response was invalid.')
  }
  return response
}

function errorWithContext(response, generationId, operationId) {
  if (response.status === 'ok') return response
  return {
    ...response,
    error: {
      ...response.error,
      details: {
        ...(response.error.details ?? {}),
        ...(generationId === undefined ? {} : { generationId }),
        operationId,
      },
    },
  }
}

function normalizeResult(result) {
  const media = isObject(result.resourceSnapshot) ? result.resourceSnapshot : {}
  return {
    id: result.id,
    resultType: result.resultType,
    assetId: result.assetId ?? null,
    driveNodeId: result.driveNodeId ?? null,
    url: media.publicUrl ?? media.url ?? media.uri ?? result.driveUri ?? null,
    kind: media.kind ?? null,
    contentType: media.contentType ?? null,
    width: media.width ?? null,
    height: media.height ?? null,
    durationMs: media.durationMs ?? null,
    previewText: result.previewText ?? null,
  }
}

async function listResults(generationId, operationId) {
  const items = []
  let cursor
  for (let page = 0; page < 100; page += 1) {
    const response = await invokeCapability({
      sdk: GENERATIONS_SDK,
      operationId: 'generations.results.list',
      input: {
        path: { generationId },
        query: { ...(cursor === undefined ? {} : { cursor }), pageSize: 100 },
      },
    })
    if (response.status !== 'ok') return { ok: false, response: errorWithContext(response, generationId, operationId) }
    const result = response.result
    if (!isObject(result) || !Array.isArray(result.items)) {
      return {
        ok: false,
        response: errorWithContext(localError('failed', 'generation.invalid_results', 'The generation results response was invalid.'), generationId, operationId),
      }
    }
    items.push(...result.items.map(normalizeResult))
    if (!result.pageInfo?.hasMore) return { ok: true, items }
    const next = result.pageInfo.nextCursor
    if (typeof next !== 'string' || next === '' || next === cursor) {
      return {
        ok: false,
        response: errorWithContext(localError('failed', 'generation.invalid_results', 'The generation results cursor is invalid.'), generationId, operationId),
      }
    }
    cursor = next
  }
  return {
    ok: false,
    response: errorWithContext(localError('failed', 'generation.results_limit', 'The generation has more result pages than this script can safely collect.'), generationId, operationId),
  }
}

export async function waitForGeneration(generationId, { timeoutSeconds = 120, intervalSeconds = 2 }, operationId) {
  const deadline = Date.now() + timeoutSeconds * 1000
  let lastStatus = 'unknown'
  while (true) {
    const response = await invokeCapability({
      sdk: GENERATIONS_SDK,
      operationId: 'generations.retrieve',
      input: { path: { generationId } },
    })
    if (response.status !== 'ok') return errorWithContext(response, generationId, operationId)
    const record = response.result
    if (!isObject(record) || typeof record.status !== 'string' || record.id !== generationId) {
      return errorWithContext(localError('failed', 'generation.invalid_record', 'The generation record was invalid.'), generationId, operationId)
    }
    lastStatus = record.status
    if (SETTLED.has(lastStatus)) {
      if (lastStatus === 'failed' || lastStatus === 'canceled') {
        return errorWithContext(
          localError('failed', `generation.${lastStatus}`, `The generation ended with status ${lastStatus}.`, false, { status: lastStatus }),
          generationId,
          operationId,
        )
      }
      if (lastStatus === 'requires_action') {
        return success({
          generationId,
          operationId,
          status: lastStatus,
          terminal: true,
          completed: false,
          requiresUserAction: true,
          results: [],
        })
      }
      const listed = await listResults(generationId, operationId)
      if (!listed.ok) return listed.response
      if (listed.items.length === 0) {
        return errorWithContext(localError('failed', 'generation.no_results', 'The generation succeeded without returned results.'), generationId, operationId)
      }
      return success({
        generationId,
        operationId,
        status: lastStatus,
        terminal: true,
        completed: true,
        requiresUserAction: false,
        results: listed.items,
      })
    }
    if (lastStatus !== 'queued' && lastStatus !== 'running') {
      return errorWithContext(localError('failed', 'generation.invalid_status', 'The generation returned an unknown status.'), generationId, operationId)
    }
    if (Date.now() >= deadline) {
      return errorWithContext(
        localError('unavailable', 'generation.still_running', 'The generation is still running. Retrieve the same generationId instead of creating another.', true, { status: lastStatus }),
        generationId,
        operationId,
      )
    }
    await new Promise((resolve) => setTimeout(resolve, Math.max(0, Math.min(intervalSeconds * 1000, deadline - Date.now()))))
  }
}

export async function createAndWait({ operationId, body, idempotencyKey, poll }) {
  const created = await invokeCapability({
    sdk: GENERATIONS_SDK,
    operationId,
    input: { body },
    idempotencyKey,
  })
  if (created.status !== 'ok') return created
  const result = created.result
  const record = isObject(result?.generation) ? result.generation : isObject(result?.item) ? result.item : result
  const generationId = record?.id
  if (typeof generationId !== 'string' || generationId === '') {
    return localError('failed', 'generation.invalid_create_response', 'The generation create response did not include a generation id.')
  }
  const settled = await waitForGeneration(generationId, poll, operationId)
  const response = errorWithContext(settled, generationId, operationId)
  if (response.status === 'ok') response.result.idempotencyKey = idempotencyKey
  return response
}
