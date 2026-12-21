// Provider logos derived from @lobehub/icons via pi-star's provider-icons.svg.
// See public/provider-icons.svg for the bundled icon sprites and license.

const PROVIDER_ICONS = {
  anthropic: { symbol: 'anthropic', color: false },
  openai: { symbol: 'openai', color: false },
  'openai-codex': { symbol: 'openai', color: false },
  google: { symbol: 'google', color: true },
  'google-vertex': { symbol: 'google', color: true },
  'google-ai-ultra': { symbol: 'google', color: true },
  'ant-ling': { symbol: 'antgroup', color: true },
  deepseek: { symbol: 'deepseek', color: true },
  groq: { symbol: 'groq', color: false },
  mistral: { symbol: 'mistral', color: true },
  moonshotai: { symbol: 'moonshot', color: false },
  'moonshotai-cn': { symbol: 'moonshot', color: false },
  minimax: { symbol: 'minimax', color: true },
  'minimax-cn': { symbol: 'minimax', color: true },
  fireworks: { symbol: 'fireworks', color: true },
  huggingface: { symbol: 'huggingface', color: true },
  cerebras: { symbol: 'cerebras', color: true },
  openrouter: { symbol: 'openrouter', color: false },
  xai: { symbol: 'xai', color: false },
  'cloudflare-ai-gateway': { symbol: 'cloudflare', color: true },
  'cloudflare-workers-ai': { symbol: 'cloudflare', color: true },
  'vercel-ai-gateway': { symbol: 'vercel', color: false },
  'github-copilot': { symbol: 'githubcopilot', color: false },
  'amazon-bedrock': { symbol: 'aws', color: true },
  azure: { symbol: 'azure', color: true },
  'kimi-coding': { symbol: 'kimi', color: true },
  nvidia: { symbol: 'nvidia', color: true },
  opencode: { symbol: 'opencode', color: false },
  'opencode-go': { symbol: 'opencode', color: false },
  qwen: { symbol: 'qwen', color: true },
  'qwen-token-plan': { symbol: 'qwen', color: true },
  'qwen-token-plan-cn': { symbol: 'qwen', color: true },
  'qwen-token-plan-individual': { symbol: 'qwen', color: true },
  'qwen-token-plan-individual-cn': { symbol: 'qwen', color: true },
  'xiaomi-token-plan-ams': { symbol: 'xiaomimimo', color: false },
  'xiaomi-token-plan-cn': { symbol: 'xiaomimimo', color: false },
  'xiaomi-token-plan-sgp': { symbol: 'xiaomimimo', color: false },
  xiaomi: { symbol: 'xiaomimimo', color: false },
  zai: { symbol: 'zai', color: false },
  'zai-coding-cn': { symbol: 'zai', color: false },
  together: { symbol: 'together', color: true },
  grok: { symbol: 'grok', color: false },
  zhipu: { symbol: 'zhipu', color: true },
  cohere: { symbol: 'cohere', color: true },
  perplexity: { symbol: 'perplexity', color: true },
}

function providerInitials(name, id) {
  const source = (name || id || '').trim()
  const parts = source.split(/[\s_/-]+/).filter(Boolean)
  if (parts.length >= 2) return parts.slice(0, 2).map((part) => part[0]).join('').toUpperCase()
  return source.slice(0, 2).toUpperCase()
}

export function ProviderIcon({ id, name, size = 20, className = '' }) {
  const key = (id || '').toLowerCase()
  const icon = PROVIDER_ICONS[key]
  if (icon) {
    return (
      <svg
        aria-hidden="true"
        width={size}
        height={size}
        viewBox="0 0 24 24"
        fill={icon.color ? undefined : 'currentColor'}
        className={`shrink-0 text-muted-foreground ${className}`}
      >
        <use href={`/provider-icons.svg#${icon.symbol}`} />
      </svg>
    )
  }
  const label = providerInitials(name, id)
  return (
    <span
      aria-hidden="true"
      className={`inline-flex shrink-0 items-center justify-center rounded-md border border-border bg-surface-2 font-semibold text-muted-foreground ${className}`}
      style={{ width: size, height: size, fontSize: Math.max(8, Math.floor(size * 0.36)) }}
    >
      {label}
    </span>
  )
}
