/**
 * Small framework-free fuzzy matcher used by composer completions.
 * Substring matches rank above subsequence matches; ties keep input order.
 */

export function fuzzyScore(query, text) {
  const q = String(query ?? '').trim().toLowerCase()
  if (!q) return 0
  const haystack = String(text ?? '').toLowerCase()
  const position = haystack.indexOf(q)
  if (position >= 0) {
    let score = 1000 - Math.min(position, 800)
    const basenameStart = haystack.lastIndexOf('/') + 1
    if (position === basenameStart) score += 300
    if (position + q.length === haystack.length) score += 100
    return score
  }
  const qChars = Array.from(q)
  const hayChars = Array.from(haystack)
  let matched = 0
  let streak = 0
  let first = 0
  let score = 0
  for (let index = 0; index < hayChars.length; index += 1) {
    if (matched < qChars.length && hayChars[index] === qChars[matched]) {
      if (matched === 0) first = index
      matched += 1
      score += 10 + streak
      streak += 4
      if (matched === qChars.length) break
    } else {
      streak = 0
    }
  }
  if (matched !== qChars.length) return -1
  return Math.max(1, score - Math.min(first, 400))
}

export function fuzzyFilter(items, query, getText = (item) => item) {
  const list = Array.isArray(items) ? items : []
  const q = String(query ?? '').trim()
  if (!q) return [...list]
  return list
    .map((item, index) => ({
      item,
      index,
      score: fuzzyScore(q, getText(item)),
    }))
    .filter((entry) => entry.score >= 0)
    .sort((a, b) => b.score - a.score || a.index - b.index)
    .map((entry) => entry.item)
}
