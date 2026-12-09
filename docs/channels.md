# Channels（团队频道）

频道能力内嵌在 `actforce` 主进程里，与 AI 会话共用同一个 SQLite（`ACTFORCE_DATA_ROOT`）、
同一套身份和同一组中间件。没有独立二进制、没有独立端口、没有 Postgres 分支。

代码：`crates/actforce-core/src/channels/`；迁移：`crates/actforce-core/migrations/0004_channels.*`。

## 数据模型

| 表 | 用途 |
|---|---|
| `channels` | 频道元数据。`kind` 为 `text` / `dm` / `group_dm` / `category`，由 Rust 校验（SQLite 侧不加 CHECK，方便扩展类型） |
| `channel_messages` | 消息。`sort_key` 是 snowflake 数值，仅用于排序与分页；对外用 `id` 做游标 |
| `channel_events` | append-only 事件日志，负责断线恢复与增量同步。`seq` 是工作区级单调游标 |

要点：

- 消息写入在**一个事务**里完成：插消息 → 更新 `channels.last_message_id` → 追加事件；
  广播发生在提交之后。
- `channel_messages` 随频道 `ON DELETE CASCADE`；`channel_events.channel_id` **没有外键**，
  所以频道删除后墓碑仍然可查。
- `client_msg_id` 有部分唯一索引：同 `(channel_id, sender_id, client_msg_id)` 重试只写一次。
- 事件默认保留 30 天，见下文「保留策略」。

## 身份与权限

- REST：`X-Identity-Id` 请求头；WebSocket：`?identity_id=`。缺失返回 401 `identity_required`。
- 身份不存在时按现有匿名流程自动补建 `user_identities`。
- 发送者永远来自身份，请求体里的 `sender_id` / `sender_name` 会被忽略。
- 频道修改/删除：`owner_identity_id` 本人或 `users.role = 'admin'`。
- 消息修改/删除：发送者本人或管理员。
- 读取：v1 为工作区全员可见。可见性统一由 `channels/visibility.rs` 的
  `ChannelVisibility` 判定，列表、详情、消息、`sync`、WS 推送都走同一个入口；
  未来按频道类型引入成员/动态规则时只需替换实现。

## REST

```text
GET    /api/channels                         列表（默认不含归档）
GET    /api/channels?include_archived=1      含归档
POST   /api/channels                         {kind?, name?, topic?, position?, recipients?}
GET    /api/channels/{id}
PATCH  /api/channels/{id}                    {name?, topic?, position?, archived?}
DELETE /api/channels/{id}                    级联删除消息，保留事件墓碑

GET    /api/channels/{id}/messages           ?limit=50&before=<id>&after=<id>
POST   /api/channels/{id}/messages           {content, embeds?, attachments?, mentions?, reference_id?, client_msg_id?}
GET    /api/channels/{id}/messages/{mid}
PATCH  /api/channels/{id}/messages/{mid}     {content}
DELETE /api/channels/{id}/messages/{mid}

GET    /api/channels/sync?since=<seq>&limit=500
GET    /api/channels/ws?identity_id=<id>
```

`/api/channels/`（带尾斜杠）是同一个集合路由的别名。`before` 与 `after` 互斥，游标是消息 `id`（服务端解析为 `sort_key`）；非法游标返回
400 `invalid_cursor`。列表按时间正序返回，`limit` 上限 100。

附件只接受元数据，`url` 必须指向既有的 `/api/chat/files/`（上传仍走 `/api/chat/upload`），
单条消息最多 20 个。

错误统一为 `{"code": "...", "message": "..."}`，例如 `identity_required`、`forbidden`、
`not_found`、`invalid_cursor`、`sync_expired`、`internal_error`。

## WebSocket

`/api/channels/ws` 是网关，但不是 Discord 兼容网关：没有 opcode、HELLO 心跳、RESUME，
也没有 per-session 环形缓冲。顺序与恢复都在 `channel_events` 里。

握手：

```jsonc
// client → server（10 秒内）
{"v":1,"type":"hello","identity_id":"ui_...","device_id":"web-1","since":128}
// server → client
{"v":1,"type":"ready","identity_id":"ui_...","device_id":"web-1","seq":130}
```

持久事件一律是同一信封：

```json
{"seq":129,"type":"message.create","channel_id":"ch_...","data":{...}}
```

| 事件 | 入日志 | 带 `seq` |
|---|---|---|
| `channel.create` / `channel.update` / `channel.delete` | 是 | 是 |
| `message.create` / `message.update` / `message.delete` | 是 | 是 |
| `typing.start` | 否 | 否 |
| `ready` / `sync.required` / `pong` / `error` | 否 | 否 |

客户端控制消息：`ping`、`subscribe`、`unsubscribe`、`typing`、`ack`。
`subscribe` 只用于**收窄**推送范围，永远不作为授权依据；空数组表示全部频道。
未知 `type` 返回 `error`，不关闭连接。

断线恢复：

1. 握手带 `since` 时，服务端先注册实时订阅，再从 `channel_events` 回放 `seq > since`
   （每批 500 条），随后丢弃回放期间缓冲的重复事件，进入实时模式；
2. 游标超出保留范围时立即回 `sync.required`（`reason: "expired"`），客户端清空本地缓存，
   用 `GET /api/channels` + 每个频道的 `messages` 重新引导；
3. 慢客户端：发送队列有界（256），满了就丢事件并补发一次
   `{"type":"sync.required","reason":"lagging","seq":N}`；服务端不会无界缓冲。

关闭码：`1000` 正常、`4001` 鉴权失效、`4002` 协议版本不支持、`4003` 身份非法、
`4004` 握手超时。

## 增量同步

```text
GET /api/channels/sync?since=128&limit=500

200 {
  "events": [{"seq":129,"type":"message.create","channel_id":"ch_1","data":{...}}],
  "next": 129,
  "has_more": false
}

410 { "code": "sync_expired", "message": "...", "oldest_seq": 900 }
```

事件结构与 WS 推送一致。`since < oldest_seq - 1` 时返回 410；客户端据此重新引导。
`next` 是本次返回的最后一条事件游标，即使可见性过滤后 `events` 为空也应继续用它前进。

## 保留策略

环境变量 `ACTFORCE_CHANNELS_EVENT_RETENTION_DAYS`：

- 默认 `30`；
- `0`（或负数）关闭清理；
- 服务启动后立即执行一次，之后每 24 小时清理一次 `channel_events.created_at` 过旧的行。

清理只影响事件日志，不动消息与频道。清理后旧游标返回 `sync_expired`。

## 与 `/api/chat/ws` 的关系

两个端点、两种连接、同一套身份参数与同一种扁平信封：

| 端点 | 用途 | 恢复方式 |
|---|---|---|
| `/api/chat/ws` | AI 会话流式事件 | 现有逻辑 |
| `/api/channels/ws` | 频道事件 | `since` + `/api/channels/sync` |

暂不合并连接：两者生命周期与背压策略不同，浏览器单域名 6 条 WebSocket 足够。
