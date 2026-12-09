# Design

## Context

`crates/teamchat` 是一个独立 crate + 独立二进制：自带 `Config`（默认端口 3001）、
`Config.bind/port`、`SqliteStore`/`PostgresStore`/`MemoryStore` 三套存储、Discord 风格
`Opcode`（HELLO/HEARTBEAT/SUBSCRIBE/RESUME/INVALID_SESSION）、每会话 256 条环形缓冲。
它在 `Cargo.toml` 里是 workspace 成员，但没有任何 crate 依赖它，桌面壳只启动 `actforce`，
随包脚本的 `BUNDLED_BINS` 也不含 `teamchat-server`。

同时，现有实时实现有几处硬伤（详见「删除清单与顺带修复」），说明「保留 opcode 协议」
并不能保留可用功能，只能保留一套需要重写的状态机。

主程序侧已有可复用的基础设施：

- `database.rs`：`DbPool = Pool<Sqlite>`，`sqlx::migrate!("./migrations")`，
  已开启 `foreign_keys(true)` 与 `busy_timeout`。
- `auth.rs`：`user_identities`、JWT、`ExtractedUser`、`extract_user_from_token`。
- `chat.rs`：`X-Identity-Id`（REST）/ `?identity_id=`（WS）约定；WS 事件已是扁平
  `{"type": ...}` 信封（`chat.rs:537/636/716/813`）。
- `app.rs`：CORS、entitlement guard、请求日志三层统一中间件；`community`/`super`
  两个产品共享 `actforce-core`。

## Goals / Non-Goals

**Goals:**

- 频道与消息成为主进程的一部分：一个二进制、一个端口、一个 SQLite、一套身份。
- 仅 SQLite；删除 Postgres/Memory 分支与独立二进制。
- 实时协议在设计上能支撑用户量增长、多端、离线恢复与慢客户端，而不是只够 demo。
- 顺序与恢复状态放在持久数据上，连接不承载不可恢复的会话状态。
- 删除 `crates/teamchat`，不留死代码；不新增第三方依赖。
- 行为可测试：存储、路由、协议、恢复、背压都能在 `cargo test` 里覆盖。

**Non-Goals:**

- 多节点/多进程部署、Postgres、外部消息代理（设计上留下演进路径，不在本期实现）。
- 第三方 bot、Discord 客户端兼容、opcode/HELLO/RESUME 兼容层。
- presence（在线状态）、未读数与已读回执、通知、全文搜索。
- 线程面板与独立线程频道；只保留 `root_id` 列与单层回复（`reference_id`）。
- 附件上传接口；只接受引用既有 `/api/chat/files/` 的元数据。
- 前端频道页面与 `channelWs` 客户端（仍按 `docs/frontend-redesign-spec.md` P4 实施）。
- @agent 触发推理；只保留 `sender_kind` 列与内部发帖函数，不接线 agent-core。

## Decisions

### 1. 模块内嵌 `actforce-core`，删除独立 crate

选择 `crates/actforce-core/src/channels/`，而不是新建 library crate 或保留 `crates/teamchat`：

- 直接使用 `DbPool`、`sqlx::migrate!`、`AppState`、中间件与身份逻辑，零适配层。
- `super` 私有构建复用 `actforce-core` 的 `run_with_factory`，因此自动获得频道，不需要
  在两个产品里各接一次。
- 独立 library crate 需要把迁移文件放在 core、或用 `sqlx::migrate!("../channels/...")`
  跨目录引用，容易随打包/构建目录变化而断；收益只是"目录更干净"，不值得。

目录：

```text
crates/actforce-core/src/channels/
  mod.rs        // ChannelsState、router()、pub(crate) 身份与权限辅助
  models.rs     // Channel / ChannelMessage / 请求体 / 事件
  store.rs      // 纯 SQL，函数接收 &DbPool（无 trait）
  hub.rs        // 单 broadcast + 连接计数
  routes.rs     // REST
  ws.rs         // 握手、订阅、replay-then-live、背压
  snowflake.rs  // 从 teamchat 平移，返回 (id, sort_key)
crates/actforce-core/migrations/0004_channels.{up,down}.sql
```

### 2. 仅 SQLite，不走 trait 抽象

`store.rs` 直接写 `sqlx::query*`，参数是 `&DbPool`。理由：SQLite 与 Postgres 的 upsert、
`AUTOINCREMENT`、布尔与 JSON 语义不同，trait 抽象在只有一种实现时只增加间接层；
未来真的迁 Postgres 时，单文件替换比"改一个实现但受 trait 约束"更直接。

### 3. 三张表，避开 `messages`

现有 `messages` 表属于 AI 会话（`0001_initial.up.sql:51`），频道消息必须另起表名。

```sql
CREATE TABLE IF NOT EXISTS channels (
    id                TEXT PRIMARY KEY,
    kind              TEXT NOT NULL DEFAULT 'text',  -- 由 Rust 枚举校验，不用 CHECK：SQLite 不能改 CHECK，新增类型要重建表
    name              TEXT,
    topic             TEXT,
    position          INTEGER NOT NULL DEFAULT 0,
    owner_identity_id TEXT NOT NULL,
    last_message_id   TEXT,
    recipients        TEXT NOT NULL DEFAULT '[]',   -- JSON array，dm/group_dm 用
    archived          INTEGER NOT NULL DEFAULT 0 CHECK (archived IN (0, 1)),
    created_at        DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP,
    updated_at        DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP
);

CREATE INDEX IF NOT EXISTS ix_channels_position ON channels(archived, position, id);

CREATE TABLE IF NOT EXISTS channel_messages (
    id            TEXT PRIMARY KEY,
    channel_id    TEXT NOT NULL REFERENCES channels(id) ON DELETE CASCADE,
    sort_key      INTEGER NOT NULL,                 -- snowflake u64，仅用于排序
    client_msg_id TEXT,                             -- 客户端幂等键
    sender_id     TEXT NOT NULL,
    sender_kind   TEXT NOT NULL DEFAULT 'user'
                  CHECK (sender_kind IN ('user', 'agent', 'system')),
    sender_name   TEXT NOT NULL DEFAULT '',
    content       TEXT NOT NULL DEFAULT '',
    embeds        TEXT NOT NULL DEFAULT '[]',
    attachments   TEXT NOT NULL DEFAULT '[]',
    mentions      TEXT NOT NULL DEFAULT '[]',
    pinned        INTEGER NOT NULL DEFAULT 0 CHECK (pinned IN (0, 1)),
    message_type  INTEGER NOT NULL DEFAULT 0,       -- 0 普通 / 19 回复
    reference_id  TEXT,
    root_id       TEXT,                             -- 预留：线程根
    edited_at     DATETIME,
    created_at    DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP
);

CREATE INDEX IF NOT EXISTS ix_channel_messages_page
    ON channel_messages(channel_id, sort_key, id);

CREATE UNIQUE INDEX IF NOT EXISTS ux_channel_messages_client_id
    ON channel_messages(channel_id, sender_id, client_msg_id)
    WHERE client_msg_id IS NOT NULL;

-- 持久事件日志：负责跨频道增量同步与断线恢复
CREATE TABLE IF NOT EXISTS channel_events (
    seq        INTEGER PRIMARY KEY AUTOINCREMENT,
    type       TEXT NOT NULL,
    channel_id TEXT,                                -- 故意不加 FK：频道删除后墓碑仍需保留
    payload    TEXT NOT NULL,
    created_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP
);

CREATE INDEX IF NOT EXISTS ix_channel_events_created ON channel_events(created_at);
```

要点：

- `channel_id` 级联删除消息，修掉原实现"删频道不删消息"。
- `channel_events.channel_id` **不加外键**：`channel.delete` 之后 `sync` 仍需返回该墓碑；
  事件保留期由 `created_at` 清理兜底。
- 时间字段与仓库现有表一致用 `DATETIME`；排序一律用整数。
- 不建通用 `channel_members`：不同类型频道的成员来源不同、且可能是动态的，固定表会锁死语义；v1 只留可见性 seam（见 §10b）。

### 4. 两套顺序，各司其职

| 顺序 | 载体 | 用途 |
|---|---|---|
| 频道内消息顺序 | `channel_messages.sort_key`（snowflake u64） | 分页、`before`/`after` 游标 |
| 工作区事件顺序 | `channel_events.seq`（`AUTOINCREMENT`） | `sync?since=`、断线恢复、gap 检测 |

不把两者合成一个：消息可能被编辑/删除，事件是 append-only；而事件保留期结束后仍要能按
消息顺序分页。`sort_key` 是 snowflake，单进程内单调；跨重启若系统时钟回拨可能乱序，故
查询统一 `ORDER BY sort_key, id` 兜底。

对外分页游标仍用消息 `id`（客户端只认识 `id`），服务端 `SELECT sort_key WHERE id = ?`
解析；游标不存在返回 `400 invalid_cursor`。

### 5. 协议：扁平信封 + 持久游标，不要 opcode/RESUME

不是反对"网关"，`/api/channels/ws` 本身就是网关。反对的是把顺序与恢复状态放在连接上：

- 连接态 `s` + ring 假设"连接与网关节点有亲和性"；进程重启、升级、崩溃后 ring 消失，
  只能全量重来，且多节点时必须外置 ring 或做 session 迁移。
- 持久游标把状态放在 SQLite：任何进程、任何时刻都能回答"`seq` 之后发生了什么"，
  天然覆盖离线、多端、重启，且复用同一条 `sync` 查询。
- opcode 只是编码方式，不提供额外能力；保留它只会多维护一套客户端状态机。

信封（所有服务端事件）：

```json
{ "seq": 128, "type": "message.create", "channel_id": "ch_...", "data": { } }
```

`seq` 表示该事件在 `channel_events` 中的游标。临时事件省略 `seq`。

### 6. 握手、版本与订阅

```jsonc
// client → server
{"v":1,"type":"hello","identity_id":"ui_...","device_id":"web-ab12","since":128}
{"type":"subscribe","channel_ids":["ch_1","ch_2"]}
{"type":"unsubscribe","channel_ids":["ch_2"]}
{"type":"ping"}
{"type":"typing","channel_id":"ch_1"}
{"type":"ack","seq":128}          // 可选：服务端据此判断落后

// server → client
{"v":1,"type":"ready","identity_id":"ui_...","device_id":"web-ab12","seq":130}
{"v":1,"type":"sync.required","reason":"lagging","seq":130}
{"type":"pong"}
{"type":"error","code":"invalid_cursor","message":"..."}
```

- `hello` 必须在连接后 10s 内到达，否则关闭（`4004 hello_timeout`）。
- `v` 只支持 `1`；不支持时 `4002 unsupported_version`，客户端提示升级而不是静默降级。
- `subscribe` 为空等价于订阅全部频道（v1 工作区全员可见）；非空时校验频道存在，
  不存在的 id 忽略并回一个 `error` 事件（不中断连接）。
- 未知 `type` 由客户端忽略；服务端对未知控制消息回 `error` 且不关闭连接。

WS 事件类型：

| type | 入日志 | 带 seq | data |
|---|---|---|---|
| `channel.create` / `channel.update` | 是 | 是 | 频道对象 |
| `channel.delete` | 是 | 是 | `{id}` |
| `message.create` / `message.update` | 是 | 是 | 消息对象 |
| `message.delete` | 是 | 是 | `{id, channel_id}` |
| `typing.start` | 否 | 否 | `{identity_id, sender_name, expires_in_ms}` |
| `sync.required` | 否 | 否 | `{reason, seq}` |
| `ready` / `pong` / `error` | 否 | 否 | — |

`channel.added` / `channel.removed` 是为未来成员制预留的 per-identity 事件（`data.identity_id`），
v1 不产生，详见 §10b。

### 7. 断线恢复：replay-then-live，单一数据源

握手带 `since` 时，服务端不依赖内存缓冲，而是按以下顺序处理：

1. 校验 `hello`，建立发送通道，**先订阅** hub 并把收到的实时事件放进本地缓冲；
2. 从 `channel_events` 读取 `seq > since` 的事件（每批 ≤ 500），按当前可见性过滤后按序发送（见 §10b）；
3. 丢弃本地缓冲中 `seq <= 已回放最大 seq` 的事件，发送剩余部分；
4. 进入实时模式；
5. 回放过程中缓冲溢出 → 发送 `sync.required`，让客户端重新走同步。

这样"回放"和"实时"共用同一张表，不存在两套补洞逻辑；订阅先行消除了
"回放结束到订阅生效之间漏事件"的竞态。

### 8. 推送是提示，落后时降级

- 每条连接一个有界发送队列（容量 256）。`try_send` 失败时不阻塞、不无限缓冲：
  置 `lagging` 标志并丢弃该事件，由写循环补发一次 `sync.required`。
- 客户端收到 `sync.required` 或发现 `seq` 跳号时，调用
  `GET /api/channels/sync?since=<last_seq>` 补齐，而不是期待服务端重传。
- 这让服务端内存与单条慢连接解耦：用户量增长时，慢客户端只会变慢，不会拖垮进程。

### 9. 增量同步接口与过期语义

```text
GET /api/channels/sync?since=128&limit=500

200 {
  "events": [
    {"seq":129,"type":"message.create","channel_id":"ch_1","data":{...}},
    {"seq":130,"type":"message.delete","channel_id":"ch_1","data":{"id":"..."}}
  ],
  "next": 130,
  "has_more": false
}

410 { "code": "sync_expired", "message": "...", "oldest_seq": 900 }
```

- `since < oldest_seq - 1` 返回 410：客户端清空本地缓存，走
  `GET /api/channels` + 每个频道的 `messages` 重新引导。
- 事件保留期由 `ACTFORCE_CHANNELS_EVENT_RETENTION_DAYS` 控制（默认 30，`0` 表示不清理），
  每日清理 `created_at` 过旧的行；清理后 `oldest_seq` 前移，旧游标自然降级为 410。
- 返回前 MUST 按当前可见性过滤事件（见 §10b）：v1 判定恒为可见，过滤是空操作；
  将来引入成员制时，`sync` 与 WS 回放共用同一个过滤函数，避免两条路径的可见性判断漂移。

### 10. 鉴权、身份与权限

- REST：`X-Identity-Id`；WS：`?identity_id=`。缺失 → `401 identity_required`。
- 校验 `user_identities` 存在；不存在时按 `chat.rs:470` 现有行为 `INSERT OR IGNORE`，
  保证匿名流程一致。
- `sender_id` 一律取自身份；请求体不接受 `sender_id`/`sender_name`。
  `sender_name` 从 `users.display_name` 解析（`user_identities.user_id` join），
  匿名回退 `成员-<id 后 6 位>`，写时冗余保存以保留历史显示名。
- 权限（v1）：
  - 创建频道：任意已识别身份；
  - 修改/删除频道：`owner_identity_id` 本人，或 `users.role = 'admin'`；
  - 修改/删除消息：`sender_id` 本人，或管理员；
  - 读取：工作区全员可见（v1 的可见性判定，见 §10b）。
- 管理员判定复用一个辅助函数：`identity_is_admin(pool, identity_id)`。

### 10b. 频道类型、成员语义与可见性

不同类型的频道，成员机制并不相同，而且很多是**动态**的；把"成员"固定成一张表或一个布尔字段会
锁死语义，也无法覆盖后续类型。先把类型与成员来源分开看：

| `kind` | 成员来源 | 是否动态 |
|---|---|---|
| `text` | 工作区/团队（v1 全员） | 可能是（部门、项目、客户群随组织变化） |
| `dm` | `recipients` 中的两人 | 是（解除会话、删除一方） |
| `group_dm` | `recipients` 中的 N 人 | 是（加人、退群） |
| `category` | 无独立成员，随子频道 | — |
| 未来：private/secret、guest/external、agent-squad、临时频道 | 各自规则，可能由外部系统派生 | 多数是 |

因此本变更**不建通用 `channel_members` 表**，也不把 `recipients` 当成授权依据。取而代之的是
一个极小的**可见性 seam**：

```rust
pub enum Visibility {
    All,                       // v1：工作区全员可见
    Only(HashSet<String>),     // 未来：按 kind 解析出的频道集合
}

#[async_trait]
pub trait ChannelVisibility: Send + Sync {
    async fn visible(&self, pool: &DbPool, identity_id: &str) -> anyhow::Result<Visibility>;
}
```

- v1 注入 `WorkspaceVisible`，`visible()` 恒返回 `All`；
- `list` / `get` / `messages` / `sync` / WS 推送**全部**经过同一个判定，任何 handler 不得内联
  "全员可见"；
- `subscribe` 只是**收窄**推送范围，永远不作为授权依据：服务端先判定可见性，再应用订阅；
- 将来引入成员制时，换掉 `visible()` 的实现即可，API、协议、表结构都不变；
- `recipients` 在 v1 只用于展示与 DM 识别；将来 `dm`/`group_dm` 的可见性由它派生，
  不需要新表；`text` 等类型可用工作区成员、组织同步或规则引擎，各自提供解析器再取并集。

动态成员对协议的四个硬性要求（v1 结构上留好，不实现）：

1. **服务端求值**：可见性必须在每次请求、每次推送时判定，不能依赖客户端缓存；
2. **变化要可见**：身份获得/失去可见性时，推送 per-identity 的 `channel.added` /
   `channel.removed`（`data.identity_id`），并写入 `channel_events` 供 `sync` 补齐；
   这两类事件只推给目标身份，不能广播；
3. **恢复要过滤**：`sync` 与 WS 回放按**当前**可见性过滤历史事件，绝不把已失去权限的
   频道内容补发出去；
4. **断线即重评**：身份删除、禁用或连接重建时重新求值，不复用旧连接上的判定结果。

v1 全员可见仍然安全：单机/单团队、无外部身份，鉴权依然强制（匿名也不能跳过身份头），
而且所有读路径已经集中在一个 seam 上——将来加成员制是一次实现替换，不是一次接口迁移。

`kind` 的取值由 Rust 枚举校验（`ChannelKind::from_str`），数据库**不加 CHECK**：SQLite 不能
修改 CHECK 约束，新增频道类型会变成重建表；代码校验同样能返回 400，且扩展只改枚举。

### 11. 写入是事务，广播在提交之后

单条消息写入在一个事务内完成：

```text
INSERT channel_messages
UPDATE channels SET last_message_id = ?, updated_at = CURRENT_TIMESTAMP
INSERT channel_events (type='message.create', ...)
COMMIT
broadcast(event)
```

- 保证"能查到消息"与"事件日志里有它"要么都成立、要么都不成立；
- 广播放在提交后，避免订阅者收到事件却查不到数据；
- 事件 `seq` 由 `AUTOINCREMENT` 在事务内确定，广播携带该 `seq`。
- 重试：命中 `ux_channel_messages_client_id` 时不写第二次，直接返回已有消息（200），
  且不追加事件。

### 12. 临时事件与输入中

`typing` 只走内存：`HashMap<(channel_id, identity_id), Instant>` + 广播
`typing.start`（`expires_in_ms = 5000`）。不落库、不入事件日志、允许丢失；
同一 `(channel, identity)` 2 秒内只广播一次。服务端不维护在线状态（presence 非目标）。

### 13. 与 `/api/chat/ws` 的关系

两个端点、两种连接，但**同一套信封风格与同一套身份参数**：

| 端点 | 用途 | 恢复方式 |
|---|---|---|
| `/api/chat/ws` | AI 会话流式事件（现有，不改） | 现有逻辑 |
| `/api/channels/ws` | 频道事件 | `since` + `sync` |

不合并连接：chat 连接是"一个 identity 多路复用 conversation"，频道是"一个连接订阅多个频道"，
生命周期与背压策略不同；浏览器单域名 6 条 WebSocket 足够，合并留待确有需要时再做。

### 14. 演进路径（用户量增长时）

协议不随基础设施变化，这是本次设计的主要收益：

| 阶段 | 基础设施 | 协议是否变化 |
|---|---|---|
| 单机桌面（v1） | 单进程、SQLite、进程内 `broadcast` | — |
| 单机多用户 | 同上，加连接上限与事件保留 | 不变 |
| 多进程/多节点 | Postgres（`channel_events.seq` → `BIGSERIAL`）+ Redis/NATS 转发 | 不变 |
| 第三方客户端 | 在现有信封上补规范文档、版本、限流 | 加能力，不改结构 |

因为顺序在数据上、恢复靠查询、推送只是提示，换成多节点时不需要 session 亲和，也不需要
迁移连接态状态；如果将来确实需要"保证送达"，那是在事件日志之上加 per-device 投递表，
而不是回到 per-connection ring。

### 15. 删除清单与顺带修复

删除：

- `crates/teamchat/` 全部；根 `Cargo.toml` 的 `"crates/teamchat"`；`README.md:79`。
- `Config`/`bind`/`port`、`db.rs`、`store.rs` 的 trait 与三套实现、`session.rs`、
  `models/gateway.rs` 的 opcode、客户端自报 `sender_id`、`permission_overwrites`（从不落库）。

顺带修掉：

| 原缺陷 | 处理 |
|---|---|
| `ws.rs` 从不订阅 hub，事件全部丢弃 | 每个连接一个 Receiver，订阅先行 |
| `RESUME` 只能重放 `READY` | 删除；改为 `sync?since=` 查事件表 |
| `SUBSCRIBE` 新建会话且 READY 返回旧 id | 改为同一连接上的订阅集合 |
| 心跳分支空实现 | WS ping/pong + 空闲关闭，无 opcode |
| `list_messages` 忽略 `after`、`around` 未实现 | 实现 `before`/`after`，删除 `around` |
| `get_message` 不校验频道归属 | 校验并 404 |
| 删除频道不级联删消息 | `ON DELETE CASCADE` |
| 排序按 id 字符串比较 | 按 `sort_key, id` 数值排序 |
| 无鉴权、发送者可自报 | 身份必填；CORS 沿用全局策略，不在模块内另开 `Any` |

### 16. 挂载与状态

```rust
// channels/mod.rs
#[derive(Clone)]
pub struct ChannelsState {
    pub db_pool: DbPool,
    pub hub: Arc<ChannelHub>,
    pub typing: Arc<TypingTracker>,
    pub visibility: Arc<dyn ChannelVisibility>,   // v1: WorkspaceVisible
}

pub fn router() -> Router<ChannelsState> {
    Router::new()
        .route("/", get(routes::list).post(routes::create))
        .route("/{channel_id}", get(routes::get).patch(routes::update).delete(routes::remove))
        .route("/{channel_id}/messages", get(routes::list_messages).post(routes::create_message))
        .route("/{channel_id}/messages/{message_id}",
               get(routes::get_message).patch(routes::update_message).delete(routes::remove_message))
        .route("/sync", get(routes::sync))
        .route("/ws", get(ws::upgrade))
}
```

`GET /` 默认不返回 `archived = 1` 的频道；`?include_archived=1` 时一并返回（归档频道仍可
`GET` 与读取消息）。

`app.rs` 在 `start_server` 构造一次 state，两个静态目录分支各加：

```rust
.nest("/api/channels", crate::channels::router().with_state(channels_state.clone()))
```

`nest("/api/channels", ..)` + `route("/")` 实际把集合注册在 `/api/channels`（**无**尾斜杠）；
带尾斜杠的 `/api/channels/` 由 app 层额外注册一次：
`route("/api/channels/", get(list).post(create))`。两种写法都可用，文档以无尾斜杠为准。

## Risks / Trade-offs

- **[全员可见是策略，不是事实]** → 所有读路径必须走 `ChannelVisibility` seam；单测用 `Only({"ch_1"})` 的假实现证明 list/get/messages/sync/WS 都过滤，防止未来加成员制时漏掉某条路径。
- **[事件表无界增长]** → 默认 30 天保留 + `sync_expired` 降级；清理任务与查询共用
  `created_at` 索引；`0` 可关闭清理供离线归档场景。
- **[SQLite 单写者]** → 写 QPS 有上限；频道消息写入是单事务、无跨表热点，桌面/小团队够用；
  超出时按 §14 迁 Postgres，协议不变。
- **[推送丢失被当成故障]** → `sync.required` 与 `seq` 跳号是唯一契约，前端必须实现；
  在 `docs/channels.md` 与 spec 中明确，验收包含慢客户端场景。
- **[广播在提交后、客户端可能先收到推送再 sync]** → 所有事件按 id upsert（幂等），
  `message.delete` 对不存在的 id 静默成功。
- **[时钟回拨导致 `sort_key` 乱序]** → 查询带 `id` 兜底；跨重启乱序只影响同一毫秒窗口。
- **[删除是硬删除]** → 保留期内靠事件日志回溯；超出保留期不可审计，文档写明。
- **[两条 WS 连接（chat + channels）]** → 浏览器连接数仍远低于上限；合并留待后续，
  不影响协议结构。
- **[`super` 构建共享迁移]** → 迁移只新增表，向后兼容；`super` 升级后会自动建表，
  需要在发布说明中提示。

## Migration Plan

1. 落 `0004_channels.up.sql` / `.down.sql`，在空库与现有库上执行 up、down 各一次。
2. 落 `models.rs` / `store.rs` / `snowflake.rs` 与单测（`sqlite::memory:` + 同一迁移）。
3. 落 REST 与身份/权限，挂载到 `app.rs`；此时前端不可见，curl 可验证。
4. 落 WS（握手、订阅、replay-then-live、背压）与 `sync`。
5. 落事件保留清理任务与环境变量。
6. 删除 `crates/teamchat`、workspace 成员、README 行；确认 `cargo build -p actforce`
   与随包脚本无需改动。
7. 补 `docs/channels.md`，更新 `docs/frontend-redesign-spec.md` §12 第 2 条
   （"存在但未挂载" → "已挂载，待前端 P4"）。
8. 烟测：创建频道 → 发消息 → 两个 WS 客户端互见 → 断开后 `since` 恢复 →
   编辑/删除离线补齐 → 慢客户端收到 `sync.required` → 删频道后消息级联消失、
   事件日志保留墓碑。

## Open Questions

无。范围、协议与演进路径已在本设计与 specs 中确定；前端 P4、未读数、presence、
@agent 作为后续独立变更，不阻塞本变更。
