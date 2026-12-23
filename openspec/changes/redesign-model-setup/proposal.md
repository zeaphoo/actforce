# Proposal

## Why

ActForce 的模型配置目前默认呈现为 `ModelManagement` 的树形主从编辑器：添加 provider 依赖
`AddProviderModal` 弹窗和硬编码的推荐列表，选择预设后才进入 provider 表单，模型导入/发现又在另一个
弹窗；没有已连接服务概览、统一添加流程、推荐地区、本地模型探测或连接完成摘要。普通用户在聊天输入区
只能看到“未配置模型”，管理员也没有从空状态直接进入添加流程的引导。

同时，`docs/online-llm-models.md` 目前只描述在线 API Key 配置，`add-online-llm-models` 设计把 OAuth
登录与本地推理列为非目标。但 ActForce 已经内置离线模型目录（约 35 个 provider / 1300 个模型）并完成了 v3
会话运行时对齐，具备按 pi-star 新模型设置交互重做的基础。管理员现在需要：

- 在一个连续流程里完成“选服务 → 认证 → 连接 → 结果确认”，不必在多个弹窗和页面之间跳转；
- 使用 OAuth 登录 Anthropic、GitHub Copilot、OpenAI、OpenRouter、xAI、Kimi Code、Meta 等支持
  OAuth 的模型 provider，而不只支持 API Key；
- 一键发现并连接本机 Ollama / LM Studio / llama.cpp / vLLM / SGLang 等本地模型运行时；
- 连接后自动完成模型基线导入、上游发现补齐、启用校正和无默认模型时的默认兜底，并明确展示结果。

pi-star 在 `14f9e2d` 之后又完成了两轮模型设置/选择改进（`477612c`、`c2b1bf5`）：按 provider 类型
TTL 的后台模型列表刷新与失败退避、单飞并发控制、实时模型元数据优先合并、服务端模型快照缓存、
打开 Models 面板先渲染缓存且不触发刷新、打开模型选择器/应用生命周期机会式刷新、provider 用量详情
打开即查询、添加流程的 Recommended/Common/All 三区与固定工具栏、推荐上限 8 与 OpenCode Go、已连接
服务留在原层级、卡片更紧凑与柔和强调按钮、概览卡片自适应网格/去行内启用开关/默认模型独立行等。
ActForce 需要一次性对齐到 pi-star 当前实现，而不是停留在首版重做。

## What Changes

- **Models 设置默认视图重做**：`/settings/admin/models` 默认显示已连接服务概览卡片（图标、名称、
  接入类型、认证方式、状态、启用/总模型数、默认模型独立行与「管理」；不再提供每张卡的启用全部开关，
  0 个启用模型显示为已停用）；卡片使用紧凑自适应网格；没有任何服务时直接显示「推荐 / 本地 / 自定义」
  添加入口。现有树形 `models.json` 高级编辑能力（provider/model CRUD、模型字段、批量启停、测试、
  离线目录导入/填充、上游发现）完整保留，收进一步可达的「高级编辑」；「高级编辑」入口紧随「已连接
  服务」标题。
- **统一添加模型服务流程**：用面板内状态机 `choose → auth（按需）→ connecting → done | error`
  取代 `AddProviderModal` 弹窗，提供「推荐」「本地」「自定义」三条路径；返回逐级回退，搜索词、地区
  偏好、滚动位置仅在内存中保留；服务卡片使用明确的「登录 / API Key / 连接 / 已连接 · 管理」按钮，
  不让整卡误触。添加视图的顶部固定工具栏同时承载分段与搜索框；推荐路径无搜索时展示「推荐 / 常用 /
  全部」三个带标题区块，推荐区最多 8 张卡片，全部区默认预览 3 张 + 「显示全部」卡，展开后已显示
  卡片保持原槽位；已连接服务留在各自层级并以「已连接 · 管理」显示，不再单列已连接区块；未连接按钮
  使用统一柔和强调样式，已连接管理按钮更轻。
- **区域化服务商目录**：前端增加静态 provider 元数据（地区层级、排序、tagline、Key 链接、推荐模型
  等），按「自动 / 中国大陆 / 国际」地区偏好排序；`auto` 只按界面语言推导（中文 → 中国大陆，其余 →
  国际），不读取 IP、时区或网络；不隐藏任何 provider，搜索覆盖全部服务，未知 provider 回退 extended。
  推荐区新增 `opencode-go`（两个地区均 recommended），推荐卡片上限调整为 8；`auto` 时不再显示重复
  的解析后地区文字。添加视图搜索在推荐分段即可使用并覆盖全部服务/本地/自定义关键词，不再需要先跳
  转到全部服务视图。
- **模型列表后台刷新、实时元数据与缓存**：为每个 provider 记录刷新新鲜度（本地回环 5 分钟、自定义
  1 小时、网关 3 小时、内置 12 小时），获取失败按 5 分钟起指数退避（上限 6 小时）；每个 provider
  单飞，同一时刻只跑一个 stale sweep，并发最多 2 个 provider。应用启动、窗口重新聚焦/标签页恢复、
  网络恢复、打开聊天模型选择器、保存凭据/provider 编辑、OAuth 登录/退出与连接完成后，机会式触发
  stale 刷新；打开 Models 设置面板直接渲染缓存数据，不启动也不等待刷新。上游 `/models` 发布的名称、
  上下文/输出上限、模态、推理能力/等级与价格优先于旧快照和内置目录；已由管理员手动覆盖的字段保留
  管理员值（新增字段级元数据覆盖记录）；刷新不删除已有模型、不改启停/默认/排序，不把离线目录覆盖
  到失败/无列表能力的 provider 上。刷新产生变化时通过客户端事件更新已挂载的 Models 面板与聊天模型
  选择器；服务端目录/列表读取使用内存快照缓存，写入与刷新完成后失效，`GET /api/llm/providers`、
  `GET /api/llm/catalog` 与刷新后读取保持快速且不后台轮询。
- **Provider 用量摘要**：Provider 详情在打开时对支持用量的服务自动查询一次当前用量（保留 localStorage
  缓存的上一份快照先显示），带手动刷新、更新时间、进度条/指标网格、错误可恢复提示；未连接/未配置
  不自动查询，关闭后不后台轮询。新增管理员用量查询接口，使用该 provider 当前有效凭据（API Key 或
  OAuth token），有界超时/响应大小、不跟随重定向、错误与日志不泄露凭据。同步修正 Kimi 图标为黑色
  品牌底以确保浅色主题可见。
- **OAuth 登录模型 provider**：新增模型 provider OAuth 认证子系统，支持 pi-star 已验证的 OAuth
  provider（Anthropic、GitHub Copilot、OpenAI、OpenRouter、xAI、Kimi Code、Meta）；OAuth 流程以
  PKCE 授权码（可粘贴回调）或设备码方式运行，事件通过现有 `/stream` 总线投递，不把 access/refresh
  token 暴露给前端；凭据使用现有 `SecretStore`（XChaCha20-Poly1305）加密落库，支持到期前刷新、单飞
  刷新、退出登录与重新登录；运行时、测试、发现、连接与 provider 用量都能按 provider 的当前认证方式
  使用 OAuth token。API Key 与 OAuth 作为 provider 的认证方式二选一，切换时清理旧的失效凭据并使该
  provider 的模型刷新新鲜度失效。
- **连接即用编排**：新增单 provider 连接接口，在数据库事务内创建或合并 provider、导入内置离线目录
  模型作为基线、确保 provider 与新模型启用、无默认模型时确定性兜底；提交后尽力调用上游 `/models`
  发现并只追加缺失模型，发现失败不回滚基线和已保存凭据，只返回可重试告警。完成摘要显示服务名、
  基线/发现/启用模型数、默认模型与认证方式，并提供「开始使用」（返回聊天并刷新模型目录）与
  「查看模型」（进入 provider 详情）。连接/认证写入后使对应 provider 刷新状态失效并触发后续后台刷新。
- **本地模型纳入范围**：新增固定回环预设探测接口和「本地」分段，覆盖 Ollama、LM Studio、llama.cpp /
  LocalAI / OpenAI-compatible、vLLM、SGLang；支持一键连接、始终可见的手动地址输入、非回环/明文
  HTTP 警告、启动提示与可复制命令。只读、并发、限时、无凭据、无重定向、无代理，不扫描局域网，不自动
  安装/启动/下载任何运行时。
- **自定义端点渐进披露**：基础字段只保留名称（可选）、接口格式、Base URL、可选 API Key；headers、
  compat、上下文/输出覆盖、成本/thinking 映射与手动模型行收进折叠高级设置。连接前可先预发现模型，
  失败时允许手动添加模型；同规范化 Base URL + 接口格式复用已有 provider。
- **空状态与入口一致性**：管理员的聊天模型选择器无可用模型时提供「配置模型」入口，直达 Models 的
  添加视图；普通用户仅看到提示。管理员从普通入口打开 Models 仍进入已连接服务概览（从缓存先渲染）；
  添加视图的 Escape 逐级返回，返回后恢复触发按钮焦点。模型选择器打开时触发一次后台 stale 刷新但
  不阻塞选择。
- **规格、文案与测试**：新增/更新 `model-setup` 与 `model-oauth` 能力规格；同步中英文文案、文档、
  CHANGELOG 与 Rust/Node 测试。设置相关控制沿用 pi-star 更平静的视觉语言（柔和强调主按钮、紧凑卡片
  网格、圆角选中态）但映射到 ActForce 现有 Tailwind token。

## Capabilities

### New Capabilities

- `model-setup`: Models 已连接服务概览、统一三路径添加流程（三区块/固定工具栏/Show all/卡片样式）、
  区域化推荐与搜索（8 卡片、OpenCode Go）、连接即用编排与单 provider 事务合并、模型列表后台刷新/
  退避/单飞/缓存与实时元数据合并、provider 用量摘要、本地运行时探测与连接、自定义端点渐进披露、
  空状态引导、界面与可访问性约束。
- `model-oauth`: 模型 provider 的 OAuth/API Key 认证方式目录、OAuth 登录流程与事件协议、首期
  OAuth provider 适配、加密凭据存储与刷新、认证方式切换与退出登录、OAuth 与发现/连接/运行时/刷新/
  用量集成、权限与密钥保护。

### Modified Capabilities

<!-- 现有 `llm-providers` / `chat-model-selection` 的 CRUD、模型字段、会话模型目录与选择语义保持不变；
本变更通过新增能力规格补充 provider 认证方式、单 provider 连接、模型刷新/缓存与用量，不修改既有
接口契约。 -->

## Impact

- **数据库**：新增迁移，为 `llm_providers` 增加认证类型与凭据版本，新增加密 OAuth 凭据表、provider
  刷新状态表（TTL/失败退避/最近错误）与模型元数据覆盖记录；既有 provider/model 数据与模型字段不变，
  迁移为已有 API Key provider 回填 `api_key` 认证类型，为已有模型保守标记元数据为人工覆盖以免刷新
  覆盖用户修改。
- **后端**：`crates/actforce-core/src/llm.rs`（或拆分模块）新增无状态发现、单 provider 连接事务、
  本地回环探测、OAuth 流程与回调接口、OAuth provider adapter、token 刷新与请求认证注入、模型列表
  刷新模块（TTL/退避/单飞/sweep/实时元数据解析/合并/缓存失效）、provider 用量查询接口与内存快照
  缓存；`stream.rs`/`app.rs` 允许并启动 `auth:<flowId>` 通道；`quickpi-ai` Anthropic 协议启用
  OAuth 请求形态，必要时扩展其他 provider 的额外头/参数；`model_catalog` 或 provider 元数据暴露
  `authMethods`。所有管理/OAuth/探测/刷新/用量接口保持管理员权限。
- **前端**：重构 `ModelManagement.jsx` 为概览/添加/详情/高级编辑屏幕编排，保留原树形编辑组件；
  新增 `ModelsOverview`、`AddModelService`、`ModelAuthPanels`（API Key + OAuth）、
  `ProviderUsageSummary`、`ModelLocalProviders`、`ModelCustomEndpoint`、`ModelRegionSelect`；
  新增 `model-refresh` 客户端与 `useModelsRefreshed` 订阅、模型选择器打开触发 stale 刷新、应用生命周期
  触发与事件刷新；新增纯逻辑库与 Node 测试；`AdminPage` 支持一次性 `modelsView=add` 落点；聊天
  `ModelPicker` 无模型时给管理员入口；`provider-icons.svg` 修正 Kimi 图标；`en.js` / `zh.js` 补全文案。
- **文档与兼容**：更新 `docs/online-llm-models.md`（OAuth 与本地模型进入范围、后台刷新/缓存/用量）、
  `README.md` 相关说明与 `CHANGELOG.md`（英文在前、中文在后）；保留现有 `/api/llm/*` 管理与目录
  接口、模型字段、会话模型回退、环境变量 `LLM_*` 回退；不迁移或覆盖现有 provider/model 用户数据。
- **安全**：OAuth access/refresh token、API Key 与 provider 凭据不得出现在日志、错误响应、模型目录、
  OAuth 流事件或前端持久化中；本地探测只访问固定回环预设；连接、刷新、用量与 OAuth 接口仅管理员可用；
  用量响应只保存服务端返回的聚合指标，不保存凭据。
- **性能**：打开 Models 面板不等待 provider 网络；模型目录读取有内存快照缓存且写入/刷新显式失效；
  后台刷新按 provider TTL/退避/单飞限流，避免多标签页重复请求与阻塞 UI。

## Out of Scope

- 不实现 ActForce 内置目录之外的 OAuth provider；首期只支持 `anthropic`、`github-copilot`、
  `openai`、`openrouter`、`xai`、`kimi-coding`、`meta`。后续新增 provider 通过 adapter 注册扩展。
- 不做本地运行时安装、启动、模型下载、进程管理、局域网/mDNS/任意端口扫描，也不执行任何提示命令。
- 不做 IP 地理定位或联网获取地区；地区只来自界面语言默认值和显式本地偏好。
- 不改变 API Key 明文列现状（除切换认证方式时清理），不引入新的密钥环境变量/命令展开语法。
- 不改现有模型字段语义、模型手动编辑能力、离线目录生成资产与会话模型选择器分组语义；后台刷新不得
  删除已有模型或自动修改启停/默认/排序。
- 不做 pi-star 的会话家族用量轮询优化（ActForce 当前没有该家族用量界面）；不重做整个 Settings
  侧边栏/快捷键页面，只同步 Models 相关界面与相关共享控件的视觉语言。
