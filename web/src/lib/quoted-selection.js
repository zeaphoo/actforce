/** Selected text as a Markdown blockquote, then a blank line to type after. */
export function buildQuotedSelection(text) {
  const quote = String(text ?? '')
    .trim()
    .split('\n')
    .map((line) => `> ${line}`)
    .join('\n')
  return `${quote}\n\n`
}

/** What goes before a quote inserted after `before`, so the quote starts a paragraph of its own. */
export function quoteSeparator(before) {
  const value = String(before ?? '')
  if (!value.trim() || value.endsWith('\n\n')) return ''
  return value.endsWith('\n') ? '\n' : '\n\n'
}

/**
 * Q quotes the selection while the popover offers it, as in DeepWiki (#2073):
 * the letter alone, never typed into a field, so it follows the keyboard layout.
 */
export function isQuoteKey(event) {
  if (!event) return false
  if (event.key !== 'q' && event.key !== 'Q') return false
  if (event.ctrlKey || event.metaKey || event.altKey || event.repeat) return false
  const target = event.target
  return !target?.closest?.('input, textarea, select, [contenteditable]:not([contenteditable="false"])')
}
