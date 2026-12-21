import assert from 'node:assert/strict'
import test from 'node:test'
import { buildSplitRows, diffStats, parseHunkHeader, parseUnifiedDiff } from './diff.js'

const SAMPLE = `diff --git a/new.txt b/new.txt
new file mode 100644
index 0000000000..1111111111 100644
--- /dev/null
+++ b/new.txt
@@ -0,0 +1 @@
+hello

diff --git a/old.txt b/newer.txt
similarity index 80%
rename from old.txt
rename to newer.txt
index 2222222222..3333333333 100644
--- a/old.txt
+++ b/newer.txt
@@ -1,3 +1,4 @@
 one
-two
+TWO
 three
+four

diff --git a/gone.txt b/gone.txt
deleted file mode 100644
--- a/gone.txt
+++ /dev/null
@@ -1 +0,0 @@
-bye
`

test('parseHunkHeader parses ranges with optional counts', () => {
  assert.deepEqual(parseHunkHeader('@@ -1,3 +1,4 @@ fn main()'), {
    header: '@@ -1,3 +1,4 @@ fn main()',
    oldStart: 1,
    oldLines: 3,
    newStart: 1,
    newLines: 4,
  })
  assert.deepEqual(parseHunkHeader('@@ -5 +9 @@'), {
    header: '@@ -5 +9 @@',
    oldStart: 5,
    oldLines: 1,
    newStart: 9,
    newLines: 1,
  })
  assert.equal(parseHunkHeader('not a hunk'), null)
})

test('parseUnifiedDiff extracts files, statuses, hunks and line numbers', () => {
  const { files } = parseUnifiedDiff(SAMPLE)
  assert.equal(files.length, 3)

  const added = files[0]
  assert.equal(added.status, 'added')
  assert.equal(added.path, 'new.txt')
  assert.equal(added.oldPath, null)
  assert.equal(added.additions, 1)
  assert.equal(added.deletions, 0)
  assert.equal(added.hunks[0].lines[0].type, 'add')
  assert.equal(added.hunks[0].lines[0].newLine, 1)

  const renamed = files[1]
  assert.equal(renamed.status, 'renamed')
  assert.equal(renamed.oldPath, 'old.txt')
  assert.equal(renamed.newPath, 'newer.txt')
  assert.equal(renamed.path, 'newer.txt')
  assert.equal(renamed.additions, 2)
  assert.equal(renamed.deletions, 1)
  const hunk = renamed.hunks[0]
  assert.deepEqual([hunk.oldStart, hunk.oldLines, hunk.newStart, hunk.newLines], [1, 3, 1, 4])
  assert.deepEqual(hunk.lines.map((line) => line.type), ['context', 'remove', 'add', 'context', 'add'])
  assert.equal(hunk.lines[1].content, 'two')
  assert.equal(hunk.lines[1].oldLine, 2)
  assert.equal(hunk.lines[2].content, 'TWO')
  assert.equal(hunk.lines[2].newLine, 2)

  const deleted = files[2]
  assert.equal(deleted.status, 'deleted')
  assert.equal(deleted.path, 'gone.txt')
  assert.equal(deleted.newPath, null)
  assert.equal(deleted.deletions, 1)
  assert.deepEqual(diffStats(files), { additions: 3, deletions: 2 })
})

test('parseUnifiedDiff handles plain diffs, binary markers and truncated hunks', () => {
  const plain = parseUnifiedDiff('--- a/a.txt\n+++ b/a.txt\n@@ -1 +1 @@\n-old\n+new\n')
  assert.equal(plain.files.length, 1)
  assert.equal(plain.files[0].path, 'a.txt')
  assert.equal(plain.files[0].hunks[0].lines.length, 2)

  const binary = parseUnifiedDiff('diff --git a/img.png b/img.png\nBinary files a/img.png and b/img.png differ\n')
  assert.equal(binary.files.length, 1)
  assert.equal(binary.files[0].binary, true)
  assert.equal(binary.files[0].path, 'img.png')

  const truncated = parseUnifiedDiff('diff --git a/a.txt b/a.txt\n--- a/a.txt\n+++ b/a.txt\n@@ -1,3 +1,3 @@\n one\n-two\n')
  assert.equal(truncated.files.length, 1)
  assert.equal(truncated.files[0].hunks[0].lines.length, 2)
  assert.equal(truncated.files[0].deletions, 1)
})

test('buildSplitRows aligns removed and added lines in change blocks', () => {
  const { files } = parseUnifiedDiff(SAMPLE)
  const rows = buildSplitRows(files[1].hunks[0])
  assert.deepEqual(rows, [
    { type: 'context', left: { line: 1, content: 'one' }, right: { line: 1, content: 'one' } },
    { type: 'replace', left: { line: 2, content: 'two' }, right: { line: 2, content: 'TWO' } },
    { type: 'context', left: { line: 3, content: 'three' }, right: { line: 3, content: 'three' } },
    { type: 'add', left: null, right: { line: 4, content: 'four' } },
  ])
})
