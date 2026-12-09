# Tasks

## 1. 数据层与迁移

- [x] 1.1 新增 `crates/actforce-core/migrations/0004_channels.up.sql` / `.down.sql`：创建 `channels`、`channel_messages`、`channel_events` 与索引（含 `ux_channel_messages_client_id` 部分唯一索引）；`kind` 不加 CHECK（由 Rust 枚举校验）；在空库与现有库上各跑一次 up/down
- [x] 1.2 新增 `channels/snowflake.rs`：从 `teamchat/src/snowflake.rs` 平移并改为返回 `(id: String, sort_key: u64)`；单测覆盖单调性、同毫秒递增、唯一性
- [x] 1.3 新增 `channels/models.rs`：`Channel`、`ChannelMessage`、创建/更新请求体、分页查询、`ChannelEvent`；JSON 列（`recipients`/`embeds`/`attachments`/`mentions`）的解析与缺省值；单测覆盖序列化往返与非法 JSON 回退
- [x] 1.4 实现频道存储：创建、按 id 查询、列表（`archived`/`position`/`id` 排序）、更新、更新 `last_message_id`、删除；单测覆盖创建校验、排序、级联删除
- [x] 1.5 实现消息存储：事务内 `INSERT message` + `UPDATE last_message_id` + `INSERT event`；`before`/`after` 分页（`sort_key, id` 排列）；编辑（`edited_at`）与硬删除（写墓碑）；单测覆盖分页边界、跨频道隔离、编辑后顺序不变
- [x] 1.6 实现幂等写入：`client_msg_id` 命中唯一索引时返回既有消息且不追加事件；单测覆盖相同键重试、不同身份同键、`NULL` 键不冲突
- [x] 1.7 实现事件存储：`append_event`、`events_since(seq, limit)`、`oldest_seq()`、`prune_events(before)`；单测覆盖游标单调、`since` 边界（等于 `oldest_seq - 1` 合法）、墓碑在频道删除后仍可读
- [x] 1.8 单测统一使用 `SqlitePoolOptions::max_connections(1)` + `sqlite::memory:` + 同一 `sqlx::migrate!`，确保测试库与生产库结构一致

## 2. REST、身份与权限

- [x] 2.1 新增 `channels/mod.rs` 的 `ChannelsState`（`db_pool`、`hub`、`typing`、`visibility`）与 `router()`；实现 `ChannelVisibility` seam（v1 `WorkspaceVisible` 恒返回 `All`）并让 list/get/messages/sync/WS 全部走同一判定；用假 `Only({"ch_1"})` 单测证明未授权频道被过滤；在 `app.rs` 的 `start_server` 构造一次，两个静态目录分支各 `nest("/api/channels", ...)`，并注册 `/api/channels/`（带尾斜杠）别名
- [x] 2.2 新增 `channels::routes::resolve_identity` / `resolve_identity_id`：缺失 → 401，未登记 → `INSERT OR IGNORE`，解析 `users.display_name` 与 `is_admin`；网络层身份读取函数（`chat.rs`）保持不变，频道需要额外的显示名与管理员字段
- [x] 2.3 实现频道接口：`GET /`、`POST /`、`GET /{id}`、`PATCH /{id}`、`DELETE /{id}`；校验 `kind`/`name`/`recipients`；非所有者且非管理员返回 403
- [x] 2.4 实现消息接口：`GET /{id}/messages`、`POST /{id}/messages`、`GET|PATCH|DELETE /{id}/messages/{mid}`；`get` 校验消息归属频道；`category` 频道拒绝发消息
- [x] 2.5 实现分页参数校验与游标解析：`limit` 默认 50/上限 100，`before`+`after` 互斥，游标不存在 → 400 `invalid_cursor`
- [x] 2.6 实现附件校验：`url` 前缀 `/api/chat/files/`、单条最多 20 个；`embeds` 只做结构校验
- [x] 2.7 统一错误类型 `ChannelsError` → `{"code","message"}`，映射 400/401/403/404/410/500；幂等重试返回 200 而非 409；日志记录详细原因但不回传
- [x] 2.8 路由测试（`tower::ServiceExt::oneshot` + 内存库）：缺身份 401、越权 403、越权伪造 `sender_id` 无效、404、422 参数、创建/读取/编辑/删除全流程
- [x] 2.9 确认频道路由自动继承 `app.rs` 末尾统一叠加的 CORS、entitlement guard、请求日志三层中间件；`entitlement_guard_tests` 覆盖 community 放行、active 放行、unlicensed 返回 403 `license_required`

## 3. WebSocket 协议

- [x] 3.1 新增 `channels/hub.rs`：单个 `broadcast::Sender<Arc<str>>`（容量 256）、连接计数、`subscribe()`；单测覆盖多接收者、无接收者不报错、`Arc` 共享不复制大 payload
- [x] 3.2 新增 `channels/ws.rs` 的升级入口与发送循环：有界 `mpsc`（容量 256）、`lagging` 标志、队列满时丢弃并补发 `sync.required`
- [x] 3.3 实现 `hello`/`ready`：10 秒握手超时（`4004`）、版本校验（`4002`）、身份校验（`4003`）、`ready` 携带当前 `seq`
- [x] 3.4 实现 `subscribe`/`unsubscribe`：空数组表示全部；不存在频道回 `error` 事件但不关闭连接
- [x] 3.5 实现 replay-then-live：先订阅并缓冲 → 从 `channel_events` 按批回放 `seq > since` → 丢弃 `seq <= 已回放最大值` 的缓冲 → 切换实时；单测用可控 hub 验证不重不漏
- [x] 3.6 实现 `ping`/`pong`、可选 `ack`、未知控制消息回 `error`；实现正常关闭 `1000` 与鉴权失效 `4001`
- [x] 3.7 实现 `typing`：内存 `TypingTracker`（TTL 5s）、`(channel, identity)` 2 秒限频、广播不含 `seq`、不入事件表
- [x] 3.8 写入路径接线：消息创建/编辑/删除/频道变更提交后，用事件 `seq` 构造信封并 `hub.broadcast`；单测断言广播内容与事件表一致
- [x] 3.9 协议测试：两个客户端互见消息、断线带 `since` 补齐、进程内"重启"（丢弃 hub 重建）后仍可补齐、慢客户端收到 `sync.required`

## 4. 同步、保留与运维

- [x] 4.1 实现 `GET /api/channels/sync?since=&limit=`：返回 `events`/`next`/`has_more`，事件结构与 WS 一致；单测覆盖空结果、分页、`limit` 上限
- [x] 4.2 实现 `sync_expired`：`since < oldest_seq - 1` 时返回 410 与 `oldest_seq`；`since == oldest_seq - 1` 正常返回；单测覆盖两种边界
- [x] 4.3 实现事件保留任务：读取 `ACTFORCE_CHANNELS_EVENT_RETENTION_DAYS`（默认 30，`0` 关闭），每日清理并按 `created_at` 索引；单测用注入时间验证不误删
- [x] 4.4 增加结构化日志：连接建立/关闭原因、落后降级次数、回放条数、清理条数；不记录消息内容
- [x] 4.5 100 条并发写入的事件 `seq` 唯一且递增（单测）；有界队列满时只丢弃并置 `lagging`、由写循环补发 `sync.required`（单测 `full_queue_marks_lagging_without_blocking`）

## 5. 清理 teamchat 与文档

- [x] 5.1 删除 `crates/teamchat/` 整个目录；移除根 `Cargo.toml` 的 `"crates/teamchat"`；更新 `Cargo.lock`
- [x] 5.2 更新 `README.md` 仓库结构：去掉 `teamchat/` 一行，在 `actforce-core` 说明中补 `channels` 模块
- [x] 5.3 新增 `docs/channels.md`：数据模型、REST 契约、WS 握手与事件表、`sync` 与 `sync_expired`、背压与 `sync.required`、保留策略、与 `/api/chat/ws` 的关系、权限规则
- [x] 5.4 更新 `docs/frontend-redesign-spec.md` §12 第 2 条：从"crate 存在但未挂载"改为"已挂载，待 P4 前端"
- [x] 5.5 确认 `scripts/package-desktop.sh` 的 `BUNDLED_BINS`、`distribution/docker/Dockerfile`、`app/src/supervisor.rs` 无需改动；`cargo build -p actforce` 产物仍只有一个服务端二进制

## 6. 测试与验收

- [x] 6.1 `cargo test -p actforce-core` 通过；`cargo clippy -p actforce-core` 无新增告警
- [x] 6.2 `cargo build -p actforce` 在全新数据目录启动，迁移自动执行，`/health` 正常
- [x] 6.3 curl 烟测：缺身份 401 → 创建频道 → 发消息 → 分页 → 编辑 → 删除 → 删频道后消息不可查、事件墓碑仍在
- [x] 6.4 WS 烟测：两个客户端互见；一个断开后带 `since` 重连补齐；断线期间发生的编辑/删除也能补齐
- [ ] 6.5 慢客户端烟测：客户端停止读取直到队列满，确认只收到一次 `sync.required`、其他连接无感知
- [x] 6.6 重启烟测：杀进程重启后，带原 `since` 的客户端仍能补齐（验证不依赖内存缓冲）
- [x] 6.7 保留/过期烟测：设置保留期为 1 天并注入旧事件，确认清理后旧游标返回 `sync_expired`
- [x] 6.8 迁移回滚烟测：在已有 AI 会话数据的库上执行 down，确认只删频道三张表
- [x] 6.9 依赖检查：确认 `actforce-core` 的 `Cargo.toml` 未新增依赖，`teamchat` 相关依赖从 lockfile 消失
- [x] 6.10 运行 `openspec validate add-channels --strict`

## 7. 后续独立变更（不阻塞本变更）

- [ ] 7.1 前端 P4：`web/src/lib/channelWs.js`、频道列表/头部/消息/线程面板、未读分隔线与 `sync.required` 处理
- [ ] 7.2 成员与可见性：按 `kind` 提供可见性解析器（工作区成员、`dm`/`group_dm` 由 `recipients` 派生、`text` 可接组织同步或规则引擎）并取并集，替换 `WorkspaceVisible`；**不建通用 `channel_members` 表**；新增 `channel.added` / `channel.removed` per-identity 事件并接入 `sync` 与 WS 过滤
- [ ] 7.3 未读数与已读回执：`channel_reads` 表、`POST /channels/{id}/read`、列表返回未读数
- [ ] 7.4 presence：基于连接注册表的心跳与在线状态广播
- [ ] 7.5 @agent：频道消息触发 agent-core 推理，agent 以 `sender_kind = agent` 回帖
- [ ] 7.6 多节点：Postgres `BIGSERIAL` + Redis/NATS 转发，验证协议无需变更
