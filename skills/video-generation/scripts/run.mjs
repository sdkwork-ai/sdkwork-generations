#!/usr/bin/env node
import { randomUUID } from 'node:crypto'
import process from 'node:process'

import { emitResponse, localError, readJsonInput } from './lib/capability-bridge.mjs'
import {
  InputError,
  createAndWait,
  optionalNumber,
  optionalText,
  optionalTextArray,
  pollOptions,
  readInputObject,
  requiredText,
} from './lib/generation-flow.mjs'

const ALLOWED = [
  'prompt',
  'referenceImages',
  'lastFrame',
  'model',
  'vendor',
  'durationSeconds',
  'aspectRatio',
  'resolution',
  'seed',
  'negativePrompt',
  'mode',
  'cfgScale',
  'conversationId',
  'idempotencyKey',
  'poll',
]

function buildBody(input, references) {
  const prompt = requiredText(input, 'prompt', 'video.prompt_required')
  const body = { prompt }
  const model = optionalText(input, 'model')
  const conversationId = optionalText(input, 'conversationId')
  if (model !== undefined) body.model = model
  if (conversationId !== undefined) body.conversationId = conversationId

  const parameters = {}
  const vendor = optionalText(input, 'vendor')
  const seed = optionalNumber(input, 'seed', { integer: true, minimum: Number.MIN_SAFE_INTEGER, maximum: Number.MAX_SAFE_INTEGER })
  const negativePrompt = optionalText(input, 'negativePrompt')
  const mode = optionalText(input, 'mode')
  const cfgScale = optionalNumber(input, 'cfgScale', { minimum: 0 })
  if (vendor !== undefined) parameters.vendor = vendor
  if (seed !== undefined) parameters.seed = seed
  if (negativePrompt !== undefined) parameters.negativePrompt = negativePrompt
  if (mode !== undefined) parameters.mode = mode
  if (cfgScale !== undefined) parameters.cfgScale = cfgScale
  if (references.length > 0) parameters.referenceImages = references.map((url) => ({ url }))

  const generationConfig = {}
  const durationSeconds = optionalNumber(input, 'durationSeconds', { minimum: 1, maximum: Number.MAX_SAFE_INTEGER })
  const aspectRatio = optionalText(input, 'aspectRatio')
  const resolution = optionalText(input, 'resolution')
  if (durationSeconds !== undefined) generationConfig.durationSeconds = durationSeconds
  if (aspectRatio !== undefined) generationConfig.aspectRatio = aspectRatio
  if (resolution !== undefined) generationConfig.resolution = resolution
  if (Object.keys(generationConfig).length > 0) parameters.generationConfig = generationConfig

  const lastFrame = optionalText(input, 'lastFrame')
  if (lastFrame !== undefined) {
    if (references.length === 0) throw new InputError('video.first_frame_required', 'lastFrame requires at least one first-frame reference image.', { field: 'lastFrame' })
    parameters.imageTail = lastFrame
  }
  if (Object.keys(parameters).length > 0) body.parameters = parameters
  return body
}

async function main() {
  if (process.argv.includes('--help')) {
    process.stdout.write('Generates a video from text or a supplied first-frame image. Reads one JSON object on stdin; see references/request-contract.md.\n')
    return
  }
  let raw
  try {
    raw = await readJsonInput()
  } catch {
    emitResponse(localError('invalid-input', 'protocol.invalid_json', 'Standard input must be one JSON object.'))
    return
  }
  try {
    const input = readInputObject(raw, ALLOWED)
    const references = optionalTextArray(input, 'referenceImages')
    const body = buildBody(input, references)
    const operationId = references.length > 0 ? 'generations.videos.imageToVideo' : 'generations.videos.textToVideo'
    const idempotencyKey = optionalText(input, 'idempotencyKey') ?? randomUUID()
    if (idempotencyKey.length > 256) throw new InputError('video.invalid_idempotency_key', 'idempotencyKey is too long.')
    const poll = pollOptions(input)
    emitResponse(await createAndWait({
      operationId,
      body,
      idempotencyKey,
      poll,
    }))
  } catch (error) {
    if (error instanceof InputError) {
      emitResponse(localError('invalid-input', error.code, error.message, false, error.details))
      return
    }
    emitResponse(localError('failed', 'video.script_failed', 'The video generation script could not complete.'))
  }
}

main().catch(() => {})
