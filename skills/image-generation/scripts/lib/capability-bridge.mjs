import { spawnSync } from 'node:child_process'
import { randomUUID } from 'node:crypto'
import { existsSync } from 'node:fs'
import process from 'node:process'
import { fileURLToPath } from 'node:url'

export const PROTOCOL_VERSION = '1.0'

const STATUSES = new Set([
  'ok',
  'auth-required',
  'consent-required',
  'context-required',
  'grant-invalid',
  'permission-denied',
  'insufficient-balance',
  'quota-exceeded',
  'invalid-input',
  'not-found',
  'conflict',
  'rate-limited',
  'unavailable',
  'failed',
])

function isObject(value) {
  return value !== null && typeof value === 'object' && !Array.isArray(value)
}

function failure(requestId, status, code, message, retryable = false, details) {
  const error = { code, message, retryable }
  if (details !== undefined) error.details = details
  return {
    protocolVersion: PROTOCOL_VERSION,
    requestId,
    status,
    error,
  }
}

function validResponse(response, requestId) {
  if (!isObject(response)) return false
  if (response.protocolVersion !== PROTOCOL_VERSION) return false
  if (response.requestId !== requestId && response.requestId !== null) return false
  if (!STATUSES.has(response.status)) return false
  if (response.status === 'ok') {
    return Object.hasOwn(response, 'result') && !Object.hasOwn(response, 'error')
  }
  if (Object.hasOwn(response, 'result') || !isObject(response.error)) return false
  return (
    typeof response.error.code === 'string'
    && typeof response.error.message === 'string'
    && typeof response.error.retryable === 'boolean'
  )
}

function bridgeProcess() {
  const configured = process.env.SDKWORK_CAPABILITY_BIN?.trim()
  const bundled = fileURLToPath(new URL('../runtime/sdkwork-capability.mjs', import.meta.url))
  const executable = configured
    || (existsSync(bundled) ? bundled : 'sdkwork-capability')
  if (/\.(?:mjs|js|cjs)$/iu.test(executable)) {
    return { command: process.execPath, args: [executable, 'invoke'] }
  }
  if (process.platform === 'win32' && /\.(?:cmd|bat)$/iu.test(executable)) {
    return {
      command: process.env.ComSpec || 'cmd.exe',
      args: ['/d', '/s', '/c', `"${executable.replaceAll('"', '""')}" invoke`],
    }
  }
  return { command: executable, args: ['invoke'] }
}

export function localError(status, code, message, retryable = false, details) {
  return failure(randomUUID(), status, code, message, retryable, details)
}

export function emitResponse(response) {
  process.stdout.write(`${JSON.stringify(response)}\n`)
}

export async function readJsonInput() {
  const chunks = []
  for await (const chunk of process.stdin) chunks.push(chunk)
  const text = Buffer.concat(chunks).toString('utf8').trim()
  if (text === '') return {}
  return JSON.parse(text)
}

export async function invokeCapability({ sdk, operationId, input = {}, idempotencyKey }) {
  const requestId = randomUUID()
  if (typeof sdk !== 'string' || sdk.trim() === '' || typeof operationId !== 'string' || operationId.trim() === '') {
    return failure(requestId, 'invalid-input', 'protocol.invalid_target', 'A generated SDK and operation id are required.')
  }
  if (!isObject(input)) {
    return failure(requestId, 'invalid-input', 'protocol.invalid_input', 'Capability input must be an object.')
  }

  const request = {
    protocolVersion: PROTOCOL_VERSION,
    requestId,
    target: { sdk, surface: 'app', operationId },
    input,
  }
  if (idempotencyKey !== undefined) {
    if (typeof idempotencyKey !== 'string' || idempotencyKey.trim() === '') {
      return failure(requestId, 'invalid-input', 'protocol.invalid_idempotency_key', 'The idempotency key must be a non-empty string.')
    }
    request.idempotencyKey = idempotencyKey
  }

  const hostUrl = process.env.DSH_SDKWORK_CAPABILITY_URL?.trim()
  const hostToken = process.env.DSH_SDKWORK_CAPABILITY_TOKEN?.trim()
  if (hostUrl !== undefined && hostUrl !== '' && hostToken !== undefined && hostToken !== '') {
    try {
      const response = await fetch(hostUrl, {
        method: 'POST',
        headers: {
          'content-type': 'application/json',
          'x-dsh-capability-token': hostToken,
        },
        body: JSON.stringify(request),
        signal: AbortSignal.timeout(120_000),
      })
      const text = await response.text()
      let parsed
      try {
        parsed = JSON.parse(text)
      } catch {
        return failure(requestId, 'unavailable', 'capability.bridge_invalid_response', 'The capability bridge returned an invalid response.', false)
      }
      if (validResponse(parsed, requestId)) return parsed
      if (response.status === 401) {
        return failure(requestId, 'unavailable', 'capability.bridge_unauthorized', 'The execution token was rejected by the capability bridge.', false)
      }
      return failure(requestId, 'unavailable', 'capability.bridge_invalid_response', 'The capability bridge returned an invalid response.', false)
    } catch {
      return failure(requestId, 'unavailable', 'capability.bridge_unavailable', 'The application capability bridge is not available.', false)
    }
  }

  const bridge = bridgeProcess()
  const child = spawnSync(bridge.command, bridge.args, {
    input: JSON.stringify(request),
    encoding: 'utf8',
    windowsHide: true,
    maxBuffer: 16 * 1024 * 1024,
  })
  if (child.error || child.status !== 0) {
    return failure(
      requestId,
      'unavailable',
      'capability.bridge_unavailable',
      'The application capability bridge is not available.',
      false,
    )
  }

  let response
  try {
    response = JSON.parse(child.stdout.trim())
  } catch {
    return failure(requestId, 'unavailable', 'capability.bridge_invalid_response', 'The capability bridge returned an invalid response.', false)
  }
  if (!validResponse(response, requestId)) {
    return failure(requestId, 'unavailable', 'capability.bridge_invalid_response', 'The capability bridge returned an invalid response.', false)
  }
  return response
}
