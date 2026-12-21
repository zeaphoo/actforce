/**
 * Pure helpers for branch navigation and fork labels. Works with snapshot
 * `tree` nodes (including compressed linear tails) and the active `leafId`.
 */

const isObject = (value) => typeof value === 'object' && value !== null && !Array.isArray(value)

function compressedIdsOf(node) {
  const raw = Array.isArray(node?.compressed_entry_ids)
    ? node.compressed_entry_ids
    : (Array.isArray(node?.compressedEntryIds) ? node.compressedEntryIds : [])
  return raw.map(String).filter(Boolean)
}

function branchPreviewOf(node, id) {
  const preview = isObject(node?.branch_preview)
    ? node.branch_preview
    : (isObject(node?.branchPreview) ? node.branchPreview : null)
  const entry = isObject(node?.entry) ? node.entry : {}
  const role = preview?.role || entry?.message?.role || null
  const text = String(preview?.text || '').trim()
  const shortId = id ? `#${String(id).slice(0, 8)}` : ''
  return {
    role: role === 'system' ? null : role,
    preview: text || shortId,
  }
}

/**
 * Walk a snapshot tree and return every leaf tip with its full root→leaf path
 * (expanding compressed entry ids).
 */
export function collectBranchTips(tree) {
  const roots = Array.isArray(tree) ? tree : []
  const tips = []
  let forkPoints = 0
  const visit = (nodes, parentPath) => {
    for (const node of nodes) {
      if (!isObject(node)) continue
      const entry = isObject(node.entry) ? node.entry : {}
      const id = entry.id != null ? String(entry.id) : null
      const compressed = compressedIdsOf(node)
      const path = [...parentPath, ...compressed, ...(id ? [id] : [])]
      const children = Array.isArray(node.children) ? node.children : []
      if (children.length === 0) {
        if (id) {
          const { role, preview } = branchPreviewOf(node, id)
          tips.push({
            id,
            role,
            preview,
            pathIds: path,
            kind: 'tip',
          })
        }
      } else {
        if (children.length > 1) forkPoints += 1
        visit(children, path)
      }
    }
  }
  visit(roots, [])
  return { tips, forkPoints, rootCount: roots.length }
}

/** Return the root→target path (including compressed intermediate ids). */
export function findEntryPath(tree, targetId) {
  const target = targetId != null ? String(targetId) : ''
  if (!target) return []
  const roots = Array.isArray(tree) ? tree : []
  const visit = (nodes, parentPath) => {
    for (const node of nodes) {
      if (!isObject(node)) continue
      const entry = isObject(node.entry) ? node.entry : {}
      const id = entry.id != null ? String(entry.id) : null
      const compressed = compressedIdsOf(node)
      const base = [...parentPath, ...compressed]
      const compressedIndex = compressed.indexOf(target)
      if (compressedIndex >= 0) {
        return [...parentPath, ...compressed.slice(0, compressedIndex + 1)]
      }
      if (id === target) return [...base, id]
      const children = Array.isArray(node.children) ? node.children : []
      const found = visit(children, id ? [...base, id] : base)
      if (found.length) return found
    }
    return []
  }
  return visit(roots, [])
}

/**
 * Build branch navigator data from a snapshot tree + active leaf id.
 * Returns `{ current, branches, hasBranches, leafCount }`; `hasBranches` is
 * false for linear sessions so the UI can hide the navigator entirely.
 */
export function buildBranchNavigator(tree, leafId) {
  const roots = Array.isArray(tree) ? tree : []
  const { tips, forkPoints, rootCount } = collectBranchTips(roots)
  const tipIds = new Set(tips.map((tip) => tip.id))
  const activeId = leafId != null && String(leafId).trim() ? String(leafId) : null
  const hasBranches = forkPoints > 0 || tipIds.size > 1 || rootCount > 1
  if (!hasBranches) {
    return { current: null, branches: [], hasBranches: false, leafCount: tipIds.size }
  }

  const branches = []
  const seen = new Set()
  let current = null
  if (activeId) {
    const tip = tips.find((item) => item.id === activeId)
    if (tip) {
      current = { ...tip, active: true }
    } else {
      const pathIds = findEntryPath(roots, activeId)
      const preview = pathIds.length ? `#${activeId.slice(0, 8)}` : activeId
      current = {
        id: activeId,
        role: null,
        preview,
        pathIds: pathIds.length ? pathIds : [activeId],
        kind: 'entry',
        active: true,
      }
    }
    branches.push(current)
    seen.add(current.id)
  }
  for (const tip of tips) {
    if (seen.has(tip.id)) continue
    branches.push({ ...tip, active: false })
    seen.add(tip.id)
  }
  if (!current && branches.length) {
    current = { ...branches[0], active: true }
    branches[0] = current
  }
  return {
    current,
    branches,
    hasBranches: branches.length > 1 || hasBranches,
    leafCount: tipIds.size,
  }
}

/** Localized fork suffix used when the client supplies an explicit title. */
export function forkedSessionTitle(sourceTitle, locale = 'en') {
  const base = String(sourceTitle ?? '').trim()
  if (!base) return ''
  const suffix = String(locale || '').toLowerCase().startsWith('zh') ? '（分叉）' : ' (fork)'
  return `${base}${suffix}`
}
