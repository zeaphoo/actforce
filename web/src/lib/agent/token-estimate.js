/**
 * Pure helpers for estimating streaming token counts and tokens-per-second.
 * Ported from Pi Star's MessageView token estimate and `stream-token-rate.ts`
 * so the ActForce headless tests can cover the math without a DOM.
 */

// CJK chars ~1 token each (GLM/DeepSeek/GPT-o200k); other chars ~4 chars/token.
const CJK_PATTERN = /[\u3000-\u30ff\u3400-\u9fff\uf900-\ufaff\u{20000}-\u{2fa1f}\uac00-\ud7af]/u

export function estimateTokens(text) {
  if (typeof text !== 'string' || text.length === 0) return 0
  let cjk = 0
  let rest = 0
  for (const ch of text) {
    if (CJK_PATTERN.test(ch)) cjk += 1
    else rest += 1
  }
  return cjk + rest / 4
}

/** The source text of one assistant content block that contributes to the estimate. */
export function getTokenEstimateText(block) {
  if (!block || typeof block !== 'object') return null
  if (block.type === 'text') return typeof block.text === 'string' ? block.text : ''
  if (block.type === 'thinking') return typeof block.thinking === 'string' ? block.thinking : ''
  if (block.type === 'toolCall') {
    if (typeof block.rawInput === 'string') return block.rawInput
    const json = JSON.stringify(block.input ?? {})
    return typeof json === 'string' ? json : ''
  }
  return null
}

function isHighSurrogate(codeUnit) {
  return codeUnit >= 0xd800 && codeUnit <= 0xdbff
}

function isLowSurrogate(codeUnit) {
  return codeUnit >= 0xdc00 && codeUnit <= 0xdfff
}

/**
 * Re-estimate only the appended suffix when a streamed block grows, carrying
 * the previous token count forward. A delta that completes a surrogate pair
 * adjusts the half-four-token copy of the lone high surrogate.
 */
export function estimateUpdatedTokens(previous, text) {
  if (!previous || typeof previous.text !== 'string' || typeof text !== 'string' || !text.startsWith(previous.text)) {
    return estimateTokens(text)
  }
  let baseTokens = previous.tokens
  let suffixStart = previous.text.length
  if (
    suffixStart > 0
    && suffixStart < text.length
    && isHighSurrogate(previous.text.charCodeAt(suffixStart - 1))
    && isLowSurrogate(text.charCodeAt(suffixStart))
  ) {
    baseTokens -= 1 / 4
    suffixStart -= 1
  }
  return baseTokens + estimateTokens(text.slice(suffixStart))
}

/**
 * Update a per-block estimate cache for a content array, returning the total
 * and the next cache. Blocks without estimable text keep their prior slot out
 * of the new cache.
 */
export function updateTokenEstimateCache(previousCache, blocks) {
  const cache = new Map()
  let total = 0
  if (!Array.isArray(blocks)) return { total, cache }
  blocks.forEach((block, index) => {
    const text = getTokenEstimateText(block)
    if (text === null) return
    const previous = previousCache && typeof previousCache.get === 'function'
      ? previousCache.get(index)
      : undefined
    const tokens = estimateUpdatedTokens(previous, text)
    cache.set(index, { text, tokens })
    total += tokens
  })
  return { total, cache }
}

// ── Streaming tokens-per-second ───────────────────────────────────────────

export const MAX_TRACKED_STREAMS = 32
const streamStarts = new Map()

/**
 * A streaming reply's identity: the provider/model with its request start
 * timestamp, so a remount can rejoin the same measurement.
 */
export function streamRateKey(message) {
  if (!message || typeof message !== 'object' || typeof message.timestamp !== 'number' || !Number.isFinite(message.timestamp)) {
    return null
  }
  return `${message.provider ?? ''}/${message.model ?? ''}@${message.timestamp}`
}

/**
 * Where a streaming reply's tokens-per-second measurement starts. Joining a
 * reply already in progress with no record (page reload) starts from now and
 * measures only the tokens that follow.
 */
export function streamRateStart(key, tokens, now) {
  const known = key === null ? undefined : streamStarts.get(key)
  if (known) return known
  const start = { at: now, tokens }
  if (key !== null) {
    streamStarts.set(key, start)
    while (streamStarts.size > MAX_TRACKED_STREAMS) {
      const oldest = streamStarts.keys().next().value
      if (oldest === undefined) break
      streamStarts.delete(oldest)
    }
  }
  return start
}

/** Tokens per second after 0.5 s of elapsed streaming time, otherwise null. */
export function streamTokensPerSecond(start, tokens, now) {
  if (!start) return null
  const elapsedSeconds = (now - start.at) / 1000
  return elapsedSeconds > 0.5 ? (tokens - start.tokens) / elapsedSeconds : null
}
