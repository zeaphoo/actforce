# Proposal

## Why

`crates/teamchat` 目前是一个独立 crate + 独立二进制 `teamchat-server`（默认端口 3001、独立
SQLite 文件），但它没有被 `actforce` 依赖、没有被桌面壳 `app/src/supervisor.rs` 启动、
也没有进入 `scripts/package-desktop.sh` 的随包二进制列表。结果是：

- 代码存在但功能不可达：前端只有频道/线程的 i18n 文案，没有频道页面与传输层；
  `docs/frontend-redesign-spec.md` 已把它列为 P4「后端就绪后」的前置项。
- 实时链路实际不通：`routes` 往 `ChannelHub.broadcast()` 发事件，但 `ws.rs` 从未
  `subscribe`；`SessionManager.dispatch()` 只记录了 `READY`，`RESUME` 重放不出消息；
  `SUBSCRIBE` 会新建一个会话并丢弃返回值；心跳分支是空实现。
- 维护成本高：`MemoryStore` / `SqliteStore` / `PostgresStore` 三套实现、trait 抽象、
  Discord 风格 opcode 与 session 环形缓冲，都在为「单机、单进程、团队内部使用」的场景
  付出不必要的复杂度，且其中大部分是坏的。

ActForce 正在把「团队频道」作为 agent 与人协作的载体。把它合并进主进程后，频道与 AI 会话
共用一套身份、一套 SQLite、一套部署与打包流程；同时借这次合并把实时协议重做成可扩展到更多
用户、多端、离线恢复的形态，而不是沿用一份修不好的 session 重放机制。

## What Changes

- 删除 `crates/teamchat`（含 `teamchat-server` 二进制、`MemoryStore`/`PostgresStore`、
  `session.rs`、Discord opcode 模型），从 workspace 成员中移除。
- 在 `crates/actforce-core/src/channels/` 新增 `channels` 模块：models、SQLite store、
  REST 路由、进程内广播 hub、WebSocket 入口。
- 新增迁移 `0004_channels.up.sql` / `.down.sql`：`channels`、`channel_messages`、
  `channel_events` 三张表。表名避开已被 AI 会话占用的 `messages`。
- 新增 `/api/channels/*` REST 接口与 `/api/channels/ws` WebSocket；由 `app.rs` 统一挂载，
  自动继承现有 CORS、entitlement guard 与请求日志中间件。
- 频道可见性通过单一 `ChannelVisibility` seam 判定：v1 返回"工作区全员可见"，所有读取、
  推送与同步路径共用该判定；不同类型频道的成员机制（含动态成员）留给后续实现，
  本变更不建通用成员表，也不把 `recipients` 当授权依据。
- 身份与鉴权复用现有约定：REST 读 `X-Identity-Id`，WS 读 `?identity_id=`；`sender_id`
  由服务端身份决定，忽略请求体自报的发送者。
- 实时协议改为「扁平事件信封 + 持久事件游标」：
  - 握手协商协议版本、身份、设备与 `since` 游标；
  - 事件携带 workspace 级单调 `seq`，来源是持久化的 `channel_events`；
  - 断线恢复走 `GET /api/channels/sync?since=<seq>`，不依赖连接态环形缓冲；
  - 推送是「提示」而非「真值」，落后时用 `sync.required` 让客户端回源；
  - `typing` 等临时事件不带 `seq`、不入日志、允许丢失。
- 新增消息幂等键 `client_msg_id`，重试不会产生重复消息。
- 删除团队频道对 Discord 的兼容承诺；本变更不引入 opcode、HELLO、RESUME、
  INVALID_SESSION 或心跳 opcode。

## Capabilities

### New Capabilities

- `channels`: 频道与消息的持久化、身份鉴权、权限、分页、幂等写入、级联删除、事件日志与
  REST 契约（仅 SQLite）。
- `channels-realtime`: WebSocket 握手与版本、事件信封、持久游标恢复、增量同步、
  订阅、背压降级、临时事件与关闭语义（不含 Discord 网关兼容）。

### Modified Capabilities

<!-- 无：openspec/specs 目前为空，本变更新增两项能力。 -->

## Impact
- 数据库：新增 `0004_channels.up.sql` / `.down.sql`；不改动现有表。仅使用 `DbPool`
  （`Pool<Sqlite>`），不引入 Postgres 分支。
- 后端：新增 `crates/actforce-core/src/channels/`；`app.rs` 两个路由分支各挂载一次；
  从 `chat.rs` 抽出可复用的身份读取函数（行为不变）。
- 删除：`crates/teamchat/` 整个目录、根 `Cargo.toml` 的 workspace 成员、
  `README.md` 中的 `teamchat/` 一行；`Cargo.lock` 随之收敛。
- 接口：新增 `/api/channels`、`/api/channels/{id}`、`/api/channels/{id}/messages[/{mid}]`、
  `/api/channels/sync`、`/api/channels/ws`。
- 依赖：不新增第三方依赖。`axum`（ws）、`tower-http`（cors）、`sqlx`、`uuid`、
  `chrono`、`rand`、`tower` 已存在于 `actforce-core`。
- 打包：`scripts/package-desktop.sh` 的 `BUNDLED_BINS`、`distribution/docker/Dockerfile`
  无需改动；桌面端仍然只启动一个 `actforce` 进程。
- 前端：本变更不改前端；频道页面与 `channelWs` 客户端仍按
  `docs/frontend-redesign-spec.md` 的 P4 单独实施。
- 非目标：Postgres/多节点部署、第三方 bot 与 Discord 客户端兼容、在线状态（presence）、
  未读数与已读回执、线程面板、@agent 触发推理、附件上传接口、成员制与动态可见性规则。
