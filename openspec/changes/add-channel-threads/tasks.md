# Tasks

## 1. 迁移与数据层

- [x] 1.1 新增 `crates/actforce-core/migrations/0005_channel_threads.up.sql` / `.down.sql`：`channels.settings`、`UPDATE channels SET kind='chat' WHERE kind='text'`（down 反向）、`threads`、`thread_members`、`ux_threads_root`、`ix_threads_channel`；在空库与有消息的库上各跑一次 up → down → up
- [x] 1.2 重建 `channel_messages`：`root_id` → `thread_id TEXT REFERENCES threads(id) ON DELETE CASCADE`，去掉 `sender_kind` 的 CHECK（避免 support 变更二次重建），重建 `ix_channel_messages_page`（加 `WHERE thread_id IS NULL`）、新增 `ix_channel_messages_thread`、保留 `ux_channel_messages_client_id`
- [x] 1.3 迁移单测：1000 条旧消息迁移后 `thread_id` 全为 NULL、可按主时间线分页读出；索引存在；`channel_events` 行数不变；down 后恢复 `root_id` 与 CHECK 且数据不丢
- [x] 1.4 `threads` store：创建（含 `root_message_id` 唯一校验与同频道校验）、按 id 查询、列表（`updated_at` 倒序、归档过滤、游标）、更新（name/archived/locked/settings）、删除、`message_count`/`last_message_id` 维护
- [x] 1.5 `thread_members` store：加入、移除、列出、`is_member` 判定；单测覆盖幂等加入
- [x] 1.6 `list_messages` 改为 `MessageScope`（`Channel` / `Thread`）：主时间线过滤 `thread_id IS NULL`，线程游标校验归属；补边界单测（跨线程、跨频道游标）

## 2. 类型能力与设置

- [x] 2.1 新增 `channels/kinds.rs`：`ChannelMessagePolicy`、`ThreadPolicy`、`Presentation`、`KindCapabilities` 与内置矩阵（先覆盖已实现的 `chat` / `dm` / `group_dm` / `category`；`forum` / `media` / `support` / `voice` / `stage` 随各自实现补齐）
- [x] 2.2 `channels.settings` 的按类型校验：每 kind 一个 `#[serde(deny_unknown_fields)]` 结构体，写入时校验并返回 `invalid_settings`（含字段名）
- [x] 2.3 新增 `GET /api/channel-kinds`；`GET /api/channels/{id}` 响应加 `capabilities`
- [x] 2.4 `create_message` 按策略校验：`allowed` 放行、`threads_only` 返回 `use_thread_endpoint`、`forbidden` 返回 `not_a_message_channel`；补三种策略的路由测试
- [x] 2.5 替换 `ChannelKind::accepts_messages()` 的所有调用点：routes 改用 `kinds::accepts_channel_messages`，models 上的旧方法已删除
- [x] 2.6 `text` → `chat` 改名：Rust 枚举 `Chat`、`parse` 过渡期兼容 `text`（写入存 `chat`）、迁移改写存量、单测覆盖；展示名由前端任务 8.1 落地

## 3. 线程读写与路由

- [x] 3.1 `POST /api/channels/{id}/threads`（独立创建，支持 `name` / `is_private` / `auto_archive_duration` / `settings`）
- [x] 3.2 `POST /api/channels/{id}/messages/{mid}/thread`（从消息开线程，等价于带 `root_message_id`）；重复开线程返回 409 `thread_exists`
- [x] 3.3 `GET /api/channels/{id}/threads`（`include_archived`、`before` 游标）、`GET /api/threads/{tid}`、`PATCH`（改名/归档/锁定/settings）、`DELETE`
- [x] 3.4 `GET /api/threads/{tid}/messages`、`POST /api/threads/{tid}/messages`；`locked` 返回 409，归档未锁定自动唤醒
- [x] 3.5 线程消息的附件校验与既有规则一致（`/api/chat/files/` 前缀、单条上限 20）
- [x] 3.6 权限：owner / 频道 owner / 管理员可改名、归档、锁定、删除；其余 403；私有线程成员管理仅 owner 与管理员

## 4. 生命周期

- [x] 4.1 归档判定：读取时按 `updated_at + auto_archive_duration` 惰性判定，每日任务批量落库并写 `thread.update`
- [x] 4.2 唤醒：向归档未锁定线程发消息 → 取消归档 + 事件；`locked` 线程拒绝
- [x] 4.3 `auto_archive_duration` 白名单（60/1440/4320/10080），非法值 400
- [x] 4.4 单测：自动归档、唤醒、锁定、非法时长；用注入时间避免 sleep

## 5. 实时与同步

- [x] 5.1 新增事件 `thread.create` / `thread.update` / `thread.delete`，`channel_id` 为频道 id，`data` 含线程对象或 `{id}`
- [x] 5.2 消息事件 `data` 增加 `thread_id`（主时间线为 null）
- [x] 5.3 `subscribe` 支持 `thread_ids`：空数组 = 已订阅频道全部线程；非空只推这些线程的消息事件（元数据事件仍推）
- [x] 5.4 回放与 `sync` 按线程可见性过滤；私有线程成员被移除后不再补发。**注意：当前 `ws.rs` 只按频道可见性过滤，私有线程的事件仍会推给非成员，必须在本变更合入前修复**（建议在连接侧缓存「本人可见的私有线程 id」，随 `thread.update` 刷新，避免逐事件查库）
- [ ] 5.5 单测：线程事件回放、按 `thread_ids` 收窄、删除线程后墓碑仍可回放

## 6. 文档

- [x] 6.1 更新 `docs/channels.md`：三层模型、`thread_id`、主时间线过滤、线程 REST、能力矩阵、`settings` 契约、线程事件与订阅
- [x] 6.2 更新 `docs/frontend-redesign-spec.md` 的频道章节（若已描述频道列表结构）
- [x] 6.3 在 `docs/channels.md` 标注「线程级未读、论坛标签筛选、语音房间」属于后续变更

## 7. 测试与验收

- [x] 7.1 `cargo test -p actforce-core` 通过；`cargo clippy -p actforce-core` 无新增告警
- [x] 7.2 迁移：空库 / 有消息库 up → down → up，断言行数、索引、事件数
- [x] 7.3 路由：三种消息策略、线程 CRUD、权限 403、404、`thread_exists`、`thread_locked`
- [x] 7.4 分页：主时间线与线程互不串、跨线程/跨频道游标 400
- [ ] 7.5 实时：两个客户端，一个订阅线程、一个订阅频道，互不串台；断线带 `since` 补齐
- [x] 7.6 级联：删线程删消息、删频道删线程与消息、事件墓碑保留
- [x] 7.7 能力矩阵与 `GET /api/channel-kinds` 的逐项断言
- [x] 7.8 运行 `openspec validate add-channel-threads --strict`

## 8. 后续独立变更（不阻塞本变更）

- [x] 8.1 前端：频道列表/头部、时间线视图、线程面板（从消息开线程、归档提示）、按 `capabilities` 渲染类型选择与设置表单；连接层采用 SharedWorker → Web Locks leader tab → 单页面直连 的降级链（参考 `pi-star` 的 `stream-bus` / `stream-relay`）
- [x] 8.2 已读与未读：`0006_channel_reads`、`GET /api/channels/unread`、`POST /api/channels/{id}/read`、`POST /api/threads/{id}/read`；未读数推导（排除本人）、游标只前进、私有线程过滤；侧边栏与线程列表徽标
- [ ] 8.3 论坛标签：`channel_tags` / `thread_tags`、按标签筛选与排序
- [ ] 8.4 `add-support-channels`：客服工单 = 线程 + `support_cases` 侧表（依赖本变更）
- [ ] 8.5 语音/舞台房间与 text-in-voice
