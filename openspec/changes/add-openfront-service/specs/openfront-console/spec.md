# Spec Delta

## Purpose

定义 OpenFront 的控制台：独立 listener、本地账号与登录态、可管理 OpenFront 自身的配置、
查看运行状态与对外连接情况与用量、审计与指标。控制台是**运行 openfront 的人**的管理面，
与工作区里的业务设置页是两回事。

## ADDED Requirements

### Requirement: 独立 listener

控制台 MUST 监听在独立端口（默认 `127.0.0.1:8090`，可用 `OPENFRONT_ADMIN_ADDR` 修改），
路径前缀 `/admin`；公网 listener MUST NOT 挂载任何 `/admin` 路由。
把控制台绑到非 loopback 地址时 MUST 在启动日志中给出警告。

#### Scenario: 默认只本机可访问

- **WHEN** 以默认配置启动
- **THEN** 控制台只在 `127.0.0.1:8090` 可达；公网接口访问 `/admin` 返回 404

#### Scenario: 公网绑定告警

- **WHEN** 设置 `OPENFRONT_ADMIN_ADDR=0.0.0.0:8090`
- **THEN** 进程启动并打出「控制台暴露在非本地地址」的警告日志

### Requirement: 本地账号与登录

控制台 MUST 使用本地账号（无外部身份源），密码 MUST 以 argon2id 哈希存储。
登录态 MUST 使用 `HttpOnly` + `SameSite=Strict`（TLS 时 `Secure`）的会话 cookie；
写操作 MUST 校验 CSRF token。MUST 提供命令行创建管理员
（`actforce-openfront user add --admin <name>`）。登录 MUST 有失败限速与锁定
（5 次失败锁 5 分钟）。

#### Scenario: 首个管理员

- **WHEN** 在空库上执行 `actforce-openfront user add --admin admin`
- **THEN** 创建账号可用控制台登录，密码只以哈希形式落库

#### Scenario: 登录与写操作

- **WHEN** 用户以正确凭据登录后提交修改配置的请求
- **THEN** 会话 cookie 被设置；请求携带正确 CSRF token 时成功，缺失或不匹配时返回 403

#### Scenario: 暴力尝试

- **WHEN** 同一账号连续 5 次登录失败
- **THEN** 该账号被锁 5 分钟并返回 429，`audit_log` 记录

#### Scenario: 退出与过期

- **WHEN** 会话过期或被注销
- **THEN** 后续请求返回 401，需重新登录

### Requirement: 配置管理

控制台 MUST 能查看并修改 openfront 自身配置：限流阈值、log level、`trust_proxy`、
TLS 证书（上传 PEM 并热加载）、以及账号与角色。配置修改 MUST 落库并立即生效；
MUST NOT 提供工作区业务配置（招呼语、坐席、FAQ、工单）的编辑。

#### Scenario: 修改限流阈值

- **WHEN** 管理员把单 IP 阈值改为 120 req/min
- **THEN** 新阈值立即生效并写入 `settings`，页面刷新后仍显示 120

#### Scenario: 上传证书

- **WHEN** 管理员上传新的证书与私钥 PEM
- **THEN** openfront 校验配对并热加载，概览页显示新的到期时间；校验失败时保留旧证书并返回错误

#### Scenario: 业务配置跳转

- **WHEN** 管理员在入口页查看招呼语
- **THEN** 只读展示，并提示「在工作区设置中修改」

### Requirement: 运行状态与连接情况

控制台 MUST 展示进程与连接状态：版本、监听地址、证书到期、已接入工作区列表及其状态与
最后心跳、活跃 link 数、当前 endpoint 数、最近错误。MUST 支持对单个工作区
「生成配对码」「强制断开」「禁用」。控制台 MUST NOT 展示访客消息内容。

#### Scenario: 查看已接入工作区

- **WHEN** 打开工作区页
- **THEN** 列出每条工作区的名称、状态（online/offline/disabled）、最后心跳时间、
  endpoint 数与流量

#### Scenario: 强制断开

- **WHEN** 管理员对某工作区点击「断开」
- **THEN** 该 link 被关闭，其入口转为离线（503），审计记录操作者与目标

#### Scenario: 生成配对码

- **WHEN** 管理员为某工作区生成配对码
- **THEN** 返回一次性码与过期时间（10 分钟），页面提示在工作区设置中填入

### Requirement: 入口与连接器视图

控制台 MUST 列出全部对外入口（widget 与 connector），展示 `kind`、`public_key` /
`endpoint_id`、`provider`、`allowed_origins`、启停状态、24 小时命中数与拒绝数。
MUST 支持启停、修改 `allowed_origins`、轮换 `verify_secret`。MUST 提供连接器的
最近拒绝原因展示。

#### Scenario: 停用入口

- **WHEN** 管理员停用某入口
- **THEN** 该入口的公网请求返回 503 `endpoint_disabled`，列表状态变为已停用

#### Scenario: 轮换密钥

- **WHEN** 管理员轮换某 connector 的 `verify_secret`
- **THEN** 新密钥经 link 下发给工作区，旧密钥立即失效，审计记录

#### Scenario: 查看拒绝原因

- **WHEN** 某 connector 最近出现验签失败
- **THEN** 连接器页显示最近的拒绝原因与次数（不含请求体）

### Requirement: 用量、日志与审计

控制台 MUST 提供小时级用量（请求、错误、拒绝、进出体量，保留 30 天）与最近 200 条
访问日志（只含元数据，无请求体）。所有敏感操作（登录、配置变更、配对码生成、
断开、禁用、密钥轮换、证书上传）MUST 写入 `audit_log` 并可在审计页查询。

#### Scenario: 查看 24 小时用量

- **WHEN** 打开用量页
- **THEN** 显示按小时聚合的请求数与错误数，数据与 `usage_buckets` 一致

#### Scenario: 审计可追溯

- **WHEN** 管理员修改了限流阈值
- **THEN** 审计页出现一条记录，含操作者、时间、目标与变更摘要

### Requirement: Prometheus 指标

控制台 MUST 暴露 `GET /admin/metrics` 返回 Prometheus 文本格式指标，且 MUST 在
loopback 上无需登录即可访问（以便本机抓取）。指标 MUST 不包含高基数标签
（不得以 `public_key` 原值作为标签值）。

#### Scenario: 抓取指标

- **WHEN** Prometheus 抓取控制台 listener 的 `/admin/metrics`
- **THEN** 返回包含请求数、错误数、拒绝数、活跃 link 数、活跃 SSE 连接数的文本指标

#### Scenario: 标签基数

- **WHEN** 检查指标标签
- **THEN** 入口维度以内部 `endpoint_id` 或其哈希表示，不出现访客可枚举的凭据原值
