/**
 * React key helpers for the transcript, ported from Pi Star's
 * `message-keys.ts`. Loaded messages are keyed by entry id; live messages
 * (optimistic prompt / streamed message ends) are keyed by their place after
 * the last loaded entry so appends and older-page prepends keep keys stable.
 */

import { userMessageKey } from './session-state.js'

const liveKey = (anchor, offset) => `live:${anchor ?? ''}:${offset}`

function isObject(value) {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

export function messageRenderKeys(entryIds, count, aliases) {
  const anchor = entryIds[entryIds.length - 1]
  const keys = []
  for (let index = 0; index < count; index += 1) {
    const id = entryIds[index]
    keys.push(id === undefined
      ? liveKey(anchor, index - entryIds.length)
      : (aliases?.get(id) ?? id))
  }
  return keys
}

function sameMessage(live, loaded) {
  if (!isObject(live) || !isObject(loaded)) return false
  if (live.role !== loaded.role) return false
  if (live.role === 'user') return userMessageKey(live) === userMessageKey(loaded)
  if (live.role === 'custom') return live.customType === loaded.customType
  return live.timestamp === loaded.timestamp
}

/**
 * Carry render keys from `previous` across a transcript replacement (`next`):
 * aliases whose entry ids remain loaded survive, and live messages of
 * `previous` keep their key while matching entries line up after the anchor.
 */
export function carryMessageKeys(previous, next) {
  const loaded = new Set(next.entryIds)
  const previousAliases = previous.aliases ?? new Map()
  const aliases = new Map([...previousAliases].filter(([id]) => loaded.has(id)))
  const liveStart = previous.entryIds.length
  const anchor = previous.entryIds[liveStart - 1]
  const start = anchor === undefined ? 0 : next.entryIds.indexOf(anchor) + 1
  // The window starts after the anchor (a run longer than the first page).
  if (start === 0 && anchor !== undefined) return aliases
  for (let offset = 0; liveStart + offset < previous.messages.length; offset += 1) {
    const id = next.entryIds[start + offset]
    if (
      id === undefined
      || !sameMessage(previous.messages[liveStart + offset], next.messages[start + offset])
    ) {
      break
    }
    aliases.set(id, liveKey(anchor, offset))
  }
  return aliases
}
