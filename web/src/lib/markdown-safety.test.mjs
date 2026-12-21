import assert from 'node:assert/strict'
import test from 'node:test'
import {
  MAX_MARKDOWN_CHARS,
  isExternalMarkdownUrl,
  sanitizeMarkdownUrl,
  shouldUsePlainText,
  splitLongTextChunks,
} from './markdown-safety.js'

test('sanitizes markdown urls but keeps safe links and image data urls', () => {
  assert.equal(sanitizeMarkdownUrl('https://example.com/a?b=1'), 'https://example.com/a?b=1')
  assert.equal(sanitizeMarkdownUrl('/api/sessions/x'), '/api/sessions/x')
  assert.equal(sanitizeMarkdownUrl('#section'), '#section')
  assert.equal(sanitizeMarkdownUrl('mailto:a@b.com'), 'mailto:a@b.com')
  assert.equal(sanitizeMarkdownUrl('javascript:alert(1)'), '')
  assert.equal(sanitizeMarkdownUrl('java\nscript:alert(1)'), '')
  assert.equal(sanitizeMarkdownUrl('data:text/html,<script>'), '')
  assert.equal(
    sanitizeMarkdownUrl('data:image/png;base64,iVBORw0KGgo=', 'image'),
    'data:image/png;base64,iVBORw0KGgo=',
  )
  assert.equal(sanitizeMarkdownUrl('data:image/svg+xml;base64,abc', 'image'), '')
  assert.equal(sanitizeMarkdownUrl('file:///etc/passwd'), '')
  assert.equal(sanitizeMarkdownUrl('https://example.com/a', 'image'), 'https://example.com/a')
  assert.equal(isExternalMarkdownUrl('https://example.com'), true)
  assert.equal(isExternalMarkdownUrl('//cdn.example.com/x'), true)
  assert.equal(isExternalMarkdownUrl('/local'), false)
})

test('long markdown detection and chunking avoid splitting surrogate pairs', () => {
  assert.equal(shouldUsePlainText('x'.repeat(MAX_MARKDOWN_CHARS)), false)
  assert.equal(shouldUsePlainText('x'.repeat(MAX_MARKDOWN_CHARS + 1)), true)
  const text = `${'line one\n'.repeat(300)}${'💡'.repeat(20)}`
  const chunks = splitLongTextChunks(text, 1024)
  assert.ok(chunks.length > 1)
  assert.equal(chunks.join(''), text)
  assert.ok(chunks.every((chunk) => chunk.length <= 1024))
  const chunksWithEmoji = splitLongTextChunks('💡'.repeat(100), 5)
  assert.equal(chunksWithEmoji.join(''), '💡'.repeat(100))
  assert.deepEqual(splitLongTextChunks('short', 100), ['short'])
  assert.deepEqual(splitLongTextChunks('', 100), [''])
})
