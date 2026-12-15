import { useContext, useMemo, createContext } from 'react'
import ReactMarkdown from 'react-markdown'
import remarkGfm from 'remark-gfm'
import { PrismLight as SyntaxHighlighter } from 'react-syntax-highlighter'

// Token-driven theme so code blocks follow the host app's light/dark palette.
const codeTheme = {
  'code[class*="language-"]': {
    color: 'hsl(var(--foreground, 30 8% 11%))',
    background: 'none',
    fontFamily: 'var(--font-mono, ui-monospace, monospace)',
    fontSize: '0.86em',
    lineHeight: 1.65,
    direction: 'ltr',
    textAlign: 'left',
    whiteSpace: 'pre',
    wordSpacing: 'normal',
    wordBreak: 'normal',
    tabSize: 2,
    hyphens: 'none',
  },
  'pre[class*="language-"]': {
    color: 'hsl(var(--foreground, 30 8% 11%))',
    background: 'transparent',
    fontFamily: 'var(--font-mono, ui-monospace, monospace)',
    fontSize: '0.86em',
    lineHeight: 1.65,
    padding: '12px 14px',
    margin: 0,
    overflow: 'auto',
    tabSize: 2,
  },
  comment: { color: 'hsl(var(--syntax-comment, 30 5% 48%))', fontStyle: 'italic' },
  prolog: { color: 'hsl(var(--syntax-comment, 30 5% 48%))' },
  doctype: { color: 'hsl(var(--syntax-comment, 30 5% 48%))' },
  cdata: { color: 'hsl(var(--syntax-comment, 30 5% 48%))' },
  punctuation: { color: 'hsl(var(--syntax-punctuation, 30 5% 50%))' },
  namespace: { opacity: 0.8 },
  property: { color: 'hsl(var(--syntax-builtin, 200 60% 36%))' },
  tag: { color: 'hsl(var(--syntax-keyword, 12 55% 42%))' },
  constant: { color: 'hsl(var(--syntax-number, 205 55% 38%))' },
  symbol: { color: 'hsl(var(--syntax-number, 205 55% 38%))' },
  deleted: { color: 'hsl(var(--destructive, 3 71% 41%))' },
  boolean: { color: 'hsl(var(--syntax-number, 205 55% 38%))' },
  number: { color: 'hsl(var(--syntax-number, 205 55% 38%))' },
  selector: { color: 'hsl(var(--syntax-string, 152 45% 30%))' },
  'attr-name': { color: 'hsl(var(--syntax-type, 35 70% 34%))' },
  string: { color: 'hsl(var(--syntax-string, 152 45% 30%))' },
  char: { color: 'hsl(var(--syntax-string, 152 45% 30%))' },
  builtin: { color: 'hsl(var(--syntax-builtin, 200 60% 36%))' },
  inserted: { color: 'hsl(var(--syntax-string, 152 45% 30%))' },
  operator: { color: 'hsl(var(--syntax-punctuation, 30 5% 50%))' },
  entity: { color: 'hsl(var(--syntax-builtin, 200 60% 36%))' },
  url: { color: 'hsl(var(--syntax-builtin, 200 60% 36%))' },
  atrule: { color: 'hsl(var(--syntax-keyword, 12 55% 42%))' },
  'attr-value': { color: 'hsl(var(--syntax-string, 152 45% 30%))' },
  keyword: { color: 'hsl(var(--syntax-keyword, 12 55% 42%))' },
  function: { color: 'hsl(var(--syntax-function, 262 38% 46%))' },
  'class-name': { color: 'hsl(var(--syntax-type, 35 70% 34%))' },
  regex: { color: 'hsl(var(--syntax-string, 152 45% 30%))' },
  important: { color: 'hsl(var(--destructive, 3 71% 41%))', fontWeight: 600 },
  variable: { color: 'hsl(var(--syntax-builtin, 200 60% 36%))' },
}
import langBash from 'react-syntax-highlighter/dist/esm/languages/prism/bash'
import langCss from 'react-syntax-highlighter/dist/esm/languages/prism/css'
import langGo from 'react-syntax-highlighter/dist/esm/languages/prism/go'
import langJava from 'react-syntax-highlighter/dist/esm/languages/prism/java'
import langJavascript from 'react-syntax-highlighter/dist/esm/languages/prism/javascript'
import langJson from 'react-syntax-highlighter/dist/esm/languages/prism/json'
import langJsx from 'react-syntax-highlighter/dist/esm/languages/prism/jsx'
import langMarkdown from 'react-syntax-highlighter/dist/esm/languages/prism/markdown'
import langPython from 'react-syntax-highlighter/dist/esm/languages/prism/python'
import langRust from 'react-syntax-highlighter/dist/esm/languages/prism/rust'
import langSql from 'react-syntax-highlighter/dist/esm/languages/prism/sql'
import langTsx from 'react-syntax-highlighter/dist/esm/languages/prism/tsx'
import langTypescript from 'react-syntax-highlighter/dist/esm/languages/prism/typescript'
import langYaml from 'react-syntax-highlighter/dist/esm/languages/prism/yaml'

import { MessagePartContext } from '../runtime/context.js'
import { useAuiState } from '../state/useAuiState.js'
import { useSmoothText } from './useSmoothText.js'

// Register only the languages we actually render in chat. Registering Prism's
// full language set pulls hundreds of KB into the first screen.
for (const [name, language] of Object.entries({
  bash: langBash,
  css: langCss,
  go: langGo,
  java: langJava,
  javascript: langJavascript,
  json: langJson,
  jsx: langJsx,
  markdown: langMarkdown,
  python: langPython,
  rust: langRust,
  sql: langSql,
  tsx: langTsx,
  typescript: langTypescript,
  yaml: langYaml,
})) {
  SyntaxHighlighter.registerLanguage(name, language)
}
SyntaxHighlighter.registerLanguage('js', langJavascript)
SyntaxHighlighter.registerLanguage('ts', langTypescript)
SyntaxHighlighter.registerLanguage('sh', langBash)
SyntaxHighlighter.registerLanguage('yml', langYaml)

// Context to pass pre props from PreOverride to CodeBlock (like assistant-ui)
const PreContext = createContext(null)

/**
 * Renders the current text part as GitHub-flavored markdown with optional
 * syntax highlighting and smooth streaming.
 *
 * Props:
 *   components        — per-element overrides forwarded to react-markdown
 *   remarkPlugins     — override default `[remarkGfm]`
 *   highlight         — enable syntax highlighting (default true).
 *                       Remember to import '@actforce/chat-ui/markdown.css' for the theme.
 *   smooth            — animate character-by-character while the message is streaming
 *                       (default true). Pass `false` to disable or a number to set
 *                       characters/second.
 *   className         — passed to the rendered markdown root
 */
export function MarkdownTextPrimitive({
  components,
  remarkPlugins,
  highlight = true,
  smooth = true,
  className,
}) {
  const part = useContext(MessagePartContext)
  const raw = part?.type === 'text' ? part.text || '' : ''

  // Only animate while the surrounding message is actively streaming.
  const isRunning = useAuiState((s) => s.message?.status?.type === 'running')
  const smoothEnabled = !!smooth && isRunning
  const charsPerSecond = typeof smooth === 'number' ? smooth : 120
  const text = useSmoothText(raw, { enabled: smoothEnabled, charsPerSecond })

  const plugins = useMemo(() => {
    const r = remarkPlugins ?? [remarkGfm]
    return { r }
  }, [remarkPlugins])

  // Code block component with syntax highlighting (like assistant-ui CodeOverride)
  const CodeBlock = useMemo(() => {
    if (!highlight) return undefined
    
    return ({ node, inline, className, children, ...props }) => {
      // Check if we're inside a code block (from PreOverride context)
      const preProps = useContext(PreContext)
      const isCodeBlock = preProps !== null
      
      // If not in a code block context, render as inline code
      if (!isCodeBlock) {
        return (
          <code className={className} {...props}>
            {children}
          </code>
        )
      }
      
      const match = /language-(\w+)/.exec(className || '')
      const language = match ? match[1] : 'text'
      const code = String(children).replace(/\n$/, '')
      
      // Render SyntaxHighlighter with the Pre component from context
      // This ensures <pre> is rendered at the correct DOM level, not inside <p>
      return (
        <SyntaxHighlighter
          style={codeTheme}
          language={language}
          PreTag={({ children: preChildren, ...preProps }) => (
            <pre {...preProps}>{preChildren}</pre>
          )}
          {...props}
        >
          {code}
        </SyntaxHighlighter>
      )
    }
  }, [highlight])

  return (
    <div className={className}>
      <ReactMarkdown
        remarkPlugins={plugins.r}
        components={{
          // PreOverride: provide context instead of rendering pre directly
          pre({ children, ...preProps }) {
            return (
              <PreContext.Provider value={preProps}>
                {children}
              </PreContext.Provider>
            )
          },
          code: CodeBlock,
          ...components,
        }}
        urlTransform={null}
      >
        {text}
      </ReactMarkdown>
    </div>
  )
}
MarkdownTextPrimitive.displayName = 'MarkdownTextPrimitive'

/**
 * Smooth text without markdown parsing. Useful as a drop-in `Text` component
 * when you only want the streaming animation.
 */
export function SmoothText({ smooth = true, className, as: Tag = 'span' }) {
  const part = useContext(MessagePartContext)
  const raw = part?.type === 'text' ? part.text || '' : ''
  const isRunning = useAuiState((s) => s.message?.status?.type === 'running')
  const enabled = !!smooth && isRunning
  const charsPerSecond = typeof smooth === 'number' ? smooth : 120
  const text = useSmoothText(raw, { enabled, charsPerSecond })
  return <Tag className={className}>{text}</Tag>
}
SmoothText.displayName = 'SmoothText'
