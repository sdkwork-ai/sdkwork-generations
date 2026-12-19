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

function buildBody(input) {
  const prompt = requiredText(input, 'prompt', 'image.prompt_required')
  const references = optionalTextArray(input, 'referenceImages')
  if (references.length === 0) {
    throw new InputError('image.reference_images_required', 'referenceImages must contain at least one supplied image URL.', { field: 'referenceImages' })
  }
  const body = { prompt }
  const model = optionalText(input, 'model')
  const conversationId = optionalText(input, 'conversationId')
  if (model !== undefined) body.model = model
  if (conversationId !== undefined) body.conversationId = conversationId

  const parameters = { referenceImages: references.map((url) => ({ url })) }
  const vendor = optionalText(input, 'vendor')
  const size = optionalText(input, 'size')
  const seed = optionalNumber(input, 'seed', { integer: true, minimum: Number.MIN_SAFE_INTEGER, maximum: Number.MAX_SAFE_INTEGER })
  if (vendor !== undefined) parameters.vendor = vendor
  if (size !== undefined) parameters.size = size
  if (seed !== undefined) parameters.seed = seed

  const generationConfig = {}
  const aspectRatio = optionalText(input, 'aspectRatio')
  const imageCount = optionalNumber(input, 'imageCount', { integer: true, minimum: 1, maximum: Number.MAX_SAFE_INTEGER })
  const quality = optionalText(input, 'quality')
  if (aspectRatio !== undefined) generationConfig.aspectRatio = aspectRatio
  if (imageCount !== undefined) generationConfig.imageCount = imageCount
  if (quality !== undefined) generationConfig.quality = quality
  if (Object.keys(generationConfig).length > 0) parameters.generationConfig = generationConfig
  body.parameters = parameters
  return body
}

async function main() {
  if (process.argv.includes('--help')) {
    process.stdout.write('Edits or derives an image from supplied reference image URLs. Reads one JSON object on stdin; see references/request-contract.md.\n')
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
    const body = buildBody(input)
    const idempotencyKey = optionalText(input, 'idempotencyKey') ?? randomUUID()
    if (idempotencyKey.length > 256) throw new InputError('image.invalid_idempotency_key', 'idempotencyKey is too long.')
    const poll = pollOptions(input)
    emitResponse(await createAndWait({
      operationId: 'generations.images.imageEdit',
      body,
      idempotencyKey,
      poll,
    }))
  } catch (error) {
    if (error instanceof InputError) {
      emitResponse(localError('invalid-input', error.code, error.message, false, error.details))
      return
    }
    emitResponse(localError('failed', 'image.edit_script_failed', 'The image editing script could not complete.'))
  }
}

main().catch(() => {})
