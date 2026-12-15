# Spec Delta

## Purpose

定义 OpenFront 的公网入口面：widget 资源与访客 API、外部 webhook 入站、落地页与健康检查，
以及这些入口共同的前置处理——声明式验签、来源与 CSP、限流、体量限制、日志与隐私边界。
所有入口 MUST 共用同一套前置处理，且 openfront MUST 对 provider 保持无关。

## ADDED Requirements

### Requirement: 公网入口清单

openfront 的公网 listener SHALL 只暴露以下路径：`GET /`（落地页）、`GET /health`、
`GET /w.js`、`GET /w/{public_key}`、`/api/w/{public_key}/*`、`POST /i/{endpoint_id}`
与 `GET /link/v1`。其它路径 MUST 返回 404。公网 listener MUST NOT 挂载控制台相关路由。

#### Scenario: 未定义路径

- **WHEN** 请求 `GET /admin` 到公网 listener
- **THEN** 返回 404；控制台只能通过独立 listener 访问

#### Scenario: 健康检查

- **WHEN** 请求 `GET /health`
- **THEN** 返回 200 与极简 JSON（只含状态与版本），不含工作区名、连接状态或入口数量

### Requirement: widget 资源与访客页面

openfront SHALL 提供 `GET /w.js`（loader）与 `GET /w/{public_key}`（访客页面）。
两者 MUST 作为静态资源由 openfront 自身提供，MUST NOT 需要工作区在线才能加载。
资源 MUST 按版本哈希命名并带 `Cache-Control: immutable`，loader MUST 做到能在宿主页面
只注入一个悬浮按钮加 iframe。

#### Scenario: 离线时仍可加载页面

- **WHEN** 工作区当前离线，访客打开嵌入页面
- **THEN** `w.js` 与 `/w/{public_key}` 返回 200，页面显示离线文案（来自注册的
  `offline_message` 或默认文案），数据接口返回 503

#### Scenario: 未知 public_key

- **WHEN** 访问不存在的 `public_key`
- **THEN** 返回 404，不泄露收件箱或工作区信息

#### Scenario: 资源版本化

- **WHEN** 发布新的 widget  bundle
- **THEN** 旧版本资源至少保留 30 天，新 loader 指向新哈希，不打断已打开的访客会话

### Requirement: 访客 API 与 SSE

`/api/w/{public_key}/*` MUST 经 link 转发给对应工作区；MUST 校验 endpoint 存在且启用、
来源与限流；实时订阅 MUST 以 SSE 提供（`GET /api/w/{public_key}/events`），
MUST NOT 使用 WebSocket。SSE 重连 MUST 支持按游标补齐（`after`/`Last-Event-ID`）。

#### Scenario: 访客发消息

- **WHEN** 访客 POST 一条消息且工作区在线
- **THEN** 请求经 link 转发，工作区返回的响应被原样回写，响应必须包含可用于补齐的游标字段

#### Scenario: SSE 断线重连

- **WHEN** 访客 SSE 连接断开并以 `Last-Event-ID` 重连
- **THEN** openfront 把该游标转发给工作区，只回放缺失的事件

#### Scenario: 来源不在白名单

- **WHEN** endpoint 配置了 `allowed_origins` 且请求 `Origin` 不匹配
- **THEN** 返回 403 `origin_not_allowed`，不进入 link，并计入拒绝计数

### Requirement: webhook 入站

`POST /i/{endpoint_id}` MUST 校验 endpoint 存在且启用、按该 endpoint 的 `verify_spec`
校验签名与时间窗、执行限流与体量限制，通过后经 link 转发给对应工作区，并把工作区的
响应状态码与响应体回写给调用方。openfront MUST 不知道具体 provider，MUST 按声明的规则通用处理。

#### Scenario: 有效签名

- **WHEN** 平台以正确签名调用 `/i/{endpoint_id}`
- **THEN** 请求被转发，工作区的响应被回写

#### Scenario: 无效签名

- **WHEN** 签名不匹配或时间戳超出 `tolerance_sec`
- **THEN** 返回 401 `invalid_signature`，不转发，计入拒绝计数并写审计

#### Scenario: 未知 scheme

- **WHEN** 工作区注册的 `verify_spec.scheme` 不受支持
- **THEN** 注册被拒绝并返回错误，该 endpoint 不启用

#### Scenario: 未定义验签规则

- **WHEN** connector 类 endpoint 的 `verify_spec` 为空或 `scheme = none`
- **THEN** 注册被拒绝（`verify_required`）；`none` 只允许用于配置了 `allowed_origins` 的 widget 类入口

### Requirement: 前置校验的一致性

所有公网入口 MUST 按同一顺序执行：定位 endpoint → 启用状态 → 来源/签名 → 限流 →
体量限制 → 转发。任何一步失败 MUST NOT 进入 link，且 MUST 以语义化 `code` 返回。

#### Scenario: 已禁用入口

- **WHEN** 请求一个 `enabled = 0` 的 endpoint
- **THEN** 返回 503 `endpoint_disabled`，不转发

#### Scenario: 限流命中

- **WHEN** 同一 IP 超过 60 req/min
- **THEN** 返回 429 `rate_limited`（带 `Retry-After`），不计入正常请求量

### Requirement: 边界头与来源可信度

openfront MUST 在转发前剥掉客户端携带的所有 `X-Forwarded-*` 与 `X-OpenFront-*` 头，
并 MUST 只填入自己观测到的值。信任反代模式（`OPENFRONT_TRUST_PROXY=1`）下 MUST 拒绝直连并
只读取反代给出的来源信息。

#### Scenario: 伪造来源头

- **WHEN** 客户端自带 `X-Forwarded-For: 1.2.3.4`
- **THEN** 该头被丢弃，转发给工作区的是 openfront 计算的 `ip_hash`

#### Scenario: 直连到反代模式实例

- **WHEN** `OPENFRONT_TRUST_PROXY=1` 且请求未来自受信反代
- **THEN** 请求被拒绝（403 `untrusted_proxy`）

### Requirement: 日志与隐私

访问日志 MUST 只包含 `request_id`、`endpoint_id`、路由模板、状态码、耗时、体量、
`ip_hash`；MUST NOT 记录请求/响应体、消息内容、query 中的令牌或原始 IP。
UA MUST 截断至 200 字符，IP MUST 以每日轮换的盐哈希后记录。

#### Scenario: 日志不含内容

- **WHEN** 访客提交一条消息
- **THEN** 访问日志中出现该请求的元数据，但不包含消息正文、令牌或原始 IP

#### Scenario: 拒绝原因进审计

- **WHEN** 某 endpoint 在 5 分钟内出现 30 次验签失败
- **THEN** 该 endpoint 暂禁 5 分钟，`audit_log` 记一条，控制台可查看原因

### Requirement: 落地页

`GET /` SHALL 返回对外的落地页，按入口状态呈现三种形态：已连接（显示工作区展示名、
招呼语、在线/离线状态与进入对话的入口）、离线（固定离场文案，不显示工作区名称）、
未配置。落地页 MUST 预留公告与常见问题区域（可为空）。

#### Scenario: 线上状态

- **WHEN** 工作区在线且已注册展示名与招呼语
- **THEN** 落地页显示展示名、招呼语与在线状态

#### Scenario: 离线不泄露工作区

- **WHEN** 工作区离线或尚未接入
- **THEN** 落地页不显示工作区名称与招呼语，只显示通用离场文案

### Requirement: CSP 与嵌入许可

widget 页面 MUST 返回 CSP：`default-src 'self'; img-src 'self' data: blob:; connect-src 'self'`；
`frame-ancestors` MUST 由该 endpoint 的 `allowed_origins` 生成（为空时为 `*` 并在控制台提示风险）。
MUST NOT 设置 `X-Frame-Options: DENY`。

#### Scenario: 已配置 allowed_origins

- **WHEN** `allowed_origins = ["https://shop.example.com"]`
- **THEN** 响应头含 `frame-ancestors https://shop.example.com`，且 preflight 只回应该来源

#### Scenario: 未配置 allowed_origins

- **WHEN** widget endpoint 的 `allowed_origins` 为空
- **THEN** `frame-ancestors` 为 `*`，控制台在入口页显示风险提示
