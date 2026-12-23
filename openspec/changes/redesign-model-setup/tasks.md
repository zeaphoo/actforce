# Tasks

> 状态：已创建 OpenSpec change，尚未实施。所有实现任务默认未勾选。

## 0. 范围与兼容确认

- [x] 0.1 确认本次交付边界与 `specs/model-setup/spec.md`、`specs/model-oauth/spec.md` 一致：
      Models 概览/三路径添加/推荐三区块与固定工具栏/连接即用/模型列表后台刷新与缓存/provider 用量/
      本地模型探测/自定义渐进披露/OAuth 登录（首期 `anthropic`、`github-copilot`、`openai`、
      `openrouter`、`xai`、`kimi-coding`、`meta`）；明确不做本地运行时安装下载、局域网扫描、IP 定位、
      Node pi 运行时依赖与无人触发的定时刷新
- [x] 0.2 确认既有 `/api/llm/*` 管理接口、模型字段、离线目录、会话模型选择与 `LLM_*` 环境变量回退
      保持兼容；现有 API Key provider 数据无需重新保存即可继续工作与合并

## 1. 数据库、认证模型、刷新状态与凭据存储

- [x] 1.1 新增迁移 `crates/actforce-core/migrations/0016_model_provider_auth.up.sql` /
      `.down.sql`：`llm_providers` 增加 `auth_type`（`none`/`api_key`/`oauth`）与 `auth_version`；
      新增 `llm_provider_oauth`（provider_id 主键级联、密文、expires_at、account_label、时间戳）；
      新增 `llm_provider_refresh`（provider_id 主键级联、last_success_at、last_attempt_at、failures、
      backoff_until、last_error）；`llm_models` 增加 `metadata_overrides_json`（字段级人工覆盖）；
      迁移回填已有 API Key provider 为 `api_key`、其余为 `none`，已有模型按非空元数据字段保守回填
      人工覆盖记录；验证 up/down 可执行
- [x] 1.2 在 `llm.rs` 增加认证类型与 OAuth 凭据存储/读取函数，复用
      `channels::support::connectors::crypto::SecretStore` 加密完整 credential JSON（AAD 域按
      `llm-oauth:<provider_id>` 隔离），不保存明文 token；单测覆盖加解密往返、provider 间密文不可
      挪用、删除 provider 级联清理
- [x] 1.3 扩展 `LlmProviderRow`/`ProviderView`：返回 `auth_type`、`oauth_connected`、
      `oauth_status`、可选 `oauth_label` 与现有 `api_key_set`/`api_key_hint`，绝不返回 token/
      ciphertext/refresh；API Key 三态更新与切换认证方式同步清理旧凭据并递增 `auth_version`
- [x] 1.4 将 `auth_type`/凭据版本或 token 哈希纳入 `ResolvedModel` fingerprint，认证刷新/切换/
      退出后触发会话缓存重建且不丢失会话历史；补单测覆盖 API Key↔OAuth 切换与 fingerprint 变化
- [x] 1.5 增加模型列表刷新状态存储函数（读取/记录成功/记录失败/退避计算/按 provider 或全量失效），
      以及字段级 `metadata_overrides_json` 的读写/合并工具；单测覆盖成功清退避、失败指数退避封顶、
      失效后重新到期、人工覆盖字段保护

## 2. 服务端发现、原子连接与连接即用编排

- [x] 2.1 抽取/复用 URL 规范化（scheme/host 小写、默认端口去除、去尾斜杠、拒绝空白/控制字符/
      userinfo/query/fragment）、api 校验与模型条目校验；补合法/非法 URL 与三协议单测
- [x] 2.2 新增管理员无状态发现接口 `POST /api/llm/providers/discover`（支持临时 `baseUrl`、
      `api`、可选 `apiKey`/`headers`/`providerId`），复用现有 `fetch_models`/
      `parse_discovered_models` 的超时、响应体上限与错误脱敏，不写数据库；单测覆盖成功、非 2xx、
      超时、响应过大、非法 JSON、错误不含完整 API Key
- [x] 2.3 新增管理员单 provider 连接接口 `POST /api/llm/providers/connect`：事务内校验、按规范化
      `base_url` + `api` 合并或新建、保留已有非空字段、导入目录基线/手工模型、只追加缺失模型、
      启用 provider 与新模型、无默认模型时确定性兜底；同名不同地址返回 409，非法输入返回结构化
      4xx 且不落库
- [x] 2.4 在 connect 事务提交后尽力执行上游 `/models` 发现（有界超时、不包在数据库事务内）：成功
      则在第二个事务只追加缺失模型，失败/超时返回 `discoveryWarning` 且不回滚 provider/凭据/
      基线模型；返回 providerId、created/merged、provider、summary（基线/发现/追加/启用数量、
      默认模型及 autoSet）；补 tokio 事务测试覆盖新建、幂等合并、字段保留、默认不替换、发现失败
      保留基线、回滚
- [x] 2.5 实现默认模型确定性选择：优先静态目录/内置目录推荐模型且已启用，否则 provider 排序后的
      第一个已启用模型；仅当全局不存在 `is_default=1` 时写入，测试覆盖无默认与已有默认分支
- [x] 2.6 保留既有 `GET/POST/PATCH/DELETE /api/llm/providers`、`/providers/{id}/discover`、
      `/providers/{id}/models/import`、`/models/{id}/default`、`/models/batch`、`/catalog` 行为；
      新增接口同样只允许 admin，普通用户/匿名返回 403/401；所有写操作（provider/model/认证/导入/
      连接/discover）使相关 provider 刷新新鲜度及模型快照缓存失效
- [x] 2.7 预留/扩展 provider 预设与列表的认证方式元数据（`authMethods`、可选 `oauthLabel`），来源
      为后端已注册 OAuth adapter；测试未注册 adapter 的 provider 不声明/不显示 OAuth

## 3. 服务端模型列表刷新、实时元数据与快照缓存

- [x] 3.1 新增模型刷新模块（可独立 `llm/refresh.rs` 或 `model_refresh.rs`）：按 provider 类型计算
      TTL（回环 5m、自定义 1h、网关 3h、内置 12h）、失败指数退避（5m 起，上限 6h）、每 provider
      异步锁单飞、全局 stale sweep 原子标记与最多 2 个 provider 并发；刷新状态持久化到
      `llm_provider_refresh`
- [x] 3.2 新增管理员路由 `POST /api/llm/models/refresh`：`{provider?, stale?}` 支持强制刷新单
      provider、`stale` 单 provider 仅到期刷新、`stale` 无 provider 扫描全部到期可用 provider；
      返回 `{completed, changed, refreshed, failed, skipped?, reason?, source?, models?}`；显式刷新
      绕过 TTL/退避，stale 遵守 TTL/退避；不提供定时后台轮询
- [x] 3.3 扩展模型发现解析以保留实时元数据：名称/显示名、上下文与输出上限、推理能力与 supported
      effort 映射、输入模态、价格/缓存价格（支持 top-level array、data/models/results/items 及常见
      嵌套字段），过滤 `embedding`/`image`/`audio`/`video`/`tts`/`rerank`/`moderation`/`decision`
      等非聊天类型，限制条数与响应体大小；补解析单测
- [x] 3.4 实现刷新合并：按 `(provider_id, model_id)` 对已有模型更新未被 `metadata_overrides_json`
      覆盖的自动元数据字段，保留人工覆盖、`is_enabled`、`is_default`、`sort_order`、api/base_url/
      headers/compat/thinking map 覆盖与用户其他字段；新模型以内置离线目录匹配为基线再叠加实时
      元数据；不自动删除远端已消失的模型；记录 `changed=true` 仅当行实际变化
- [x] 3.5 失败处理：上游超时/非 2xx/空列表/不可解析返回 `completed:false, changed:false,
      reason:"provider"` 并记录退避，保留上一份可用模型、绝不用离线目录覆盖；无可用凭据/列表端点
      返回明确不可用原因；错误文本脱敏不含密钥
- [x] 3.6 服务端模型快照缓存：为 `GET /api/llm/providers`（或内部读取）与 `GET /api/llm/catalog`
      增加内存快照缓存，key 包含修订版本/数据库变化标识；所有 provider/model/认证/刷新/discover/
      import/connect 写入显式失效；测试验证缓存命中、写入失效与刷新后读取最新结果
- [x] 3.7 补 Rust 测试：TTL 到期/未到期、退避阻止/成功后清零、单飞并发只发一次上游请求、全局
      sweep 单实例与并发上限、刷新失败保留旧模型、实时元数据优先级、人工覆盖保护、不删除已有模型、
      刷新不改变启停/默认/排序、管理员权限与密钥不泄露

## 4. 服务端 OAuth 登录子系统

- [x] 4.1 在 `llm` 下新增 OAuth 模块与 `ProviderOAuthAdapter` trait（start/auth-url、设备码轮询、
      授权码/PKCE 交换、prompt/select 处理、refresh、apply 请求头/参数），统一 HTTP 超时与响应大小
      限制、错误脱敏，不依赖 Node/pi 运行时
- [x] 4.2 新增管理员路由：`POST /api/llm/oauth/{provider}/start`、
      `POST /api/llm/oauth/{flowId}/reply`、`POST /api/llm/oauth/{flowId}/cancel`，以及 OAuth
      凭据退出接口（如 `DELETE /api/llm/providers/{id}/oauth`），管理 pending flow、10 分钟超时、
      取消/断连/重启清理、同一管理员/provider 新 flow 取消旧 flow、flow 所属管理员校验
- [x] 4.3 扩展 `/stream` 总线与 `stream.rs`/`app.rs`：允许 `auth:<flowId>` 通道，仅 flow 发起
      管理员可订阅；启动时创建通道并缓存/回放初始事件，确保不丢授权 URL/设备码；事件类型覆盖
      `auth`、`device_code`、`prompt_request`、`select_request`、`progress`、`success`、`error`、
      `cancelled`，且不含 token/secret
- [x] 4.4 实现 OAuth 凭据刷新：单 provider 单飞锁、临期（建议 5 分钟）自动 refresh、原子更新加密
      凭据与过期时间、失败标记 `oauth_status=error`/需要重新登录并返回可读错误；并发刷新只发一次
      上游请求；测试覆盖成功、失败、并发、过期边界
- [x] 4.5 实现首期 provider adapter：`anthropic`（PKCE + 粘贴回调/授权码，`anthropic-messages`，
      校验 state/PKCE）、`github-copilot`（GitHub 设备码 + Copilot token 交换与请求头）、`openai`
      （ChatGPT 订阅 OAuth、Responses 请求形态）、`openrouter`（OAuth）、`xai`（订阅 OAuth）、
      `kimi-coding`、`meta`（各自端点与请求头）；为每个 adapter 写 mock 上游测试覆盖成功、pending/
      slow_down、过期、state 不匹配、错误脱敏
- [x] 4.6 在 `quickpi-ai` 与 `llm::ResolvedModel` 接入 OAuth 认证注入：启用 Anthropic 预留的
      `is_oauth` 路径与所需请求头/参数，按 provider/adapter 注入 Copilot、OpenAI/xAI 等额外头或
      base URL；实现 `auth_type` 解析（api_key / oauth 解密+刷新 / none 免认证）；测试断言请求头/
      参数正确且停用/断开后拒绝发送
- [x] 4.7 将 OAuth 凭据解析复用到 provider 测试、模型测试、上游发现、无状态发现、connect 与 provider
      用量查询；OAuth 登录成功后 provider 可被 connect 流程用于基线导入/上游发现；补端到端函数级
      测试覆盖登录→连接→发现→推理/测试与 refresh 失败重新登录
- [x] 4.8 OAuth 成功/退出/API Key 切换时使该 provider 的刷新新鲜度失效并触发客户端刷新通知；测试
      验证下一次 stale 刷新重新获取 model list，且 OAuth 成功不阻塞在模型发现上
- [x] 4.9 验证 OAuth 安全边界：日志/错误/流事件/GET 响应无 access/refresh token 或 ciphertext；
      非管理员与错误 flow 所有者被拒绝；设备码/授权 URL 回调无任意跳转；若实现 loopback 回调只
      绑定回环随机端口、短生命周期、一次性校验 state/PKCE

## 5. 服务端 Provider 用量与本地模型探测

- [x] 5.1 新增管理员路由 `POST /api/llm/provider-usage/query`（`{providerId}`），支持首期用量
      provider（如 `deepseek`、`openrouter`、`moonshotai`、`moonshotai-cn`、`minimax`、
      `minimax-cn`、`vercel-ai-gateway`、`opencode-go`、`kimi-coding`）；使用当前有效凭据
      （API Key 或 OAuth access token，必要时单飞刷新），按各 provider 端点/响应解析归一化
      `buckets`/`metrics`/`capturedAt`；不支持 provider 返回明确不可用
- [x] 5.2 用量查询安全与边界：15s 超时、响应体上限（约 64KB）、不跟随重定向、错误脱敏、不记录
      凭据；未配置/认证不可用返回 `auth-unavailable` 结构，查询失败返回可读 `query-failed`；测试
      覆盖成功、不支持、认证不可用、非 2xx、超时、超大响应、管理员权限与无 secret 泄露
- [x] 5.3 新增管理员路由 `POST /api/llm/local-providers/probe`，固定预设：Ollama
      `127.0.0.1:11434`（`/v1/models` + `/api/tags`）、LM Studio `127.0.0.1:1234`、共享 8080 的
      llama.cpp/LocalAI/OpenAI-compatible（按响应/server 标记识别）、vLLM `127.0.0.1:8000`、
      SGLang `127.0.0.1:30000`；不接受请求目标参数
- [x] 5.4 探测实现约束：并发执行、单项约 1s/总约 3s 超时、只读 GET、无 Authorization/API Key/
      Cookie、不跟随重定向、不使用代理、响应体上限（约 512KB）、样本模型数与去重；返回 candidates
      与每项 reachable/error；不安装/不启动/不下载/不扫描局域网
- [x] 5.5 补 Rust 测试：只请求固定回环预设、无凭据头、超时/总时限受限、非法响应不产生候选、
      8080 识别 llama.cpp/LocalAI/通用、普通用户/匿名无权调用

## 6. 前端纯逻辑模块与 API 客户端

- [x] 6.1 扩展 `web/src/lib/llm.js`：新增无状态发现、connect、模型刷新、本地探测、provider 用量、
      OAuth start/reply/cancel/logout 客户端；请求支持 AbortSignal 与有界超时，错误文本做密钥脱敏，
      保持现有函数兼容
- [x] 6.2 新增 `web/src/lib/models/model-refresh.js`（或同级）：`requestStaleModelRefresh`
      （`POST /api/llm/models/refresh {stale:true}`，10 秒最小触发间隔/单飞/失败静默返回 false）、
      `onModelsRefreshed(listener)` 事件订阅与派发；可桥接/复用现有 `notifyModelCatalogChanged`；
      Node 测试覆盖节流、单飞、changed 时派发、失败不派发
- [x] 6.3 新增 `web/src/lib/models/provider-catalog.js`：静态目录元数据（tiers/regions/order/
      tagline/keyUrl/docsUrl/recommendedModels），合并后端 `provider-presets` 的 `authMethods`；
      实现地区偏好读写（`localStorage`）、`auto` 仅按 `zh`/`en` 推导、推荐/常用/全部排序与分组、
      全部服务搜索、未知 provider 回退 extended、`opencode-go` 两地区 recommended(8)、默认推荐上限
      8、支持 `includeConnectedInTiers` 不再过滤已连接卡片；Node 测试覆盖所有分支与 locale 完整
- [x] 6.4 新增 `web/src/lib/models/model-add-flow.js`：`choose/auth/connecting/done/error` 状态机、
      返回逐级回退（含 showAll 展开态→预览态）、状态内存保留（查询/地区/滚动/展开/全部服务）、
      Escape 后退、默认分段（有推荐→推荐，否则本地）；Node 测试覆盖
- [x] 6.5 新增 `web/src/lib/models/model-setup.js`：调用 connect/OAuth 后处理、超时/取消/重试发现、
      摘要与动作状态（开始使用/查看模型/重试/手动添加/更换默认）、刷新事件通知、错误脱敏；Node
      测试覆盖基线导入+发现成功/失败、默认不替换、发现重试不重复写凭据
- [x] 6.6 新增 `web/src/lib/models/model-overview.js`：合并 providers/catalog 为概览服务卡片、
      接入类型/认证方式/状态（0 启用模型即 disabled）/计数/默认标记、排序规则、空概览判断；Node
      测试覆盖包括零启用模型与旧数据
- [x] 6.7 新增 `web/src/lib/models/local-providers.js`：本地预设、探测响应解析、ID/名称唯一化、
      同地址复用、手动地址 URL 校验与回环/明文 HTTP 告警、connect 请求构造；Node 测试覆盖
- [x] 6.8 新增 `web/src/lib/models/custom-endpoint.js`：URL 规范化/校验、headers 转换、手动模型
      草稿校验、预发现→手动兜底→connect 请求构造、同 URL+api 复用、错误字段映射；Node 测试覆盖
- [x] 6.9 新增 OAuth 事件客户端/归并逻辑（如 `model-oauth-flow.js`）：订阅 `/stream`
      `auth:<flowId>`、事件状态归并、reply/cancel、超时/断连处理、不持久化 token；Node 测试覆盖
      auth/device_code/prompt/select/progress/success/error/cancelled 序列
- [x] 6.10 新增 provider 用量前端纯逻辑（支持 provider 列表、localStorage 缓存读写/校验、报告
      格式化/百分比计算）；Node 测试覆盖缓存损坏回退、格式化、状态映射
- [x] 6.11 若新测试放入子目录，更新 `web/package.json` 的 `test` 脚本以运行
      `src/lib/models/*.test.mjs`（保持现有 glob 不回归）

## 7. 前端 Models 设置页、生命周期刷新与用量 UI

- [x] 7.1 将现有 `ModelManagement.jsx` 的树形主从编辑拆出/保留为「高级编辑」组件，保留 provider/
      model CRUD、模型字段、成本、headers/compat、thinking 映射、批量启停、测试、离线目录搜索/
      填充、上游发现与设默认全部行为
- [x] 7.2 新增 `ModelsOverview.jsx`：已连接服务卡片（ProviderIcon/名称/接入类型/认证方式/状态/
      启用总数/默认模型独立整行/管理按钮）、无行内启用全部开关、紧凑自适应网格、默认模型排序、
      高级编辑入口紧随「已连接服务」标题、空状态直接三路径添加入口；打开面板只读缓存数据不触发
      刷新；订阅 `onModelsRefreshed` 原地刷新
- [x] 7.3 新增 `AddModelService.jsx`：固定工具栏（分段切换 + 推荐分段搜索框）、推荐三区块
      （Recommended 最多 8 / Common / All 最多 3 预览 + 「显示全部」卡，展开保持已显示槽位）、
      搜索跨全部 provider 与本地/自定义入口、`ProviderCatalogCard`（登录/API key/连接/已连接·
      管理，未连接统一 `.is-add` 柔和强调、已连接 `.is-manage` 更轻，不整卡触发）、已连接留在原
      层级、状态机视图（认证/连接中/完成摘要/错误重试）、返回/焦点恢复与骨架加载
- [x] 7.4 新增 `ModelRegionSelect.jsx` 并接入概览与添加视图；切换地区立即重排并保存偏好，`auto`
      下不显示重复的解析后地区文字
- [x] 7.5 新增 `ModelAuthPanels.jsx`：复用现有 API Key 输入/保存逻辑并增加 OAuth 登录面板
      （授权链接/设备码/粘贴回调/prompt/select/进度/取消/失败重试/成功状态），不复制第二套 provider
      表单；OAuth 与 API Key 并列入口由 `authMethods` 决定；集成 Provider 用量摘要（见 7.8）
- [x] 7.6 新增 `ModelLocalProviders.jsx`：进入自动探测一次、四态展示、重新检测、离开取消请求、
      已发现卡片连接、已连接进入详情、手动地址输入（始终可见、回环/HTTP 告警）、未发现时
      Ollama/LM Studio/llama.cpp 可复制启动提示与文档链接
- [x] 7.7 新增 `ModelCustomEndpoint.jsx`：基础字段（名称/接口格式/Base URL/可选 API Key）、默认折叠
      高级设置（headers/compat/模型覆盖/成本/thinking/手动模型行）、预发现→手动模型兜底→连接、
      字段级校验与保留输入、忙碌防重复、同地址复用提示
- [x] 7.8 新增 `ProviderUsageSummary` 组件并接入 API Key/OAuth provider 详情：仅对已连接且受支持
      provider 显示；详情打开自动查询一次并先显示 localStorage 缓存快照，提供手动刷新、更新时间、
      百分比进度条/其他指标网格、错误可恢复提示、`aria-live`/`role=alert`；未连接不查询、关闭后不
      轮询；补用量文案（en/zh）
- [x] 7.9 重构 `ModelManagement.jsx` 屏幕编排（overview/add/detail/advanced）、空概览直接添加、
      Escape 逐级返回与焦点恢复；完成摘要「开始使用」关闭设置/返回聊天并触发
      `notifyModelCatalogChanged`，「查看模型」进入 provider 详情；provider 详情显示认证方式、
      OAuth 登录/重新登录/退出登录与模型管理入口；订阅模型刷新事件并原地更新 provider/默认模型数据
- [x] 7.10 应用生命周期后台刷新：在主应用层（ChatPage/App 入口）注册启动、`window.focus`、
      `visibilitychange` 可见、`online` 触发 `requestStaleModelRefresh()`，订阅 `onModelsRefreshed`
      刷新全局模型视图；`Thread` 的 `ModelPicker` 打开时触发 stale 刷新但先展示缓存列表；
      `EnabledModelsSection`/Models 面板收到刷新事件后重新读取；确保打开 Models 面板本身不触发刷新
- [x] 7.11 `AdminPage.jsx` 支持一次性 `modelsView: "add"` 落点（从 `location.state` 或等价状态读取，
      不持久化），不改普通入口默认概览行为；必要时放宽模型页容器宽度以容纳卡片网格
- [x] 7.12 `Thread.jsx`/`ModelPicker` 无模型空状态：管理员显示「配置模型」按钮直达
      `/settings/admin/models` 添加视图；普通用户显示联系管理员提示；连接完成后模型目录事件刷新
      使新模型出现在选择器
- [x] 7.13 视觉与可访问性：使用现有 Tailwind token；主/次按钮改为柔和强调风格（不整块高饱和实色），
      概览/目录卡片自适应紧凑网格、圆角选中态；无字面颜色/仅靠颜色状态；正文可读字号、骨架加载、
      `aria-live`/`role=alert`、焦点环、Tab 顺序、逐级 Escape、外部链接安全属性、窄屏单列、主要
      触控目标 44px；更新 `web/public/provider-icons.svg` 的 Kimi 图标为黑色品牌底
- [x] 7.14 在 `web/src/locales/en.js` 与 `zh.js` 增加全部新文案（分段/三区块/Show all/地区/
      状态/认证流程/本地提示/自定义字段/错误/摘要动作/用量/刷新），新增 `chat.responding` 如适用；
      保持旧高级编辑文案可用；补 locale key 完整性测试

## 8. 文档与变更记录

- [x] 8.1 更新 `docs/online-llm-models.md`：明确 OAuth 登录 provider 首期范围、本地模型探测与
      连接、统一添加流程（三区块/固定工具栏/Show all/8 卡片）、连接即用/目录基线+发现、模型列表
      后台刷新/退避/缓存/实时元数据、provider 用量、认证方式切换与退出、接口列表与安全边界；
      删除/改写“只做在线大模型、不包含本地推理/OAuth”的过时限制
- [x] 8.2 按需更新 `README.md` 模型能力说明（若提到仅在线/仅 API Key 需同步）
- [x] 8.3 在 `CHANGELOG.md` 的 `Unreleased` 先写英文条目（Added/Changed），再写对应的中文条目，
      面向用户描述 OAuth 登录、本地模型探测、统一添加流程、连接即用、后台模型列表刷新/缓存与
      provider 用量、最新 UI 交互

## 9. 验证与验收

- [x] 9.1 运行 `cargo test -p actforce-core`（及受影响 crate 如 `quickpi-ai`/`quickpi`），确认新增
      connect/discover/refresh/local probe/provider usage/OAuth/storage/runtime 测试与既有测试通过
- [x] 9.2 运行 `cd web && pnpm test` 与 `cd web && pnpm build`，确认新旧纯逻辑测试与 Chrome 84
      基线构建通过
- [ ] 9.3 烟测推荐 API Key provider：连接 → 目录基线导入 → 上游发现成功/失败与重试 → 启用/默认
      兜底摘要 → 开始使用后聊天模型选择器出现新模型；重新打开 Models 面板先显示缓存不等待刷新
- [ ] 9.4 烟测模型列表刷新：启动/聚焦/在线/打开模型选择器触发 stale 刷新；TTL 内不重复请求；失败
      退避保留旧模型；新模型追加且人工覆盖字段保留；刷新事件使 Models 面板与选择器原地更新；多标签页
      不重复并发；打开 Models 面板不触发刷新
- [ ] 9.5 烟测 OAuth：至少 Anthropic 与 GitHub Copilot 登录（授权/设备码/取消/超时/重新登录），
      验证请求头/协议、刷新、退出登录、普通用户不能访问 OAuth 流程、抓取接口/日志/事件确认无
      token 泄露、登录/退出后模型刷新新鲜度失效
- [ ] 9.6 烟测本地模型：启动一个本地兼容运行时验证探测/连接/复用，停止后验证未发现提示与命令
      复制、手动地址（回环与非回环/HTTP 警告）、离开取消探测；确认不发凭据、不扫描局域网
- [ ] 9.7 烟测自定义端点：只填基础字段预发现连接、空目录手动模型继续、同地址复用、非法 URL/
      重名保留输入、发现失败错误脱敏
- [ ] 9.8 烟测概览、添加 UI 与用量：默认模型排序/独立行、无行内启用开关、0 启用模型显示已停用、
      三区块/固定工具栏/搜索/显示全部保持槽位、已连接留在层级、按钮柔和强调样式、Kimi 图标；
      provider 详情打开自动查询用量并先显示缓存、手动刷新、未连接/关闭不轮询
- [ ] 9.9 烟测空状态与权限：管理员从聊天选择器进入添加视图并返回刷新；普通用户仅见提示；匿名/
      普通用户调用管理接口、OAuth、connect、discover、refresh、local probe、provider usage 均被
      拒绝（401/403）
- [ ] 9.10 运行 `openspec validate redesign-model-setup --strict`，确认 proposal/design/specs/tasks
      全部通过；实现并验收后按仓库流程归档 change 并更新主 specs

## 10. 明确不做（记录，不作为任务）

- 不安装、启动或下载 Ollama/LM Studio/llama.cpp/vLLM/SGLang 等本地运行时或模型。
- 不扫描局域网、mDNS 或任意端口，不执行本地探测提示中的任何命令。
- 不做 IP 地理定位或联网获取地区；地区只来自界面语言默认和显式本地偏好。
- 不引入 Node pi 运行时/`@earendil-works/pi-ai` 依赖；不扩展到内置目录与上述首期列表之外的
  OAuth provider。
- 不改 API Key 明文落库方式（除切换认证方式清理），不新增环境变量/命令展开语法。
- 不改变现有模型字段语义、离线目录资产、会话模型选择器分组语义与 `LLM_*` 回退。
- 不做 pi-star 的会话家族用量轮询优化与整个 Settings 侧边栏/快捷键页面重构。
