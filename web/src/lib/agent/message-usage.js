/**
 * Format an assistant message's recorded usage into compact stats parts,
 * following Pi Star's `↑input ↓output RcacheRead WcacheWrite` convention with
 * ActForce's shared token formatter.
 */

import { formatTokenCount } from './vitals.js'

function isObject(value) {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function positive(value) {
  return typeof value === 'number' && Number.isFinite(value) && value > 0 ? value : 0
}

/** Usage values may arrive in either camelCase or snake_case. */
export function formatUsageParts(usage) {
  if (!isObject(usage)) return []
  const input = positive(usage.input)
  const output = positive(usage.output)
  const cacheRead = positive(usage.cacheRead ?? usage.cache_read)
  const cacheWrite = positive(usage.cacheWrite ?? usage.cache_write)
  const parts = []
  if (input > 0) {
    parts.push({
      key: 'input',
      icon: 'up',
      text: formatTokenCount(input),
      titleKey: 'chat.usage.input',
    })
  }
  if (output > 0) {
    parts.push({
      key: 'output',
      icon: 'down',
      text: formatTokenCount(output),
      titleKey: 'chat.usage.output',
    })
  }
  if (cacheRead > 0) {
    parts.push({
      key: 'cacheRead',
      icon: null,
      text: `R${formatTokenCount(cacheRead)}`,
      titleKey: 'chat.usage.cacheRead',
    })
  }
  if (cacheWrite > 0) {
    parts.push({
      key: 'cacheWrite',
      icon: null,
      text: `W${formatTokenCount(cacheWrite)}`,
      titleKey: 'chat.usage.cacheWrite',
    })
  }
  return parts
}
