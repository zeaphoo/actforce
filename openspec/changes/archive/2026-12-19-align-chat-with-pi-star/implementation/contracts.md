# ActForce × Pi Star 契约冻结（Phase 0）

本文件冻结 Phase 0 的 HTTP API、WebSocket 流帧、wire 事件、custom entry 与错误格式。
实现、前端类型、测试 fixture 必须以此为准；禁止实现过程中静默改名或增删必选字段。
除特别注明外，所有接口为**单用户本地模型**：不要求 `X-Identity-Id`、JWT 或 owner 过滤；
频道/客服/连接器接口保持原有 identity/JWT 模型不变。

## 1. 通用约定

- 基础前缀 `/api`，JSON UTF-8；所有快照/列表响应带 `Cache-Control: no-store`。
- 命名：HTTP 请求/响应字段沿用 ActForce 现有风格（项目、上传、命令 payload 使用
  `snake_case`；会话快照/上下文/wire 事件沿用 Pi Star 的 `camelCase`）。本文件逐字段写明。
- 时间：会话 header/entry timestamp 为 ISO-8601 UTC；`lastWriteAt`/`modifiedMs` 为 Unix ms。
- ID：会话 id 为 UUID v7 字符串，同时是 v3 会话 header `id` 与 API `{id}`。
- 错误响应（新 chat/session/agent/project/fs 路由）统一为：

```json
{"code": "session_not_found", "message": "Session not found", "details": {"sessionId": "..."}}
```

`details` 可省略。旧 `/api/llm`、`/api/channels` 等保持各自既有格式，不在本变更改造。

### 1.1 错误码表（冻结）

| HTTP | code | 触发 |
|---|---|---|
| 400 | `bad_request` / `invalid_argument` | JSON/参数缺失或非法 |
| 400 | `invalid_cwd` / `cwd_missing` | `cwd` 不存在或不是目录 |
| 400 | `invalid_command` | 未知 command type 或字段非法 |
| 400 | `invalid_thinking_level` | 非 `off/minimal/low/medium/high/xhigh/max` |
| 400 | `unknown_entry_cursor` | `/entries?after=` 不存在 |
| 400 | `invalid_path` / `path_outside_allowed_roots` | 浏览/文件读取越界或不存在 |
| 401 | `unauthenticated` | 仅既有管理/频道接口（新 chat 路由不返回） |
| 403 | `forbidden` | allowed roots / 路径穿越拒绝 |
| 404 | `session_not_found` | 会话 id 不存在 |
| 404 | `project_not_found` | 项目 id 不存在 |
| 404 | `file_not_found` | 附件/artifact 文件不存在 |
| 409 | `session_busy` | 运行中执行 `setModel`/`setThinkingLevel`/`setTools`/`setBackend` |
| 409 | `subagent_running` | 删除/改写运行中的子会话或非法父子操作 |
| 409 | `project_conflict` | 重复 `root_dir`、删除默认项目、已有默认项目 |
| 413 | `payload_too_large` | 上传超过 `UPLOAD_MAX_SIZE_MB` |
| 500 | `internal_error` | 未分类服务端错误 |
| 503 | `runtime_unavailable` | 模型配置缺失/禁用、provider 初始化失败 |

## 2. 数据目录（冻结）

```text
<ACTFORCE_DATA_ROOT>/agent/sessions/<encoded-cwd>/<timestamp>_<sessionId>.jsonl
<ACTFORCE_DATA_ROOT>/files/chat/<sessionId>/<unique-file>
<ACTFORCE_DATA_ROOT>/cache/session-index.json
<project-root>/.fodelta/            # 每 cwd 共享 checkpoint 仓库，marker 为 actforce.json
```

- `encoded-cwd` 与 `<timestamp>` 规则沿用 Pi Star `session_dir_for_cwd` /
  `create_session_file`；文件名最后的 `_<uuid>` 或 header `id` 均可解析为会话 id。
- 项目归属：不存 SQLite；按会话 `header.cwd` 与 `projects.root_dir` 规范化匹配，未匹配时
  `projectId=null`、`projectName=null` 并用 cwd 兜底展示。
- 会话文件是唯一事实来源；`session-index.json` 仅为 mtime/size/revision 缓存。
- 附件目录按会话 id 组织；删除会话清理 `<files/chat>/<id>`，**不删除**项目目录和 `.fodelta`。

## 3. HTTP API（冻结）

### 3.1 会话列表 `GET /api/sessions?details=1`

- `details=1`（或旧参数 `summary=0`）返回完整行；不传时只读 header/索引摘要。
- 响应：

```json
{
  "sessions": [
    {
      "path": "/data/agent/sessions/x/2026..._<uuid>.jsonl",
      "id": "<uuid>",
      "cwd": "/home/u/project",
      "name": "会话标题",
      "created": "2026-01-01T00:00:00.000Z",
      "modified": "2026-01-01T00:00:01.000Z",
      "messageCount": 4,
      "firstMessage": "帮我看下...",
      "detailsPending": false,
      "parentSessionId": null,
      "relation": null,
      "projectId": "prj_xxx",
      "projectName": "项目 A",
      "projectRoot": "/home/u/project",
      "backend": "quickpi",
      "running": false,
      "subagentStatus": null
    }
  ],
  "sessionListVersion": 12,
  "runningSessionIds": ["<uuid>"],
  "awaitingInputSessionIds": [],
  "subagentsActiveSessionIds": [],
  "sessionUiStateRevision": 0
}
```

`relation` 取值 `null` 或
`{"kind":"subagent","parentSessionId":"<uuid>","profile":"explore","description":"...","status":"running|queued|starting|completed|failed|aborted|interrupted"}`
或 `{"kind":"fork","originSessionId":"<uuid>"}`。`running` 与 `runningSessionIds` 以运行时为准；
重启后残留的 `running/queued/starting` 状态投影为 `interrupted`。

### 3.2 会话详情 `GET /api/sessions/{id}?tail=&before=&tree=&deferThinking=&deferMedia=`

Query：`tail` 默认 50，范围 1..1000；`before` 为 entry id（排他游标，加载更早页）；
`tree=summary` 时树节点压缩摘要（首版可忽略该参数仍返回完整树）；`deferThinking=1` 将历史
thinking 替换为截断预览并标 `deferred:true`；`deferMedia=1` 图片块延迟为
`{type:"image",deferred:true,mediaType,url:"/api/sessions/{id}/entries/{entryId}/media/{index}"}`。
无 live runtime 时读取前执行中断 toolCall 修复。

响应 `SessionSnapshot`：

```json
{
  "sessionId": "<uuid>",
  "filePath": "/.../<uuid>.jsonl",
  "info": {
    "path": "/...", "id": "<uuid>", "cwd": "/home/u/project", "name": "标题",
    "created": "2026-01-01T00:00:00.000Z", "modified": "2026-01-01T00:00:01.000Z",
    "messageCount": 4, "firstMessage": "帮我看下...",
    "parentSessionId": null, "relation": null,
    "projectId": "prj_xxx", "projectName": "项目 A", "projectRoot": "/home/u/project",
    "backend": "quickpi", "running": false,
    "model": {"provider": "provider_id", "modelId": "model_id", "name": "Model"},
    "thinkingLevel": "medium",
    "toolSelection": {"preset": "default", "tools": ["read","bash","edit","write"]}
  },
  "leafId": "entry-...",
  "tree": [{"entry": {"type":"message","id":"...","parentId":null,"timestamp":"...","message":{}},
            "children": []}],
  "snapshotRevision": "1735689601000:12:entry-...",
  "context": {
    "messages": [/* 见 §4.1 AgentMessage 投影 */],
    "entryIds": ["entry-1", "entry-2"],
    "oldestEntryId": "entry-1",
    "hasMore": true,
    "turnsBefore": 3,
    "thinkingLevel": "medium",
    "model": {"provider": "provider_id", "modelId": "model_id"}
  },
  "stats": {
    "userMessages": 1, "assistantMessages": 1, "toolCalls": 1, "toolResults": 1,
    "totalMessages": 3,
    "tokens": {"input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "total": 0},
    "cost": 0.0
  },
  "turnCheckpoints": [
    {"afterEntryId": "entry-...", "oid": "t1", "parent": "b0", "turn": 1,
     "files": [{"filePath": "/home/u/project/a.txt", "status": "modified"}],
     "createdAt": "2026-01-01T00:00:02.000Z"}
  ]
}
```

- `context.messages` 仅 active branch 切片，顺序为 root→leaf；`system` 消息隐藏；未知 entry 忽略。
- `context.entryIds[i]` 与 `messages[i]` 一一对应，仅含投影为消息的 entry。
- `snapshotRevision = "<file_mtime_ms>:<entries_len>:<last_entry_id>"`；客户端仅接受比本地
  更新的 revision。
- 不存在的 session 返回 `404 session_not_found`。

### 3.3 改名 / 删除

`PATCH /api/sessions/{id}`，body `{"name":"新标题"}`（trim 后非空，否则 400）。

```json
{"ok": true, "sessionId": "<uuid>", "name": "新标题"}
```

写入 `session_info` entry（不重写历史）。同时更新索引与发布 `sessions:status` 列表变化。

`DELETE /api/sessions/{id}`：中止 live runtime，递归删除该会话及 `parentSession` 指向它的
子会话文件，清理 `<files/chat>/<id>` 与索引，不删除项目目录/`.fodelta`。若存在正在运行且
无法中止的子会话，返回 `409 subagent_running`。

```json
{"ok": true, "deleted": true, "deletedSessionIds": ["<uuid>", "<child-uuid>"]}
```

### 3.4 Entries `GET /api/sessions/{id}/entries?after=&limit=&previewChars=`

`after` 排他 entry id；`limit` 默认 400，范围 1..2000；`previewChars` 默认 160，范围 1..4000，
传 `0` 不截断文本块。

```json
{
  "sessionId": "<uuid>",
  "leafId": "entry-...",
  "entries": [/* 原始 v3 entry，parentId 完整，按文件追加顺序 */],
  "total": 120,
  "hasMore": true,
  "nextAfter": "entry-..."
}
```

未知 `after` 返回 `400 unknown_entry_cursor`。

### 3.5 Context `GET /api/sessions/{id}/context?leafId=&tail=&before=&deferThinking=&deferMedia=`

响应：

```json
{
  "context": {
    "messages": [], "entryIds": [], "oldestEntryId": "entry-1", "hasMore": false,
    "turnsBefore": 0, "thinkingLevel": "off",
    "model": {"provider": "p", "modelId": "m"}
  },
  "leafId": "entry-...",
  "tail": 50,
  "before": null
}
```

### 3.6 Artifacts `GET /api/sessions/{id}/artifacts?leafId=`

按 active branch 聚合：成功 `write/edit/apply_patch` 工具写入 + checkpoint turn 文件 +
引擎/附件输出。删除不新增行；先前记录但磁盘不存在的文件保留并 `missing:true`。

响应：

```json
{
  "artifacts": [
    {
      "id": "file:/home/u/project/a.txt",
      "kind": "file",
      "filePath": "/home/u/project/a.txt",
      "relativePath": "a.txt",
      "url": "/api/fs/file?path=%2Fhome%2Fu%2Fproject%2Fa.txt",
      "name": "a.txt",
      "mime": "text/plain",
      "preview": {"type": "text"},
      "afterEntryId": "entry-...",
      "turn": 1,
      "lastWriteAt": 1735689602000,
      "writes": 2,
      "status": "modified",
      "originalPath": null,
      "sources": ["checkpoint", "engine", "tool"],
      "missing": false
    }
  ],
  "leafId": "entry-...",
  "checkpointAvailable": true,
  "incomplete": false,
  "revision": "1735689602000:12:entry-..."
}
```

字段冻结：
- `id`：可选，稳定键（file 用 `file:<abs>`，其余 `kind>:<url|name>`）。
- `kind`: `file|url|document|image|custom`。
- `filePath`：规范化绝对路径；非 file 来源可省略。`relativePath`：相对会话 cwd，越界时回退绝对路径。
- `url`：可打开地址（附件 `/api/sessions/{id}/files/{name}`；项目文件 `/api/fs/file?path=...`；
  url artifact 为外部链接）。`mime` 可空。`preview` 为展示提示对象，首版可 `null`。
- `afterEntryId` / `turn`：来自 checkpoint 或工具调用所在 assistant entry；无法归属时省略。
- 合并规则：同路径 `writes` 取历史聚合计数（同次写入不重复计）、`lastWriteAt=max`、
  `sources` 排序去重并集、最新 time 的 `status/originalPath` 覆盖旧值；排序按 `lastWriteAt` 降序、
  `relativePath` 升序。缓存按文件 revision，缓存命中仅轻量刷新 `missing`。
- 不提供任何 checkpoint diff/blob 路由。

### 3.7 Checkpoints `GET /api/sessions/{id}/checkpoints`

只读列表，不包含 diff/blob。响应：

```json
{
  "enabled": true,
  "state": "ready",
  "cwd": "/home/u/project",
  "baseline": "b0",
  "latest": "t2",
  "turn": 2,
  "turns": [
    {
      "oid": "t2", "shortOid": "t2", "parent": "t1", "turn": 2,
      "afterEntryId": "entry-...", "kind": "turn",
      "createdAt": "2026-01-01T00:00:03.000Z",
      "message": "actforce: <session-short> turn 2",
      "files": [{"filePath": "/home/u/project/a.txt", "status": "modified"}]
    }
  ],
  "truncated": false,
  "error": null
}
```

`state`: `ready|not_initialized|foreign_repository|ancestor_repository|unsupported`；fodelta 不可用
时 `enabled:false`、`error` 给可诊断文案，会话仍可正常对话。

### 3.8 新建会话 `POST /api/agent/new`

请求（`cwd` 省略时用默认项目 root；`llm_model_id` 省略时用当前默认模型并快照到
`model_change` entry；`backend` 默认 `quickpi`）：

```json
{
  "cwd": "/home/u/project",
  "llm_model_id": "model_row_id",
  "backend": "quickpi",
  "name": "可选标题",
  "thinking_level": "off",
  "tool_names": ["read", "bash", "edit", "write"]
}
```

- 创建会话文件，写 header、`actforce:backend`（必要时 `model_change` / `thinking_level_change` /
  `actforce:tool-selection`），首次非 `ensure_session` 请求前建立 fodelta baseline。
- 支持 `type:"ensure_session"` 仅建空会话不触发 prompt；默认发 prompt 时可带 `message`/`images`/
  `attachments` 并按 prompt 语义执行。

响应 `200`：

```json
{
  "success": true,
  "sessionId": "<uuid>",
  "backend": "quickpi",
  "cwd": "/home/u/project",
  "model": {"provider": "p", "modelId": "m", "name": "Model"},
  "thinkingLevel": "off",
  "data": null
}
```

### 3.9 命令 `POST /api/agent/{id}/command`

与事件流解耦；命令执行不持有 WS 读循环。请求 `{ "type": "...", ... }`，统一响应：

```json
{"success": true, "data": { }}
```

冻结命令与 payload：

| type | payload | data（成功） |
|---|---|---|
| `prompt` | `message: string`（或 `content` blocks），`images?: [{data,mimeType}]`, `attachments?: [{path,name,type,size}]`, `streamingBehavior?: "steer"|"followUp"` | `{delivered:"appended"|"queued"|"run", queued: boolean, entryId?: string}` |
| `steer` | 同 prompt 的用户内容字段 | `{queued:true}` |
| `followUp` | 同 prompt 的用户内容字段 | `{queued:true}` |
| `abort` | 无 | `{aborted:true, parkedCleared?:boolean}` |
| `compact` | `customInstructions?: string` | `{ok:true, tokensBefore?, estimatedTokensAfter?}` |
| `abortCompaction` | 无 | `{ok:true}` |
| `setModel` | `llm_model_id: string` | `{model:{provider,modelId,name}}` |
| `setThinkingLevel` | `thinking_level: string` | `{thinking_level:string}` |
| `setTools` | `tool_names: string[]`, `preset?: string` | `{tools:string[], preset?:string}` |
| `setAutoCompaction` | `enabled: boolean` | `{enabled:boolean}` |
| `setBackend` | `backend: "quickpi"|"agentcore"` | `{backend:string}` |
| `setSessionName` | `name: string` | `{name:string}` |
| `getState` | 无 | `{running, phase, isCompacting, queued:{steering,followUp}, model, thinkingLevel, activeTools}` |
| `getTools` | 无 | `[{name,description,active}]` |
| `clearQueue` | 无 | `{cleared:number}` |
| `stopSubagent` | `session_id: string` | `{status:string}` |
| `getSubagentResult` | `session_id: string` | `{status,result?,error?,completedAt?}` |
| `resumeSubagent` | `session_id: string` | `{sessionId,status}` |

- `prompt`：等待 user entry 真正落盘后才返回（无 15s 客户端超时）。运行中按
  `streamingBehavior` 入队（缺省 followUp）；手动 compaction 进行中 parked，FIFO flush；初始化/
  模型解析失败返回错误且不落 user entry（HTTP 4xx/5xx 错误信封）。
- `setModel`/`setThinkingLevel`/`setTools`/`setBackend`：仅空闲可执行，写对应 entry 并更新
  runtime；运行中返回 `409 session_busy`。`setBackend` 空闲切换后下一次 prompt 生效。
- 会话不存在 `404 session_not_found`；未登记 profile/子会话关系返回 `400 invalid_argument`。

### 3.10 运行态 `GET /api/agent/running`

```json
{
  "sessionListVersion": 12,
  "runningSessionIds": ["<uuid>"],
  "awaitingInputSessionIds": [],
  "completionNotificationSuppressedSessionIds": [],
  "subagentsActiveSessionIds": [],
  "sessionUiStateRevision": 0
}
```

`GET /api/agent/{id}/state` 可选诊断接口（非必选），`getState` 命令为权威来源。

### 3.11 Projects（单用户）

`GET /api/projects` 返回数组；`POST /api/projects` body `{root_dir, name?}`；`GET/PATCH/DELETE
/api/projects/{id}`。

```json
{
  "id": "prj_xxx",
  "name": "项目 A",
  "root_dir": "/home/u/project",
  "is_default": false,
  "created_at": "2026-01-01T00:00:00Z",
  "updated_at": "2026-01-01T00:00:00Z"
}
```

- 移除 `owner_identity_id`；全局唯一 `root_dir`、全局最多一个 `is_default=1`；默认项目不可删；
  删除项目只删 SQLite 行，不删磁盘目录、会话文件或 `.fodelta`。
- 首次 `GET`（或首次新建会话）懒创建默认项目（用户 home 目录，name 可为 `默认项目`/本地化名）。
- `PATCH` 修改 root 只影响后续新会话；已有会话 cwd 不追改。

### 3.12 目录浏览 / 文件预览（单用户）

- `GET /api/fs/browse?path=&showHidden=` 保持现有响应：
  `{path,homePath,parentPath,directories:[{name,path,modifiedMs}]}`；无需 identity。
- `POST /api/fs/browse` body `{path,name}` 创建单层目录；响应 `{success:true,path}`。
- 新增 `GET /api/fs/file?path=<urlencoded absolute>&download=0|1`：读取 allowed roots（项目根、会话 cwd、
  附件目录、disks）内文件，返回原始字节 + `Content-Type` + RFC5987 `Content-Disposition`；
  路径必须 canonicalize 且在 allowed roots 内，否则 `403 path_outside_allowed_roots`；不存在
  `404 file_not_found`。支持 `Range` 可选（首版可忽略）。

### 3.13 上传与附件

`POST /api/sessions/{id}/files`，`multipart/form-data`：

- `file`: 文件字节（必填，文件名取 `filename`）；`conversation_id` 字段兼容忽略。
- 限制：`UPLOAD_MAX_SIZE_MB`（默认 35MB），超限 `413 payload_too_large`。
- 保存到 `<data_root>/files/chat/<sessionId>/<stem>_<8hex><ext>`；同一文件名不同上传不覆盖。
- 响应：

```json
{
  "success": true,
  "file_id": "report_ab12cd34.pdf",
  "file_name": "report.pdf",
  "file_size": 12345,
  "content_type": "application/pdf",
  "session_id": "<uuid>",
  "path": "<uuid>/report_ab12cd34.pdf",
  "url": "/api/sessions/<uuid>/files/report_ab12cd34.pdf"
}
```

`GET /api/sessions/{id}/files/{filename}`：仅允许 `<files/chat>/<id>` 下单层文件名，防穿越；
响应同现有 `serve_chat_file`（inline/attachment + RFC5987）。旧 `/api/chat/files/{*}` 与
`/api/chat/upload` 不保留。

### 3.14 Stream WebSocket `GET /stream`

升级为单 WebSocket 通道总线，**不经过 identity/JWT**；`?holder=<page-id>` 可选，用于每页连接限流
（默认 8，超限 HTTP 429 `{code:"too_many_streams",message:"..."}`）。协议与 Pi Star stream bus 一致：

客户端 → 服务端（JSON text）：

```json
{"op":"hello","protocol":1}
{"op":"sub","id":1,"channel":"agent:<uuid>","cursor":17}
{"op":"sub","id":2,"channel":"sessions:status","cursor":null}
{"op":"unsub","id":1}
{"op":"ping"}
{"op":"bye"}
```

- `sub` 必带单调递增连接内 `id:u64`；`channel` 仅允许 `agent:<sessionId>` 与 `sessions:status`；
  `cursor` 可省略/null（从头/快照）或上次收到的 channel `seq`。

服务端 → 客户端：

```json
{"op":"ready","protocol":1,"limits":{"channels":64,"frameBytes":1048576}}
{"op":"sub_ok","id":1,"channel":"agent:<uuid>"}
{"op":"sub_err","id":1,"channel":"agent:<uuid>","code":"unknown_channel","message":"No such channel"}
{"op":"ev","channel":"agent:<uuid>","seq":18,"data":{"type":"message_update","assistantMessageEvent":{"type":"text_delta","contentIndex":0,"delta":"你"}}}
{"op":"gap","channel":"agent:<uuid>","from":10,"to":42,"dropped":true}
{"op":"pong"}
```

订阅/恢复/gap/seq 语义（冻结）：

- 每个 channel 独立递增 `seq`，从 1 开始；`ev.seq` 为 channel 内序号，不是全局 seq，不落盘。
- 频道环形缓冲：agent 通道按字节预算（默认 8 MiB，可配置）；`agent` 为 Seq 恢复语义，
  `sessions:status` 每次 attach 都下发完整快照（`seq` 递增，游标不作为必需）。
- 首次订阅（channel 不存在或无 cursor）：服务端建立 channel/source，先发送 source snapshot 作为
  `ev` 帧（`seq=1` 起），之后实时事件继续递增；`sub_ok` 在 attach 成功后发送。
- 带 cursor 订阅且该 channel 已存在：重放 `seq > cursor` 的环形缓冲事件；若最早事件 `seq > cursor+1`
  或 cursor 过期，服务端发送 `{"op":"gap","channel":...,"from":<first>,"to":<last>,"reason":"cursor_too_old"}`，
  不注册订阅（等价 Pi Star 的 `Attach::Gap`）；客户端随后必须重新 `GET /api/sessions/{id}` 拉快照，
  再不携带 cursor（或带最新 seq）重新 `sub`。
- 服务重启后内存 seq 归零：客户端 cursor 会触发 gap/不得假设服务端持久化序号；重连一律先快照。
- 慢消费者：agent 通道不丢事件，发送队列满则以 close code `1013 reason="slow_consumer"` 断开；
  `sessions:status` 可丢帧并用 `gap` 标记。
- 连接心跳：服务端 25s Ping；客户端可 `{"op":"ping"}` 得 `pong`。单帧上限 1 MiB，超限断开。
- 服务端 stream source 事件格式：`agent` 的 snapshot 为
  `{"type":"connected","sessionId":"<uuid>","isStreaming":false,"running":false,"pendingExtensionUiIds":[]}`；
  `sessions:status` 的 snapshot/delta 为 §3.10 的 running 快照加上
  `sessionListSnapshot?:true`、`updatedSessions?:SessionInfo[]`、`removedSessionIds?:string[]`、
  `sessionListDeltaFrom?:number`。

## 4. Wire 事件契约（`agent:<id>` 的 `ev.data`）

所有事件为 camelCase JSON，带 `type`。服务端过滤：丢弃 `turn_start`/`turn_end`/`entry_appended`、
`message_start|message_end` 中 `role:"system"`；非 assistant 的 `message_start` 仅保留 `{message:{role}}`；
`message_end` 去 content signature；`agent_end` 仅 `{type:"agent_end"}`。前端同样做防御性过滤。
未知事件忽略。事件本身不携带 `seq`（seq 在 `ev` 帧外层）。

### 4.1 AgentMessage 投影（context.messages 与 message_start/end）

```json
{"role":"user","content":"你好","timestamp":1735689600000}
{"role":"user","content":[{"type":"text","text":"看这个"},{"type":"image","source":{"type":"url","url":"/api/sessions/<id>/files/a.png","media_type":"image/png"}}],"timestamp":1735689600000}
{"role":"assistant","content":[
  {"type":"thinking","thinking":"先检查文件"},
  {"type":"text","text":"好的"},
  {"type":"toolCall","toolCallId":"call_1","toolName":"write","input":{"path":"a.txt","content":"hi"}}
], "model":"m","provider":"p","stopReason":"toolUse","timestamp":1735689600000,"usage":{"input":10,"output":5,"cacheRead":0,"cacheWrite":0,"cost":{"input":0,"output":0,"cacheRead":0,"cacheWrite":0,"total":0}}}
{"role":"toolResult","toolCallId":"call_1","toolName":"write","content":[{"type":"text","text":"ok"}],"isError":false,"details":{},"durationMs":12,"timestamp":1735689600100}
{"role":"custom","customType":"actforce:process","content":"...","display":true,"details":{"id":"step-1","status":"completed","type":"success","content":"...","progress":100},"timestamp":1735689600050}
{"role":"bashExecution","command":"ls","output":"...","exitCode":0,"truncated":false,"timestamp":1735689600050}
```

- `thinking` 在 `deferThinking` 历史读取时可为 `{"type":"thinking","thinking":"前 200 字…","deferred":true}`；
  `image` 在 `deferMedia` 时可为 `{"type":"image","deferred":true,"mediaType":"image/png","url":"..."}`。
- `toolCall` 不持久化 `rawInput`；流式期间仅客户端临时字段。

### 4.2 文本 / thinking / toolCall 流

```json
{"type":"agent_start"}
{"type":"message_start","message":{"role":"assistant","content":[],"model":"m","provider":"p","timestamp":1735689600000}}
{"type":"message_update","assistantMessageEvent":{"type":"text_start","contentIndex":0}}
{"type":"message_update","assistantMessageEvent":{"type":"text_delta","contentIndex":0,"delta":"你好"}}
{"type":"message_update","assistantMessageEvent":{"type":"text_end","contentIndex":0,"content":"你好"}}
{"type":"message_update","assistantMessageEvent":{"type":"thinking_start","contentIndex":1}}
{"type":"message_update","assistantMessageEvent":{"type":"thinking_delta","contentIndex":1,"delta":"思考"}}
{"type":"message_update","assistantMessageEvent":{"type":"thinking_end","contentIndex":1,"content":"思考"}}
{"type":"message_update","assistantMessageEvent":{"type":"toolcall_start","contentIndex":2,"id":"call_1","toolName":"write"}}
{"type":"message_update","assistantMessageEvent":{"type":"toolcall_delta","contentIndex":2,"id":"call_1","toolName":"write","delta":"{\"path\":" }}
{"type":"message_update","assistantMessageEvent":{"type":"toolcall_end","contentIndex":2,"toolCall":{"type":"toolCall","id":"call_1","name":"write","arguments":{"path":"a.txt","content":"hi"}}}}
{"type":"message_update","assistantMessageEvent":{"type":"done","reason":"toolUse","message":{/* AssistantMessage */}}}
{"type":"message_end","message":{/* 完整结构化 AgentMessage，含 usage/durationMs/stopReason */}}
{"type":"agent_end"}
```

- `message_update` 不传 `partial` 大对象；`toolcall_start/delta` 由服务端补齐 `id/toolName`
  （从 partial 的 content[contentIndex] 提取）；`done`/`error` 的 `message`/`error` 为完整或裁剪后的
  结构化消息，保留 `stopReason/errorMessage/usage`。
- `steer`/`followUp` 队列变化另有 `queue_update`：

```json
{"type":"queue_update","queuedMessages":{"steering":[],"followUp":[{"text":"补充"}]}}
```

### 4.3 工具执行

```json
{"type":"tool_execution_start","toolCallId":"call_1","toolName":"write","args":{"path":"a.txt","content":"hi"}}
{"type":"tool_execution_update","toolCallId":"call_1","toolName":"codemode","partialResult":{"content":[{"type":"text","text":"..."}],"details":{"calls":[{"id":"call_1/1","name":"read","args":"{}","status":"ok","durationMs":1}],"omittedCalls":0}}}
{"type":"tool_execution_end","toolCallId":"call_1","toolName":"write","result":{"content":[{"type":"text","text":"ok"}],"details":{},"usage":null,"terminate":false},"isError":false}
```

裁剪规则（冻结）：嵌套工具（带非空 `parentToolCallId`）的 `tool_execution_start` 仅保留
`{type,toolCallId,toolName,parentToolCallId}`；`tool_execution_update` 对嵌套调用丢弃；`tool_execution_end`
永不携带 `result`，嵌套调用补 `parentToolCallId`；`codemode` 的 `details.calls` 仅保留最后 200 条并
加 `omittedCalls`。大输出（bash/工具文本）服务端截断并保留 `truncated:true` 与 `fullOutputPath?`；
截断上限建议 64 KiB/字段、事件总量 512 KiB（超过截断文本字段，不丢 id/type/isError）。

### 4.4 process（agent-core 步骤过程扩展）

```json
{"type":"process_update","process":{"id":"agcore-step-1","status":"running","type":"progress","content":"正在检索资料","progress":30}}
{"type":"process_end","process":{"id":"agcore-step-1","status":"completed","type":"success","content":"检索完成","progress":100}}
```

`process.status`: `running|completed|failed|aborted|interrupted`；
`process.type`: `progress|info|success|warning|error`（沿用旧 StepStatusInfo 取值）；
`progress`: 0..100 可省略。结束后同一对象写入 `actforce:process` custom_message entry。

### 4.5 retry / compaction / checkpoint / error

```json
{"type":"retry_scheduled","attempt":1,"maxRetries":3,"delayMs":2000,"errorMessage":"rate limited"}
{"type":"compaction_start","reason":"manual"}
{"type":"compaction_end","reason":"manual","result":{"tokensBefore":12000,"estimatedTokensAfter":3000}}
{"type":"compaction_end","reason":"manual","aborted":true}
{"type":"compaction_end","reason":"manual","errorMessage":"summary failed"}
{"type":"turn_checkpoint","sessionId":"<uuid>","afterEntryId":"entry-...","oid":"t2","parent":"t1","turn":2,"message":"actforce: <short> turn 2","createdAt":"2026-01-01T00:00:03.000Z","files":[{"filePath":"/home/u/project/a.txt","status":"modified"}]}
{"type":"error","code":"provider_error","message":"model request failed","retryable":false,"source":"quickpi"}
```

- `compaction_end` 字段按结果组合：成功带 `result:{tokensBefore,estimatedTokensAfter}`；declined 仅
  `{reason}`；aborted 带 `aborted:true`；失败带 `errorMessage`。
- `message_update.assistantMessageEvent.type="error"` 携带
  `{"type":"error","reason":"error|aborted","error":{/* AssistantMessage，含 errorMessage */}}`。
- run 级失败在 `agent_end` 前可发 `error`；进程重启后读取历史不重放错误事件，仅由 snapshot 显示
  `interrupted`/失败状态。
- `retry_scheduled` 仅提示，不改变消息落盘；重试成功仍走正常 `message_*`。

## 5. Custom Entry 契约（会话文件 v3 JSONL）

通用 envelope（所有 custom entry 均为 v3 行，`id` 为 UUID/短 id，`parentId` 指向当前 leaf 前一 entry，
`timestamp` ISO-8601 UTC）：

```json
{"type":"custom","id":"e-...","parentId":"e-prev","timestamp":"2026-01-01T00:00:00.000Z","customType":"actforce:backend","data":{}}
```

读写归属：仅服务端写；服务端投影器与前端测试读取；未知 `customType` 必须静默忽略且不破坏
transcript/leaf。所有 `data` 带 `version:1` 便于演进（checkpoint 用 `format` 版本，见下）。

### 5.1 `actforce:backend`

- 写：创建会话时或空闲 `setBackend`；运行中禁止写。
- 读：取 active branch 最后一个；缺省 `quickpi`；值 `quickpi|agentcore`。
- 投影：会话元数据 `backend`，不进入 `context.messages`。

```json
{"type":"custom","id":"e-1","parentId":null,"timestamp":"2026-01-01T00:00:00.000Z","customType":"actforce:backend","data":{"version":1,"backend":"quickpi"}}
```

### 5.2 `actforce:tool-selection`

- 写：`setTools`/预设选择；空闲时写新 entry 覆盖旧值。
- 读：active branch 最后一个；缺省为全部内置+已启用扩展工具（除显式预设外）。
- `tools`: 空数组表示“无工具”（适配层内部用哨兵转换，不写入哨兵名）；`preset` 可空。

```json
{"type":"custom","id":"e-2","parentId":"e-1","timestamp":"2026-01-01T00:00:00.100Z","customType":"actforce:tool-selection","data":{"version":1,"preset":"readonly","tools":["read","grep","find","ls"]}}
```

### 5.3 `actforce:checkpoints`

- 写：`CheckpointManager` 在 baseline/每次 run 结算后追加；`afterEntryId` 为当轮最终 assistant
  entry id（baseline 时为当前 leaf）。空改动不写 turn record；`files` 来自 fodelta
  `diff --name-status`。
- 读：`turns::from_entries`/`list`，只保留最后一个 baseline 起的新 epoch；`format!=1`、空 oid、
  坏 JSON 忽略。投影到 snapshot `turnCheckpoints`（仅 kind=turn）与 artifacts 聚合。
- `status` 取值 `added|modified|renamed|deleted`；`originalPath` 仅 rename 存在；deleted 不生成
  artifact 行，但保留在 record `files` 中。

```json
{
  "type":"custom","id":"e-cp1","parentId":"e-10",
  "timestamp":"2026-01-01T00:00:03.000Z","customType":"actforce:checkpoints",
  "data":{
    "format":1,
    "cwd":"/home/u/project",
    "kind":"turn",
    "turn":2,
    "oid":"t2",
    "parent":"t1",
    "afterEntryId":"e-10",
    "message":"actforce: <session-short> turn 2",
    "createdAt":"2026-01-01T00:00:03.000Z",
    "files":[
      {"filePath":"/home/u/project/a.txt","status":"modified"},
      {"filePath":"/home/u/project/new.txt","status":"added"},
      {"filePath":"/home/u/project/b.txt","status":"renamed","originalPath":"/home/u/project/old.txt"},
      {"filePath":"/home/u/project/gone.txt","status":"deleted"}
    ]
  }
}
```

Baseline record：`kind:"baseline"`, `turn:0`, `parent` 省略，`message:"actforce: session start"`，
`files` 省略。`.fodelta` marker：`<cwd>/.fodelta/actforce.json =
{"format":1,"managedBy":"actforce"}`；仅 `format/kind/turn/oid/parent/afterEntryId/message/createdAt/files`
为冻结字段，顺序/额外诊断字段不得影响读取。

### 5.4 `actforce:process`

- 形态：`custom_message` entry（display=true，显示为过程条目），由 AgentCore adapter 在每个 step
  结束时写；运行中同时发 `process_update/process_end`。
- 读：`context` 投影为 `role:"custom", customType:"actforce:process"` 消息，前端归入「处理过程」
  折叠区，不进入模型上下文（或由适配器作为工具/过程上下文按需注入，首版不注入 user/assistant 文本）。
- `status` 取值 `completed|failed|aborted|interrupted`（落盘为终态）；`type` 沿用
  `progress|info|success|warning|error`。

```json
{
  "type":"custom_message","id":"e-p1","parentId":"e-u1",
  "timestamp":"2026-01-01T00:00:00.500Z",
  "customType":"actforce:process",
  "content":"检索完成",
  "display":true,
  "details":{
    "version":1,
    "id":"agcore-step-1",
    "status":"completed",
    "type":"success",
    "content":"检索完成",
    "progress":100
  }
}
```

### 5.5 `actforce:subagent-status`

- 写：子会话运行时在 `queued/starting/running/completed/failed/aborted` 转换时追加；父会话不写。
- 读：取子会话 active branch 最后一个 status；无 live run 时残留 `queued/starting/running` 投影为
  `interrupted`。`profile/description` 在首条 status 或 meta 中写入用于索引 relation；父关系以
  child header `parentSession` 为权威，缺失时回退 status/`actforce:subagent-meta` 中的
  `parentSessionId`。
- `status`: `queued|starting|running|completed|failed|aborted|interrupted`。

```json
{"type":"custom","id":"e-s1","parentId":"e-u0","timestamp":"2026-01-01T00:00:01.000Z","customType":"actforce:subagent-status","data":{"version":1,"status":"running","parentSessionId":"<parent-uuid>","profile":"explore","description":"检查代码"}}
```

### 5.6 `actforce:subagent-result`

- 写：run 进入终态时在子会话追加一条；成功后追加在终态 status 之后（或合并链，parentId 指向上一
  custom entry，禁止孤儿根）。`result` 为最终报告文本（可为 null），`error` 失败原因可空。
- 读：`getSubagentResult` 命令与索引 relation 状态；终态 status 与 result 冲突时 result 的终态优先。

```json
{"type":"custom","id":"e-s2","parentId":"e-s1","timestamp":"2026-01-01T00:00:09.000Z","customType":"actforce:subagent-result","data":{"version":1,"status":"completed","result":"发现 2 处问题...","error":null,"completedAt":"2026-01-01T00:00:09.000Z"}}
```

### 5.7 会话级标准 entry（非 custom，冻结字段）

- `model_change`: `{"type":"model_change","provider":"<provider_id>","modelId":"<model_id>"}`；
  读取取 active branch 最后一个；值为 ActForce `llm_models.id` 对应的 provider+model。
- `thinking_level_change`: `{"type":"thinking_level_change","thinkingLevel":"medium"}`。
- `session_info`: `{"type":"session_info","name":"标题"}`；改名追加新 entry，读取取最后。
- `compaction` / `branch_summary`: 沿用 Pi Star/quickpi-harness v3 字段，不另造字段。
- header: `{"type":"session","version":3,"id":"<uuid>","timestamp":"...","cwd":"...","parentSession":"<path-or-id?>"}`。
  冻结 `parentSession` 存父会话文件绝对路径（与 Pi Star 一致，便于定位；索引解析其 header.id 得到
  `parentSessionId`；同时允许裸 session id 并解析）。
