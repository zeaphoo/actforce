# 在线大模型

ActForce 的模型配置只面向**在线大模型服务**，不包含 LangPower、本地推理进程或本地模型部署。

## 配置入口

管理员进入：

```text
设置 → 系统管理 → 模型
```

页面按 provider 分组展示模型，支持：

- 新增/编辑/删除 provider
- 配置 Base URL、API Key、Headers、Compat
- 新增/编辑/删除模型
- 设置上下文窗口、最大输出、推理/图片能力与成本
- 从离线模型目录搜索、导入模型，或在模型表单中一键填充目录信息
- 从上游 `GET {base_url}/models` 发现并批量添加模型（自动识别上下文窗口、推理与图片能力）
- 测试 provider 或单个模型（页面内显示结果）
- 单个/批量启用或停用、设置全局默认模型
- 侧栏搜索、折叠 provider 模型列表、表格化 Headers 编辑、思考等级映射与图片大小限制

普通用户只会看到启用中的模型目录，看不到 API Key、认证头或 provider 连接配置。

## 内置离线模型目录

`crates/actforce-core/assets/model-catalog.json` 编译进应用，包含来自 pi-star / pi-ai 的
聊天模型目录（过滤到 ActForce 支持的三种协议），当前规模约 **35 个 provider / 1318 个模型**。
资产由 `scripts/generate-model-catalog.mjs` 生成，可用 `--check` 检查是否与源目录一致。

点击“添加服务”时，界面展示离线目录中的 provider（可搜索），选择后自动填入：

- Provider 名称
- 协议类型
- Base URL
- 模型数量；默认在保存 provider 时一并导入该服务的全部目录模型

目录中的每个模型会带上上下文窗口、最大输出、推理/图片能力、成本、思考等级映射、Compat 等元数据。
也可以在 Provider 详情点击「从离线目录导入」选择部分模型，或在模型表单里点击「从离线目录填充」按模型 ID 自动补全空白字段。

目录相关接口：

```text
GET  /api/llm/provider-presets          # 离线目录中的 provider 与模型（admin）
GET  /api/llm/model-catalog/search      # 按 q / provider / base_url / limit 搜索目录（admin）
```

离线目录完全不访问网络，也不依赖 models.dev、pi-star 运行时或任何第三方目录服务。所有字段都可以在保存前修改；API Key 仍需管理员自行填写。

它和“发现模型”不同：

| 功能 | 是否访问网络 |
| --- | --- |
| 内置离线模型目录 | 否，编译在应用内 |
| 从 provider 的 `/models` 发现模型 | 是，访问管理员配置的上游地址 |

## 支持的协议

首版运行时支持：

| `api` | 说明 |
| --- | --- |
| `openai-completions` | OpenAI Chat Completions 及兼容网关（DeepSeek、Qwen、Moonshot、OpenRouter 等） |
| `openai-responses` | OpenAI Responses API |
| `anthropic-messages` | Anthropic Messages API |

Google Generative AI、Bedrock 等原生协议暂不支持；可通过提供 OpenAI-compatible 接口的网关接入。

## Base URL 约定

- OpenAI-compatible：通常填写到 `/v1`，例如 `https://api.openai.com/v1`。
- OpenAI Responses：同样填写到 `/v1`，运行时请求 `/v1/responses`。
- Anthropic：填写根地址或 `/v1` 均可，运行时会请求 `/v1/messages`。
- 模型级 Base URL 可覆盖 provider 级地址。

## 每个会话的模型

`conversations.llm_model_id` 保存会话选择的模型。

- 新建会话时记录用户选择的模型；未选择时记录当前全局默认模型。
- 聊天输入区的模型选择器可以切换当前会话模型，下一轮生效。
- 任务运行中禁止切换。
- 模型或 provider 被停用/删除时，服务端按以下顺序回退：

```text
会话模型 → 全局默认模型 → 第一个启用模型 → LLM_* 环境变量
```

回退时接口返回 `effective_model_id`、`effective_model_name` 与 `model_fallback`，前端在选择器上显示实际生效模型并给出提示。

## 环境变量回退

数据库没有任何可用模型时，保留旧部署方式：

```bash
LLM_BASE_URL=https://api.example.com/v1
LLM_API_KEY=sk-...
LLM_MODEL=your-model
```

`INFERENCE_AUTO_START` 相关的本地推理地址仍可作为最后的兼容路径。数据库模型优先于环境变量。

## 密钥与安全

- `GET /api/llm/providers` 不返回 API Key，只返回 `api_key_set` 与末四位提示。
- PATCH 时字段缺省保持原值，空字符串清除，非空字符串替换。
- 管理接口仅 `admin` 可写；普通用户目录接口不返回连接信息。
- API Key 首版以 SQLite 明文保存，依赖数据目录权限；后续可替换为加密列，不影响上层接口。

## API

管理员：

```text
GET    /api/llm/providers
POST   /api/llm/providers
PATCH  /api/llm/providers/{id}
POST   /api/llm/models/batch            # {ids|provider_id, is_enabled} 批量启停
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

已登录用户：

```text
GET /api/llm/catalog
```

会话模型：

```text
POST  /api/chat/conversations          { title?, llm_model_id? }
PATCH /api/chat/conversations/{id}     { title?, llm_model_id? }
```

## 数据库

迁移文件：

```text
crates/actforce-core/migrations/0003_online_llm.up.sql
crates/actforce-core/migrations/0003_online_llm.down.sql
```

表：

- `llm_providers`
- `llm_models`
- `conversations.llm_model_id`

删除 provider 会级联删除模型；删除模型会把相关会话的 `llm_model_id` 置空，随后按默认/环境变量回退。

## 本地验证

```bash
cargo test -p actforce-core -p quickpi
cd web && pnpm build
```

启动后可用任意 OpenAI-compatible 测试服务验证：

```text
新增 provider → 发现模型 → 测试 → 设默认 → 新建会话 → 发送消息
```
