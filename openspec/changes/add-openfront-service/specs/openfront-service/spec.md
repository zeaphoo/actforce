# Spec Delta

## Purpose

定义 **元力场 OpenFront**（`actforce-openfront`）作为一个独立服务存在的边界：进程形态与
部署、自有配置与存储、工作区接入与凭据、`openfront/1` link 协议（注册、请求转发、推送、
流控、重连）。它是 ActForce 唯一面向公网的服务，工作区进程不出公网。

## ADDED Requirements

### Requirement: 独立进程与独立部署

系统 SHALL 提供一个独立二进制的服务 `actforce-openfront`，它 MUST NOT 依赖
`actforce-core` 的存在或代码，MUST 能在没有任何工作区接入的情况下启动、建库、
登录控制台并修改配置。它 MUST 拥有自己的数据库（`openfront.db`，独立迁移序列）、
自己的配置、自己的控制台、自己的升级与重启节奏。

#### Scenario: 无工作区接入时启动

- **WHEN** 在一个空数据目录上启动 `actforce-openfront serve`
- **THEN** 进程正常监听、创建 `openfront.db` 并执行迁移、`GET /health` 返回 200、
  控制台可登录，工作区列表为空

#### Scenario: 独立升级与回滚

- **WHEN** 仅升级或回滚 openfront（工作区版本不变）
- **THEN** 迁移按 `openfront.db` 自己的序列执行，工作区的数据库与数据不受影响

#### Scenario: 不共享数据库

- **WHEN** 检查 openfront 的持久化内容
- **THEN** 其中 MUST NOT 出现访客消息、工单、联系人等业务数据（它们只在工作区）

### Requirement: 迁移与数据模型

openfront MUST 以 SQLite 单文件存储，迁移目录独立于工作区；启动时 MUST 自动执行迁移
（可用 `OPENFRONT_AUTO_MIGRATE=0` 关闭）。迁移 MUST 支持 up 与 down 往返，
且 MUST 能在已有数据的库上运行。

#### Scenario: 空库与有数据往返

- **WHEN** 在空库与已有工作区、入口、用量数据的库上各执行一次 up → down → up
- **THEN** 两次都成功，且 down 只删除本变更的表，不影响其它表

#### Scenario: 关闭自动迁移

- **WHEN** 以 `OPENFRONT_AUTO_MIGRATE=0` 启动且库落后于代码
- **THEN** 进程启动后报告 `migration_required` 并且不处理公网请求

### Requirement: 配置优先级与边界

配置来源优先级 MUST 为 环境变量 > 数据库 > 默认值；环境变量 MUST 只承担引导职责
（监听地址、DB 路径、密钥、TLS 证书、反代信任），其余配置 MUST 能在控制台修改。
业务内容（招呼语、离线留言、坐席、FAQ、工单）MUST NOT 由 openfront 存取，
openfront 只保留工作区注册上来的入口元信息。

#### Scenario: 控制台改配置立即生效

- **WHEN** 管理员在控制台修改限流阈值
- **THEN** 新阈值对后续请求立即生效，无需重启，且写入 `settings` 表

#### Scenario: env 覆盖数据库

- **WHEN** 数据库里的监听地址与 `OPENFRONT_ADDR` 不同
- **THEN** 以环境变量为准

#### Scenario: 业务配置不在 openfront

- **WHEN** 在控制台寻找修改招呼语或坐席的入口
- **THEN** 不提供就地编辑，页面给出「在工作区设置中修改」的说明

### Requirement: 工作区凭据与配对

工作区接入 MUST 通过一次性配对码换取长期 `workspace_token`；配对码 MUST 有有效期
（默认 10 分钟）且 MUST 一次性使用。服务端 MUST 只保存 `workspace_token` 的哈希，
MUST 支持在控制台吊销与换代。

#### Scenario: 首次接入

- **WHEN** 管理员在控制台生成配对码，工作区用该配对码连接 `/link/v1`
- **THEN** 工作区获得 `workspace_token`，状态变为 online，`audit_log` 记录一次接入

#### Scenario: 重复使用配对码

- **WHEN** 同一配对码被第二次使用
- **THEN** 拒绝并返回 `pairing_code_used`，不新建工作区

#### Scenario: 配对码过期

- **WHEN** 使用超期的配对码
- **THEN** 拒绝并返回 `pairing_code_expired`

### Requirement: link 建立与注册

工作区 MUST 通过主动拨号建立长连接 `GET /link/v1`（WebSocket），携带 `workspace_token`。
openfront MUST NOT 主动连接工作区。握手后工作区 MUST 以 `hello` 帧声明协议版本与入口清单；
openfront MUST 以 `welcome` 帧回应 `workspace_id` 与已登记的入口清单。
协议版本不匹配时 MUST 返回 `upgrade_required` 并关闭连接。

#### Scenario: 工作区主动拨号

- **WHEN** 工作区向 `wss://<openfront>/link/v1` 发起连接并携带有效令牌
- **THEN** 握手成功，`hello` → `welcome` 完成，控制台工作区页状态变为 online

#### Scenario: 令牌无效

- **WHEN** 连接携带未知或已吊销的令牌
- **THEN** 握手被拒绝（401 `invalid_workspace_token`），不进入帧循环

#### Scenario: 版本不匹配

- **WHEN** `hello.protocol` 不是当前版本
- **THEN** openfront 返回 `upgrade_required` 并关闭连接

#### Scenario: 入口清单增量更新

- **WHEN** 工作区发送 `endpoint.upsert` 或 `endpoint.remove`
- **THEN** openfront 立即更新入口表并使新入口可被公网访问（或不可访问），无需重连

### Requirement: 请求转发

openfront MUST 把通过前置校验的公网请求以 `req` 帧经对应工作区的 link 转发，并把工作区
返回的 `res` 帧回写为 HTTP 响应。请求 MUST 标明所属 endpoint 与 client 摘要（`ip_hash`、
截断的 UA），MUST NOT 支持任意路径转发（只允许 widget API 与 `/i/{endpoint_id}` 白名单）。

#### Scenario: 普通请求往返

- **WHEN** 访客向 `/api/w/{public_key}/messages` 发起 POST 且工作区在线
- **THEN** openfront 通过 link 发 `req` 帧，工作区回 `res` 帧，访客收到该状态码与响应体

#### Scenario: 工作区离线

- **WHEN** 对应工作区当前没有活跃 link
- **THEN** 公网入口返回 503（含 `offline_message` 或通用离场文案），不排队、不落库

#### Scenario: 非白名单路径

- **WHEN** 公网请求路径不属于任何 endpoint 的入口
- **THEN** 返回 404，不进入 link

### Requirement: 事件推送与 SSE

工作区 MUST 能经 link 向 openfront 推送事件；openfront MUST 把事件以 SSE 形式送给访客
（访客侧 MUST NOT 使用 WebSocket）。流式响应 MUST 有首帧超时（5s）与空闲超时。

#### Scenario: 访客收到实时消息

- **WHEN** 工作区推送一条该会话的 `message.create`
- **THEN** 订阅该会话的访客在 SSE 连接上收到同名事件，且事件不含全局 `seq`

#### Scenario: 首帧超时

- **WHEN** 工作区 5s 内没有为某个 SSE 请求返回首帧
- **THEN** openfront 结束该流并记录一次错误，不阻塞其它请求

### Requirement: 流控与心跳

link MUST 支持按请求的信用窗口（`credit` 帧）来限制在途流量；MUST 有 20s 心跳与
60s 超时判定。重连 MUST 使用指数退避。openfront MUST NOT 因单个慢工作区而阻塞其它工作区。

#### Scenario: 心跳超时

- **WHEN** 工作区 60s 未响应 ping
- **THEN** 该 link 被关闭，其入口转为离线状态，审计记录一次断开

#### Scenario: 信用耗尽

- **WHEN** 某请求的 `credit` 窗口耗尽
- **THEN** openfront 暂停发送该请求的后续数据，直到收到新的 `credit` 帧

#### Scenario: 多工作区隔离

- **WHEN** 一个工作区的 link 被慢请求占满
- **THEN** 其它工作区的请求仍按正常时延完成

### Requirement: 帧与体量约束

单帧 MUST 有大小上限（256 KiB），单请求体 MUST 有上限（默认 8 MiB，可按 endpoint 覆盖），
超限 MUST 拒绝（413/400）而不断开他人连接。

#### Scenario: 请求体超限

- **WHEN** 某请求体超过该 endpoint 的上限
- **THEN** 返回 413 `payload_too_large`，不进入 link

#### Scenario: 帧超限

- **WHEN** 工作区发送超过 256 KiB 的帧
- **THEN** openfront 关闭该 link 并记录错误

### Requirement: 版本协商与错误码

帧协议与 HTTP 接口的错误 MUST 使用语义化 `code`（如 `invalid_workspace_token`、
`pairing_code_used`、`pairing_code_expired`、`upgrade_required`、`rate_limited`、
`payload_too_large`、`offline`、`not_found`）。错误响应 MUST NOT 包含 SQL、路径、堆栈或凭据。

#### Scenario: 未知端点

- **WHEN** 访问不存在的 `public_key` 或 `endpoint_id`
- **THEN** 返回 404 `not_found`，不泄露工作区或入口的存在性
