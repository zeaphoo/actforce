# Design

## Context

ActForce 当前模型配置事实：

- 后端 `crates/actforce-core/src/llm.rs` 用 SQLite `llm_providers` / `llm_models` 保存 provider
  与模型；provider 由管理员通过 `/api/llm/*` 管理，普通用户只读启用目录；API Key 存在
  `llm_providers.api_key`（只写不读，返回 `api_key_set`/掩码），模型字段覆盖成本、上下文、能力、
  compat、thinking 映射等，默认模型由 `llm_models.is_default` 唯一索引保证。
- 离线模型目录编译在 `crates/actforce-core/assets/model-catalog.json`，通过
  `GET /api/llm/provider-presets` 提供给现有的 `AddProviderModal`；模型搜索/填充走
  `/api/llm/model-catalog/search`。
- 前端 `/settings/admin/models` 渲染 `ModelManagement` 主从树；`AddProviderModal` 展示硬编码推荐
  6 个预设，保存时 `createProvider` 后再调用 `importModels` 导入预设模型；模型发现/离线目录导入
  在 `AddModelsModal`；没有概览、统一添加流程或空状态引导。
- ActForce 现有鉴权只有应用账号 JWT（管理员/普通用户）与 `SecretStore`（`ACTFORCE_SECRET_KEY` 或
  `<data_root>/secrets.key`，XChaCha20-Poly1305，密文前缀 `v1:`），模型 provider 目前没有 OAuth。
- `quickpi-ai` 的 Anthropic provider 已保留 `is_oauth` 参数路径但默认关闭（v1 API Key only）；
  ActForce 不依赖 Node pi 运行时。

pi-star 的 `model-setup-redesign` 已验证统一添加流程、概览、地区推荐、连接即用编排与本地回环探测
的交互与安全边界；此后 `477612c`、`c2b1bf5` 又增加了按 provider TTL 的后台模型列表刷新/失败退避/
单飞、实时模型元数据优先合并、模型快照缓存（打开 Models 面板不触发刷新）、provider 用量打开即
查询、添加视图三区块/固定工具栏/Show all/推荐 8 卡片/OpenCode Go/柔和按钮样式，以及概览卡片自适应
网格/去行内启用开关/默认模型独立行/高级编辑入口位置等 UI 调整。ActForce 采用 pi-star 当前交互语义，
但按 SQLite、管理员权限、离线目录基线与 Rust 原生 OAuth adapter 适配。

## Goals / Non-Goals

**Goals**

- Models 设置默认打开已连接服务概览，高级编辑一步可达且既有能力不缺失。
- 一条连续流程完成推荐/本地/自定义服务的认证、连接、模型生成与结果摘要。
- 连接即用：SQLite 事务内完成 provider 创建/合并与目录基线导入，提交后尽力上游发现补齐；发现失败
  不回滚已保存凭据与目录模型；无默认模型时确定性兜底，不覆盖已有默认模型。
- 管理员可 OAuth 登录 7 个首期 OAuth provider，并在发现、连接、测试和聊天运行时使用 OAuth。
- 本地运行时一键探测与连接；严格限制在固定回环预设与匿名只读请求，不安装/不扫描。
- 现有 API Key provider、模型字段、离线目录、会话模型选择与回退行为保持兼容。
- 模型列表按 provider TTL/失败退避/单飞在后台刷新，实时元数据优先于旧快照但保留管理员字段覆盖；
  打开 Models 面板从缓存渲染、不触发刷新；模型选择器打开与生命周期事件机会式刷新并原地更新已挂载
  视图；服务端提供模型快照缓存避免重复解析。
- Provider 详情支持用量摘要打开即查询并保留缓存快照；不轮询关闭/未配置 provider，凭据不泄露。
- 所有管理/OAuth/探测/刷新/用量接口仅管理员可用；凭据加密落库且不出现在任何响应/日志/事件中。

**Non-Goals**

- 不安装/启动/下载/管理本地运行时，不扫描局域网或任意端口，不做 IP 定位。
- 不新增 Google/Bedrock 等协议适配，不改变三种已有 `api` 类型。
- 不引入 Node pi 运行时或 `@earendil-works/pi-ai` 依赖；OAuth 用 Rust 原生 adapter。
- 不做 OAuth provider 的所有可能生态或动态发现，只支持注册的 adapter 与被内置目录收录的已知 ID。
- 不迁移/覆盖现有模型与 provider 配置，不改变普通用户模型目录与 `LLM_*` 环境变量回退。
- 不做多管理员共享 OAuth 会话或 token 导出；OAuth 登录状态是实例级管理员配置。

## Decisions

### D1. 信息架构与屏幕状态

`/settings/admin/models` 内部由 `ModelManagement` 维护四种屏幕状态：

```text
overview  默认；已连接服务卡片概览；无服务时直接渲染添加视图
add       统一添加模型服务：推荐 / 本地 / 自定义
detail    单个 provider（或模型）详情；沿用并重组现有 ProviderDetail/ModelDetail
advanced  原树形编辑器；所有原 provider/model CRUD 与高级字段完整保留
```

- 概览卡片显示：ProviderIcon、名称、接入类型（订阅 / API Key / 本地 / 自定义）、认证方式
  （OAuth / API Key / 免认证）、状态（可用 / 已停用 / 未启用模型 / 需要重新登录；0 个启用模型即
  已停用）、启用/总模型数、独立整行的默认模型信息（若该 provider 持有默认模型）与「管理」按钮。
  不再显示每张卡的行内 provider 启用全部开关，模型启停统一在「管理」详情逐项操作；0 个启用模型
  显示为已停用状态。
- 排序：持有当前默认模型的 provider 优先；其余按当前地区目录推荐优先级，再按本地化名称排序；
  未知 provider 归 `extended`。
- 卡片与骨架使用紧凑自适应网格（`auto-fill minmax(210px, 1fr)` 语义，映射到 ActForce Tailwind
  网格），窄屏单列；标题行顺序为「已连接服务」标题 + 「高级编辑」按钮，右侧是地区选择与「添加
  服务」。
- 空概览直接把「推荐 / 本地 / 自定义」添加入口渲染在概览区，避免先点一次「添加服务」再空屏。
- 「高级编辑」入口保留原 `ModelSidebar` + `ProviderDetail` + `ModelDetail` + `AddModelsModal`
  能力；模型排序、启停、测试、批量启停、离线目录搜索/自动填充、上游发现、成本/thinking 映射等
  不改语义。
- 打开 Models 面板直接渲染缓存/数据库快照，不发起也不等待 provider 模型刷新；订阅后台刷新完成
  事件后原地刷新 provider/默认模型数据。

### D2. 统一添加服务流程

`AddModelService` 用显式状态机替换 `AddProviderModal`：

```text
choose ──(需要认证)──→ auth ──→ connecting ──→ done | error
  │                         │          │
  └──(本地/免密钥)──────────┴──────────┘
  └──(返回)── 按状态逐级回退，最终离开 add
```

- 状态：`step`（choose/auth/connecting/done/error）、`segment`（recommended/local/custom）、
  `query`、`regionPreference`、`showAll`、可选 `revealedMore`（兼容旧流程的二级展开语义）、
  `selection`、`summary`、`error`、`scrollTop`；状态只保存在组件内存中，离开/重新进入 add 时保留
  搜索词、地区、滚动位置与展开状态，不写存储。
- 布局：顶部返回栏（标题 + 推荐地区）下方是固定在内容区之外的 `.models-add-toolbar` 工具栏，
  左侧分段切换、右侧搜索框（仅推荐分段显示，搜索词保留后可切换分段）；内容区滚动，工具栏与
  搜索框不随内容滚走。加载骨架只在推荐分段且无搜索词时显示。
- 返回规则：`done → overview`；`error/connecting → auth`（若原始认证需要表单）否则 `choose`；
  `auth → choose`；`choose` 在「显示全部」展开态先回 3 张预览态，再退出 add；Escape 采用同样的
  逐级后退；概览空根时 Escape 交给 Settings 关闭，不产生无操作拦截。
- 服务卡片本身不整卡可点，仅按钮触发动作：已连接显示「已连接 · 管理」；支持 OAuth 显示「登录」；
  支持 API Key 显示「API key」；两者都有并排显示；本地/免认证显示「连接」。未连接按钮无论单按钮
  还是双按钮都使用同一柔和强调样式（对应 `.is-add`：透明强调底、强调色边框/文字），已连接管理
  按钮使用更轻的次要样式（`.is-manage`），不再对单按钮使用高饱和实色主按钮。按钮进入 auth 时
  复用 API Key 表单或启动 OAuth 流程。
- 认证组件复用现有 API Key 输入/保存逻辑与新增 OAuth 面板，不复制第二套 provider 表单。自定义
  端点走独立渐进披露表单；本地走探测面板。
- 焦点：进入 add 聚焦标题或搜索框，返回恢复触发按钮焦点；状态区域使用 `aria-live="polite"`，
  错误使用 `role="alert"`；加载中显示骨架/占位而非空白闪烁；主要可点区域高度不低于 44px，窄屏单列。

### D3. 服务商目录元数据、地区与搜索

- 后端 `GET /api/llm/provider-presets` 继续返回内置目录 provider（`id`、`name`、`api`、
  `base_url`、`models`），新增 `authMethods`（`["apiKey"]` / `["apiKey","oauth"]` /
  `["oauth"]`）与可选 `oauthLabel`；其值来自已注册的 OAuth adapter，是前端是否显示「登录」按钮的
  唯一依据。
- 前端新增纯逻辑模块（建议 `web/src/lib/models/provider-catalog.js`）保存静态元数据：
  `tiers`（按地区 recommended/common/extended + order）、`regions`、`tagline`（i18n key）、
  `keyUrl`、`docsUrl`、`recommendedModels`。元数据只做排序/标注，不决定 provider 是否存在；
  未知或新增 provider 回退 `extended` 按名称排序，仍可被搜索到。
- 地区偏好：`auto` / `cn` / `intl`，存 `localStorage`（建议 key
  `actforce:provider-region-preference:v1`）。`auto` 只按当前界面语言推导：`zh` → `cn`，其它 →
  `intl`；绝不读取 IP、时区或网络位置。界面显示实际生效地区并允许随时显式切换。
- 地区元数据补充 `opencode-go`：两个地区均为 recommended，order 8；原 intl 推荐顺序在
  `github-copilot` 之后顺延；推荐卡片上限默认改为 8（`recommendedLimit = 8`）。
- 推荐分段无搜索时 MUST 按三个带标题区块渲染：Recommended（当前地区推荐，最多 8 张）、Common
  （`common` 层级）、All（其余 provider 按层级/名称排序，默认最多预览 3 张 + 若还有更多则追加
  一张「显示全部」虚线卡）。点击「显示全部」后追加剩余卡片，**已显示卡片保持原槽位与相对顺序**，
  虚线卡移除；不重新排序、不移动已有卡片。
- 已连接 provider 在添加视图中 MUST 留在所属的推荐/常用/全部层级内并显示「已连接 · 管理」，
  不再从可选列表移出或单列「已连接」区块；搜索覆盖全部 provider，忽略分段与层级，对 id/名称/
  tagline（及本地/自定义关键词）匹配，分组按地区相关度排序；搜索在推荐分段工具栏直接可用，
  清空后回到三区块。
- 选择 `auto` 地区时选择框只显示「自动」，不再在旁重复显示解析后的实际地区文字；排序仍按实际
  地区生效。按 Esc 先退出显示全部/搜索，再离开添加视图。

### D4. 连接即用编排与服务端接口

新增两个管理员接口（可放在 `llm` 模块内或其子模块）：

```text
POST /api/llm/providers/discover
  body: { providerName?, baseUrl, api, apiKey?, headers?, providerId? }
  → { models: [...], endpoint, warning? }

POST /api/llm/providers/connect
  body: {
    intent: "recommended" | "local" | "custom",
    providerId?, name, api, baseUrl,
    auth?: { method: "apiKey", apiKey? } | { method: "oauth" } | { method: "none" },
    models?: [...],          // 目录基线或手动模型（可选）
    baseline?: "catalog" | "manual" | "none",
    headers?, compat?, models...,
    discover?: boolean
  }
  → {
    providerId, status: "created" | "merged", provider,
    summary: {
      providerId, providerName, authMethod,
      baselineImported, discoveredCount, appendedFromDiscovery, enabledCount, totalCount,
      defaultModel: { provider, modelId, autoSet } | null,
      enabledScopeAdjusted, discoveryWarning, reauthRequired?
    }
  }
```

- `connect` 在一个数据库事务中：
  1. 校验名称（非空、大小写不敏感唯一）、`api`（只允许现有三种）、规范化 `base_url`（scheme/host
     小写、去默认端口、去尾部斜杠、拒绝包含空白/控制字符/userinfo/query/fragment）；
  2. 查找合并目标：先按规范化 `base_url` + `api` 匹配已有 provider，找不到时若请求带 `providerId`
     且命中则复用，否则新建（名称由前端提供唯一值；重名返回 409 `name_conflict` 并保留输入）；
  3. 合并时保留已有 provider 的 `name`、`api`、`base_url`、`headers_json`、`compat_json` 等非空
     字段，只补齐缺失项；显式认证输入按 D8 更新认证方式（API Key / OAuth 已在流程中完成落库）；
  4. 导入调用方给出的模型（内置目录基线或手工模型），按 `(provider_id, model_id)` 去重，只追加缺失
     项，保留已有模型全部字段（含启用/默认/上下文/成本/thinking/兼容等用户修改），新模型默认启用；
  5. 确保 provider `is_enabled=1`；若该 provider 所有模型都未启用则启用新导入模型或确定性第一个
     模型；不触碰其他 provider；
  6. 若不存在任何 `is_default=1` 模型，确定性地选择默认模型：优先静态目录 `recommendedModels` 中
     匹配且已启用的模型，否则该 provider 排序后的第一个已启用模型；设置 `is_default=1`。已有默认
     模型绝不替换；
  7. 提交事务。
- 事务提交后（若 `discover !== false` 且 provider 可用认证）尽力执行上游 `/models` 发现（有界超时，
  默认 10s）：成功则对返回模型在第二个事务中只追加缺失模型（同样保留已有字段并落库），失败/超时/
  返回无效时保持 provider 与基线模型不变，只返回 `discoveryWarning`（可重试）；发现成功后重新统计
  `discoveredCount/enabledCount`。网络调用不得包裹在数据库事务内。
- 连接/认证写入成功 MUST 使该 provider 的模型刷新新鲜度与模型快照缓存失效；发现失败也保留失效状态
  让下一次机会式刷新重试。写入后前端派发模型刷新/目录变更事件，已挂载的 Models 面板、模型选择器与
  EnabledModelsSection 原地重新读取。
- 默认模型选择规则对内置目录 provider 的 `recommendedModels` 来自前端/目录元数据；服务端使用内置
  目录 provider 的模型顺序作为回退，保证确定性且可测试。
- 前端 `lib/models/model-setup.js` 负责调用 connect（以及 OAuth 完成后的 connect）、处理超时/取消、
  生成摘要和动作状态；重试发现调用 `POST /api/llm/providers/{id}/discover` 后合并缺失模型（或调用
  connect 的 discover-only 幂等路径），不重复写认证凭据。
- 完成摘要动作：「开始使用」关闭 Settings/返回聊天并触发模型目录刷新事件（现有
  `notifyModelCatalogChanged` 与聊天模型选择器刷新）；「查看模型」进入该 provider 详情；发现失败
  提供「重试」与「手动添加模型」；默认模型显示「更换」入口（进入详情/模型列表设默认）。
- 自定义连接前发现使用 `POST /api/llm/providers/discover`，不写数据库；若没有模型，切换到
  manual 模式允许手动模型行后继续 connect。内置目录 provider 默认先通过 `baseline: "catalog"`
  导入目录模型，再尽力上游发现补齐；网络失败不影响目录模型可用。

### D5. 本地模型探测与连接

- 新增管理员路由 `POST /api/llm/local-providers/probe`，请求不接收目标主机；只访问固定预设：

```text
ollama              http://127.0.0.1:11434   （/v1/models + /api/tags 识别与计数）
lm-studio           http://127.0.0.1:1234
llama.cpp/LocalAI/OpenAI-compatible (共享) http://127.0.0.1:8080
vllm                http://127.0.0.1:8000
sglang              http://127.0.0.1:30000
```

- 实现约束：并发探测；单项超时约 1s、整体约 3s；只读 GET；不带 Authorization/API Key/Cookie；
  不跟随重定向；`no_proxy`；响应体上限（建议 512KB）；按响应内容区分 8080 上的 llama.cpp /
  LocalAI / OpenAI-compatible；返回候选（kind/name/baseUrl/modelCount/样本模型）与不可达原因。
  不自动安装、启动、下载或执行任何命令，不扫描局域网或任意端口。
- 前端「本地」分段打开即自动探测一次，提供「重新检测」；离开分段/卸载时中止请求；结果只保留内存。
  已发现卡片显示名称、地址、模型数、连接按钮；同 Base URL 已连接的 provider 显示「已连接 · 管理」
  并复用；点击连接使用 `openai-completions`、无 API Key，models 来自本次发现（再尽力用
  discover/preview 补全，失败保留探测样本），走 `connect` 事务合并并保留已有字段。
- 未发现时展示至少 Ollama / LM Studio / llama.cpp 的启动提示与可复制示例命令、文档链接；手动地址
  输入始终可见。手动地址校验为合法 http/https URL；非回环地址标注为手动地址，明文 HTTP 给出警告
  但允许显式继续；连接成功后同样走连接即用编排与摘要。

### D6. 自定义端点渐进披露

- 基础字段：名称（可选，默认从 URL 主机名生成且保证唯一）、接口格式（`openai-completions` /
  `openai-responses` / `anthropic-messages`）、Base URL（必填）、API Key（可选，留空表示免认证）。
- 默认折叠高级设置：自定义 headers、compat JSON、模型手动编辑行（ID、名称、api/base_url 覆盖、
  reasoning、输入模态、上下文窗口、最大输出、输入限制、成本/阶梯成本、thinking 映射——沿用现有
  `ModelDetail` 字段，不新增未支持的 provider 级采样参数）；输入框空值才能从目录/发现补全。
- 主操作「连接并获取模型」：先调用无状态 discover（有界超时）；无模型时进入 manual 模式并提示可
  手动添加模型后继续，已填字段不丢；校验失败在字段附近显示可翻译错误；请求中按钮忙碌且防重复提交；
  失败错误文本必须脱敏（不包含完整 API Key）。
- 同规范化 Base URL + 相同 `api` 已有 provider 时复用并合并模型，不新建重复条目；API Key 更新按
  D8 切换认证方式。

### D7. 本地/目录基线与上游发现顺序

推荐 provider、OAuth provider、本地与自定义统一遵守：

1. 先建立/合并 provider 与其可用模型基线（推荐 provider 使用内置离线目录模型；本地使用探测样本/
   发现模型；自定义使用预发现或手动模型）；
2. 立即落库（connect 事务）并确保 provider 启用、新模型启用；
3. 再尽力请求上游 `/models`，只追加缺失 `(provider_id, model_id)`；
4. 发现失败只产生 warning，不否定已保存的 provider/凭据/目录基线；摘要仍可「开始使用」；
5. 不自动修改其他 provider，不覆盖已有模型字段，不替换已有默认模型。

理由：ActForce 内置离线目录已提供上下文、能力、成本等基线元数据；即使网络暂时不可用或服务商
`/models` 暂不支持，连接也能立即产生可用模型，而发现成功再补齐目录外新模型。

### D8. Provider 认证方式与 OAuth 凭据模型

- `llm_providers` 增加 `auth_type TEXT NOT NULL DEFAULT 'none' CHECK (auth_type IN
  ('none','api_key','oauth'))` 与 `auth_version INTEGER NOT NULL DEFAULT 0`。迁移将已有
  provider 中 `api_key` 非空者回填为 `api_key`，其余为 `none`。
- 一个 provider 同一时刻只有一个生效认证方式：
  - 创建/更新 API Key：`auth_type='api_key'`，写入/清除 `api_key`，并删除该 provider 的 OAuth
    凭据（若存在），`auth_version += 1`；
  - OAuth 登录成功：`auth_type='oauth'`，清除 `api_key`，写入加密 OAuth 凭据，
    `auth_version += 1`；
  - 退出 OAuth/断开认证：删除 OAuth 凭据，`auth_type='none'`，`api_key=NULL`，
    `auth_version += 1`；provider 与模型保留，但该 provider 在执行测试/发现/推理前返回明确的
    “需要重新登录/配置认证”状态；
  - 本地/免密钥自定义仍为 `none`，provider 与模型可用（与现有允许无 Key 语义兼容）。
- 任何认证方式变化（API Key 保存/清除、OAuth 登录/退出/刷新失败重登）MUST 同时失效该 provider 的
  刷新新鲜度与快照缓存，下一次机会式刷新会重新拉取上游模型列表。
- 新增 `llm_provider_oauth` 表（`provider_id` 主键、外键级联删除）：至少
  `credential_ciphertext TEXT NOT NULL`、`expires_at INTEGER`、`account_label TEXT`、
  `updated_at DATETIME`。完整 OAuth credential JSON（access/refresh/expires/type/scope/额外字段）
  用 `SecretStore` 加密，AAD 使用 `llm-oauth:<provider_id>` 与 connector 密文域隔离；不保存明文
  token；读取接口不返回 ciphertext。
- `GET /api/llm/providers` 扩展返回认证摘要：`auth_type`、`api_key_set`/`api_key_hint`（仅 API
  Key）、`oauth_connected: bool`、`oauth_label`、`oauth_status: "connected"|"expired"|"error"`
  （不返回 token/refresh/scope 原文）；`GET /api/llm/catalog` 保持不含任何连接/认证信息。
- 凭据版本 `auth_version` 与 token 哈希纳入模型解析 fingerprint：认证刷新或切换后，现有会话缓存
  在下一次请求前重建，不中断运行中的生成；刷新失败返回可读错误并标记需要重新登录，不退回旧
  token。

### D9. OAuth 流程协议与流总线

- 流程面向管理员：`POST /api/llm/oauth/{provider}/start`（管理员鉴权）返回
  `{ flowId, channel: "auth:<flowId>" }`；只允许已注册 OAuth adapter 且 provider 内置目录存在的
  ID，未知/未支持 provider 返回 404。同一管理员/同一 provider 已有活跃 flow 时先取消旧 flow；
  flow 有效期 10 分钟，超时、取消、断连或服务重启后清理待处理项。
- 事件通过现有 `/stream` 总线新增通道 `auth:<flowId>` 投递，通道只允许对应发起管理员订阅（服务端
  记录 flow 所属用户/管理员角色；非发起者订阅返回 `sub_err`/不发送事件）。开始接口先创建通道并
  缓存初始事件，订阅不会丢失授权 URL/设备码。事件形态统一为 JSON：

```text
{ type: "auth", url, instructions, token? }
{ type: "device_code", userCode, verificationUri, intervalSeconds, expiresInSeconds }
{ type: "prompt_request", token, message, placeholder? }
{ type: "select_request", token, message, options: [{ value, label }] }
{ type: "progress", message }
{ type: "success", providerId, authMethod: "oauth", accountLabel? }
{ type: "error", message }
{ type: "cancelled" }
```

- 管理员交互通过 `POST /api/llm/oauth/{flowId}/reply` 提交 `{ token, value }`，通过
  `POST /api/llm/oauth/{flowId}/cancel` 取消；仅 flow 所属管理员可操作。prompt/select 的 token 随机、
  一次性消费；事件与接口绝不包含 access/refresh token、client secret 或完整回调 URL 中的敏感值
  （callback URL 仅在当前管理员自己的前端表单提交，不在广播事件/日志中回显完整凭据；错误信息脱敏）。
- Provider adapter 抽象（Rust trait）统一负责：
  - `start(context) -> FlowEvents`（生成 PKCE/state/device code、返回授权链接或设备码）；
  - `handle_reply`/`poll`（授权码交换、设备码轮询、token 端点）；
  - `refresh(refresh_token)`（刷新 access token 与过期时间）；
  - `apply_auth(request)`（为测试/发现/推理注入 provider 所需头/参数/base URL 覆盖）。
  首期 adapter 与内置目录 provider ID 对齐：
  - `anthropic`：PKCE 授权链接 + 粘贴回调/授权码，`anthropic-messages`，OAuth 时启用
    `quickpi-ai` 的 `is_oauth` 系统/请求头路径；
  - `github-copilot`：GitHub 设备码登录 + Copilot token 交换，`openai-completions`，注入 Copilot
    请求头；
  - `openai`：ChatGPT 订阅 OAuth 流程，`openai-responses`，注入 OAuth 所需头/设备参数；
  - `openrouter`：OpenRouter OAuth（PKCE 授权链接/回调或粘贴），`openai-completions`；
  - `xai`：xAI 订阅 OAuth 流程，`openai-responses`/对应 API 适配；
  - `kimi-coding`、`meta`：各自订阅 OAuth 流程与对应协议/请求头适配。
  若某个 provider 的 OAuth adapter 暂未实现，`provider-presets` MUST NOT 声明其 `oauth` 认证方式，
  UI 只显示 API Key，后端 start 返回不支持。
- 所有 OAuth HTTP 请求使用有界超时与响应大小限制；不跟随不受信重定向；错误状态只映射为可读消息，
  不输出 token/secret。若流程需要 loopback 回调监听，只允许绑定 `127.0.0.1`/`::1` 的随机端口，单次
  有效、短生命周期并校验 state/PKCE；不监听公网地址。
- OAuth 流程成功落库后 MUST 失效该 provider 的刷新新鲜度与模型快照缓存，并像 API Key 保存一样触发
  一次客户端刷新事件；退出登录同样失效。

### D10. 运行时与模型操作使用 OAuth

- 解析 provider 凭据时按 `auth_type`：
  - `api_key` 使用 `api_key`；
  - `oauth` 解密读取 OAuth 凭据；若 access token 缺失或距过期 < 5 分钟且存在 refresh token，则在
    每 provider 单飞锁内刷新（同一 provider 并发请求只发起一次 refresh），成功后更新加密凭据、
    `auth_version` 与过期时间；失败将 `oauth_status` 标记为 `error` 并返回“需要重新登录”的可读错误；
  - `none` 不发认证头（本地/免密钥端点）。
- 模型测试、provider 测试、上游发现、连接、provider 用量查询与 QuickPI 会话创建/发送前统一走同一
  凭据解析函数；`ResolvedModel` 增加认证类型/额外头（或等价字段），传给 `quickpi-ai` provider；
  `quickpi-ai` 实现 OAuth 请求形态所需的头/参数（至少 Anthropic 的 `is_oauth` 路径与 Copilot 头），
  未知协议/OAuth 组合在保存/连接或运行前给出明确错误而非请求失败后暴露响应细节。
- OAuth 事件成功只表示凭据已加密保存；随后前端调用 connect 流程导入内置目录模型、尝试上游发现并
  确保可用性，最终摘要区分“认证已连接”与“模型发现失败可重试”。

### D11. 空状态与入口

- 聊天模型选择器无可用模型时：
  - 管理员看到「配置模型」按钮，导航到 `/settings/admin/models` 并携带一次性状态
    `{ modelsView: "add" }`；ModelsConfig/AdminPage 读取后直接落在添加视图（有可用推荐默认推荐，
    否则本地），并由 `notifyModelCatalogChanged` 在连接后刷新聊天模型目录。
  - 普通用户只看到“暂无可用模型，请联系管理员配置”的可读提示，不暴露管理设置入口。
- 管理员普通入口（侧栏/设置导航）打开 `/settings/admin/models` 仍进入已连接服务概览，不强制添加。
- 管理页空 provider 状态直接内嵌添加入口；添加视图的返回与焦点恢复遵循 D2；「开始使用」关闭设置
  并返回聊天（沿用 Settings 关闭语义，保留来源返回路径），然后触发模型目录刷新。
- 全局模型刷新触发点：应用启动、`window.focus`、`visibilitychange` 变为可见、`online` 事件、聊天
  `ModelPicker` 打开、provider/认证/连接保存后（失效后机会刷新）；打开 Models 面板本身 MUST NOT
  触发刷新或等待刷新。客户端 `model-refresh` 模块负责 10 秒最小触发间隔与单飞，收到
  `changed=true` 时派发事件；Thread/Models 面板/EnabledModelsSection 订阅事件并原地重读。

### D12. 界面系统与本地化

- 复用 ActForce Tailwind 设计 token（`bg-card`、`border-border`、`surface-2`、`text-muted-foreground`、
  `action`、`destructive`、`warning` 等）和现有 `models/ui.jsx` 基础类；新增界面不得使用字面颜色或
  仅靠颜色表达状态，状态必须配合文字/图标/ARIA。
- 对齐 pi-star 最新视觉语言但映射到 ActForce token：主操作按钮使用柔和强调底/边框/文字而非高饱和
  实色块（`bg-action/10`、`border-action/40`、`text-action` 语义）；卡片使用紧凑圆角容器与自适应
  网格；已连接/未连接按钮层级区分清晰；设置侧栏行与活动标签沿用现有 ActForce 设置风格，仅调整
  Models 相关控件，不照搬 pi-star CSS 变量。
- Kimi 图标 MUST 使用黑色品牌底 + 白色图形的 sprite/RGBA，确保浅色主题下清晰可见。
- 正文可读字号不低于 12–13px；主要触控目标高度/宽度至少 44px（至少按钮可点区域满足），窄屏概览
  单列、摘要动作纵向排列、无横向溢出；加载用骨架/占位，不使用整屏空白闪烁。
- 焦点进入/恢复、Tab 顺序、逐级 Escape、`aria-live="polite"` 状态播报、`role="alert"` 错误、
  外部链接安全属性（`target=_blank rel=noopener noreferrer`）。
- 新增文案全部进 `web/src/locales/en.js` 与 `zh.js`，路由文案用集中映射避免裸字符串；测试至少覆盖
  两套 locale 的 key 完整性。

### D13. 测试与兼容边界

- 后端函数级/事务级 tokio 测试覆盖：无状态发现（成功/非 2xx/超时/过大/无密钥泄露）；connect（新建、
  同 Base URL+api 合并、字段保留、只追加缺失模型、同名冲突、非法 URL/api、无 Key 本地、默认唯一与
  不替换已有默认、事务回滚、目录基线 + 发现失败保留基线）；本地探测（只请求固定回环预设、无
  凭据/重定向/代理、单项与总超时、8080 识别、管理员权限）；OAuth（PKCE/state、设备码 pending/
  slow_down/expiry、取消清理、凭据加解密、刷新单飞与失败标记、token 不出现在响应/流事件/日志、
  请求头注入、管理员与 flow owner 权限）；现有 CRUD/目录/默认/回退测试不回归。
- 后端额外覆盖模型刷新：TTL 分类/到期判断、失败指数退避与成功清零、单飞并发、sweep 全局单例与
  并发 2、实时元数据解析与合并优先级、人工覆盖保护、刷新不删除模型/不改启停默认排序、失败保留旧
  模型、快照缓存命中与写入失效、刷新接口 admin 权限；provider 用量端点成功/不支持/认证不可用/
  失败/超时/超大响应/凭证不泄露。
- 前端纯逻辑 Node 测试覆盖：地区推导与排序/搜索/未知 provider、三区块与 Show all 槽位、推荐
  8 卡片上限与 `opencode-go`、已连接留在层级；添加状态机返回、状态保留、Escape 分层；概览排序/
  状态/计数（0 启用 disabled）；模型刷新节流/单飞/changed 事件；连接编排摘要与发现失败/重试/默认
  不覆盖；本地预设与 URL 校验/复用；自定义校验/合并/手动模型；OAuth 事件归并与错误脱敏；用量
  缓存格式化；locale 完整性。
- 保持现有 `/api/llm/providers` 等接口与模型字段兼容；迁移为新增列/表并提供 down 迁移；旧 API Key
  provider 无需重新保存即可继续工作和被连接流程复用。

### D14. 模型列表新鲜度、后台刷新与实时元数据

ActForce 用 SQLite 替代 pi-star 的 `model-refresh.json` + `models-store.json`：

- 新增 `llm_provider_refresh` 表（`provider_id` 主键、`last_success_at`、`last_attempt_at`、
  `failures`、`backoff_until`、`last_error`）。TTL：回环地址 5 分钟；网关 provider
  （`openrouter`、`vercel-ai-gateway`、`opencode`、`opencode-go`、`ant-ling` 等）3 小时；
  内置目录 provider 12 小时；其他自定义 1 小时。失败退避 `5m * 2^(failures-1)` 封顶 6 小时；
  成功清零。
- 刷新并发：每个 provider 一个异步锁（同一 provider 同时只一个上游请求）；全局 stale sweep 用原子
  标志保证同时只一个，按批并发最多 2 个 provider。显式刷新单 provider 绕过 TTL/退避；`stale:true`
  遵守 TTL/退避；无 provider 的 `stale:true` 扫描所有到期可用 provider。
- 路由 `POST /api/llm/models/refresh`（管理员）：body `{provider?, stale?}`；响应
  `{completed, changed, refreshed?, failed?, skipped?, reason?, source?, models?}`。`changed=true`
  仅当实际写入/更新了模型行；失败返回 `reason:"provider"`（含脱敏 `providerError`），绝不把离线
  目录覆盖到失败 provider 上。
- 实时元数据解析：`/models` 支持顶层数组或 `data/models/results/items`，提取名称、上下文/输出上限
  （含 `limit.context/output` 等）、推理能力与 effort 列表（转为 thinking map）、输入模态（归一化
  text/image）、价格（常见嵌套结构）；过滤非聊天类型（embedding/image/audio/video/tts/rerank/
  moderation/decision）；限制条数与响应体大小。
- 合并规则：从内置离线目录匹配的模型作为新模型基线，叠加实时元数据；已有模型只更新未被人工覆盖的
  自动元数据字段（`metadata_overrides_json` 记录管理员通过 PATCH 显式提交的字段）。刷新 MUST NOT
  删除已有模型（保留会话引用与管理员配置），MUST NOT 改 `is_enabled`、`is_default`、`sort_order`、
  api/base_url/headers/compat/thinking map 覆盖或用户其它字段。迁移时已有模型把非空自动字段保守
  记为人工覆盖，避免升级后刷新静默覆盖既有配置。
- 失效与缓存：任何 provider/model 写入、API Key/OAuth 认证变化、connect、discover、import、
  手动刷新成功后均清对应 provider 的刷新状态（全文件写入清全部）并清内存模型快照缓存。
  `GET /api/llm/providers` 与 `GET /api/llm/catalog` 使用内存快照缓存（带修订号/数据库版本 key），
  写操作显式失效；刷新只读数据库并生成新快照。应用打开 Models 面板不触发刷新，只订阅已完成事件。
- 前端 `model-refresh.js`：`requestStaleModelRefresh({force?})` 单飞 + 10 秒最小触发间隔，POST
  `{stale:true}`；`changed=true` 时派发 `actforce:models-refreshed` 事件；`onModelsRefreshed` 订阅。
  AppShell/ChatPage 在启动、focus、visibility 可见、online 触发；`Thread` 的 ModelPicker 打开时
  触发但不阻塞（先展示缓存列表）；Models 面板/EnabledModelsSection/Thread 订阅事件重读。
- 与 pi-star 的差别：ActForce 的模型是管理员维护的 SQLite 注册表，后台刷新按“更新/追加”而不是
  替换 `models-store.json` 快照，因此不自动删除远端消失的模型，并加字段级覆盖保护已有管理员编辑。

### D15. Provider 用量摘要

- 新增管理员路由 `POST /api/llm/provider-usage/query`（`{providerId}`）；支持首期有公开余额/用量
  端点的 provider（DeepSeek、OpenRouter、Moonshot/Moonshot CN、MiniMax/MiniMax CN、Vercel AI
  Gateway、OpenCode Go、Kimi Coding；如后端目录有对应 provider 可扩展 OpenAI Codex）。每个 provider
  有端点与响应映射表，输出统一 `report`（`capturedAt`、`buckets`（percent/currency/count，含
  `resetsAt`/`period`）与 `metrics`）；不支持 provider 返回 400 可读错误。
- 凭据：走现有凭据解析（API Key 或 OAuth access token，必要时单飞刷新），仅发往固定官方端点；
  15 秒超时、响应体上限 64KB、不跟随重定向、错误脱敏；未配置/认证不可用返回
  `{status:"auth-unavailable", message}`，上游失败返回 `{status:"query-failed", message}`，
  成功返回 `{status:"ready", report}`；服务端不持久化用量结果。
- 前端 `ProviderUsageSummary` 仅在受支持 provider 的 API Key/OAuth 详情中渲染，`enabled` 为
  provider 已连接/已配置；读取 localStorage 缓存键 `actforce:provider-usage:v2:<providerId>`，先
  渲染上一份快照；打开详情时每个 provider 自动查询一次（`autoQueriedRef` 防重复），手动刷新始终
  可用；显示更新时间、百分比进度条（`role="progressbar"`）、其他额度/指标网格与错误提示；详情
  关闭/未连接不轮询；缓存写入失败不影响主流程。

### D16. 最新添加/概览 UI 细节落地

- 添加视图工具栏固定在 topbar 下方、滚动区之外：左分段开关、右搜索输入（仅推荐分段）；推荐分段
  无搜索时按 Recommended/Common/All 三区块渲染，All 默认 `ALL_PREVIEW_SIZE=3` + 「显示全部」虚线
  卡；点击后展开其余全部，已显示卡片不重排；状态机提供 `showAll`/`revealedMore` 语义并支持返回
  回到预览级。
- 推荐卡片上限 8，`opencode-go` 两地区 recommended(8)；已连接卡片留在原层级并带 `.is-manage`
  样式，未连接登录/API key/连接按钮统一 `.is-add` 柔和强调；卡片网格自适应填充（最小约 220px），
  概览卡片/骨架网格最小约 210px，概览卡片不再显示开关；默认模型作为独立整行位于模型计数下方；
  「高级编辑」按钮移到「已连接服务」标题右侧；地区选择在 `auto` 下不重复显示解析后地区文字。
- 匹配 ActForce token 的样式落地：`ConfigButton`/`models/ui.jsx` 增加柔和强调按钮类；紧凑卡片
  圆角/间距；Kimi sprite 改为黑色底白色图形；保留现有深色/浅色主题对比与 44px 可点击区域。

### D17. OAuth 与刷新/用量联动

- OAuth 登录/退出/API Key 切换在更新凭据的事务后调用同一刷新失效函数（清 `llm_provider_refresh`
  对应行与快照缓存），前端连接/保存流程派发模型刷新事件；OAuth 登录成功后的 connect 发现失败不
  重试登录，后续 stale 刷新可重新拉取。
- Provider 用量查询复用凭据解析函数；OAuth provider 使用解密后的 access token（必要时先单飞
  刷新），刷新失败返回需要重新登录错误，不泄露 token。

## Risks / Trade-offs

- **OAuth 多 provider 差异与维护成本**：每个订阅 provider 的授权/刷新/请求头不同，需 adapter 隔离与
  独立测试；未实现 adapter 不得在 UI 显示登录按钮，避免不可用入口。首期范围限定内置目录 7 个
  OAuth provider，后续新增只加 adapter 与目录元数据。
- **Token 泄露风险**：OAuth token 比 API Key 更长生命周期且可刷新；使用现有 SecretStore 加密、
  AAD 域隔离、日志/错误/事件脱敏、凭据不出现在任何 GET 响应；事件只传流程提示不传 token。刷新
  并发与失败需单飞和明确重新登录状态，不能静默用过期 token。
- **OAuth 流程长连接中断/超时**：流总线断连、服务重启或 10 分钟超时会清理 flow；前端支持重新发起
  登录与取消；初始授权事件在订阅时回放避免竞态丢失。
- **自动合并误伤用户配置**：按规范化 Base URL + api 合并并保留已有非空字段与模型用户修改，仅追加
  缺失模型；显式同名不同地址返回 409；测试覆盖合并幂等与字段保留；必要时用户可在高级编辑调整。
- **目录基线可能导入大量模型**：保持现有预设导入全部目录模型的行为，连接后显示基线/发现/启用
  数量；管理页提供批量启停，摘要与概览计数明确；不把模型自动写进 `enabledModels` 之类不存在的作用域。
- **发现失败与连接成功混淆**：摘要区分“已连接（凭据与目录基线已保存）”和“上游模型列表未取得”，
  重试/手动添加不重复写凭据、不回滚 provider。
- **本地探测在部分系统变慢或误判**：固定预设、并发、约 1s/3s 超时、无凭据；手动地址始终可用；
  结果不持久化不轮询；不扫描局域网。
- **地区推荐主观/需维护**：静态元数据只影响优先级，所有 provider 仍可搜索；未知 provider 有
  `extended` 回退顺序；单测锁定排序规则，地区可由管理员显式覆盖。
- **运行时 OAuth 适配**：`quickpi-ai` 目前 Anthropic OAuth 路径关闭、Copilot/OpenAI 需要额外头；
  需为每个首期 OAuth provider 增加协议层测试（mock upstream 断言 Authorization/额外头/base URL），
  不支持的组合在连接或发送前明确拒绝。
- **管理员权限与单用户聊天背景**：模型管理仍仅管理员可写；普通用户只读目录且无管理入口；探测、
  刷新、用量和 OAuth 路由必须管理员鉴权，避免普通用户触发本地网络访问或绑定 OAuth 账号。
- **后台刷新覆盖管理员编辑**：实时上游元数据可能比内置目录更准，但 ActForce 的模型字段由管理员
  维护；用 `metadata_overrides_json` 保护显式编辑字段、迁移时保守回填已有模型，并明确刷新不删除
  已有模型/不改启停默认排序；失败退避与失效率测试锁定。
- **后台刷新与缓存一致性**：多标签页/并发触发可能重复请求或返回旧快照；客户端单飞+10 秒节流，服务端
  provider 锁/全局 sweep 标志/修订号缓存失效与刷新事件共同保证；`changed=false` 不派发事件避免
  无效重载；打开 Models 面板不触发网络避免首屏变慢。
- **Provider 用量端点差异与隐私**：不同 provider 返回结构不同且可能包含敏感字段；每 provider 独立
  解析与测试，响应只保留归一化用量，不保存原始响应、不记录凭据；超时/大小/重定向限制与脱敏错误
  防止泄露。
- **实时元数据字段解析漂移**：上游 `/models` 格式并非统一契约（OpenCode/OpenRouter 等提供更丰富
  字段）；解析器按常见路径+fallback，未知字段丢弃、解析失败按空/失败处理但保留旧列表，测试覆盖
  代表响应与过滤非聊天类型。

## Migration Plan

1. 新增 `0016_model_provider_auth.up.sql` / `.down.sql`：新增 `llm_providers.auth_type` /
   `auth_version`、`llm_provider_oauth` 表、`llm_provider_refresh` 表与 `llm_models.metadata_overrides_json`；
   回填已有 `api_key` provider 的 `auth_type='api_key'`、已有模型的非空自动字段保守回填人工覆盖；
   down 删除新表与列，保留原 `api_key` 列。
2. 先落后端辅助模块（URL 规范化、模型基线/合并事务、无状态发现、本地探测、OAuth adapter 与
   加密存储、token 刷新/凭据解析、模型刷新/退避/单飞/实时元数据合并、快照缓存、provider 用量），
   补 tokio 测试；现有路由与目录保持可编译可运行。
3. 接入 `/stream` 的 `auth:<flowId>` 通道与 OAuth 路由，前端增加 OAuth 事件客户端与认证面板，
   先验证登录/取消/重新登录/退出登录，再接入连接编排。
4. 前端先加纯逻辑模块与测试（目录/三区块/Show all/刷新客户端/状态机/连接编排/本地/自定义/用量
   缓存），再做概览/添加/详情/高级编辑屏幕编排、生命周期刷新与模型选择器触发、provider 用量组件、
   本地与自定义面板、聊天空状态入口、视觉样式与双语文案。
5. 更新 `docs/online-llm-models.md`（明确 OAuth 与本地模型已在范围内）、`README.md`（如涉及能力
   说明）与 `CHANGELOG.md`；跑 `cargo test -p actforce-core`、`cd web && pnpm test`、
   `cd web && pnpm build` 与 `openspec validate redesign-model-setup --strict`。
6. 手工烟测：推荐 API Key provider 连接（目录基线 + 发现成功/失败重试）、模型列表刷新（TTL/
   退避/单飞/缓存/打开 Models 面板不触发/选择器触发/事件原地更新/实时元数据与人工覆盖）、OAuth
   登录（至少 Anthropic 与 GitHub Copilot）、provider 用量打开即查询与缓存、本地探测连接与手动
   地址、自定义预发现/手动模型/同地址复用、已有 provider 合并保留字段、默认模型不替换、退出
   OAuth 后状态与重新登录、三区块/固定工具栏/Show all/概览新布局、无模型管理员入口与刷新聊天模型
   目录、权限与密钥泄露检查。

## Open Questions

- 首期 OAuth provider 范围已收敛为内置目录中具备 OAuth 的 7 个 ID（见 D9）；其中 `kimi-coding`、
  `meta` 的授权/刷新细节需在实现前用真实端点 spike 验证，若某个 adapter 无法在无水合较大改动的
  情况下完成，应先在 `provider-presets` 中关闭其 `oauth` 声明并记录后续变更，不得显示不可用登录
  按钮。
- 推荐卡片上限已按 pi-star 当前实现更新为 8（并加入 `opencode-go`）；若产品后续要求不同上限，
  只需调整目录视图 `recommendedLimit` 与测试。
- 模型后台刷新对已有管理员编辑采用字段级覆盖保护（`metadata_overrides_json`），迁移时保守保护
  既有非空字段；若实现时希望首次刷新就对齐上游值，需要提供管理员显式“清除覆盖/重新拉取”操作，
  在该操作确认前不得静默覆盖。
