# Design

## Context

`channels` 目前只有两层：`channels`（容器）+ `channel_messages`（消息）。已落地的代码里
有三处「为线程留了位置但没接」：

| 事实 | 位置 | 含义 |
|---|---|---|
| `root_id TEXT` 建表时有，写入恒为 NULL | `0004_channels.up.sql:40`、`store.rs:429` | 线程根字段是死列 |
| `list_messages` 只按 `channel_id` 过滤 | `store.rs:524-598` | 没有线程维度 |
| `cursor_sort_key` 只查 `(channel_id, id)` | `store.rs:509` | 游标不校验线程归属 |
| `channel_events` 只有 `channel_id` | `0004_channels.up.sql` | 事件无法归位到线程 |
| 索引只有 `(channel_id, sort_key, id)` | `0004_channels.up.sql` | 按线程查询要扫频道 |
| `ChannelKind` + `accepts_messages()` | `models.rs:15` | 类型能力只有一个布尔 |

`add-channels/design.md:40` 把线程列为 Non-Goal，理由是「只保留 `root_id` 列与单层回复」。
事实证明这个折中不成立：产品需要「一个频道里多条独立会话」，而且客服/论坛/公告讨论都依赖它。

## Goals / Non-Goals

**Goals:**

- 频道内可以有任意多条线程，线程是一等实体（有自己的 id、owner、生命周期、可见性）。
- 消息只属于两种位置之一：频道主时间线，或某条线程；不存在「既是又是」。
- 频道类型从枚举升级为**能力声明**：频道消息策略、线程策略、专属设置、展现形式，
  由服务端下发，客户端不硬编码 kind 分支。
- 迁移可逆、数据不丢：现有消息全部落在主时间线，`chat`/`dm`/`group_dm` 行为不变
  （`text` 只是改名，不是新类型）。
- 实时与增量同步沿用现有机制（事件按频道归属，payload 带 `thread_id`），不引入第二套协议。

**Non-Goals:**

- 线程级未读数、已读回执、订阅通知（依赖独立的 reads 变更）。
- 论坛标签的完整筛选、排序、画廊布局实现（本变更只提供 `settings` 承载与校验）。
- 语音/舞台房间、text-in-voice 面板。
- 跨频道移动线程、把消息在线程间搬移。
- Discord 兼容（opcode / 网关 / 权限覆盖）。
- 前端页面（当前 `web/` 还没有频道 UI；本变更只交付 API 与元数据）。

## Decisions

### 1. 三层模型：channel（容器）→ thread（会话）→ message

```
channel  (chat / announcement / forum / media / voice / stage / category / support)
  ├── 主时间线消息          message(thread_id = NULL)
  └── thread               thread(channel_id)
        └── 线程消息        message(thread_id = tid)
```

为什么必须有 thread 这一层，而不是「用 root_id 把消息串起来」：

- 线程需要**自己的元数据**（owner、名称、归档、锁定、自动归档时长、私有标记、最后回复时间）；
- 线程需要**独立的可见性与权限**（私有线程、客服工单只给坐席）；
- 线程需要**独立的列表与分页**（帖子列表、工单列表），不能靠扫消息表算出来；
- 线程需要**独立的事件与订阅**，否则客户端无法把 `message.create` 归位。

### 2. 线程 id 独立，`root_message_id` 可选

不要用「根消息 id 当线程 id」（Discord 的做法），原因：

- 论坛帖子、客服工单、邮件会话**没有根消息**：线程先创建，第一条消息就是正文；
- 删除根消息不应该杀死整个线程；
- 线程 id 与消息 id 是两种生命周期，混用会让「消息删除」变成高危操作。

因此：

```rust
pub struct Thread {
    pub id: String,                    // 独立 snowflake
    pub channel_id: String,
    pub root_message_id: Option<String>, // 从某条消息开线程时才有
    pub owner_identity_id: String,
    pub name: Option<String>,
    pub is_private: bool,
    pub archived: bool,
    pub locked: bool,
    pub auto_archive_duration: i64,    // 分钟：60 / 1440 / 4320 / 10080
    pub settings: serde_json::Value,
    pub last_message_id: Option<String>,
    pub message_count: i64,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub archived_at: Option<DateTime<Utc>>,
}
```

`root_message_id` 有唯一约束（一条消息最多开一个线程），且必须属于同一频道。

### 3. 频道类型 = 能力声明，不是一个布尔

```rust
pub enum ChannelMessagePolicy {
    Allowed,      // 可以直接往频道主时间线发消息
    ThreadsOnly,  // 频道主时间线为空，必须先开线程（论坛/媒体/客服收件箱）
    Forbidden,    // 完全不接受消息（分类/语音/舞台）
}

pub enum ThreadPolicy {
    None,         // 不允许开线程（dm / voice / stage / category）
    Public,       // 任何人可开、可见（chat / announcement）
    Private,      // 可开私有线程（chat）
    Posts,        // 只能以「帖子/工单」形式创建，主时间线不可发消息（forum / media / support）
}

pub enum Presentation {
    Timeline,     // 时间线
    ThreadList,   // 帖子列表
    Gallery,      // 画廊
    VoiceRoom,    // 语音房间
    Stage,        // 舞台
    Grouping,     // 纯分组
}

pub struct KindCapabilities {
    pub channel_messages: ChannelMessagePolicy,
    pub threads: ThreadPolicy,
    pub settings_schema: SettingsSchema,
    pub presentation: Presentation,
}
```

内置类型的矩阵：

| kind | 频道消息 | 线程 | 设置（示例） | 展现 |
|---|---|---|---|---|
| `chat` | Allowed | Public / Private | `topic`、`slowmode`、`nsfw`、`default_auto_archive` | Timeline |
| `announcement` | Allowed | Public | `topic`、`crosspost` | Timeline |
| `forum` | ThreadsOnly | Posts | `tags`、`default_sort`、`default_layout`、`default_reaction` | ThreadList |
| `media` | ThreadsOnly | Posts | 同 forum + `attachment_required` | Gallery |
| `support` | ThreadsOnly | Posts | 由客服域侧表承载（connector/坐席/FAQ/策略） | ThreadList |
| `voice` | Forbidden | None | `bitrate`、`user_limit`、`region` | VoiceRoom |
| `stage` | Forbidden | None | `bitrate`、`topic` | Stage |
| `category` | Forbidden | None | — | Grouping |
| `dm` / `group_dm` | Allowed | None | — | Timeline |

三个策略的语义差别必须显式（这是最容易写错的地方）：

- `ThreadsOnly`：**能说话，但只能在线程里说**。`POST /channels/{id}/messages` 返回
  `400 use_thread_endpoint`；
- `Forbidden`：**完全不能说话**，连线程也没有；
- `Posts` 与 `Public` 的区别：`Posts` 的线程是「内容单元」（有标题、可筛选、主时间线不展示消息），
  `Public` 的线程是「讨论分支」（挂在某条消息上，主时间线仍展示）。

#### 3.1 三种「回复」形态

「引用回复」「讨论分支」「帖子/工单」是三件不同的事，实现时必须分开：

```
引用回复   消息仍在主时间线，只带一条引用      (reference_id + message_type=19)
讨论分支   消息进线程，主时间线仍显示原消息      (threads = public)
帖子/工单  消息进线程，主时间线为空             (threads = posts)
```

同一个频道、同一句话，落在哪里完全不同：

```text
# 产品讨论  (chat, threads=public)
────────────────────────────────────────
 小王  这个报错怎么解决？        💬 20 条回复
 小李  我这边也复现了
 小张  已经修了
────────────────────────────────────────
        点「20 条回复」→ 右侧线程面板（排查过程）

# 客户反馈  (forum, threads=posts)
────────────────────────────────────────
 📄 登录报 500         · 待处理 · 3 条回复
 📄 导出 Excel 乱码     · 已解决 · 8 条回复
────────────────────────────────────────
        点进去 → 独立会话页（标题 + 正文 + 回复）
```

| | `public`（讨论分支） | `posts`（内容单元） |
|---|---|---|
| 频道主时间线 | **有消息**，是主视图 | **必须为空** |
| 线程入口 | 某条消息的菜单「创建线程」 | 频道顶部「新建帖子」 |
| `root_message_id` | 通常有（从消息开） | 通常为空（先建帖子，首条消息是正文） |
| `threads.name` | 可选 | **必填**（帖子标题） |
| 列表 | 不需要，从消息点进去 | 按 `updated_at` 排序，可筛选 |
| 典型产品 | Slack thread、Discord public thread、飞书话题 | Discord forum、Reddit、GitHub Issue、客服工单 |

为什么必须两个策略而不是一个布尔：一个布尔无法回答三个问题——
「主视图画时间线还是列表」「发消息前是否必须先开线程」「线程要不要标题」。

#### 3.2 命名：`chat` 而不是 `text`

`text` 这个名字是错的：**频道不决定内容类型，消息才决定**。`chat` 频道同样可以发图片、
视频、文件、嵌入卡片（`channel_messages.attachments` / `embeds` 已支持）。叫「文字频道」会让人
以为图片要走别的频道，也会让以后加「图片频道」变成一个假需求。

- kind 用 `chat`（聊天频道），与 `voice` 形成「文字聊天 vs 语音」的对称；
- 展示名称用「聊天频道」，不出现「文字」二字；
- 与 `dm` / `group_dm` 的区别不在内容类型，而在**容器归属**：`chat` 是服务器里的频道，
  `dm` 是两个人之间的会话；
- 迁移：`UPDATE channels SET kind = 'chat' WHERE kind = 'text'`（并入 `0005` 的 up，
  down 时反向）；`ChannelKind::parse` 在过渡期同时接受 `text`（写入一律存 `chat`），
  避免旧客户端/旧数据报错；
- 之后新增内容型频道（如图片墙）应复用 `media`（`threads=posts` + `presentation=gallery`），
  而不是新增一个「只能发图片」的 kind。

能力声明由服务端暴露：

```text
GET /api/channel-kinds
→ [{ "kind":"chat", "channel_messages":"allowed", "threads":["public","private"],
     "presentation":"timeline", "settings":[{...}] }, ...]
```

客户端据此渲染「新建频道」的类型选择、设置表单与频道视图，**不再写 `if kind === 'forum'`**。

### 4. 设置：`settings` JSON + 按类型严格校验

- `channels.settings TEXT NOT NULL DEFAULT '{}'`，按 kind 反序列化到对应结构体，
  `#[serde(deny_unknown_fields)]`（拼错字段要报错，而不是静默丢弃）；
- 校验在写入时做，错误返回 `400 invalid_settings` 并指出字段；
- 需要**唯一约束或索引**的设置项不进 JSON，仍放侧表：
  - 客服收件箱设置（`public_key` 唯一性放在 `channels.settings` + 侧表/索引处理）；
  - 论坛标签如果要做筛选，后续可迁到 `channel_tags` 表（本变更只存 JSON）。
- 为什么不是「每个类型一张侧表」：类型会持续增加，侧表 + join 会让列表查询越来越重；
  JSON + 强类型校验在单机 SQLite 上是更划算的折中。只有真正需要 SQL 能力（唯一、索引、join）
  的字段才建表。

### 5. 迁移：`thread_id` 取代死列 `root_id`，顺带去掉 `sender_kind` CHECK

`channel_messages` 需要重建（SQLite 不能加带外键的列，也不能改 CHECK）：

```sql
CREATE TABLE channel_messages_new (
    id            TEXT PRIMARY KEY,
    channel_id    TEXT NOT NULL REFERENCES channels(id) ON DELETE CASCADE,
    thread_id     TEXT REFERENCES threads(id) ON DELETE CASCADE,   -- NULL = 主时间线
    sort_key      INTEGER NOT NULL,
    client_msg_id TEXT,
    sender_id     TEXT NOT NULL,
    sender_kind   TEXT NOT NULL DEFAULT 'user',   -- 去掉 CHECK，由 Rust 枚举校验
    ...
);
INSERT INTO channel_messages_new (id, channel_id, thread_id, sort_key, ...)
SELECT id, channel_id, NULL, sort_key, ... FROM channel_messages;
DROP TABLE channel_messages;
ALTER TABLE channel_messages_new RENAME TO channel_messages;

CREATE INDEX ix_channel_messages_page
    ON channel_messages(channel_id, sort_key, id) WHERE thread_id IS NULL;
CREATE INDEX ix_channel_messages_thread
    ON channel_messages(thread_id, sort_key, id) WHERE thread_id IS NOT NULL;
CREATE UNIQUE INDEX ux_channel_messages_client_id
    ON channel_messages(channel_id, sender_id, client_msg_id)
    WHERE client_msg_id IS NOT NULL;
```

要点：

- 主时间线索引加 `WHERE thread_id IS NULL`：频道消息不再与线程消息抢同一段索引；
- 线程索引按 `(thread_id, sort_key, id)`，线程内分页走它；
- `sender_kind` 去掉 CHECK 是**顺手付清的技术债**：`add-support-channels` 需要 `contact` 档位，
  在这里一次重建完成，避免第二次重建表；
- `client_msg_id` 唯一索引仍是 `(channel_id, sender_id, key)`：线程消息共享频道 id，
  幂等语义不变（同一个 key 不会在线程与主时间线各写一次）。

### 6. 读路径：主时间线过滤 + 游标校验

`list_messages` 的签名从「按频道」变成「按位置」：

```rust
pub enum MessageScope<'a> {
    Channel(&'a str),              // WHERE channel_id = ? AND thread_id IS NULL
    Thread(&'a str),               // WHERE thread_id = ?
}

pub async fn list_messages(pool, scope: MessageScope<'_>, before, after, limit)
```

- 主时间线 MUST 排除线程消息，否则论坛/客服的主视图会被帖子内容污染；
- 线程分页的游标 MUST 校验属于该线程：`SELECT sort_key FROM channel_messages
  WHERE thread_id = ? AND id = ?`，否则可以拿别的线程的 id 越权翻页；
- `before` / `after` 互斥、`limit` 上限 100 等既有契约不变。

### 7. 线程生命周期

| 字段 | 语义 |
|---|---|
| `auto_archive_duration` | 分钟：60 / 1440（默认）/ 4320 / 10080；到期后自动归档 |
| `archived` | 归档后只读；新消息默认唤醒（`locked = false` 时），也可手动唤醒 |
| `locked` | 锁定后任何人不能再发消息，管理员可解 |
| `archived_at` | 归档时间，用于列表排序与清理 |

- 归档是**懒执行 + 定时兜底**：读取时按 `updated_at + duration` 判断是否该归档，
  另有每日任务批量落库（避免每次请求都写）；
- 唤醒规则：向归档线程发消息 → 若 `locked` 则 409 `thread_locked`，否则自动取消归档并广播
  `thread.update`；
- 线程列表默认只返回未归档；`?include_archived=1` 时一并返回。

### 8. 事件与订阅：事件仍按频道归属，payload 带 `thread_id`

握手语义补充：`since` 省略表示「只收实时事件」——新客户端先走 REST 引导，再连接即可，
不需要回放 30 天。显式给出 `since`（含 `0`）才回放，用于断线/重连补齐。

不新增第二张事件表。`channel_events.channel_id` 写**频道 id**，线程事件同样如此：

```json
{"seq":130,"type":"message.create","channel_id":"ch_1",
 "data":{"id":"m_9","thread_id":"th_3","content":"...","sender_kind":"user"}}
{"seq":131,"type":"thread.create","channel_id":"ch_1","data":{...thread...}}
{"seq":132,"type":"thread.update","channel_id":"ch_1","data":{"id":"th_3","archived":true}}
{"seq":133,"type":"thread.delete","channel_id":"ch_1","data":{"id":"th_3"}}
```

- 订阅：`subscribe` 增加 `thread_ids`。空数组表示「已订阅频道的全部线程」；
  非空表示只收这些线程的事件（主时间线事件始终收，除非用 `channel_ids` 收窄）；
- `sync` 结构不变：客户端按 `thread_id` 决定把消息插到主列表还是线程面板；
- 线程删除的事件 MUST 保留墓碑（与频道删除一致），客户端据此清空本地线程缓存。

### 9. 可见性与权限

**线程可见性**走 seam，默认继承频道：

```rust
#[async_trait]
pub trait ThreadVisibility: Send + Sync {
    async fn visible_threads(
        &self, pool: &DbPool, identity_id: &str, channel_id: &str,
    ) -> anyhow::Result<ThreadScope>;   // All | Only(HashSet) | None
}
```

- 默认实现 `InheritChannel`：频道可见即线程可见；`is_private = 1` 时收窄为
  owner + `thread_members`；
- 客服等上层可以用自己的实现（例如「inbox 坐席可见全部工单、被指派人只看自己」），
  不需要改线程代码；
- **私有线程**：`thread_members(thread_id, identity_id, joined_at)`，
  创建者与管理员可邀请；被移出后 `sync` 不再补发（与频道可见性同一套要求）。

**权限**（v1）：

| 操作 | 允许者 |
|---|---|
| 创建线程（Public） | 频道可见者 |
| 创建线程（Posts） | 频道可见者（forum/support 可能需要额外策略，由上层实现） |
| 创建私有线程 | 频道可见者，创建者成为 owner |
| 改名 / 归档 / 锁定 / 删除 | owner、频道 owner、管理员 |
| 发消息 | 线程可见者，且 `locked = false` |

### 10. 与客服域的关系（下游变更如何使用本能力）

客服工单 = 线程 + 一张侧表，`channels` 只装收件箱：

```
channels(kind='support')         ← 收件箱：个位数
  └── threads                     ← 工单：万级，独立表
        ├── channel_messages      ← 复用分页/幂等/事件
        └── support_cases(thread_id PK)  ← 工单属性：状态/指派/联系人/mode
```

这样 `channels` 不会膨胀，工单列表走 `/api/threads?channel_id=...` 独立分页，
可见性由 `ThreadVisibility` 的客服实现接管。详见 `add-support-channels`。

### 11. 未来扩展（本变更只留结构）

- **未读/已读**：`thread_reads(thread_id, identity_id, last_sort_key)`，
  线程列表返回未读数（独立变更）；
- **论坛标签**：`channel_tags` 表 + `thread_tags` join，用于筛选与排序；
- **线程成员**：`thread_members` 已建，v1 只用于私有线程，未来可做「关注线程」；
- **per-thread 权限覆盖**：不做（Discord 的 `permission_overwrites` 复杂度极高）。

## 数据模型

```sql
-- 0005_channel_threads.up.sql（节选）

ALTER TABLE channels ADD COLUMN settings TEXT NOT NULL DEFAULT '{}';

CREATE TABLE IF NOT EXISTS threads (
    id                    TEXT PRIMARY KEY,
    channel_id            TEXT NOT NULL REFERENCES channels(id) ON DELETE CASCADE,
    root_message_id       TEXT,
    owner_identity_id     TEXT NOT NULL,
    name                  TEXT,
    is_private            INTEGER NOT NULL DEFAULT 0 CHECK (is_private IN (0, 1)),
    archived              INTEGER NOT NULL DEFAULT 0 CHECK (archived IN (0, 1)),
    locked                INTEGER NOT NULL DEFAULT 0 CHECK (locked IN (0, 1)),
    auto_archive_duration INTEGER NOT NULL DEFAULT 1440,
    settings              TEXT NOT NULL DEFAULT '{}',
    last_message_id       TEXT,
    message_count         INTEGER NOT NULL DEFAULT 0,
    created_at            DATETIME NOT NULL,
    updated_at            DATETIME NOT NULL,
    archived_at           DATETIME
);

CREATE INDEX IF NOT EXISTS ix_threads_channel
    ON threads(channel_id, archived, updated_at DESC);
CREATE UNIQUE INDEX IF NOT EXISTS ux_threads_root
    ON threads(root_message_id) WHERE root_message_id IS NOT NULL;

CREATE TABLE IF NOT EXISTS thread_members (
    thread_id   TEXT NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
    identity_id TEXT NOT NULL,
    joined_at   DATETIME NOT NULL,
    PRIMARY KEY (thread_id, identity_id)
);

-- channel_messages 重建：见 §5（thread_id + 两个部分索引 + 去 CHECK）
```

`0005_channel_threads.down.sql`：重建 `channel_messages`（回到 `root_id` 且恢复 CHECK）→
删 `thread_members`、`threads` → 删 `channels.settings`。

## 关键流程

### 从消息开线程

```text
POST /api/channels/{id}/messages/{mid}/thread  {name?}
  → 校验频道可见、mid 属于该频道主时间线、mid 尚未开过线程
  → 事务：INSERT threads(root_message_id=mid) + INSERT channel_events('thread.create')
  → 广播
```

### 发消息到线程

```text
POST /api/threads/{tid}/messages  {content, client_msg_id?, attachments?, reference_id?}
  → 校验线程可见、locked=false、频道能力允许
  → 事务：INSERT channel_messages(thread_id=tid) + UPDATE threads(last_message_id, message_count+1, updated_at)
          + INSERT channel_events('message.create', data.thread_id=tid)
  → 若线程已归档且未锁定 → 取消归档 + 'thread.update' 事件
  → 提交后广播
```

### 自动归档

```text
每日任务：UPDATE threads SET archived=1, archived_at=now
          WHERE archived=0 AND updated_at < now - auto_archive_duration
          → 逐条写 'thread.update' 事件
```

## Risks / Trade-offs

- **[主时间线过滤改变既有行为]** → `chat` 频道此前没有线程，过滤是空操作；但任何直接
  按 `channel_id` 读消息的代码（含测试）都要改成按 scope，用单测与 `docs/channels.md` 覆盖。
- **[重建 `channel_messages`]** → 大表重建短暂持锁；桌面单机可接受，迁移前后各跑 up/down
  并校验行数、索引、事件数。
- **[`ThreadsOnly` 的语义容易写错]** → 用能力矩阵 + 路由测试锁死三种策略：
  `Allowed` 可发频道消息、`ThreadsOnly` 返回 `use_thread_endpoint`、`Forbidden` 返回
  `not_a_message_channel`。
- **[事件仍按频道归属]** → 一个高频论坛频道的事件量会变大；靠 30 天保留与 `sync` 分页兜住，
  不在本变更引入按线程的事件表。
- **[私有线程的成员维护]** → v1 只做「owner + 邀请」，不做申请加入与自动加入；文档写清。
- **[settings JSON 的演进]** → 严格校验 + 未知字段报错，意味着加字段是兼容变更、删字段要迁移；
  在 spec 中固定「只增不删」的约定。
- **[前端未实现]** → 能力元数据先上线，前端可分批接入；不阻塞 API 验收。

## Migration Plan

1. 落 `0005_channel_threads.{up,down}.sql`；空库与有消息的库上各跑 up → down → up，
   校验消息行数、两个部分索引、`channel_events` 未受影响。
2. 落 `kinds.rs`：能力矩阵、`settings` 校验、`GET /api/channel-kinds`；单测覆盖矩阵与非法设置。
3. 落 `threads` store 与 REST；`create_message` 接入能力策略；单测覆盖三种消息策略。
4. 改 `list_messages` 为 scope 版本，主时间线过滤 + 线程游标校验；补回归测试。
5. 落线程生命周期（归档/锁定/唤醒/自动归档任务）与事件。
6. 改 `ws.rs`：线程事件、`subscribe.thread_ids`、回放过滤。
7. 更新 `docs/channels.md`，新增线程、能力矩阵、settings 契约。
8. `add-support-channels` 基于本变更重写数据模型（case = thread + 侧表）。

## Open Questions

1. `forum`/`media` 是否在本变更就实现「帖子必须有标题」？当前按 `Posts` 策略预留，
   标题校验由上层（forum 路由）实现，本变更只保证 `threads.name` 可用。
2. 线程是否需要「最后回复时间」独立列？当前用 `updated_at`，若有「编辑不算活跃」的需求再加
   `last_reply_at`。
3. 私有线程是否需要「申请加入」流程？v1 不做，等真实需求。
