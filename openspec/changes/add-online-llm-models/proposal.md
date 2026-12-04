# Proposal

## Why

ActForce 目前只从进程环境读取 `LLM_BASE_URL` / `LLM_API_KEY` / `LLM_MODEL`，管理员无法在界面里添加在线模型服务，所有会话也只能共用同一个模型。用户需要像 pi-star 的模型列表那样按 provider 管理模型，并且每个会话都能保留自己的模型选择。

本变更只做在线大模型，不涉及 LangPower、本地推理进程或本地模型部署。

## What Changes

- 新增 `llm_providers` 与 `llm_models` 两张表，保存 provider 连接信息、模型元数据、启停状态、默认模型与排序。
- `conversations` 新增 `llm_model_id`，让每个会话保留自己的模型；新会话在创建时快照当前默认或用户选择的模型。
- 系统管理新增“模型”页：按 provider 分组展示模型列表，支持 provider/model 增删改、启停、设默认、测试连接、从 `/models` 发现并批量添加模型。
- 新增内置离线 Provider 预设：添加 provider 时展示 OpenAI、Anthropic、DeepSeek、OpenRouter、Groq、Mistral、Moonshot、xAI、Together、Fireworks、Cerebras、Qwen、Z.AI、MiniMax 等常用服务，自动填入协议、Base URL 与常用模型；不访问 models.dev 或任何第三方目录。
- 聊天输入区新增模型选择器：按 provider 分组选择模型；切换后从下一轮开始生效，任务运行中禁止切换。
- 新增用户可读的模型目录接口，只返回启用中的 provider/model，不返回 API Key。
- 运行时新增模型解析器：会话模型 → 全局默认模型 → `LLM_*` 环境变量回退；QuickPI 按模型配置重建 provider 和会话缓存。
- 首版运行时支持 `openai-completions`、`openai-responses`、`anthropic-messages`；Google/Bedrock 原生协议暂不支持，OpenAI-compatible 网关可覆盖大多数在线服务。
- 模型管理接口仅管理员可写；API Key 只写不读，列表与详情只返回 `api_key_set` / 末四位提示。

## Capabilities

### New Capabilities

- `llm-providers`: 在线大模型 provider/model 的持久化、管理接口、密钥保护、连接测试、模型发现、启停与默认模型契约。
- `chat-model-selection`: 会话级模型选择、模型目录、选择器交互、运行时解析、缓存失效与不可用回退契约。

### Modified Capabilities

<!-- 无：当前 openspec/specs 为空，本变更建立首批能力。 -->

## Impact

- 数据库：新增 `0003_online_llm.up.sql` / `.down.sql`，修改 `conversations`。
- 后端：`crates/actforce-core/src/` 新增模型服务模块与路由；`chat.rs`、`database.rs`、`app.rs` 接入会话模型；`quickpi` 扩展 `ModelConfig`、provider factory 与会话缓存。
- 前端：`web/src/pages/settings/AdminPage.jsx` 新增“模型”分区；新增模型管理主从列表；`Thread.jsx` / `threadStore.js` / `ChatPage.jsx` 接入会话模型选择。
- 接口：新增 `/api/llm/*` 管理接口与用户模型目录；扩展 `/api/chat/conversations` 创建/更新/响应字段。
- 兼容：没有数据库模型时保持 `LLM_*` 环境变量行为；旧会话 `llm_model_id` 为 `NULL`，按全局默认或环境变量解析。
- 非目标：LangPower 集成、本地推理进程管理、OAuth 登录、models.dev 或任何在线目录服务、Google/Bedrock 原生适配。
