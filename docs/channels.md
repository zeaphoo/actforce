# Channels（团队频道）

频道能力内嵌在 `actforce` 主进程里，与 AI 会话共用同一个 SQLite（`ACTFORCE_DATA_ROOT`）、
同一套身份和同一组中间件。没有独立二进制、没有独立端口、没有 Postgres 分支。

代码：`crates/actforce-core/src/channels/`；迁移：`0004_channels.*`（频道与消息）、
`0005_channel_threads.*`（线程、能力矩阵、`text` → `chat`）。

## 数据模型

| 表 | 用途 |
|---|---|
| `channels` | 频道（容器）元数据：`kind`、`name`、`topic`、`position`、`settings`。`kind` 由 Rust 校验（SQLite 侧不加 CHECK） |
| `threads` | 频道内的会话：`channel_id`、可选 `root_message_id`、`name`、`is_private`、`archived`、`locked`、`auto_archive_duration`、`settings`、`last_message_id`、`message_count` |
| `thread_members` | 私有线程成员（owner 会自动加入） |
| `channel_messages` | 消息。`thread_id` 为 NULL 表示在主时间线；`sort_key` 是 snowflake 数值，仅用于排序与分页；对外用 `id` 做游标 |
| `channel_events` | append-only 事件日志，负责断线恢复与增量同步。`seq` 是工作区级单调游标 |

### 频道类型（能力矩阵）

`kind` 不再是「内容类型」，而是「容器形态」。能力由 `channels/kinds.rs` 声明，
并通过 `GET /api/channel-kinds` 下发（客户端不硬编码类型分支）：

| kind | 频道消息 | 线程 | 展现 |
|---|---|---|---|
| `chat` | `allowed` | `public` + `private` | `timeline` |
| `dm` / `group_dm` | `allowed` | —（空数组） | `timeline` |
| `category` | `forbidden` | —（空数组） | `grouping` |
| `support` | `threads_only` | `posts` | `thread_list` |
| `work` | `allowed` | `public`（仅系统创建执行记录） | `workbench` |

> 主动工作频道（`kind = "work"`）与 AutonomyAgent 绑定、参与者模型、控制接口、执行记录与
> 前端工作台详见 [主动工作频道（Work Channels）](work-channels.md)。

`text` 是 `0005` 之前的名字，解析时仍兼容，但新数据一律写 `chat`：**频道不决定内容类型，
消息才决定**——`chat` 频道同样可以发图片、视频、文件与嵌入卡片。

`channels.settings` 是 JSON，按 kind 强校验（`deny_unknown_fields`）：

- `chat`：`slowmode_secs`（≤ 21600）、`nsfw`、`default_auto_archive_minutes`（60/1440/4320/10080）
- `work`：`thinking_interval_secs`（5–86400，默认 300；非法值 400 `invalid_settings`）
- `dm` / `group_dm` / `category`：空对象，带任何字段都会被拒绝（400 `invalid_settings`）

要点：

- 消息写入在**一个事务**里完成：插消息 → 更新 `channels.last_message_id`（线程消息还会
  更新 `threads.last_message_id` / `message_count`）→ 追加事件；广播发生在提交之后。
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
- 线程修改/归档/锁定/删除：线程 owner、频道 owner 或管理员。
- 读取：频道层由 `channels/visibility.rs` 的 `ChannelVisibility` 判定（v1 工作区全员可见）；
  线程层**继承频道**，私有线程仅 owner、`thread_members` 成员与管理员可见。
  两条判定同时作用于列表、详情、消息、`sync` 与 WS 推送——私有线程不会通过 `sync`
  或 WS 泄露给非成员。

## REST

```text
GET    /api/channels                         列表（默认不含归档）
GET    /api/channels?include_archived=1      含归档
POST   /api/channels                         {kind?, name?, topic?, position?, recipients?, settings?}
GET    /api/channels/{id}
PATCH  /api/channels/{id}                    {name?, topic?, position?, archived?, settings?}
GET    /api/channel-kinds                    能力矩阵 + 设置字段（别名 /api/channels/kinds）
GET    /api/channels/identities              可发起私信的成员（仅已关联账号的 identity）
DELETE /api/channels/{id}                    级联删除消息，保留事件墓碑

GET    /api/channels/{id}/messages           ?limit=50&before=<id>&after=<id>
POST   /api/channels/{id}/messages           {content, embeds?, attachments?, mentions?, reference_id?, client_msg_id?}
GET    /api/channels/{id}/messages/{mid}
PATCH  /api/channels/{id}/messages/{mid}     {content}
DELETE /api/channels/{id}/messages/{mid}

GET    /api/channels/{id}/threads            ?include_archived=1&before=<thread_id>&limit=50
POST   /api/channels/{id}/threads            {name?, is_private?, auto_archive_duration?, settings?, root_message_id?}
POST   /api/channels/{id}/messages/{mid}/thread  从消息开线程（重复 → 409 thread_exists）

GET    /api/threads/{tid}
PATCH  /api/threads/{tid}                    {name?, archived?, locked?, auto_archive_duration?, settings?}
DELETE /api/threads/{tid}                    级联删消息，保留事件墓碑
GET    /api/threads/{tid}/messages           ?limit=50&before=<id>&after=<id>
POST   /api/threads/{tid}/messages           {content, embeds?, attachments?, mentions?, reference_id?, client_msg_id?}

GET    /api/channels/sync?since=<seq>&limit=500
GET    /api/channels/ws?identity_id=<id>
```

线程消息**不会**出现在 `GET /api/channels/{id}/messages`（主时间线只返回 `thread_id IS NULL`），
反向亦然；跨线程/跨频道游标返回 400 `invalid_cursor`。

线程生命周期：

- `auto_archive_duration` ∈ 60 / 1440（默认）/ 4320 / 10080 分钟；
- 到期由进程内 janitor 每分钟归档，广播 `thread.update`；
- 归档线程只读；向未锁定的归档线程发消息会自动唤醒；
- `locked = true` 时发消息返回 409 `thread_locked`。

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
// 省略 since = 只收实时事件（新客户端已用 REST 引导过）；since 显式给出（含 0）才回放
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
| `thread.create` / `thread.update` / `thread.delete` | 是 | 是 |
| `message.create` / `message.update` / `message.delete` | 是 | 是 |
| `typing.start` | 否 | 否 |
| `ready` / `sync.required` / `pong` / `error` | 否 | 否 |

客户端控制消息：`ping`、`subscribe`、`unsubscribe`、`typing`、`ack`。

```jsonc
{"type":"subscribe","channel_ids":["ch_1"],"thread_ids":["th_1"]}
{"type":"unsubscribe","thread_ids":["th_1"]}
```

`subscribe` 只用于**收窄**推送范围，永远不作为授权依据；空数组或省略表示「全部」。
`thread_ids` 为空数组表示「已订阅频道的全部线程」；主时间线消息始终推送。
未知频道/线程返回 `error`（`unknown_channel` / `unknown_thread`），不关闭连接。

线程事件与消息事件的 `data` 分别带 `id`（线程 id）与 `thread_id`；私有线程的事件
在推送前逐条按成员身份过滤（连接级缓存隐私标记，成员身份每次实时校验）。

断线恢复：

1. 握手带 `since` 时，服务端先注册实时订阅，再从 `channel_events` 回放 `seq > since`
   （每批 500 条），随后丢弃回放期间缓冲的重复事件，进入实时模式；
   省略 `since` 时直接进入实时模式，`ready` 里的 `seq` 就是当前游标；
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

## 已读与未读

| 项 | 说明 |
|---|---|
| 存储 | `channel_reads(identity_id, scope_kind, scope_id, last_sort_key)`，`scope_kind ∈ channel/thread` |
| 游标 | 只前进；`POST /api/channels/{id}/read`、`POST /api/threads/{id}/read`，可带 `last_message_id`，省略即「读到最新」 |
| 未读 | **推导**：`sort_key > 游标 AND sender_id != 自己`，不使用计数器，删除/重放不会漂移 |
| 接口 | `GET /api/channels/unread` → `{channels:[{channel_id,count}], threads:[{thread_id,channel_id,count}]}` |
| 可见性 | 与消息一致：不可见频道不返回；私有线程只返回给成员/owner/管理员 |
| 客户端 | 打开频道/线程（消息加载完成后）标记已读；停留期间新消息自动推进；重连或 `sync` 后重新拉取未读 |

## 前端口径（已实现）

`web/src/lib/stream/` 与 `web/src/lib/channels/` 已经按下面的契约落地：

```text
stream/relay.js    单连接多路复用（SharedWorker / leader tab / 单页共用同一份代码）
stream/worker.js   SharedWorker 入口
stream/bus.js      页面侧门面：SharedWorker → Web Locks leader tab → 单页直连
channels/api.js    /api/channels、/api/threads、/api/channels/sync
channels/store.js  游标、事件应用、REST 引导、按 scope 懒加载消息
components/chat/ChatSidebar.jsx        频道 / 对话 / 私信 三段式侧边栏（自上而下）+ 搜索 + 底部用户区
                                      顶部「新建对话」= 直接开会话，右侧 ▾ 菜单 = 新建频道 / 私信
components/channels/ChannelView.jsx    频道主区：按 kind 渲染内容 + 统一右侧栏（设置/专属/动态标签）
components/channels/CreateChannelDialog.jsx / NewDmDialog.jsx
```

频道和 AI 会话共用**同一个「聊天」入口**，路由统一在 `/chat` 下：

```text
/chat                      AI 会话
/chat/ai/:threadId         AI 会话
/chat/ch/:channelId        频道
/chat/ch/:channelId/t/:tid 频道 + 线程面板
```

旧的 `/channels/*` 只做重定向，不再有独立导航项。

所有频道的前端外壳统一：标题栏右侧提供「频道设置」齿轮与右侧栏展开/收起，右侧栏共用可拖拽
宽度与标签模型（固定标签不可关闭，动态线程/工单/执行记录标签可关闭）。所有频道都有通用
「频道设置」标签（基础信息 + 按 `participants` / `recipients` 管理的成员列表与增删，取代旧
设置弹窗）；`support` 额外提供「连接器」「客服 Agent」固定标签，`work` 额外提供「工作台」
固定标签并以动态 `exec` 标签打开只读执行记录，`chat` 通过动态 `thread` 标签显示线程面板，
`dm` / `group_dm` / `category` 仅含通用设置标签并保留各自内容区。

契约本身：

1. **启动**：`GET /api/channels` + `GET /api/channel-kinds` + 每个可见频道的
   `GET /api/channels/{id}/threads`，建立本地快照，记下 `latest_seq`；
2. **实时**：连 `/api/channels/ws?identity_id=`，`hello` 带 `since`；WS 只是**提示**，
   收到事件按 `thread_id` 归位（主时间线或线程面板）；
3. **兜底**：收到 `sync.required` 或发现 `seq` 跳号时，用
   `GET /api/channels/sync?since=` 补齐；410 `sync_expired` 时清缓存重新引导；
4. **收窄**：进入某个线程面板可以订阅 `thread_ids`，但订阅从不作为授权依据；
5. **按能力渲染**：用 `capabilities.presentation` 选视图（时间线 / 帖子列表 / 画廊 /
   语音房间），用 `channel_messages` 策略决定「+」和输入框是否出现。

## 前端连接模型（多频道 / 多线程）

**一个标签页一条连接**，不是「一个页面一条」：

- 连接由应用级单例持有（`main.jsx` 创建一次，或 `channelSync` 模块内单例），与路由无关。
  在 `/chat/ch/:id` 与 `/chat/ch/:id/t/:tid` 之间切换只改变 store 的「当前选中」，
  不建连、不断连；
- WS 事件按 `channel_id` / `thread_id` 归一化进 store，视图用 selector 取当前频道/线程；
  切换是内存读取，不是网络往返；
- 重连、`sync.required`、`410` 的补齐都是**全量游标**，一次覆盖所有频道与线程，
  不接受「逐页恢复」；
- 可选优化：进入线程面板时 `subscribe` 带 `thread_ids` 收窄带宽——这只是收窄，不是新连接。

多标签页按以下优先级降级（与 `pi-star/ui/src/lib/stream-bus.ts` 的 `stream-bus` 同构）：

| 优先级 | 载体 | 说明 |
|---|---|---|
| 1 | **SharedWorker** | 一个 `/api/channels/ws` 连接供整个浏览器 profile 使用，`MessagePort` 分发；持有者崩溃时由下一个标签页接管 |
| 2 | **leader tab + Web Locks** | 无 SharedWorker 时，用 `navigator.locks` 选一个标签页持有 socket，其余通过 `BroadcastChannel` 中继 |
| 3 | 单页面直连 | 兜底：该页面自己开 socket |
| 4 | 旧接口 | 极端环境（WebSocket 不可用）回退到各自的 SSE/轮询路径 |
| — | Service Worker | **不参与连接**：SW 事件驱动、空闲回收，且不提供 WebSocket；只用于离线缓存与 Push 通知 |

桌面端还有第三种：多个窗口连同一个本地 `actforce` 进程（进程本身就是服务端），
不涉及公网与浏览器连接上限。

Service Worker 真正有用的场景（后续增强，与频道连接无关）：

- 离线打开应用壳（缓存 `index.html` 与静态资源）；
- 应用关闭后的推送通知（Push API + VAPID）；
- 出站消息的 background sync（断网重发）。

## 后续独立变更

- 频道与线程级未读、已读回执（`channel_reads` / `thread_reads`）；
- 论坛标签与排序（`channel_tags` / `thread_tags`）；
- 语音/舞台房间与 text-in-voice；
- `forum` / `media` / `support` / `voice` / `stage` 四种 kind 的实现与能力矩阵补行；
- 客服收件箱（`add-support-channels`，工单 = 线程 + 侧表）。
