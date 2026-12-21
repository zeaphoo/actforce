/**
 * Slash command parsing/filtering and prompt-source normalization for the
 * composer. Framework-free so node --test can cover it directly.
 */

import { fuzzyScore } from './file-fuzzy.js'
import { splitFinalAssistantBlocks } from './agent/message-display.js'

export const BUILTIN_SLASH_COMMANDS = Object.freeze([
  {
    name: 'compact',
    argsHint: '[instructions]',
    acceptsArgs: true,
    requiresArgs: false,
    action: 'compact',
    allowWhileRunning: false,
    descriptionKey: 'chat.slash.compactDesc',
  },
  {
    name: 'auto-compact',
    argsHint: 'on|off',
    acceptsArgs: true,
    requiresArgs: true,
    action: 'auto-compact',
    allowWhileRunning: false,
    descriptionKey: 'chat.slash.autoCompactDesc',
  },
  {
    name: 'name',
    argsHint: '<title>',
    acceptsArgs: true,
    requiresArgs: true,
    action: 'name',
    allowWhileRunning: false,
    descriptionKey: 'chat.slash.nameDesc',
  },
  {
    name: 'session',
    argsHint: '',
    acceptsArgs: false,
    requiresArgs: false,
    action: 'session',
    allowWhileRunning: true,
    descriptionKey: 'chat.slash.sessionDesc',
  },
  {
    name: 'copy',
    argsHint: '',
    acceptsArgs: false,
    requiresArgs: false,
    action: 'copy',
    allowWhileRunning: true,
    descriptionKey: 'chat.slash.copyDesc',
  },
  {
    name: 'clone',
    argsHint: '',
    acceptsArgs: false,
    requiresArgs: false,
    action: 'clone',
    allowWhileRunning: false,
    descriptionKey: 'chat.slash.cloneDesc',
  },
])

function slugify(value, fallback = 'command') {
  const raw = String(value ?? '').trim().toLowerCase()
  const slug = raw
    .replace(/[^\p{L}\p{N}_-]+/gu, '-')
    .replace(/^-+|-+$/g, '')
    .slice(0, 32)
  return slug || fallback
}

function uniqueName(base, used) {
  let candidate = slugify(base)
  if (!candidate) candidate = 'command'
  if (!used.has(candidate)) {
    used.add(candidate)
    return candidate
  }
  let index = 2
  while (used.has(`${candidate}-${index}`)) index += 1
  const next = `${candidate}-${index}`
  used.add(next)
  return next
}

function excerpt(text, max = 90) {
  const value = String(text ?? '').trim().replace(/\s+/g, ' ')
  if (value.length <= max) return value
  return `${value.slice(0, max - 1)}…`
}

function builtinItem(command) {
  const argsHint = command.argsHint ? ` ${command.argsHint}` : ''
  return {
    id: `builtin:${command.name}`,
    kind: 'builtin',
    group: 'builtin',
    name: command.name,
    command: `/${command.name}`,
    label: `/${command.name}${argsHint}`,
    descriptionKey: command.descriptionKey,
    description: '',
    argsHint: command.argsHint,
    acceptsArgs: command.acceptsArgs,
    requiresArgs: command.requiresArgs,
    action: command.action,
    allowWhileRunning: command.allowWhileRunning,
    insertText: command.acceptsArgs ? `/${command.name} ` : `/${command.name}`,
  }
}

/**
 * Build the command list from built-ins plus enabled skills and quick prompts.
 * Prompt/skill items insert their prompt text instead of sending an unknown
 * slash command to the model.
 */
export function buildSlashCommands({ skills = [], prompts = [] } = {}) {
  const used = new Set()
  const items = BUILTIN_SLASH_COMMANDS.map((command) => {
    used.add(command.name)
    return builtinItem(command)
  })

  for (const skill of Array.isArray(skills) ? skills : []) {
    if (!skill || typeof skill !== 'object') continue
    if (skill.is_enabled === false || skill.enabled === false) continue
    const name = skill.name || skill.id
    if (!name) continue
    const content = typeof skill.content === 'string' ? skill.content.trim() : ''
    const description = skill.description ? String(skill.description).trim() : ''
    const insertText = content || (description ? `Use the "${name}" skill: ${description}` : '')
    if (!insertText) continue
    const slug = uniqueName(name, used)
    items.push({
      id: `skill:${skill.id || slug}`,
      kind: 'prompt',
      group: 'skills',
      name: slug,
      command: `/${slug}`,
      label: `/${slug}`,
      description: description || excerpt(insertText),
      argsHint: '',
      acceptsArgs: false,
      requiresArgs: false,
      action: null,
      allowWhileRunning: false,
      insertText,
      sourceId: skill.id || null,
    })
  }

  for (const prompt of Array.isArray(prompts) ? prompts : []) {
    if (!prompt || typeof prompt !== 'object') continue
    if (prompt.is_enabled === false || prompt.enabled === false) continue
    const insertText = typeof prompt.prompt === 'string' ? prompt.prompt.trim() : ''
    if (!insertText) continue
    const name = prompt.title || prompt.name || prompt.id
    if (!name) continue
    const slug = uniqueName(name, used)
    items.push({
      id: `prompt:${prompt.id || slug}`,
      kind: 'prompt',
      group: 'prompts',
      name: slug,
      command: `/${slug}`,
      label: `/${slug}`,
      description: prompt.description ? String(prompt.description) : excerpt(insertText),
      argsHint: '',
      acceptsArgs: false,
      requiresArgs: false,
      action: null,
      allowWhileRunning: false,
      insertText,
      sourceId: prompt.id || null,
    })
  }

  return items
}

/**
 * Parse a slash command from composer text. Only a leading `/` counts.
 * Returns `{ name, args, raw }` or null.
 */
export function parseSlashInput(text) {
  const source = String(text ?? '')
  if (!source.startsWith('/')) return null
  const rest = source.slice(1)
  if (!rest || /\s/.test(rest[0])) return null
  const match = /^([^\s]+)(?:\s+([\s\S]*))?$/.exec(rest)
  if (!match) return null
  const rawName = match[1]
  if (!rawName || rawName.startsWith('/')) return null
  return {
    name: rawName.toLowerCase(),
    rawName,
    args: (match[2] ?? '').trim(),
    raw: source,
  }
}

/**
 * Parse the slash completion token when the caret is still inside the first
 * command word. Once the user types a space/arguments the menu closes.
 */
export function parseSlashCompletion(text, caret = String(text ?? '').length) {
  const source = String(text ?? '')
  if (!source.startsWith('/')) return null
  const position = Number.isFinite(Number(caret)) ? Number(caret) : source.length
  if (position < 1) return null
  let tokenEnd = source.length
  for (let index = 1; index < source.length; index += 1) {
    if (/\s/.test(source[index])) {
      tokenEnd = index
      break
    }
  }
  if (position > tokenEnd) return null
  return {
    start: 0,
    end: tokenEnd,
    query: source.slice(1, Math.min(position, tokenEnd)),
    raw: source.slice(0, tokenEnd),
  }
}

export function filterSlashCommands(items, query) {
  const list = Array.isArray(items) ? items : []
  const q = String(query ?? '').replace(/^\//, '').trim().toLowerCase()
  if (!q) return [...list]
  const groupRank = { builtin: 0, skills: 1, prompts: 2 }
  return list
    .map((item, index) => {
      const nameScore = fuzzyScore(q, item.name || '')
      const labelScore = fuzzyScore(q, item.label || item.command || item.name || '')
      const descriptionScore = fuzzyScore(q, item.description || '')
      let score = -1
      if (nameScore >= 0) score = Math.max(score, nameScore + 200)
      if (labelScore >= 0) score = Math.max(score, labelScore)
      if (descriptionScore >= 0 && q.length >= 3) score = Math.max(score, descriptionScore - 200)
      return { item, index, score }
    })
    .filter((entry) => entry.score >= 0)
    .sort((a, b) => (
      b.score - a.score
      || (groupRank[a.item.group] ?? 9) - (groupRank[b.item.group] ?? 9)
      || a.index - b.index
    ))
    .map((entry) => entry.item)
}

export function findSlashCommand(items, name) {
  const needle = String(name ?? '').toLowerCase()
  if (!needle) return null
  return (Array.isArray(items) ? items : []).find((item) => (
    String(item.name || '').toLowerCase() === needle
  )) || null
}

function textOfAssistantMessage(message, isStreaming = false) {
  if (!message || typeof message !== 'object') return ''
  if (typeof message.content === 'string') return message.content
  const split = splitFinalAssistantBlocks(message, { isStreaming })
  const blocks = split.answerBlocks.length > 0 ? split.answerBlocks : split.processBlocks
  return blocks
    .filter((block) => block?.type === 'text' && typeof block.text === 'string')
    .map((block) => block.text)
    .join('\n')
    .trim()
}

/** Text of the last assistant reply, including an in-flight streaming message. */
export function lastAssistantText(messages, streamingMessage = null) {
  const list = Array.isArray(messages) ? [...messages] : []
  if (streamingMessage) list.push({ ...streamingMessage, _streaming: true })
  for (let index = list.length - 1; index >= 0; index -= 1) {
    const message = list[index]
    if (message?.role !== 'assistant') continue
    const text = textOfAssistantMessage(message, message._streaming === true)
    if (text) return text
  }
  return ''
}
