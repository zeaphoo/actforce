# Proposal

## Why

现在的频道只有一层：`channels` + `channel_messages`。它能表达「一个频道一条消息流」，
但表达不了「一个频道里有多条独立会话」——论坛帖子、讨论分支、客服工单、公告下的讨论，
都属于后者。

代码里已经留下了一个**死列**，说明当初就想做但没做完：

- `channel_messages.root_id`（`0004_channels.up.sql:40`）建表时存在，
  写入时恒为 `NULL`（`store.rs:429` 的 INSERT），读取时只带出来（`models.rs:143`），
  **没有任何查询用它**；
- `list_messages` 三条分支只按 `channel_id` 过滤（`store.rs:524-598`），
  没有线程维度，也没有 `(root_id, sort_key)` 索引；
- `channel_events` 只有 `channel_id`，没有线程维度，客户端无法把事件归位；
- `add-channels/design.md:40` 明确把线程列为 Non-Goal。

同时，频道类型目前只是四个枚举值 + 一个 `accepts_messages()` 布尔：

```rust
pub enum ChannelKind { Text, Dm, GroupDm, Category }
pub fn accepts_messages(self) -> bool { !matches!(self, Self::Category) }
```

这无法表达产品已经明确的三件事：

1. **不同频道类型对「频道消息」的策略不同**：文字/公告允许直接发；论坛/媒体/客服收件箱
   不允许发频道消息、只能开帖子/工单；语音/舞台/分类什么都不接受；
2. **不同频道类型有各自的设置**：`topic`/慢速模式、论坛标签与排序、语音码率与人数、
   客服的 connector 与坐席——现在没有任何地方放，只能每个类型加一张侧表；
3. **不同频道类型的展现形式不同**：时间线、帖子列表、画廊、语音房间、舞台、纯分组。

这三件事不解决，每加一种频道类型都要改核心代码，`channels.kind` 会退化成 if/else 开关。

## What Changes

- 新增 `threads` 表：线程是频道内的独立会话，有 owner、名称、归档、锁定、
  自动归档时长、私有标记、`last_message_id` 与消息计数。
- `channel_messages` 增加 `thread_id`（取代死列 `root_id`，并重建该表顺带加外键与索引）；
  消息 MUST 挂在「频道主时间线」或「某个线程」之一。
- 引入**频道类型能力声明** `KindCapabilities`：`channel_messages` 策略、`threads` 策略、
  设置规格、展现形式；服务端通过 `GET /api/channel-kinds` 暴露，客户端据此渲染，
  不再硬编码 kind 分支。
- 把 `text` 改名为 `chat`：频道不决定内容类型，消息才决定（`chat` 同样可发图片/视频/文件）；
  迁移时改写存量 `channels.kind`，过渡期 `parse` 兼容旧值。
- `channels` 增加 `settings TEXT`（JSON），按 kind 的 serde 结构严格校验；
  需要索引/唯一约束的设置项（如客服 `public_key`）仍放侧表。
- 新增线程 REST：创建（从消息开线程 / 独立创建）、列表、详情、更新（改名/归档/锁定）、
  删除、线程内消息收发与分页。
- 实时：新增 `thread.create/update/delete` 事件；消息事件携带 `thread_id`；
  `subscribe` 支持 `thread_ids`；`sync` 结构不变（事件仍按频道归属，payload 带 `thread_id`）。
- 主时间线查询 MUST 只返回 `thread_id IS NULL` 的消息；线程分页 MUST 校验游标属于该线程。
- 线程生命周期：`auto_archive_duration` 到期归档；归档线程只读，除非被解锁或新消息唤醒；
  `locked` 线程禁止新消息。
- 线程可见性走 seam：默认继承频道；私有线程仅 owner 与 `thread_members` 可见。
- 迁移重建 `channel_messages`：加 `thread_id` + 外键 + 索引，并**一次性去掉
  `sender_kind` 的 CHECK**（`add-support-channels` 需要 `contact` 档位，避免第二次重建）。

## Capabilities

### New Capabilities

- `channel-threads`: 线程的持久化、生命周期（归档/锁定/自动归档）、消息归属、
  分页与游标、可见性 seam、REST 与实时事件。
- `channel-kinds`: 频道类型的能力声明（频道消息策略、线程策略、设置规格、展现形式）、
  `settings` JSON 的按类型校验、以及面向客户端的元数据接口。

### Modified Capabilities

<!-- 无：openspec/specs 仍为空。对既有 `channels` 的行为变更（主时间线过滤、消息表重建）
     以 ADDED Requirements 写进 `channel-threads`，归档时一并合入。 -->

## Impact

- **数据库**：新增 `0005_channel_threads.{up,down}.sql`；重建 `channel_messages`
  （数据保留、索引重建、去掉 `sender_kind` CHECK）；`channels` 增加 `settings` 列。
- **后端**：`channels/` 新增 `threads.rs`（store + routes）、`kinds.rs`（能力声明与设置校验）；
  `store.rs::list_messages` 增加线程参数与主时间线过滤；`ws.rs` 增加线程事件与订阅；
  `routes.rs` 的 `create_message` 按能力策略校验。
- **接口**：新增 `/api/channel-kinds`、`/api/channels/{id}/threads`、`/api/threads/{tid}`、
  `/api/threads/{tid}/messages`；既有 `/api/channels/{id}/messages` 行为按 kind 策略收紧。
- **依赖**：不新增第三方依赖。
- **前端**：本变更不改前端；线程面板与按 kind 渲染属于后续变更（当前 `web/` 尚无频道页面）。
- **兼容**：`chat` / `dm` / `group_dm` 行为不变（默认允许频道消息、线程策略为公开或关闭）；
  `text` 只是改名，不是新类型，存量数据由迁移改写。
  `category` 行为不变（禁止消息）。已有消息 `thread_id` 为 NULL，自然落在主时间线。
- **非目标**：线程级未读数与已读回执（依赖独立的 reads 变更）、论坛标签的完整筛选与排序实现、
  语音/舞台房间实现、跨频道移动线程、Discord 网关兼容。
