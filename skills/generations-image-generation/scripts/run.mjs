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
  'model',
  'vendor',
  'size',
  'aspectRatio',
  'imageCount',
  'quality',
  'seed',
  'conversationId',
  'idempotencyKey',
  'poll',
]

function buildBody(input, references) {
  const prompt = requiredText(input, 'prompt', 'image.prompt_required')
  const body = { prompt }
  const model = optionalText(input, 'model')
  const conversationId = optionalText(input, 'conversationId')
  if (model !== undefined) body.model = model
  if (conversationId !== undefined) body.conversationId = conversationId

  const parameters = {}
  const vendor = optionalText(input, 'vendor')
  const size = optionalText(input, 'size')
  const seed = optionalNumber(input, 'seed', { integer: true, minimum: Number.MIN_SAFE_INTEGER, maximum: Number.MAX_SAFE_INTEGER })
  if (vendor !== undefined) parameters.vendor = vendor
  if (size !== undefined) parameters.size = size
  if (seed !== undefined) parameters.seed = seed
  if (references.length > 0) parameters.referenceImages = references.map((url) => ({ url }))

  const generationConfig = {}
  const aspectRatio = optionalText(input, 'aspectRatio')
  const imageCount = optionalNumber(input, 'imageCount', { integer: true, minimum: 1, maximum: Number.MAX_SAFE_INTEGER })
  const quality = optionalText(input, 'quality')
  if (aspectRatio !== undefined) generationConfig.aspectRatio = aspectRatio
  if (imageCount !== undefined) generationConfig.imageCount = imageCount
  if (quality !== undefined) generationConfig.quality = quality
  if (Object.keys(generationConfig).length > 0) parameters.generationConfig = generationConfig
  if (Object.keys(parameters).length > 0) body.parameters = parameters
  return body
}

async function main() {
  if (process.argv.includes('--help')) {
    process.stdout.write('Generates or edits a static image through the owning Generations app-api. Reads one JSON object on stdin; see references/request-contract.md.\n')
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
    const operationId = references.length > 0 ? 'generations.images.imageEdit' : 'generations.images.textToImage'
    const idempotencyKey = optionalText(input, 'idempotencyKey') ?? randomUUID()
    if (idempotencyKey.length > 256) throw new InputError('image.invalid_idempotency_key', 'idempotencyKey is too long.')
    emitResponse(await createAndWait({
      operationId,
      body,
      idempotencyKey,
      poll: pollOptions(input),
    }))
  } catch (error) {
    if (error instanceof InputError) {
      emitResponse(localError('invalid-input', error.code, error.message, false, error.details))
      return
    }
    emitResponse(localError('failed', 'image.script_failed', 'The image workflow script could not complete.'))
  }
}

main().catch(() => {})
