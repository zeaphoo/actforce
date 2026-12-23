# Spec Delta

## Purpose

定义 ActForce 模型 provider 的 OAuth 登录能力：认证方式目录、OAuth 流程与事件协议、首期支持
provider 的协议适配、加密凭据存储与刷新、认证方式切换与退出登录、OAuth 在发现/连接/测试/运行时
中的使用，以及管理员权限与密钥保护边界。

## ADDED Requirements

### Requirement: Provider 认证方式目录

系统 SHALL 为模型 provider 声明可选认证方式（API Key、OAuth、免认证），并由后端已注册的 OAuth
adapter 决定 `authMethods` 与可选 `oauthLabel`。`GET /api/llm/provider-presets` 与 provider
列表接口 MUST 返回认证方式摘要，供前端决定显示「登录」「API key」或「连接」按钮；未注册 OAuth
adapter 的 provider MUST NOT 声明或显示 OAuth 登录。

#### Scenario: 同时支持 OAuth 与 API Key
- **WHEN** 客户端读取支持两种方式的内置 provider（如 Anthropic、GitHub Copilot、OpenAI）
- **THEN** provider 预设 MUST 声明同时支持 `oauth` 与 `apiKey`，卡片 MUST 显示两个独立按钮

#### Scenario: 仅支持 API Key 或无 OAuth adapter
- **WHEN** provider 没有注册 OAuth adapter
- **THEN** 预设与详情 MUST 只声明 API Key 或免认证，不显示 OAuth 登录按钮；直接调用该 provider 的
  OAuth 启动接口 MUST 返回 404/不支持

#### Scenario: 本地/自定义免认证
- **WHEN** provider 为本地回环或免密钥自定义端点
- **THEN** 认证方式为 `none`，连接与运行时 MUST 不要求也不发送认证凭据

### Requirement: 首期 OAuth Provider 支持范围

首期系统 SHALL 支持内置目录中具备 OAuth 适配的以下 provider ID：`anthropic`、`github-copilot`、
`openai`、`openrouter`、`xai`、`kimi-coding`、`meta`。每个 provider MUST 通过独立 adapter 实现其
授权/设备码流程、回调或粘贴处理、token 交换、刷新与运行时认证注入；adapter MUST 映射到 ActForce
现有三种 API 协议（`openai-completions`、`openai-responses`、`anthropic-messages`）之一或声明
不兼容错误。

#### Scenario: Anthropic Claude Pro/Max OAuth
- **WHEN** 管理员启动 Anthropic OAuth 登录并完成 PKCE 授权码/回调粘贴
- **THEN** 系统 MUST 交换并加密保存 OAuth 凭据，测试/发现/推理使用 `anthropic-messages` 的 OAuth
  请求形态（包括 `quickpi-ai` 已预留的 `is_oauth` 语义及所需请求头），状态校验失败 MUST 拒绝落库

#### Scenario: GitHub Copilot 设备码登录
- **WHEN** 管理员启动 GitHub Copilot OAuth 登录
- **THEN** 界面 MUST 显示设备码与验证地址，系统按间隔轮询并正确处理 `authorization_pending` /
  `slow_down` / 过期，成功后保存 refresh/access 凭据并在 Copilot 请求中注入所需头

#### Scenario: 订阅型 OpenAI/xAI/Kimi/Meta/OpenRouter
- **WHEN** 管理员选择对应 provider 的 OAuth 登录并完成其授权流程
- **THEN** adapter MUST 使用该 provider 的授权端点/客户端参数/PKCE 或设备码、token 与刷新端点，
  并映射到其声明的 API 协议与请求头；无法支持的返回 MUST 成为可读错误而不是静默用错误协议发送

#### Scenario: 未支持 provider
- **WHEN** 请求启动不在上述列表中的 provider OAuth
- **THEN** 服务端 MUST 返回明确的不支持错误，不创建 flow、不发起外部请求

### Requirement: OAuth 流程启动、事件与交互

系统 SHALL 提供仅管理员可调用的 OAuth 流程接口：启动（`POST /api/llm/oauth/{provider}/start`）、
回复流程输入（`POST /api/llm/oauth/{flowId}/reply`）与取消（`POST /api/llm/oauth/{flowId}/cancel`）。
流程事件 MUST 通过现有 `/stream` 总线的新通道 `auth:<flowId>` 投递；flow MUST 有随机高熵 id、
10 分钟有效期、单次消费的 prompt token、取消/超时/断连清理，且 MUST 仅允许发起管理员订阅与操作。

#### Scenario: 启动与订阅不丢初始事件
- **WHEN** 管理员启动支持 OAuth 的 provider 流程
- **THEN** 启动接口 MUST 返回 `flowId` 与 `auth:<flowId>` 通道，首次订阅 MUST 收到初始 `auth` 或
  `device_code` 事件（不因订阅竞态丢失授权 URL/设备码）

#### Scenario: 浏览器授权与粘贴回调
- **WHEN** provider adapter 返回授权 URL 与说明
- **THEN** 界面 MUST 展示可打开链接/说明与输入框，管理员粘贴授权码或回调 URL 后通过 reply 提交，
  服务端 MUST 校验 state/PKCE 并交换 token

#### Scenario: 设备码流程
- **WHEN** adapter 使用设备码流程
- **THEN** 服务端 MUST 按 `intervalSeconds` 轮询 token 端点直到成功、过期、取消或错误，并向通道
  发送进度/成功/失败事件

#### Scenario: 需要交互选择或补充输入
- **WHEN** OAuth provider 需要 prompt/select 事件
- **THEN** 服务端 MUST 发送带一次性 token 的 `prompt_request`/`select_request`，仅接受匹配 flow
  所属管理员的 reply 并只消费一次

#### Scenario: 取消与超时清理
- **WHEN** 管理员取消、flow 超过 10 分钟、连接断开或服务重启
- **THEN** flow MUST 停止后台请求、移除 pending 状态并发送或记录 `cancelled`，之后不再允许 reply

#### Scenario: 多管理员隔离
- **WHEN** 另一个管理员或其他用户尝试订阅/回复/取消非本人发起的 flow
- **THEN** 服务端 MUST 拒绝（403/404），不得泄露事件或改变 flow

### Requirement: OAuth 凭据存储、刷新与保护

系统 SHALL 使用现有 `SecretStore`（XChaCha20-Poly1305，`v1:` 密文格式）加密保存 OAuth 凭据，
密文 AAD MUST 使用按 provider 隔离的域标识；数据库 MUST NOT 保存明文 access/refresh token。读取
provider 接口只返回认证方式摘要与脱敏状态/可选账号标签，MUST NOT 返回 access token、refresh token、
scope 原文或 ciphertext。运行时/测试/发现/连接 MUST 在 access token 缺失或临近过期时单飞刷新，
刷新失败 MUST 标记为需要重新登录并返回可读错误，不静默使用旧 token。

#### Scenario: OAuth 登录成功后落库
- **WHEN** OAuth 流程成功并返回凭据
- **THEN** 服务端 MUST 在事务中加密保存完整凭据、设置 provider `auth_type='oauth'`、清空该
  provider 的 `api_key` 并递增 `auth_version`

#### Scenario: 读取不泄露
- **WHEN** 任意客户端读取 provider 列表/详情或 `/api/llm/catalog`
- **THEN** 响应 MUST 不含 token 明文/ciphertext/refresh 信息；provider 列表仅返回
  `auth_type`、`oauth_connected`、`oauth_status`、可选 `oauth_label`

#### Scenario: 过期前自动刷新
- **WHEN** 使用 OAuth 的 provider 在测试、发现、连接或推理前检测到 access token 即将过期且存在
  refresh token
- **THEN** 系统 MUST 在同一 provider 锁内只发起一次刷新并原子更新加密凭据和过期时间，成功后请求
  使用新 token；其他并发请求 MUST 复用刷新结果

#### Scenario: 刷新失败需要重新登录
- **WHEN** refresh token 缺失、过期或被上游拒绝
- **THEN** provider 状态 MUST 标记为需要重新登录/`oauth_status=error`，请求返回可读错误；不得回落
  使用已过期 access token 或静默改写 API Key

#### Scenario: 日志与错误脱敏
- **WHEN** OAuth 端点错误、刷新失败或流程失败需要记录或响应
- **THEN** 日志、流事件与错误消息 MUST 不含 access/refresh token、client secret 或完整未脱敏回调
  凭据；仅保留状态码与脱敏原因

### Requirement: 认证方式切换与退出登录

一个 provider 同一时刻 SHALL 只有一个生效认证方式（`none` / `api_key` / `oauth`）。更新 API Key
MUST 切换为 `api_key` 并清理该 provider 的 OAuth 凭据；OAuth 登录成功 MUST 切换为 `oauth` 并清理
API Key；退出 OAuth MUST 清理 OAuth 凭据并把认证方式置为 `none`，provider 与模型保留但被标记为
需要认证。所有切换 MUST 递增 `auth_version` 并使运行时会话缓存失效。

#### Scenario: OAuth 替换 API Key
- **WHEN** 已有 API Key 的 provider 完成 OAuth 登录
- **THEN** 生效认证方式 MUST 变为 OAuth，原 `api_key` MUST 被清空，旧 API Key 不再被发送

#### Scenario: API Key 替换 OAuth
- **WHEN** 已有 OAuth 的 provider 被管理员写入新 API Key
- **THEN** 生效认证方式 MUST 变为 `api_key`，该 provider 的 OAuth 凭据 MUST 被删除，后续请求只发送
  API Key

#### Scenario: 退出 OAuth 登录
- **WHEN** 管理员对 OAuth provider 执行退出登录/断开认证
- **THEN** OAuth 凭据 MUST 被删除、`auth_type='none'`、`auth_version` 递增；provider 与模型保留，
  测试/发现/发送 MUST 提示需要重新登录或配置凭据

#### Scenario: 认证变化使会话缓存失效
- **WHEN** 凭据刷新、切换认证方式或退出登录
- **THEN** 模型解析 fingerprint MUST 变化，下一次聊天请求前 MUST 重建使用该 provider 的会话缓存，
  不中断正在运行的任务且不丢失历史消息

### Requirement: OAuth 与连接即用流程集成

OAuth 登录完成后系统 SHALL 将凭据接入连接即用编排：创建/合并 provider、导入内置目录模型基线、
尽力上游发现补齐、确保 provider 与新模型启用并在无默认模型时兜底；摘要 MUST 区分“认证已连接”
与“模型发现失败可重试”。OAuth 流程事件本身 MUST 不直接视为模型可用或已经完成模型导入。

#### Scenario: OAuth 连接摘要
- **WHEN** 管理员从添加流程选择「登录」完成 OAuth 并运行连接编排
- **THEN** 完成摘要 MUST 显示 provider 名称、认证方式为 OAuth、基线/发现/启用模型数与默认模型，
  并提供「开始使用」与「查看模型」

#### Scenario: OAuth 发现失败仍可用目录基线
- **WHEN** OAuth 凭据保存成功但上游 `/models` 发现失败
- **THEN** provider 与目录基线模型 MUST 保持可用，摘要 MUST 显示发现告警与重试/手动添加动作，不得
  要求重新登录或回滚已保存凭据

#### Scenario: OAuth 已在详情中登录
- **WHEN** 管理员在 provider 详情执行 OAuth 登录/重新登录
- **THEN** 登录成功后详情 MUST 刷新认证状态与可用模型，并按需触发/允许上游发现；退出登录后显示
  需要重新登录状态且不再发送旧 token

#### Scenario: OAuth 认证变化使模型刷新新鲜度失效
- **WHEN** OAuth 登录成功、退出登录、token 刷新失败重新登录或切换 API Key
- **THEN** 该 provider 的模型刷新新鲜度 MUST 失效，服务端模型快照缓存 MUST 失效；下一次机会式
  stale 刷新 MUST 重新获取上游模型列表，已挂载的 Models 面板/聊天模型选择器通过刷新事件原地更新

#### Scenario: OAuth provider 用量查询使用有效凭据
- **WHEN** 管理员打开已通过 OAuth 连接且支持用量的 provider 详情
- **THEN** 用量查询 MUST 使用解密后的有效 OAuth 凭据；若 access token 即将过期 MUST 先按单飞规则
  刷新，刷新失败 MUST 返回需要重新登录的可读错误且不泄露 token

#### Scenario: OAuth 登录/退出触发后台刷新但不阻塞结果
- **WHEN** OAuth 登录成功并进入连接即用流程
- **THEN** 连接摘要 MUST 正常完成，模型列表新鲜度在写入时失效；后续后台 stale 刷新或摘要中的
  「重试发现」 MUST 只追加缺失模型，不阻塞登录成功状态

### Requirement: OAuth 权限、网络安全与边界

OAuth 启动、回复、取消、退出登录以及使用 OAuth 凭据的发现/连接/测试接口 MUST 仅管理员可调用。
OAuth 端点请求 MUST 有界超时与响应大小限制、不跟随不受信重定向；如使用 loopback 回调 MUST 只绑定
本机回环地址与随机端口、短生命周期且校验 state/PKCE。系统 MUST NOT 在 OAuth 过程中接受任意跳转
目标、把 token 写入前端持久化存储或在流事件中广播 token。

#### Scenario: 非管理员发起 OAuth
- **WHEN** 普通用户或匿名请求启动/回复/取消 OAuth 或退出登录
- **THEN** 服务端 MUST 返回 401/403，不发起外部请求、不创建 flow、不修改凭据

#### Scenario: OAuth 超时与响应限制
- **WHEN** OAuth 上游长时间不响应或返回超大响应
- **THEN** 请求 MUST 被有界超时/大小限制中止并转换为可读错误，不阻塞其他 flow 或服务

#### Scenario: Loopback 回调安全（若实现回调监听）
- **WHEN** provider 流程需要本地回调接收授权码
- **THEN** 监听 MUST 只绑定 `127.0.0.1`/`::1` 随机端口、短时有效、仅接收一次并校验 state/PKCE；
  完成/取消后 MUST 立即关闭，不监听公网接口

#### Scenario: 前端不持久化 token
- **WHEN** 浏览器完成任意 OAuth 流程
- **THEN** 前端 MUST 只处理 URL/设备码/提示/进度与成功状态，MUST NOT 将 access/refresh token 写入
  `localStorage`、sessionStorage 或 URL 查询参数
