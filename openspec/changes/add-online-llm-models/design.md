# Design

## Context

当前 ActForce 只有一条进程级 LLM 配置：`chat.rs` 从 `LLM_BASE_URL` / `LLM_API_KEY` / `LLM_MODEL` 构造 `LLMConfig`，QuickPI 适配层 `quickpi/src/provider.rs` 也只从环境变量构造一个 OpenAI-compatible provider。`conversations` 已经用 `agent_backend` 做会话级引擎快照，但没有模型字段。

前端已有会话列表、共享 WebSocket、Composer 与设置页。本变更沿用这些结构，不引入新的运行时或新的前端框架。

约束：

- 只做在线模型，不涉及 LangPower、本地推理进程或本地模型文件。
- SQLite 是唯一配置源；`LLM_*` 仅作为没有数据库模型时的回退。
- 模型管理仅管理员可写；普通用户只能读取启用模型目录。
- 首版运行时支持 `openai-completions`、`openai-responses`、`anthropic-messages`。Google/Bedrock 原生协议需要新的 provider adapter，暂不暴露给 UI。
- AgentCore 后端仍只支持 OpenAI-compatible `/chat/completions`；默认 QuickPI 后端承担多协议模型。

## Goals / Non-Goals

**Goals:**

- 用两张表表达 provider 与 model，完整覆盖 pi-star 模型列表的常用字段。
- 每个会话保存自己的模型，并在 Composer 内可切换。
- 模型解析、缓存失效、回退行为确定且可测试。
- API Key 只写不读，普通用户目录不泄露连接信息。
- 没有数据库模型时保持现有环境变量部署可用。

**Non-Goals:**

- OAuth provider 登录、models.dev 或任何在线模型目录服务。
- 自动发现 provider 的最新模型列表；内置预设只是可编辑的起点。
- 本地推理服务与 LangPower 状态。
- 每轮请求级别的临时模型覆盖；模型以会话为单位。
- 模型级并发配额、计费、用量统计。
- Google/Bedrock/Azure 原生协议适配（Azure 可通过 OpenAI-compatible Base URL 与 headers 使用）。

## Decisions

### 1. 两张表，不用 JSON 配置大字段

`llm_providers` 保存连接与认证，`llm_models` 保存模型与覆盖项。列表要按 provider 分组、逐模型启停/设默认/排序，单表 JSON 会让这些操作退化为整块读写，也无法用唯一索引保证“全局只有一个默认模型”。

```sql
CREATE TABLE IF NOT EXISTS llm_providers (
    id            TEXT PRIMARY KEY,
    name          TEXT NOT NULL,
    api           TEXT NOT NULL DEFAULT 'openai-completions',
    base_url      TEXT NOT NULL,
    api_key       TEXT,
    headers_json  TEXT NOT NULL DEFAULT '{}',
    compat_json   TEXT NOT NULL DEFAULT '{}',
    is_enabled    INTEGER NOT NULL DEFAULT 1 CHECK (is_enabled IN (0, 1)),
    sort_order    INTEGER NOT NULL DEFAULT 0,
    created_by    TEXT,
    updated_by    TEXT,
    created_at    DATETIME DEFAULT CURRENT_TIMESTAMP,
    updated_at    DATETIME DEFAULT CURRENT_TIMESTAMP
);

CREATE UNIQUE INDEX IF NOT EXISTS ux_llm_providers_name
    ON llm_providers(name COLLATE NOCASE);

CREATE TABLE IF NOT EXISTS llm_models (
    id                      TEXT PRIMARY KEY,
    provider_id             TEXT NOT NULL REFERENCES llm_providers(id) ON DELETE CASCADE,
    model_id                TEXT NOT NULL,
    name                    TEXT,
    api                     TEXT,
    base_url                TEXT,
    reasoning               INTEGER NOT NULL DEFAULT 0 CHECK (reasoning IN (0, 1)),
    input_json              TEXT NOT NULL DEFAULT '["text"]',
    input_limits_json       TEXT,
    context_window          INTEGER,
    max_tokens              INTEGER,
    cost_input              REAL CHECK (cost_input IS NULL OR cost_input >= 0),
    cost_output             REAL CHECK (cost_output IS NULL OR cost_output >= 0),
    cost_cache_read         REAL CHECK (cost_cache_read IS NULL OR cost_cache_read >= 0),
    cost_cache_write        REAL CHECK (cost_cache_write IS NULL OR cost_cache_write >= 0),
    cost_tiers_json         TEXT,
    headers_json            TEXT,
    compat_json             TEXT,
    thinking_level_map_json TEXT,
    is_enabled              INTEGER NOT NULL DEFAULT 1 CHECK (is_enabled IN (0, 1)),
    is_default              INTEGER NOT NULL DEFAULT 0 CHECK (is_default IN (0, 1)),
    sort_order              INTEGER NOT NULL DEFAULT 0,
    created_by              TEXT,
    updated_by              TEXT,
    created_at              DATETIME DEFAULT CURRENT_TIMESTAMP,
    updated_at              DATETIME DEFAULT CURRENT_TIMESTAMP,
    UNIQUE (provider_id, model_id)
);

CREATE UNIQUE INDEX IF NOT EXISTS ux_llm_models_default
    ON llm_models(is_default) WHERE is_default = 1;

CREATE INDEX IF NOT EXISTS ix_llm_models_provider
    ON llm_models(provider_id, sort_order);
```

`model_id` 是上游 ID，`name` 是显示名；成本单位为每百万 token 的美元。`is_enabled` 承担 pi-star `enabledModels` 的简化职责，首版不做 glob 白名单。

### 1b. 内置离线 Provider 预设

添加 provider 时，UI 先展示编译进二进制的常用 provider 预设；选择后填入
`name`、`api`、`base_url` 和一组常用模型，管理员只需补 API Key 再保存。
预设不发起网络请求，也不依赖 models.dev、pi-star 运行时或任何外部目录。

预设只作为起点：每个字段仍可编辑，保存时仍走正常的 provider/model 校验。
它和“从上游 `/models` 发现模型”不同——后者需要管理员明确点击并访问自己配置的
provider，前者完全离线。

### 2. 会话模型引用模型内部 ID

```sql
ALTER TABLE conversations
    ADD COLUMN llm_model_id TEXT REFERENCES llm_models(id) ON DELETE SET NULL;

CREATE INDEX IF NOT EXISTS ix_conversations_llm_model_id
    ON conversations(llm_model_id);
```

- 使用内部 UUID 而不是 `provider/model` 字符串，provider 改名或模型 ID 调整不会破坏会话引用。
- 删除模型或 provider 时由 `ON DELETE SET NULL` 清空会话引用；SQLite 连接必须启用 `foreign_keys`。
- 新会话：`request.llm_model_id` 优先；否则当前默认模型；否则 `NULL`。
- 旧会话：`NULL`，解析时走默认模型或环境变量。

### 3. 管理接口与用户目录分离

管理员接口：

```text
GET    /api/llm/providers                  # 含 models 树
POST   /api/llm/providers
PATCH  /api/llm/providers/{id}
DELETE /api/llm/providers/{id}
POST   /api/llm/providers/{id}/test
POST   /api/llm/providers/{id}/discover
POST   /api/llm/providers/{id}/models/import
POST   /api/llm/providers/{id}/models
PATCH  /api/llm/models/{id}
DELETE /api/llm/models/{id}
POST   /api/llm/models/{id}/test
POST   /api/llm/models/{id}/default
```

普通用户接口：

```text
GET /api/llm/catalog
```

`catalog` 只返回启用 provider 下的启用模型：

```json
{
  "providers": [
    {
      "id": "uuid",
      "name": "OpenAI",
      "models": [
        {
          "id": "uuid",
          "model_id": "gpt-4.1",
          "name": "GPT-4.1",
          "context_window": 1047576,
          "max_tokens": 32768,
          "reasoning": false,
          "input": ["text", "image"],
          "is_default": true
        }
      ]
    }
  ]
}
```

不返回 `base_url`、`headers`、`api_key` 或 provider `compat`。

### 4. 密钥只写不读

- 数据库列 `api_key TEXT` 首版与 pi-star 的 `models.json` 风险同级；文件权限由数据目录控制。
- 详情返回 `api_key_set` 与前四位/末四位提示，不返回明文。
- PATCH 三态：字段缺省保持、空字符串清除、非空替换。
- 测试、发现与运行时在服务端读取明文；错误信息只包含状态码与可读原因。
- 若后续要求静态加密，替换为 `api_key_ciphertext` + 本地密钥，不影响上层 API。

### 5. 运行时解析优先级

新增 `resolve_model(pool, conversation_id)`：

```text
1. conversations.llm_model_id
   且 model.is_enabled = 1
   且 provider.is_enabled = 1
2. llm_models.is_default = 1
   且 model/provider 均启用
3. 第一个启用模型（provider.sort_order, model.sort_order）
4. 环境变量 LLM_BASE_URL / LLM_API_KEY / LLM_MODEL
5. 返回 no_model_configured
```

解析结果：

```text
ResolvedModel {
  model_row_id, provider_name, model_id, display_name,
  api, base_url, api_key, headers, compat,
  reasoning, input, context_window, max_tokens, ...
  fingerprint
}
```

`fingerprint` 由 provider 与 model 的所有运行相关字段计算（含密钥哈希，不落日志）。会话缓存用它判断配置是否变化。

### 6. QuickPI provider factory

把 `ModelConfig` 扩展为从 `ResolvedModel` 构造，而不是只读环境变量：

```text
openai-completions -> OpenAiCompletionsProvider
openai-responses   -> OpenAiResponsesProvider
anthropic-messages -> AnthropicProvider
```

每个会话只装载一个 provider，继续使用固定内部 provider id `actforce`，避免历史消息与 provider 注册表不一致。`Model` 的 `base_url`、`headers`、`reasoning`、`input`、`context_window`、`max_tokens`、`compat` 从数据库字段填充。未实现的 `api` 在保存时拒绝，不在运行时报“未知协议”。

`agent-core` 路径只接受 `openai-completions`；若会话使用 AgentCore 且解析到其他协议，返回明确错误，提示切换到 QuickPI 或改选模型。

### 7. 会话缓存失效

`QuickPiSession` 增加 `model_fingerprint`：

- 每次发送前解析模型并计算 fingerprint。
- 缓存存在且 fingerprint 相同：复用。
- fingerprint 不同或缓存不存在：调用 `QuickPiManager::remove`，用 SQLite 历史重建。
- 任务运行中不重建；模型切换接口直接返回 409。
- 历史消息仍由 `get_messages_by_conversation` 读取，重建不丢消息。

### 8. 会话 API

`POST /api/chat/conversations`：

```json
{ "title": "可选", "llm_model_id": "可选" }
```

`PATCH /api/chat/conversations/{id}` 改为 JSON body：

```json
{ "title": "可选", "llm_model_id": "可选" }
```

保留现有 query `title` 兼容路径一个版本。更新模型时检查：

- 会话存在且属于当前 identity。
- 模型与 provider 启用。
- 会话未运行。
- 失败返回 400/409，不修改。

`ConversationResponse` 增加：

```json
{
  "llm_model_id": "请求模型或 null",
  "effective_model_id": "实际生效模型或 null",
  "effective_model_name": "实际生效显示名或 null",
  "model_fallback": false
}
```

`model_fallback` 仅在请求模型不可用且解析到其他模型时为 `true`。

### 9. 前端模型管理

`AdminPage` 增加 `models` 分区，路由 `/settings/admin/models`。页面采用主从布局：

```text
左：Provider 列表
     ├─ Model A     [默认] [T]
     ├─ Model B
     └─ + Model
    + Add Provider

右：Provider 或 Model 详情
     连接、密钥、协议、Headers
     模型 ID、显示名、能力、上下文、成本、覆盖项
     [Test] [Discover] [Delete] [Set default]
```

- Provider 行显示名称、模型数、启用状态。
- Model 行显示显示名、模型 ID、默认标记、reasoning `T` 标记、启用状态。
- 新增 provider 使用弹窗；新增模型可直接在详情面板创建。
- 发现模型使用弹窗，展示 `/models` 结果、过滤、全选当前结果、跳过已存在。
- 排序首版用 `sort_order` 的上下移动；拖拽可作为后续增强。

### 10. 前端会话模型选择

Composer 底部左侧增加紧凑模型选择器：

```text
[📎] [模型名 ▾]                        [发送]
```

- 触发器显示当前生效模型名；没有模型时显示“未配置模型”。
- 菜单按 provider 分组，当前项打勾，停用项不出现。
- 会话运行中禁用。
- 已有会话选择后调用 PATCH；成功后更新 thread store。
- 新会话尚未创建时，选择保存在 ChatPage/ChatThread 本地，创建会话时放进 `llm_model_id`。
- 若 `model_fallback` 为真，触发器旁显示“原模型不可用”提示，菜单显示实际生效模型。
- 没有模型且无环境变量回退时，发送按钮保持可用但发送后返回明确错误；管理员可跳转设置页。

### 11. 兼容与迁移

- 迁移只新增表和列，不改旧表数据。
- 旧会话 `llm_model_id = NULL`，第一次发送按默认/环境变量解析，行为与变更前一致。
- 没有 `LLM_*` 且没有数据库模型时，聊天返回可读错误；不再静默发起 `default` 模型请求。
- 回滚：删除 `llm_model_id`、删除两张表；前端回退到环境变量配置。

## Risks / Trade-offs

- **[API Key 明文落库]** → 数据目录权限 + 只写不读 + 日志脱敏；后续可替换为加密列。
- **[模型切换导致缓存重建]** → 重建前确认未运行，历史从 SQLite 重读；测试覆盖切换后上下文不丢。
- **[多协议 provider 差异]** → 首版只允许已实现的三类 `api`，保存时校验；Google/Bedrock 不进入 UI。
- **[默认模型被禁用]** → 清除默认标记，解析按第一个启用模型回退，响应带 `model_fallback`。
- **[管理员误删 provider]** → 级联删除模型，会话引用置空；删除前要求确认，并显示受影响模型数。
- **[模型目录请求频繁]** → 前端在聊天页加载一次并缓存；管理端写操作后失效缓存。
- **[AgentCore 协议限制]** → 非 OpenAI-compatible 模型在 AgentCore 会话上返回明确错误，不静默降级。

## Migration Plan

1. 增加 `0003_online_llm.up.sql` / `.down.sql`，在 `database.rs` 启用 SQLite `foreign_keys`。
2. 先落 store 与只读 catalog，再落管理 CRUD；此时不影响现有聊天。
3. 接入运行时解析与 QuickPI provider factory；保留 `LLM_*` 回退。
4. 增加会话 `llm_model_id` 的创建/更新/响应字段。
5. 上线管理页与会话选择器；先只读展示，再开放写操作。
6. 烟测：新建会话、切换模型、删除模型、禁用 provider、无模型错误、旧会话读取。

## Open Questions

无。首版范围与回退语义已在本设计与 specs 中确定。
