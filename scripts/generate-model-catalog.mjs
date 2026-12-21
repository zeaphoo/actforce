#!/usr/bin/env node
/**
 * Build `crates/actforce-core/assets/model-catalog.json`: the offline model
 * catalog ActForce ships with (provider presets, model search and auto-fill).
 *
 * The source is pi-star's bundled pi-ai catalog. Only providers/models that do
 * not need an API protocol ActForce implements are kept; every model keeps its
 * own protocol/base URL because a gateway may mix them (OpenRouter, Vercel).
 *
 *   node scripts/generate-model-catalog.mjs
 *   node scripts/generate-model-catalog.mjs --source /path/to/pi-model-catalog.json
 *   node scripts/generate-model-catalog.mjs --check
 */

import { existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const args = process.argv.slice(2);
const check = args.includes("--check");
const argValue = (name, fallback) => {
  const index = args.indexOf(`--${name}`);
  return index >= 0 && args[index + 1] ? args[index + 1] : fallback;
};

const SOURCE = resolve(argValue(
  "source",
  resolve(root, "../../pi-star/pi-star/crates/pi-star-core/assets/pi-model-catalog.json"),
));
const OUT = resolve(argValue("out", resolve(root, "crates/actforce-core/assets/model-catalog.json")));

const SUPPORTED_APIS = new Set(["openai-completions", "openai-responses", "anthropic-messages"]);

const PROVIDER_NAMES = {
  "amazon-bedrock": "Amazon Bedrock",
  "ant-ling": "Ant Ling",
  "anthropic": "Anthropic",
  "azure": "Azure OpenAI",
  "baseten": "Baseten",
  "cerebras": "Cerebras",
  "cloudflare-ai-gateway": "Cloudflare AI Gateway",
  "cloudflare-workers-ai": "Cloudflare Workers AI",
  "deepseek": "DeepSeek",
  "fireworks": "Fireworks AI",
  "github-copilot": "GitHub Copilot",
  "google": "Google",
  "google-ai-ultra": "Google AI Ultra",
  "google-vertex": "Google Vertex",
  "groq": "Groq",
  "huggingface": "Hugging Face",
  "kimi-coding": "Kimi Coding",
  "meta": "Meta",
  "minimax": "MiniMax",
  "minimax-cn": "MiniMax (CN)",
  "mistral": "Mistral",
  "moonshotai": "Moonshot AI",
  "moonshotai-cn": "Moonshot AI (CN)",
  "nvidia": "NVIDIA",
  "openai": "OpenAI",
  "openai-codex": "OpenAI Codex",
  "opencode": "OpenCode",
  "opencode-go": "OpenCode Go",
  "openrouter": "OpenRouter",
  "qwen-token-plan": "Qwen Token Plan",
  "qwen-token-plan-cn": "Qwen Token Plan (CN)",
  "qwen-token-plan-individual": "Qwen Token Plan Individual",
  "qwen-token-plan-individual-cn": "Qwen Token Plan Individual (CN)",
  "radius": "Radius",
  "together": "Together AI",
  "vercel-ai-gateway": "Vercel AI Gateway",
  "xai": "xAI",
  "xiaomi": "Xiaomi",
  "xiaomi-token-plan-ams": "Xiaomi Token Plan (AMS)",
  "xiaomi-token-plan-cn": "Xiaomi Token Plan (CN)",
  "xiaomi-token-plan-sgp": "Xiaomi Token Plan (SGP)",
  "zai": "Z.AI",
  "zai-coding-cn": "Z.AI Coding (CN)",
};

function positiveInt(value) {
  return typeof value === "number" && Number.isSafeInteger(value) && value > 0 ? value : undefined;
}

function numberOrUndefined(value) {
  return typeof value === "number" && Number.isFinite(value) && value >= 0 ? value : undefined;
}

function normalizeModel(entry) {
  const id = typeof entry.id === "string" ? entry.id.trim() : "";
  const api = entry.api;
  const baseUrl = typeof entry.baseUrl === "string" ? entry.baseUrl.trim() : "";
  if (!id || !SUPPORTED_APIS.has(api) || !baseUrl) return null;

  const model = {
    model_id: id,
    name: (typeof entry.name === "string" && entry.name.trim()) || id,
    api,
    base_url: baseUrl,
    reasoning: entry.reasoning === true,
    input: Array.isArray(entry.input)
      ? [...new Set(entry.input
        .filter((value) => typeof value === "string")
        .map((value) => value.trim().toLowerCase())
        .filter((value) => value === "text" || value === "image"))]
      : ["text"],
  };
  if (model.input.length === 0) model.input = ["text"];

  const contextWindow = positiveInt(entry.contextWindow);
  const maxTokens = positiveInt(entry.maxTokens);
  if (contextWindow) model.context_window = contextWindow;
  if (maxTokens) model.max_tokens = maxTokens;

  if (entry.cost && typeof entry.cost === "object") {
    const input = numberOrUndefined(entry.cost.input);
    const output = numberOrUndefined(entry.cost.output);
    if (input !== undefined && output !== undefined) {
      model.cost = {
        input,
        output,
        cacheRead: numberOrUndefined(entry.cost.cacheRead) ?? 0,
        cacheWrite: numberOrUndefined(entry.cost.cacheWrite) ?? 0,
      };
    }
    if (Array.isArray(entry.cost.tiers) && entry.cost.tiers.length > 0) {
      model.cost_tiers = entry.cost.tiers;
    }
  }
  if (entry.thinkingLevelMap && typeof entry.thinkingLevelMap === "object") {
    model.thinking_level_map = entry.thinkingLevelMap;
  }
  if (entry.compat && typeof entry.compat === "object") {
    model.compat = entry.compat;
  }
  return model;
}

function mode(values) {
  const counts = new Map();
  for (const value of values) counts.set(value, (counts.get(value) ?? 0) + 1);
  return [...counts.entries()].sort((a, b) => b[1] - a[1])[0]?.[0] ?? "";
}

const source = JSON.parse(readFileSync(SOURCE, "utf8"));
const providers = [];
for (const [providerId, entries] of Object.entries(source.providers ?? {})) {
  const seen = new Set();
  const models = [];
  for (const entry of Array.isArray(entries) ? entries : []) {
    const model = normalizeModel(entry);
    if (!model || seen.has(model.model_id)) continue;
    seen.add(model.model_id);
    models.push(model);
  }
  if (models.length === 0) continue;
  providers.push({
    id: providerId,
    name: PROVIDER_NAMES[providerId] ?? providerId,
    api: mode(models.map((model) => model.api)),
    base_url: mode(models.map((model) => model.base_url)),
    models,
  });
}
providers.sort((a, b) => b.models.length - a.models.length || a.name.localeCompare(b.name));

const payload = JSON.stringify({ providers }) + "\n";
if (check) {
  const current = existsSync(OUT) ? readFileSync(OUT, "utf8") : "";
  if (current !== payload) {
    console.error(`${OUT} is stale; regenerate with node scripts/generate-model-catalog.mjs`);
    process.exit(1);
  }
  console.log("Model catalog is up to date.");
  process.exit(0);
}

mkdirSync(dirname(OUT), { recursive: true });
writeFileSync(OUT, payload);
const modelCount = providers.reduce((sum, provider) => sum + provider.models.length, 0);
console.log(
  `Wrote ${OUT}: ${providers.length} providers, ${modelCount} models, ${(payload.length / 1024).toFixed(0)} KB.`,
);
