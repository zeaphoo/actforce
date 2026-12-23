# 模型配置（在线服务、OAuth 与本地模型）

ActForce 的模型配置覆盖**在线模型服务、OAuth 登录服务与本地兼容运行时**。管理员在统一入口完成服务选择、认证、连接与模型管理；普通用户只会看到启用中的模型目录，不会看到 API Key、OAuth 凭据或 provider 连接配置。

## 配置入口与 Models 概览

管理员进入：

```text
设置 → 系统管理 → 模型
```

默认视图是「已连接服务」概览：

- 紧凑自适应卡片网格，每张卡显示图标、名称、接入类型（订阅 / API Key / 本地 / 自定义）、认证方式、状态（可用 / 已停用 / 无启用模型 / 需要重新登录）、启用/总模型数与「管理」按钮。
- 持有全局默认模型的服务排在最前，并在卡片内以独立整行显示默认模型；其余按当前地区推荐顺序与本地化名称排序。
- 卡片上不再提供「启用全部」行内开关；启停、默认模型与逐项字段到「管理」详情或「高级编辑」中维护。
- 0 个启用模型的服务显示为已停用；没有任何服务时，概览区域直接显示「推荐 / 本地 / 自定义」添加入口。
- 「高级编辑」入口紧随「已连接服务」标题，保留原有树形主从编辑器：provider/model CRUD、模型字段、成本、headers/compat、thinking 映射、批量启停、测试、离线目录搜索/填充、上游发现与设默认等全部能力。
- 打开 Models 面板只读取当前缓存/数据库快照，**不触发也不等待**模型列表刷新；其他生命周期触发的后台刷新完成后通过客户端事件原地更新。

## 统一添加流程

「添加服务」在 Models 面板内打开同一套状态机视图：`choose → auth（按需）→ connecting → done | error`，包含三条路径：

| 路径 | 用途 |
| --- | --- |
| 推荐 | 内置目录中的在线 provider，按推荐地区与三区块展示 |
| 本地 | 探测本机回环地址上的兼容运行时，也可手动填写地址 |
| 自定义 | 任意 OpenAI/Anthropic 兼容端点，支持先发现再连接或手动添加模型 |

交互约定：

- 顶部**固定工具栏**同时承载分段切换（推荐 / 本地 / 自定义）与搜索框；搜索框仅在推荐分段显示，输入后立即替换内容区为跨全部服务、本地和自定义关键词的搜索结果，清空后回到推荐三区块。
- 推荐分段无搜索时依次展示三个带标题区块：**Recommended**（当前地区推荐，最多 8 张卡片，含两个地区都推荐的 `opencode-go`）、**Common**（常用）与 **All**（全部，默认最多预览 3 张 + 「显示全部」虚线卡）。展开后其余卡片追加显示，已显示卡片保持原槽位；返回或 Escape 先回到预览态。
- 已连接服务**留在各自的层级中**，动作显示为更轻的「已连接 · 管理」，不再单列已连接区块；未连接动作按认证方式显示「登录」/「API key」/「连接」，不整卡触发。
- 地区选择支持「自动 / 中国大陆 / 国际」；`auto` 只按界面语言推导（中文 → 中国大陆，其余 → 国际），不读取 IP、时区或网络；`auto` 下不重复显示解析后的地区文字。切换地区立即重排，不删除任何服务。
- 返回逐级回退；搜索词、地区偏好、滚动位置与展开状态只保留在组件内存中，不写入持久化存储。
- 状态机进入认证、连接中、完成摘要与错误重试视图；连接完成摘要提供「开始使用」（返回聊天并刷新模型目录）与「查看模型」（进入 provider 详情）。发现失败时保留已保存的认证与目录基线，摘要显示可重试告警及「重试 / 手动添加模型」。

聊天输入区的模型选择器在无可用模型时：管理员看到「配置模型」按钮，直达 `/settings/admin/models` 的添加视图（一次性 `modelsView: "add"` 落点，不持久化）；普通用户只看到联系管理员提示。连接或后台刷新使目录变化后，选择器与已挂载的 Models 视图自动重读。

## 连接即用：无状态发现与原子连接

未落库前可先做发现，再一次性连接：

- `POST /api/llm/providers/discover` 是无状态发现接口，不写数据库。请求支持 `baseUrl`、`api`（`openai-completions` / `openai-responses` / `anthropic-messages`）、可选 `apiKey`、`headers`、`providerName`、`providerId`。传 `providerId` 时可复用该 provider 已存的 API Key/OAuth 凭据与 headers；发现遵循约 10 秒超时、2 MiB 响应体上限，并返回 `{endpoint, models}`，错误文本脱敏。
- `POST /api/llm/providers/connect` 在**单个数据库事务**内完成：
  1. 校验并规范化 URL、API、headers、compat、认证与模型条目；非法输入返回结构化 4xx 且不落库。
  2. 按规范化 `baseUrl + api` 合并已有 provider（或按 `providerId` 定位），保留已有非空字段与设置；同名但不同地址 / 不同 provider 返回 `409` 名称冲突。
  3. 按 `intent` 与 `baseline` 导入模型基线：推荐或命中内置目录时使用内置离线目录模型，自定义可带 `models` 手工模型；只追加缺失模型。
  4. 启用 provider 与新模型；若该 provider 原本没有启用模型，按目录推荐优先启用一个；仅当全局不存在默认模型时，按「目录推荐模型且已启用 → provider 排序后的第一个启用模型」确定性写入默认模型，绝不替换已有全局默认。
  5. 事务提交后失效该 provider 的刷新状态与模型快照缓存。
- 事务提交后，默认再尽力请求上游 `/models`（有界超时、不包在数据库事务内）：成功则在第二个事务只追加缺失模型；失败、超时、空列表或不可解析只返回 `discoveryWarning`，**不回滚** provider、凭据和目录基线。`discover:false` 可关闭该步。
- `auth` 支持 `{method:"none" | "apiKey" | "oauth", apiKey?}`；OAuth 连接必须已完成登录或该 provider 已有 OAuth 凭据，否则返回 `auth_required`。
- 响应包含 `providerId`、`status`（`created` / `merged`）、`provider` 与 `summary`；`summary` 含 `providerName`、`authMethod`、`baselineImported`、`discoveredCount`、`appendedFromDiscovery`、`totalCount`、`enabledCount`、`defaultModel`（含 `autoSet`）、`enabledScopeAdjusted`、`discoveryWarning`（以及需要重新登录时的 `reauthRequired`）。

## 模型列表后台刷新、实时元数据与快照缓存

服务端按 provider 维护模型列表新鲜度，机会式刷新而非定时轮询：

- **TTL**：本地回环地址 5 分钟；网关类 provider（如 `openrouter`、`vercel-ai-gateway`、`opencode-go` 等）3 小时；内置目录 provider 12 小时；其他自定义端点 1 小时。
- **失败退避**：从 5 分钟起按 `5m × 2^(failures-1)` 指数退避，封顶 6 小时；成功刷新清零失败计数与退避。失败/禁用/无可用模型列表端点/缺少凭据的 provider 不刷新，也不再用离线目录覆盖。
- **并发控制**：每个 provider 独立单飞（同一 provider 同时只发一个上游请求，并发调用复用结果）；全局 stale sweep 同一时刻只运行一个，最多同时刷新 2 个 provider。
- **刷新接口**：`POST /api/llm/models/refresh`（admin）请求 `{provider?, stale?, force?}`：
  - 指定 `provider` 且 `stale` 为 false（默认）：强制刷新该 provider，绕过 TTL/退避；
  - 指定 `provider` 且 `stale: true`：仅在该 provider 到期且不在退避期时刷新；
  - 不指定 `provider` 且 `stale: true`：扫描所有到期、已启用、有列表端点且有可用认证的 provider。
  - 响应为 `{completed, changed, refreshed?, failed?, skipped?, reason?, source?, models?}`；单 provider 成功含 `source:"provider"` 与 `models` 数量，失败含脱敏 `reason`/`providerError`。
- **没有定时器**：应用启动、窗口 focus、标签页恢复可见、`online`、打开聊天模型选择器、保存凭据/provider、OAuth 登录/退出、连接完成、手动刷新等时机触发客户端 `requestStaleModelRefresh()`（单飞 + 10 秒最小触发间隔，`POST {stale:true}`，失败静默）。`changed:true` 时派发 `actforce:models-refreshed` 并桥接既有目录变更事件；打开 Models 设置面板本身不触发刷新。
- **快照缓存**：`GET /api/llm/providers` 与 `GET /api/llm/catalog` 使用带数据库池标识与修订号的内存快照缓存；任何 provider/model/认证/刷新/discover/import/connect 写入均显式失效对应快照。刷新读取只会从数据库生成新快照，不后台轮询。
- **实时元数据合并**：上游 `/models` 解析保留名称/显示名、上下文与输出上限、推理能力与 supported effort（映射为 thinking map）、输入模态、价格与缓存价格、成本阶梯等字段；支持顶层数组及 `data` / `models` / `results` / `items` 和常见嵌套字段，过滤 embedding/image/audio/video/tts/rerank/moderation/decision 等非聊天模型，并限制模型数量与响应体大小。
- **合并规则（字段优先级）**：已有模型人工字段 > 刷新前的自动快照 > 内置目录基线。已有模型只更新未被人工覆盖的自动元数据；管理员通过 PATCH 显式提交的字段记入 `llm_models.metadata_overrides_json`，刷新不覆盖。新模型先匹配内置目录作为基线再叠加实时元数据。刷新**不删除**远端已消失的模型，也不修改 `is_enabled`、`is_default`、`sort_order`、api/base_url、headers/compat 或 thinking 映射等管理员配置。

## Provider 用量摘要

`POST /api/llm/provider-usage/query`（admin）接受 `{providerId}`（也兼容 `provider_id`）。支持以下 provider 的公开余额/用量端点：

| providerId | 用量端点 |
| --- | --- |
| `deepseek` | `https://api.deepseek.com/user/balance` |
| `openrouter` | `https://openrouter.ai/api/v1/key` |
| `moonshotai` / `moonshotai-cn` | `https://api.moonshot.ai/v1/users/me/balance` / `https://api.moonshot.cn/v1/users/me/balance` |
| `minimax` / `minimax-cn` | `https://api.minimax.io/v1/token_plan/remains` / `https://api.minimaxi.com/v1/token_plan/remains` |
| `vercel-ai-gateway` | `https://ai-gateway.vercel.sh/v1/credits` |
| `opencode-go` | `https://opencode.ai/zen/go/v1/usage` |
| `kimi-coding` | `https://api.kimi.com/coding/v1/usages` |
| `openai-codex` | `https://chatgpt.com/backend-api/wham/usage` |

- 响应状态：成功 `{providerId, status:"ready", report:{providerId, providerName, capturedAt, buckets, metrics}}`；未配置/无凭据/认证刷新失败返回 `status:"auth-unavailable"`；超时、非 2xx、超大响应或无法解析返回 `status:"query-failed"`；不支持的 provider 返回 `400 {"error":"unsupported_provider"}`。服务端不持久化用量结果。
- 凭据使用当前生效认证：API Key 或解密后的 OAuth access token（必要时按 OAuth 单飞刷新），失败返回可读的重新登录提示，不泄露 token。
- 安全边界：仅管理员可用；15 秒超时、约 64 KiB 响应体上限、不跟随重定向、不使用代理、错误脱敏且不记录凭据；响应带 `Cache-Control: no-store`。
- 前端 `ProviderUsageSummary` 只在受支持且已连接/已配置的 provider 详情渲染。打开详情自动查询一次，同时先同步展示 localStorage 缓存快照（键 `actforce:provider-usage:v2:<providerId>`），成功后更新并写回缓存；未连接不查询、关闭详情不轮询，支持手动刷新、更新时间、百分比进度条（`role="progressbar"`）、其他额度/指标网格与可恢复错误提示。

## 本地模型探测与一键连接

`POST /api/llm/local-providers/probe`（admin，无请求体，忽略 `target`/`baseUrl`/`url` 等参数）只探测固定回环预设：

| 预设 | 地址 | 识别方式 |
| --- | --- | --- |
| Ollama | `127.0.0.1:11434` | `/v1/models` + `/api/tags` |
| LM Studio | `127.0.0.1:1234` | OpenAI 兼容 `/v1/models` |
| llama.cpp / LocalAI / 通用 OpenAI-compatible | `127.0.0.1:8080` | 同端口按响应/server 标记识别 |
| vLLM | `127.0.0.1:8000` | OpenAI 兼容 `/v1/models` |
| SGLang | `127.0.0.1:30000` | OpenAI 兼容 `/v1/models` |

- 探测约束：并发执行，单项约 1 秒、总约 3 秒超时，响应体上限约 512 KiB；只读 GET；**不发送** Authorization / API Key / Cookie；不跟随重定向、不使用代理；结果去重且最多采样 5 个模型。不安装、不启动、不下载任何运行时，也不扫描局域网或任意端口。
- 返回 `{candidates, results}`：`candidates` 含 `kind`、`name`、`baseUrl`、`modelCount`、`models`；`results` 每项含 `reachable` 与 `error`（`unreachable`/`timeout`/`http_error`/`invalid_response`）。
- 前端进入「本地」分段自动探测一次，支持重新检测与离开时取消请求；已发现卡片可一键连接（回答 `connect` 请求，同规范化地址复用已有 provider 并跳转详情），未发现时展示 Ollama / LM Studio / llama.cpp 的启动提示、可复制命令与文档链接。
- 手动地址输入始终可见：校验 URL 格式，非回环地址与明文 HTTP 只产生警告并要求确认，不是硬失败；手动连接会先用无状态发现取模型，失败时仍可保存地址并交给 connect 再试。明确不做本地运行时安装下载或局域网扫描。

## 自定义端点

「自定义」分段提供渐进披露表单：

- 基础字段仅名称（可选，默认由地址推导并唯一化）、接口格式（三种受支持协议）、Base URL 与可选 API Key。
- 高级设置默认折叠：headers、compat、手动模型行（模型 ID/名称/协议/baseUrl/上下文/输出/推理/图片/输入限制/成本/thinking/headers/compat 等）。字段级校验在对应字段附近显示错误并保留输入。
- 提交时先做无状态 `/providers/discover` 预发现：有模型则直接带模型列表调用 `connect`；0 个模型切换到手动添加模型模式，保留已填内容；发现报错可重试或切到手动模型模式继续。`manualMode` 下再次提交只连接已填手动模型。
- 相同规范化 `baseUrl + api` 复用已有 provider，界面显示复用提示；名称与不同地址的已有 provider 冲突时返回字段级 `nameConflict`，不落库。所有错误文本按 API Key 脱敏。

## OAuth 登录 Provider

首期支持 7 个带原生 Rust OAuth adapter 的 provider，不依赖 Node/pi 运行时：

| providerId | 协议 | 登录方式 |
| --- | --- | --- |
| `anthropic` | `anthropic-messages` | PKCE 授权链接 + 粘贴回调/授权码 |
| `github-copilot` | `openai-responses` | GitHub 设备码 + Copilot token 交换与请求头 |
| `openai` | `openai-responses` | ChatGPT 订阅 OAuth（授权链接 + 粘贴回调） |
| `openrouter` | `openai-completions` | OAuth PKCE 授权 + 粘贴回调 |
| `xai` | `openai-responses` | 设备码 |
| `kimi-coding` | `openai-completions` | 设备码 |
| `meta` | `openai-responses` | 设备码 + API key mint |

`GET /api/llm/provider-presets` 按已注册 adapter 返回认证方式元数据：`authMethods`（已注册 OAuth adapter 的 provider 为 `["apiKey","oauth"]`，其余只有 `["apiKey"]`）与可选 `oauthLabel`；provider 列表/详情同时返回 `authMethods` 能力声明、`auth_type`、`oauth_connected`、`oauth_status`、可选 `oauth_label` 及 API Key 摘要。API Key 与 OAuth 并列展示，不声明也不显示未注册 adapter 的 OAuth 入口。

流程与事件：

- 路由（均仅管理员）：
  - `POST /api/llm/oauth/{provider}/start` → `{flowId, channel:"auth:<flowId>"}`；
  - `POST /api/llm/oauth/{flowId}/reply`，body 支持 `{token?, value?|code?|input?}`，`token` 为一次性交互令牌；
  - `POST /api/llm/oauth/{flowId}/cancel` → `{status:"cancelled", flowId}`；
  - `DELETE /api/llm/providers/{id}/oauth` 退出 OAuth 登录，清理凭据、使认证方式回到 `none`、递增 `auth_version`，provider 与模型保留。
- 流程通过既有 `/stream` 总线的 `auth:<flowId>` 通道投递，仅允许 flow 发起管理员订阅；首次订阅及重连会回放通道快照/缓冲，不丢失初始授权 URL 或设备码。事件类型：`auth`（`url`、`instructions`、`token`）、`device_code`（`userCode`、`verificationUri`、`intervalSeconds`、`expiresInSeconds`）、`prompt_request`、`select_request`（带一次性 `token` 与选项）、`progress`、`success`（含 `providerId`、`authMethod`、可选 `accountLabel`）、`error`、`cancelled`。事件中不包含 access/refresh token。
- flow 有随机高熵 `flowId`、10 分钟有效期、单次消费的 reply prompt token；取消/超时/断连/服务重启会清理 pending 状态并发送或记录 `cancelled`；同一管理员/provider 新 flow 会取消旧 flow；flow 所属管理员与订阅者必须一致。

凭据与刷新：

- OAuth 完整凭据 JSON（access/refresh token、过期时间、账号标签、adapter 元数据等）使用现有 `SecretStore`（XChaCha20-Poly1305，`v1:` 密文）加密保存到 `llm_provider_oauth`，AAD 固定为 `llm-oauth:<provider_id>`，数据库不保存明文 token，provider 之间密文不可挪用。
- 读取 provider / `/api/llm/catalog` 不返回 token、ciphertext 或 refresh 信息，只返回 `auth_type`、`oauth_connected`、`oauth_status`（`connected`/`expired`/`error`/`disconnected`）与可选 `oauth_label`、`api_key_set`/`api_key_hint`。
- 到期前 5 分钟或已过期时，在 provider 单飞锁内只发起一次 refresh，成功后原子更新加密凭据、过期时间与 `auth_version`；失败标记 `oauth_status:"error"` 并返回可读的“需要重新登录”错误，不静默使用过期 token。
- 认证方式互斥：OAuth 成功会清空该 provider 的 API Key 并置 `auth_type="oauth"`；写入新 API Key 会切换为 `api_key` 并删除 OAuth 凭据；退出登录置 `none`。认证变化递增 `auth_version` 并使模型刷新新鲜度、快照缓存、会话模型缓存失效（`ResolvedModel` fingerprint 纳入 `auth_type`/`auth_version`/OAuth token 哈希），不中断正在运行的任务也不丢历史。
- 运行时注入：`ResolvedModel` 统一携带 `auth_type`、解析后的额外 headers/params 与可选 base URL 覆盖，经 `ModelConfig` 传给 QuickPI / `quickpi-ai`。Anthropic 启用预留的 `is_oauth` 请求形态（Claude Code 身份/头，不发送 `x-api-key`）；OpenAI Responses/ChatGPT 注入 OAuth 所需参数与头；GitHub Copilot 注入 Copilot 动态 base URL 与请求头；OpenRouter/Kimi/OpenAI-completions 注入 Bearer 及提供商参数；`none` 不发认证头。发现、模型测试、provider 测试、connect、provider 用量查询与会话推理均复用同一凭据解析。

## 安全边界

- 所有写接口，以及 discover、connect、refresh、本地探测、provider 用量、OAuth start/reply/cancel/logout 均仅 `admin` 可调用；普通用户/匿名返回 401/403。普通用户 `GET /api/llm/catalog` 只返回启用中的模型信息。
- 任何响应、日志、流事件或错误文本都不包含完整 API Key、OAuth access/refresh token、client secret 或 ciphertext；错误按已知密钥和常见 header/token 模式脱敏。
- API Key 仍沿用原有 SQLite 明文保存方式（依赖数据目录权限，`GET` 只返回 `api_key_set` 与末四位提示；PATCH 缺省保持、空串清除、非空替换）；**OAuth 凭据使用上述 `SecretStore` 加密保存**。
- provider 认证以 `auth_type`（`none`/`api_key`/`oauth`）与 `auth_version` 区分，旧 API Key provider 迁移时自动保持为 `api_key`，无需重新保存。
- OAuth 上游 HTTP 有界超时与 256 KiB 响应体限制、拒绝不受信重定向；不使用可被客户端控制的任意跳转目标；前端不把 token 写入 localStorage/sessionStorage/URL。

## 支持的协议与 Base URL 约定

| `api` | 说明 |
| --- | --- |
| `openai-completions` | OpenAI Chat Completions 及兼容网关（DeepSeek、Qwen、Moonshot、OpenRouter、本地 Ollama/LM Studio 等） |
| `openai-responses` | OpenAI Responses API |
| `anthropic-messages` | Anthropic Messages API |

Google Generative AI、Bedrock 等原生协议暂不支持；可通过 OpenAI-compatible 网关接入。

- OpenAI-compatible：通常填写到 `/v1`，例如 `https://api.openai.com/v1`。
- OpenAI Responses：同样填写到 `/v1`，运行时请求 `/v1/responses`。
- Anthropic：填写根地址或 `/v1` 均可，运行时会请求 `/v1/messages`。
- 模型级 Base URL 可覆盖 provider 级地址；URL 规范化会统一 scheme/host 小写、去除默认端口与尾斜杠，并拒绝空白/控制字符/userinfo/query/fragment。

## 内置离线模型目录

`crates/actforce-core/assets/model-catalog.json` 编译进应用，包含来自 pi-star / pi-ai 的聊天模型目录（过滤到 ActForce 支持的三种协议），当前规模约 **35 个 provider / 1318 个模型**。资产由 `scripts/generate-model-catalog.mjs` 生成，可用 `--check` 检查是否与源目录一致。

目录相关接口：

```text
GET  /api/llm/provider-presets          # 离线目录 provider、模型与 authMethods/oauthLabel（admin）
GET  /api/llm/model-catalog/search      # 按 q / provider / base_url / limit 搜索目录（admin）
```

离线目录完全不访问网络，也不依赖 models.dev、pi-star 运行时或任何第三方目录服务。目录模型带上下文窗口、最大输出、推理/图片能力、成本、思考等级映射、Compat 等元数据，可用于连接基线、目录导入/填充与刷新基线。

| 功能 | 是否访问网络 |
| --- | --- |
| 内置离线模型目录 | 否，编译在应用内 |
| 从 provider 的 `/models` 发现/刷新 | 是，访问管理员配置的上游地址 |
| 本地回环探测 | 是，仅访问固定 `127.0.0.1` 预设，无凭据 |
| OAuth 授权/token 端点 | 是，仅访问各 provider 固定官方端点 |
| provider 用量查询 | 是，仅访问各 provider 固定官方端点，带当前凭据 |

## 每个会话的模型

会话文件中的模型设置记录会话选择的模型。

- 新建会话时记录用户选择的模型；未选择时记录当前全局默认模型。
- 聊天输入区的模型选择器可以切换当前会话模型，下一轮生效；打开选择器时先展示缓存模型列表并在后台触发一次 stale 刷新。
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

`INFERENCE_AUTO_START` 相关的本地推理地址仍可作为最后的兼容路径。数据库模型优先于环境变量。注意：这只影响运行时回退；本地模型设置页的探测/一键连接不会自动启动或安装任何本地推理进程。

## API 路由

管理员：

```text
GET    /api/llm/provider-presets
GET    /api/llm/model-catalog/search
GET    /api/llm/providers
POST   /api/llm/providers
PATCH  /api/llm/providers/{id}
DELETE /api/llm/providers/{id}
POST   /api/llm/providers/discover          # 无状态发现，不写库
POST   /api/llm/providers/connect           # 事务内创建/合并 + 基线 + 尽力上游发现
GET    /api/llm/providers/{id}/models
POST   /api/llm/providers/{id}/models
POST   /api/llm/providers/{id}/models/import
POST   /api/llm/providers/{id}/test
POST   /api/llm/providers/{id}/discover
POST   /api/llm/models/refresh              # {provider?, stale?, force?}
POST   /api/llm/provider-usage/query        # {providerId}
POST   /api/llm/local-providers/probe       # 无请求体，仅固定回环预设
POST   /api/llm/oauth/{provider}/start
POST   /api/llm/oauth/{flowId}/reply
POST   /api/llm/oauth/{flowId}/cancel
DELETE /api/llm/providers/{id}/oauth
POST   /api/llm/models/batch                # {ids|provider_id, is_enabled}
PATCH  /api/llm/models/{id}
DELETE /api/llm/models/{id}
POST   /api/llm/models/{id}/test
POST   /api/llm/models/{id}/default
```

已登录用户：

```text
GET /api/llm/catalog
```

会话模型选择通过会话 API（`/api/sessions/*`、`/api/agent/*`）与聊天输入区模型选择器维护，详见
[docs/chat-sessions.md](chat-sessions.md)。

## 数据库

相关迁移：

```text
crates/actforce-core/migrations/0003_online_llm.up.sql / .down.sql
crates/actforce-core/migrations/0016_model_provider_auth.up.sql / .down.sql
```

`0016_model_provider_auth` 变更：

- `llm_providers` 新增 `auth_type TEXT NOT NULL DEFAULT 'none'`（`none`/`api_key`/`oauth`）与 `auth_version INTEGER NOT NULL DEFAULT 0`；迁移将已有非空 `api_key` 的 provider 回填为 `api_key`。
- 新增 `llm_provider_oauth`：`provider_id` 主键（外键 `ON DELETE CASCADE`）、`credential_ciphertext`、`expires_at`、`account_label`、`status`（`connected`/`expired`/`error`）、`last_error`、`created_at`、`updated_at`。
- 新增 `llm_provider_refresh`：`provider_id` 主键（外键 `ON DELETE CASCADE`）、`last_success_at`、`last_attempt_at`、`failures`、`backoff_until`、`last_error`、`updated_at`。
- `llm_models` 新增 `metadata_overrides_json TEXT NOT NULL DEFAULT '{}'`，迁移把已有模型的非空自动元数据字段保守回填为人工覆盖，避免升级后刷新覆盖既有配置。

核心表与关联：

- `llm_providers`：provider 连接信息、认证方式与版本、headers/compat、启停与排序。
- `llm_models`：模型元数据、启停/默认/排序与 `metadata_overrides_json`。
- `llm_provider_oauth` / `llm_provider_refresh`：OAuth 加密凭据与模型刷新状态，随 provider 级联删除。
- 会话模型选择保存在会话运行时/会话数据中；删除模型或 provider 时相关会话回退到默认/环境变量。

## 本地验证

```bash
cargo test -p actforce-core -p quickpi -p quickpi-ai
cd web && pnpm test
cd web && pnpm build
openspec validate redesign-model-setup --strict
```

## 手工烟测清单

1. **推荐 API Key provider**：添加 → 输入 Key → 完成摘要显示基线/发现/启用数量与默认模型 → 「开始使用」后聊天选择器出现新模型；重新打开 Models 面板先显示缓存且不等待刷新。
2. **模型列表刷新**：启动/聚焦/在线/打开选择器触发 stale 刷新；TTL 内跳过；失败进入退避且保留旧模型；新模型追加、人工覆盖字段保留；刷新后面板与选择器原地更新；打开 Models 面板不触发刷新。
3. **OAuth**：至少完整走通 Anthropic（授权链接/粘贴回调）与 GitHub Copilot（设备码/轮询），验证取消、超时、重新登录、退出登录、请求头与协议、刷新单飞及失败重新登录；用接口/日志/事件确认无 token 泄露；普通用户被拒绝。
4. **本地模型**：启动本机兼容运行时验证探测、一键连接、同地址复用；停止后显示启动提示与可复制命令；验证手动地址（回环/非回环/HTTP 警告）与离开取消探测；确认探测不发凭据、不扫描局域网。
5. **自定义端点**：只填基础字段完成预发现与连接；空目录切手动模型继续；同地址复用；非法 URL/名称冲突保留输入；发现失败脱敏并可重试。
6. **概览、添加 UI 与用量**：默认模型排序/独立行、无行内启用开关、0 启用模型显示已停用、三区块/固定工具栏/搜索/显示全部保持槽位、已连接留在原层级、Kimi 图标为黑色底；provider 详情打开自动查询用量并先显示缓存、手动刷新、未连接/关闭不轮询。
7. **空状态与权限**：管理员从聊天选择器进入添加视图并在连接后返回刷新；普通用户仅见提示；匿名/普通用户调用所有管理、OAuth、connect、discover、refresh、local probe、provider usage 接口均返回 401/403。
