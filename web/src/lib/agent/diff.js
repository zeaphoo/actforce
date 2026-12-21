/**
 * Pure unified-diff parsing helpers shared by the checkpoint diff viewer and
 * node --test coverage.
 */

function stripHeaderPath(raw) {
  const trimmed = String(raw || '').trim()
  if (!trimmed || trimmed === '/dev/null') return null
  const unquoted = trimmed.length >= 2 && trimmed.startsWith('"') && trimmed.endsWith('"')
    ? trimmed.slice(1, -1)
    : trimmed
  if (unquoted.startsWith('a/') || unquoted.startsWith('b/')) return unquoted.slice(2)
  return unquoted
}

function cleanRenamePath(raw) {
  const trimmed = String(raw || '').trim()
  if (!trimmed) return null
  if (trimmed.length >= 2 && trimmed.startsWith('"') && trimmed.endsWith('"')) {
    return trimmed.slice(1, -1)
  }
  return trimmed
}

function parseGitHeaderPaths(line) {
  const rest = line.replace(/^diff --git /, '').trim()
  const index = rest.lastIndexOf(' b/')
  if (index > 0) {
    return [stripHeaderPath(rest.slice(0, index)), stripHeaderPath(rest.slice(index + 1))]
  }
  const parts = rest.split(/\s+/)
  return [parts[0] ? stripHeaderPath(parts[0]) : null, parts[1] ? stripHeaderPath(parts[1]) : null]
}

export function parseHunkHeader(line) {
  const match = /^@@ -(\d+)(?:,(\d+))? \+(\d+)(?:,(\d+))? @@/.exec(String(line || ''))
  if (!match) return null
  return {
    header: line,
    oldStart: Number(match[1]),
    oldLines: match[2] === undefined ? 1 : Number(match[2]),
    newStart: Number(match[3]),
    newLines: match[4] === undefined ? 1 : Number(match[4]),
  }
}

function newFile(oldPath, newPath) {
  return {
    oldPath: oldPath ?? null,
    newPath: newPath ?? null,
    path: newPath || oldPath || '',
    status: 'modified',
    binary: false,
    additions: 0,
    deletions: 0,
    hunks: [],
  }
}

function refreshPath(file) {
  const path = file.newPath || file.oldPath
  if (path) file.path = path
}

/**
 * Parse a unified/git patch into `{ files: [{ oldPath, newPath, path, status,
 * binary, additions, deletions, hunks: [{ header, oldStart, oldLines,
 * newStart, newLines, lines }] }] }`.
 */
export function parseUnifiedDiff(input) {
  const text = typeof input === 'string' ? input : ''
  if (!text) return { files: [] }
  const normalized = text.replace(/\r\n/g, '\n')
  const source = normalized.endsWith('\n') ? normalized.slice(0, -1) : normalized
  const lines = source.split('\n')

  const files = []
  let current = null
  let active = null
  let sawOldHeader = false
  let sawNewHeader = false

  for (const line of lines) {
    if (line.startsWith('diff --git ')) {
      active = null
      const [oldPath, newPath] = parseGitHeaderPaths(line)
      files.push(newFile(oldPath, newPath))
      current = files.length - 1
      sawOldHeader = false
      sawNewHeader = false
      continue
    }

    if (active) {
      const consumes = line.startsWith(' ') || line.startsWith('+') || line.startsWith('-')
        || line.startsWith('\\') || line === ''
      if (consumes) {
        const file = files[active.fileIndex]
        const hunk = file.hunks[active.hunkIndex]
        if (line.startsWith('\\')) {
          continue
        }
        if (line.startsWith('+')) {
          hunk.lines.push({
            type: 'add',
            content: line.slice(1),
            newLine: active.newLine,
          })
          file.additions += 1
          active.newLine += 1
          active.newRemaining = Math.max(0, active.newRemaining - 1)
        } else if (line.startsWith('-')) {
          hunk.lines.push({
            type: 'remove',
            content: line.slice(1),
            oldLine: active.oldLine,
          })
          file.deletions += 1
          active.oldLine += 1
          active.oldRemaining = Math.max(0, active.oldRemaining - 1)
        } else if (line.startsWith(' ')) {
          hunk.lines.push({
            type: 'context',
            content: line.slice(1),
            oldLine: active.oldLine,
            newLine: active.newLine,
          })
          active.oldLine += 1
          active.newLine += 1
          active.oldRemaining = Math.max(0, active.oldRemaining - 1)
          active.newRemaining = Math.max(0, active.newRemaining - 1)
        } else if (line === '' && active.oldRemaining > 0 && active.newRemaining > 0) {
          hunk.lines.push({
            type: 'context',
            content: '',
            oldLine: active.oldLine,
            newLine: active.newLine,
          })
          active.oldLine += 1
          active.newLine += 1
          active.oldRemaining -= 1
          active.newRemaining -= 1
        }
        if (active.oldRemaining <= 0 && active.newRemaining <= 0) active = null
        continue
      }
      if (!line.startsWith('@@')) active = null
    }

    if (line.startsWith('--- ')) {
      if (current === null || sawOldHeader) {
        files.push(newFile(null, null))
        current = files.length - 1
      }
      const file = files[current]
      file.oldPath = stripHeaderPath(line.slice(4))
      if (!file.oldPath) file.status = 'added'
      refreshPath(file)
      sawOldHeader = true
      sawNewHeader = false
      continue
    }

    if (line.startsWith('+++ ')) {
      if (current === null || sawNewHeader) {
        files.push(newFile(null, null))
        current = files.length - 1
      }
      const file = files[current]
      file.newPath = stripHeaderPath(line.slice(4))
      if (!file.newPath) file.status = 'deleted'
      else if (!file.oldPath) file.status = 'added'
      refreshPath(file)
      sawNewHeader = true
      continue
    }

    if (current !== null) {
      const file = files[current]
      if (line.startsWith('new file mode')) {
        file.status = 'added'
        continue
      }
      if (line.startsWith('deleted file mode')) {
        file.status = 'deleted'
        continue
      }
      if (line.startsWith('rename from ')) {
        file.oldPath = cleanRenamePath(line.slice(12))
        file.status = 'renamed'
        refreshPath(file)
        continue
      }
      if (line.startsWith('rename to ')) {
        file.newPath = cleanRenamePath(line.slice(10))
        file.status = 'renamed'
        refreshPath(file)
        continue
      }
      if (line.startsWith('Binary files ') || line === 'GIT binary patch') {
        file.binary = true
        continue
      }
    }

    if (line.startsWith('@@') && current !== null) {
      const parsed = parseHunkHeader(line)
      if (!parsed) continue
      const file = files[current]
      const hunkIndex = file.hunks.length
      file.hunks.push({ ...parsed, lines: [] })
      active = {
        fileIndex: current,
        hunkIndex,
        oldLine: parsed.oldStart,
        newLine: parsed.newStart,
        oldRemaining: parsed.oldLines,
        newRemaining: parsed.newLines,
      }
    }
  }

  return {
    files: files.filter((file) => (
      file.path
      || file.hunks.length > 0
      || file.binary
      || file.status !== 'modified'
    )),
  }
}

/**
 * Arrange one unified hunk into side-by-side rows. Removed and added runs are
 * paired so split view keeps old and new lines aligned.
 */
export function buildSplitRows(hunk) {
  const lines = Array.isArray(hunk?.lines) ? hunk.lines : []
  const rows = []
  let index = 0
  while (index < lines.length) {
    const line = lines[index]
    if (line.type === 'context') {
      rows.push({
        type: 'context',
        left: { line: line.oldLine, content: line.content },
        right: { line: line.newLine, content: line.content },
      })
      index += 1
      continue
    }
    const removes = []
    const adds = []
    while (index < lines.length && (lines[index].type === 'remove' || lines[index].type === 'add')) {
      if (lines[index].type === 'remove') removes.push(lines[index])
      else adds.push(lines[index])
      index += 1
    }
    if (removes.length === 0 && adds.length === 0) {
      index += 1
      continue
    }
    const count = Math.max(removes.length, adds.length)
    for (let offset = 0; offset < count; offset += 1) {
      const remove = removes[offset]
      const add = adds[offset]
      const left = remove ? { line: remove.oldLine, content: remove.content } : null
      const right = add ? { line: add.newLine, content: add.content } : null
      rows.push({
        type: left && right ? 'replace' : (left ? 'remove' : 'add'),
        left,
        right,
      })
    }
  }
  return rows
}

/** Count total additions/deletions across parsed files. */
export function diffStats(files) {
  let additions = 0
  let deletions = 0
  for (const file of Array.isArray(files) ? files : []) {
    additions += Number(file?.additions) || 0
    deletions += Number(file?.deletions) || 0
  }
  return { additions, deletions }
}
