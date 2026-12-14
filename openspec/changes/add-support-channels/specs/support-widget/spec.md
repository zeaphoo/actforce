# Spec Delta

## Purpose

定义一个可嵌入任意站点的公开客服 Widget：加载方式、匿名会话与令牌、跨域与 CSP、
消息与实时、限流与滥用防护、附件签名访问。Widget 是本产品第一个无身份的公网入口，
其安全边界必须由本能力显式约束。

## ADDED Requirements

### Requirement: 嵌入与加载

系统 SHALL 提供 `GET /widget/widget.js` 与 `GET /widget/{public_key}`。前者注入一个指向后者的
iframe，后者返回自包含的单页。两者 MUST 作为静态资源提供，MUST NOT 依赖前端构建产物，
且 MUST 在未激活许可证时仍可加载。

#### Scenario: 嵌入到第三方站点

- **WHEN** 站点引入 `/widget/widget.js` 且页面携带 `data-key="<public_key>"`
- **THEN** 页面出现客服入口，点击后在 iframe 中加载 widget 页面

#### Scenario: 公开资源可加载

- **WHEN** 许可证未激活
- **THEN** `widget.js` 与 widget 页面仍返回 200，数据接口返回 `license_required`

#### Scenario: 未知 key

- **WHEN** 访问不存在的 `public_key`
- **THEN** 返回 404，不泄露收件箱信息

### Requirement: 匿名会话

系统 SHALL 通过 `POST /api/support/widget/{public_key}/session` 发放会话令牌。
联系人 MUST 以稳定外部键（`widget:{visitor_id}`）在收件箱内去重。
令牌 MUST 为高熵随机串，服务端 MUST 只存哈希；令牌 MUST 绑定 `(public_key, contact_id)`，
过期或撤销后 MUST 失效。系统 MUST NOT 使用 Cookie 承载会话。

#### Scenario: 首次会话

- **WHEN** 新访客打开 widget
- **THEN** 服务端创建联系人并返回令牌与过期时间，不创建空工单

#### Scenario: 再次访问复用联系人

- **WHEN** 同一 `visitor_id` 再次打开 widget
- **THEN** 返回的令牌仍指向同一联系人，历史会话可见

#### Scenario: 令牌跨收件箱无效

- **WHEN** 用收件箱 A 的令牌请求收件箱 B 的接口
- **THEN** 返回 401 `invalid_token`

#### Scenario: 轮换 public_key

- **WHEN** 管理员轮换收件箱的 `public_key`
- **THEN** 旧嵌入立即返回 404，已发放令牌失效

### Requirement: 跨域与内容安全

系统 MUST 校验请求 `Origin`（配置了 `allowed_origins` 时精确匹配 scheme+host+port）。
widget 页面 MUST 返回限制性 CSP（`default-src 'self'; img-src 'self' data: blob:;
connect-src 'self'`），并 MUST 依据 `allowed_origins` 生成 `frame-ancestors`。
系统 MUST NOT 对该页面设置阻止嵌入的 `X-Frame-Options`。

#### Scenario: 来源不在白名单

- **WHEN** `allowed_origins = ["https://a.example"]` 且请求来自 `https://b.example`
- **THEN** 返回 403 `origin_not_allowed`，不创建会话

#### Scenario: 未配置白名单

- **WHEN** `allowed_origins` 为空
- **THEN** 允许任意来源，但设置页展示风险提示

#### Scenario: CSP 生效

- **WHEN** 加载 widget 页面
- **THEN** 响应包含上述 CSP，页面内无法加载第三方脚本

### Requirement: 消息与实时

Widget MUST 支持拉取历史（`messages?after=`）与 WebSocket 实时推送。
Widget 消息 MUST 与客服工单共用同一存储与事件广播。访客消息 MUST 以纯文本存储与渲染，
MUST NOT 解析 HTML 或 markdown 链接；渲染出的链接 MUST 带
`rel="noopener noreferrer nofollow"`。

#### Scenario: 实时收发

- **WHEN** 坐席在工单内回复
- **THEN** 同一会话的 widget 连接在 2 秒内收到该消息

#### Scenario: 断线补齐

- **WHEN** widget 连接断开后重连
- **THEN** 通过 `after` 游标补齐遗漏消息，不重复渲染

#### Scenario: 恶意内容

- **WHEN** 访客发送 `<img src=x onerror=alert(1)>`
- **THEN** 该内容作为纯文本显示，不执行脚本

### Requirement: 限流与滥用防护

系统 MUST 对公开端点限流：按 IP 哈希与按令牌分别计数，超限 MUST 返回 429 `rate_limited`
且 MUST NOT 落库。系统 MUST 限制单条消息长度、附件数量与总大小。
系统 MUST 支持按联系人封禁与按收件箱的每日新建工单上限。

#### Scenario: 消息风暴

- **WHEN** 同一令牌每分钟发送超过上限的消息
- **THEN** 超出部分返回 429，工单中不出现这些消息

#### Scenario: 封禁联系人

- **WHEN** 联系人被标记 `blocked`
- **THEN** 其新消息被拒绝，返回 403 `blocked`

#### Scenario: 超限附件

- **WHEN** 单条消息携带超过 3 个附件或总大小超限
- **THEN** 返回 400，不创建消息

#### Scenario: 每日建单上限

- **WHEN** 收件箱当日新建工单达到上限
- **THEN** 新会话返回 429 并展示离线提示，不创建工单

### Requirement: 附件与签名访问

Widget 附件 MUST 走与内部附件相同的落盘与清理策略，但对外 MUST 使用带时效的 HMAC 签名 URL。
签名 URL MUST 在过期后失效，MUST NOT 允许目录穿越或访问其他会话的附件。

#### Scenario: 游客查看自己上传的附件

- **WHEN** 使用有效期内的签名 URL 请求附件
- **THEN** 返回文件内容

#### Scenario: 过期或篡改

- **WHEN** 签名过期或参数被修改
- **THEN** 返回 401，不返回文件

#### Scenario: 越权访问

- **WHEN** 用 A 会话的签名访问 B 会话的附件
- **THEN** 返回 403

### Requirement: 隐私与最小暴露

系统 MUST 只存储 IP 的哈希值与截断后的 UA，MUST NOT 在公开接口返回工单列表、
其他联系人信息、内部备注、agent 工具轨迹或连接器凭据。公开接口 MUST 只返回当前会话的
必要字段与收件箱展示信息（名称、欢迎语、在线状态）。

#### Scenario: 会话接口字段最小化

- **WHEN** 请求 `GET /api/support/widget/{key}/messages`
- **THEN** 只返回当前会话消息与发送者角色，不含内部备注与坐席真实身份

#### Scenario: 不泄露工单库

- **WHEN** 攻击者枚举 `case_id`
- **THEN** 只有属于当前令牌的工单可读，其余返回 404

### Requirement: 公开路径的授权边界

`/widget/*` 与 `POST /api/support/widget/{key}/session` MUST 加入中间件公开白名单；
其余 widget 数据接口 MUST 经过许可证检查，未授权时返回 403 `license_required`。
公开路径 MUST 与限流同批上线，MUST NOT 先公开后补限流。

#### Scenario: 未授权版本的数据接口

- **WHEN** 许可证未激活时请求 widget 消息接口
- **THEN** 返回 403 `license_required`，widget 展示「服务未启用」

#### Scenario: 健康检查不受影响

- **WHEN** 任意时刻请求 `/health`
- **THEN** 仍返回 200
