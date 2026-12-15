# Design

## Context

`add-support-channels` 定义了客服域模型与「对外的一面」：可嵌入 widget、provider webhook、
访客实时通道。它们的前提都是公网可达，而 ActForce 的工作区进程刻意不公网可达：

| 约束 | 来源 | 后果 |
|---|---|---|
| local-first，工作区跑在用户机器/内网 | README「Local-first」 | 没有公网地址、没有证书、没有域名 |
| 匿名流量不能进入工作区进程 | `app.rs` 单事件循环 + SQLite 单写锁 | 访客高峰会卡住 agent 与工作区 UI |
| 桌面形态装完即用 | `app/`、`scripts/package-desktop.sh` | 用户不该为客服去配 nginx/证书 |
| 每个外部平台都要求「一个可访问 URL」 | 飞书/企业微信/淘宝/邮件回调 | 入口会越来越多，且都不可信 |

结论：对外那一面必须是**一个独立的、可独立部署的服务**，它拿着公网地址与证书，
把所有外部连接在自己的 listener 上终止，再把请求通过一条由内向外拨出的连接送回工作区。

## Goals / Non-Goals

**Goals**

- 一个进程、一个二进制、一个 SQLite 文件、一个控制台：第三方可以 `docker run` 起一个
  OpenFront 并只靠控制台完成配置；也可以完全不接工作区，它照常启动、登录、查看状态。
- 工作区侧**零入站端口**：不需要防火墙规则、不需要公网 IP、不需要 TLS 证书。
- 所有对外入口共用一套前置处理：TLS、验签、限流、来源校验、体量限制、日志脱敏。
- 新增一个外部平台（淘宝、飞书…）时，**openfront 一行代码都不用改**（声明式验签 + 透传）。
- 控制台是真实的控制台：能改配置、看连接、看入口、看用量与审计。

**Non-Goals**

- 不做业务逻辑：不建工单、不存访客消息、不判 FAQ / AI 应答（都在工作区）。
- 不做多租户计费、账号中心、客户门户（`/` 只留占位）。
- 首版不做 ACME 自动签发证书、不做多副本 HA（见 §15）。
- 不改 `actforce-core` 的 channels/support 数据模型（本变更无 core 迁移）。

## Decisions

### 1. 名字：OpenFront

`open`（对外开着的入口）+ `front`（面向外面的那一面）= **对外的正面**，描述职责，
不是比喻 —— 这是它和 `desk` / `porch` / `station` / `lobby` 一类候选的本质区别：
那些需要解释，`openfront` 不需要。产物：`元力场 OpenFront` / `actforce-openfront` /
`OPENFRONT_*` / `openfront.db`。已排除的词表记在 `docs/product-naming.md`。

### 2. 独立进程，不是工作区的附属

`crates/actforce-openfront` 是 workspace 的独立成员，**不依赖 `actforce-core`**：
不共享 crate、不共享数据库、不共享迁移、不共享状态。它自己就是完整的服务：
启动 → 建库 → 控制台可登录 → 改配置 → 等待工作区接入。

这条决定了三件之前被否掉的事：**它有 DB**、**它有账号体系**、**它有控制台**。
之前「无状态、只认一个 device_token、无 UI」的结论是把 openfront 当 core 的附属得出的，作废。

### 3. 方向：工作区拨 OpenFront

```
       ┌───────── 公网 ─────────┐
访客 ──>│  openfront (公网 IP)   │
平台 ──>│  WSS /link/v1         │
       └──────────┬─────────────┘
                  │ ← 工作区发起的出站长连接（link）
                  │
         工作区 core（内网/本机，无公网地址）
```

- 工作区主动拨 `GET /link/v1`（WebSocket upgrade，`Authorization: Bearer <workspace_token>`）；
- **openfront 从不主动连接工作区**（工作区没有可拨的地址，也不该为它开端口）；
- 一条 link 承载该工作区的全部入口流量与事件推送；
- 同一条 link 可由多个工作区各自持有（一个 openfront 服务 N 个工作区）；公共入口能不能跑
  取决于「就绪条件」：只有在该工作区**至少有一条活跃 link** 时，openfront 才把它的入口返回 200，
  否则返回 503 + 落地页的离场文案。

### 4. 传输：一条 WebSocket，三类帧

为什么不是 HTTP 双向、不是 gRPC 流：一条长连即可表达请求/响应/推送/流控，且穿 NAT 与反代无障碍。

```jsonc
// ① 工作区 → openfront：注册（握手后第一帧）
{"op":"hello","protocol":1,"workspace":"张三的店",
 "endpoints":[
   {"kind":"widget","public_key":"pk_abc","allowed_origins":["https://shop.example.com"],
    "display_name":"在线客服","greeting":"…","offline_message":"…"},
   {"kind":"connector","id":"c_9f3","provider":"feishu",
    "verify":{"scheme":"hmac-sha256","header":"X-Signature","encoding":"hex",
              "signed":"body+timestamp","timestamp_header":"X-Timestamp","tolerance_sec":300},
    "verify_secret":"…"}            // 只在此帧出现，openfront 加密落库后不再回传
 ]}
← {"op":"welcome","protocol":1,"workspace_id":"w_1","endpoints":[{...已存在入口...}]}

// ② openfront → 工作区：公网请求转帧
{"op":"req","id":"r1","endpoint":"pk_abc","method":"POST",
 "path":"/api/w/pk_abc/session","headers":{"origin":"…"},
 "body_b64":"…","client":{"ip_hash":"…","ua":"…","country":"…"}}
← {"op":"res","id":"r1","status":200,"headers":{…},"body_b64":"…"}
// 流式（SSE）响应：首帧 res + 若干 res.more + 一帧 res.end
← {"op":"res.more","id":"r7","event":"message.create","data":{…}}
← {"op":"res.end","id":"r7"}

// ③ 工作区 → openfront：注册表增量（控制台/设置变了）
{"op":"endpoint.upsert","endpoint":{…}}
{"op":"endpoint.remove","public_key":"pk_old"}

// ④ 流控（两个方向都用）
← {"op":"credit","id":"r1","bytes":65536}
```

规则：

- 帧大小上限 256 KiB，超限断链；请求体总量上限由 endpoint 策略给出（默认 8 MiB）；
- **不允许大对象走控制流**：附件/图片走预签名 URL 直传（设计见 §11）；
- 慢工作区不拖垮 openfront：每个 `req` 独立超时 30s，SSE 首帧 5s；
- 心跳：工作区每 20s 发一次 ping，60s 无 pong 断开；
- 重连：指数退避（1s → 30s，带抖动），重连后重新 `hello`；断线期间的推送不重放 ——
  widget 用自己的 `?after=<sort_key>` 补齐，这与现有 `sync_expired` 同一思路；
- 版本协商：`protocol` 不匹配时 openfront 返回 `upgrade_required` 并关闭，而不是半残地跑。

### 5. 入站：公网 HTTP 在 openfront 侧只做四件事

收到请求 → 定位 endpoint → 前置校验 → 通过 link 转发 → 回写响应。业务逻辑一行都没有。

| 入口 | 前置校验 | 转发目标 |
|---|---|---|
| `GET /w.js`、`GET /w/{key}` | 纯静态，缓存策略 | 不转发（openfront 自己出） |
| `GET/POST /api/w/{key}/*` | `public_key` 存在且 enabled、Origin 校验、限流、体量 | link `req` |
| `GET /api/w/{key}/events`（SSE） | 同上 + 会话 token | link `req`（流式） |
| `POST /i/{endpoint_id}` | endpoint 存在、**声明式验签**、限流、体量 | link `req` |
| `GET /` | 无 | 读缓存的 workspace 展示名/招呼语（由 `hello` 注册） |
| `GET /health` | 无 | `{"status":"ok","version":"…"}`（不含敏感信息） |

### 6. SSE 而不是 WebSocket（访客侧）

访客实时不用 WS，因为往一条 link 里塞 WS 升级要发明 `ws-open/ws-frame/半关闭/背压` 一整套；
SSE 把它全部消掉：访客 → openfront 是普通 POST，openfront → 访客是流式响应，
断线浏览器自己重连，重连后 `?after=<sort_key>` 补齐。代价只是访客不能「服务端主动推任意帧」，
而 widget 不需要。

### 7. 声明式验签，openfront 不认 provider

provider 差异（签名算法、签名放哪个头、签 body 还是 body+timestamp、编码 hex/base64、
时间窗）用一段 JSON 描述，由工作区在 `hello`/`endpoint.upsert` 时注册：

```jsonc
{"scheme":"hmac-sha256","header":"X-Signature","prefix":"sha256=","encoding":"hex",
 "signed":"body","timestamp_header":"X-Timestamp","tolerance_sec":300}
```

支持的 `scheme` 首版：`hmac-sha256`、`hmac-sha1`、`none`（仅允许 widget 类 endpoint，
且必须配 `allowed_origins` 非空）。**未知 scheme 注册直接失败并回错误**，而不是放行请求。

这样「接淘宝」这件事在 openfront 侧是零代码：工作区把淘宝的验签规则描述出来即可。

### 8. 数据模型（openfront.db，独立迁移）

```sql
CREATE TABLE workspaces (
  id            TEXT PRIMARY KEY,          -- w_xxx
  name          TEXT NOT NULL,
  token_hash    TEXT NOT NULL,             -- sha256(workspace_token)
  status        TEXT NOT NULL,             -- online | offline | disabled
  endpoints_rev INTEGER NOT NULL DEFAULT 0,
  created_at    TEXT NOT NULL,
  last_seen_at  TEXT,
  last_error    TEXT
);

CREATE TABLE ingress_endpoints (           -- widget 与 connector 统一
  id             TEXT PRIMARY KEY,         -- ep_xxx
  workspace_id   TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
  kind           TEXT NOT NULL CHECK (kind IN ('widget','connector')),
  public_key     TEXT NOT NULL UNIQUE,     -- widget: inbox public_key；connector: 对外 id
  provider       TEXT,                     -- web_widget | feishu | wecom_kf | taobao | …
  allowed_origins TEXT NOT NULL DEFAULT '[]',  -- JSON array
  verify_spec    TEXT NOT NULL DEFAULT '{}',   -- JSON（§7）
  verify_secret  BLOB,                     -- AEAD 密文
  display_name   TEXT,
  greeting       TEXT,
  offline_message TEXT,
  enabled        INTEGER NOT NULL DEFAULT 1,
  created_at     TEXT NOT NULL,
  updated_at     TEXT NOT NULL
);
CREATE INDEX ix_endpoint_workspace ON ingress_endpoints(workspace_id);

CREATE TABLE console_users (
  id            TEXT PRIMARY KEY,
  username      TEXT NOT NULL UNIQUE,
  password_hash TEXT NOT NULL,             -- argon2id
  role          TEXT NOT NULL CHECK (role IN ('admin','viewer')),
  disabled      INTEGER NOT NULL DEFAULT 0,
  created_at    TEXT NOT NULL,
  last_login_at TEXT
);

CREATE TABLE console_sessions (
  id         TEXT PRIMARY KEY,
  user_id    TEXT NOT NULL REFERENCES console_users(id) ON DELETE CASCADE,
  token_hash TEXT NOT NULL UNIQUE,         -- sha256(session token)
  csrf_hash  TEXT NOT NULL,
  expires_at TEXT NOT NULL,
  ip_hash    TEXT,
  created_at TEXT NOT NULL
);

CREATE TABLE settings (                    -- 控制台可写配置
  key        TEXT PRIMARY KEY,
  value      TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  updated_by TEXT
);

CREATE TABLE pairing_codes (               -- 工作区接入的一次性配对码
  code_hash    TEXT PRIMARY KEY,
  workspace    TEXT,
  expires_at   TEXT NOT NULL,
  used_at      TEXT,
  created_at   TEXT NOT NULL,
  created_by   TEXT
);

CREATE TABLE usage_buckets (               -- 小时桶，保留 30 天
  bucket_hour  TEXT NOT NULL,
  workspace_id TEXT NOT NULL,
  endpoint_id  TEXT NOT NULL,
  requests     INTEGER NOT NULL DEFAULT 0,
  errors       INTEGER NOT NULL DEFAULT 0,
  rejected     INTEGER NOT NULL DEFAULT 0, -- 验签失败/限流/来源拒绝
  bytes_in     INTEGER NOT NULL DEFAULT 0,
  bytes_out    INTEGER NOT NULL DEFAULT 0,
  msg_in       INTEGER NOT NULL DEFAULT 0,
  msg_out      INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY (bucket_hour, workspace_id, endpoint_id)
);

CREATE TABLE audit_log (
  id     INTEGER PRIMARY KEY AUTOINCREMENT,
  at     TEXT NOT NULL,
  actor  TEXT NOT NULL,                    -- console:<user> | cli | workspace:<id> | public
  action TEXT NOT NULL,
  target TEXT,
  detail TEXT
);
CREATE INDEX ix_audit_at ON audit_log(at);
```

不变式：

- **访客消息、工单、联系人、业务数据一律不入 openfront.db**（它们在工作区）；
- `verify_secret` 用 AEAD（`chacha20poly1305`）加密落库，密钥来自
  `OPENFRONT_SECRET_KEY` 或数据目录下 `secret.key`（首次生成，权限 0600）；
- 迁移目录 `crates/actforce-openfront/migrations/`，启动时自动 `migrate`（可用
  `actforce-openfront migrate` 单独跑，禁用自动迁移用 `OPENFRONT_AUTO_MIGRATE=0`）。

### 9. 配置优先级与边界

环境变量只做**引导**（监听地址、DB 路径、密钥、初建管理员），其它配置都在控制台里改、存在
`settings` 表。优先级：**env > 数据库 > 默认值**。

| 层 | 内容 |
|---|---|
| env（引导） | `OPENFRONT_ADDR`、`OPENFRONT_ADMIN_ADDR`、`OPENFRONT_DB`、`OPENFRONT_SECRET_KEY`、`OPENFRONT_TLS_CERT/KEY`、`OPENFRONT_TRUST_PROXY`、`OPENFRONT_AUTO_MIGRATE` |
| 数据库（控制台可写） | 限流阈值、log level、`allowed_origins` 默认值、TLS 证书路径/内容（含到期提醒）、`trust_proxy` 覆盖、`admin_token` 无关项、账号与角色 |
| 默认值 | `127.0.0.1:8090` 控制台、限流 60 req/min/IP、8 MiB body 上限、30 天用量保留 |

**边界（重要）**：业务配置（招呼语、离线留言、坐席、FAQ、connector 密钥之外的内容）不归
openfront，它们在**工作区**。控制台里唯一与业务相关的部分，是只读展示工作区注册上来的
endpoint 元信息（展示名/招呼语/允许来源）与其编辑入口的**跳转说明**（「在工作区设置中修改」）。

### 10. 控制台

- 独立 listener（默认 `127.0.0.1:8090`，`OPENFRONT_ADMIN_ADDR` 可改），路径 `/admin`；
  **公网 listener 上永远不存在 `/admin` 路由**（同 core 那套「把管理面放到独立 listener」的推理）。
- 账号：本地账号。`actforce-openfront user add --admin <name>`（交互输入密码）或首次启动引导打印
  一次性口令；`role ∈ {admin, viewer}`；会话 cookie `HttpOnly` + `SameSite=Strict` + `Secure`（TLS 时），
  写操作要求 `X-CSRF-Token`；登录失败 5 次锁 5 分钟。
- 页面（静态 HTML + 原生 fetch，无前端构建；每 3s 轮询一次）：

| 页 | 内容 |
|---|---|
| 概览 | 版本、监听地址、已连工作区数、活跃 endpoint 数、今日请求/错误/拒绝、证书到期倒计时、最近错误 |
| 工作区 | 已接入工作区：名称、状态、最后心跳、endpoint 数、流量；`生成配对码`、`断开`、`禁用` |
| 入口 | endpoint 清单：`kind` / `public_key` / `provider` / `allowed_origins` / 24h 命中 / 拒绝数；启停、改 allowed_origins、轮换 verify_secret |
| 连接器 | 入站 endpoint 详情：验签规则只读展示、`测试回调`（打一次本地回放）、最近拒绝原因 |
| 用量与日志 | 24h/7d 折线（来自 `usage_buckets`）、最近 200 条请求日志（无 body） |
| 设置 | 限流、log level、TLS 证书、`trust_proxy`、账号管理、备份导出 |
| 审计 | `audit_log`：登录、配置变更、断开、轮换 |

- 同时暴露 `GET /admin/metrics`（Prometheus 文本，loopback 免登录）与 `GET /admin/api/*`（JSON）。

### 11. widget 资源与访客面的构建形态

`/`、`/setup` 这类静态页可以 `include_str!`；**聊天界面不行**（消息列表虚拟滚动、附件上传/预览、
markdown 消毒、SSE 重连、i18n、主题色、移动端全屏）。所以把「单文件」和「无构建」拆开：

| | 结论 |
|---|---|
| 部署形态 | ✅ 单二进制自包含：资源编译期内嵌（`build.rs` + `rust-embed`），产物按版本哈希命名 |
| 开发形态 | ✅ 独立 vite 工程 `web/openfront-widget/`（JS/JSX，无 TS，独立入口，不引主站 store/router） |
| 预算 | loader `w.js` ≤ 1.5 KiB（手写内联）；对话 bundle ≤ 60 KiB gzip（React + 应用代码） |
| 缓存 | `/w/{public_key}` 引 `/w/static/{version}/app.[hash].js`，`Cache-Control: immutable`；旧版本保留 30 天 |

**这份界面同时倒逼 6 条 API 前置约定**（工作区侧，写进 `add-support-channels` 的路由契约）：

1. 消息分页要双向：现有 `?after=<sort_key>` 之外新增 `?before=<sort_key>&limit=`；
2. 结构化消息槽位：`channel_messages` 增 `payload` JSON（或 `kind` + `payload`），卡片类消息
   不塞进 `content` 文本；
3. 访客会话令牌可刷新：`session` 返回短期 token + `POST …/session/refresh`；
4. 三个事件：`typing`、`read`（坐席已读）、`case.update`；
5. 附件走预签名 URL，不经过 SSE/link 控制流；
6. CSP 与 `allowed_origins` 由工作区注册，openfront 用它生成 `frame-ancestors` 与 preflight 结果。

### 12. 日志与隐私

- 访问日志字段：`request_id`、`endpoint_id`、`route`（模板化，如 `/api/w/:key/messages`）、
  状态码、耗时、`bytes_in/out`、`ip_hash`。**不记录 body、不记录 query 里的 token、不记录访客内容**；
- `ip_hash = sha256(ip + 每日盐)`，盐每日轮换，不存原始 IP 与 UA 全文（UA 截断 200 字符）；
- 错误响应统一 `{"code":"…","message":"…"}`，不包含 SQL/路径/堆栈/凭据；
- 审计日志与用量桶用同一套保留策略（用量 30 天，审计 180 天）。

### 13. 限流与滥用防护

| 维度 | 默认阈值 |
|---|---|
| 单 IP | 60 req/min（登录接口 5 req/min） |
| 单 endpoint | 600 req/min |
| 单工作区 | 6000 req/min |
| 验签失败 | 单 endpoint 30 次/5min → 暂禁 5 分钟（`audit_log` 记一条） |
| 请求体 | 8 MiB（connector 可按 endpoint 覆盖） |

超限返回 429 `rate_limited`（带 `Retry-After`），拒绝请求在 `usage_buckets.rejected` +
`audit_log` 里留下痕迹。首版用内存滑动窗（每 endpoint 一个环形缓冲），重启清零；
跨副本的一致性不在首版范围（见 §15）。

### 14. 安全边界

| 项 | 约定 |
|---|---|
| TLS | 两种模式：`OPENFRONT_TLS_CERT/KEY` 直接终止；`OPENFRONT_TRUST_PROXY=1` 时信任 `X-Forwarded-*` 并拒绝直连 |
| 边界头 | **剥掉客户端带来的所有 `X-Forwarded-*`/`X-OpenFront-*` 再重写**，只信任 openfront 自己填的值 |
| 凭据 | `workspace_token`（sha256 存）与 `verify_secret`（AEAD 存）；均支持轮换；日志/审计不得出现明文 |
| 控制台 | 独立 listener + 本地账号 + CSRF + 登录限速；公网 listener 无 `/admin` |
| 转发 | 只转发白名单路径（widget API 与 `/i/{id}`）；不允许 openfront 任意路径转发 |
| 越权 | openfront 只按 endpoint 校验「这个请求属于哪个工作区」，不做业务授权（那是工作区的事） |

### 15. 不做多副本 / HA（首版）

link 是有状态的（本质上是 NAT 穿透的长连）。首版按单实例设计：一个 openfront 进程，
数据在本地 SQLite。多个 openfront 副本需要「入口 → 工作区」的会话路由（粘滞或转接），
这会破坏「一个 SQLite 文件」的部署简洁性，属于后续独立变更（`add-openfront-ha`）。
首版的可用性手段是：systemd/docker restart + 备份恢复（`openfront.db` + 证书 + `secret.key`）。

### 16. 与 `add-support-channels` 的口径修正

| 主题 | 原口径 | 修正后 |
|---|---|---|
| widget 静态资源与访客 API | core 的 `/widget/*`、`/api/support/widget/*` | **openfront**（`/w.js`、`/w/{key}`、`/api/w/{key}/*`） |
| connector webhook | core 的 `/api/support/hooks/*` | **openfront** `/i/{endpoint_id}` |
| entitlement guard 白名单 | core 对公开路径放行 | 不再需要：core 无公开路径。公开面在 openfront；授权仍由工作区在业务响应里判定（`license_required`） |
| 本地调试 | — | core 保留 `SUPPORT_LOCAL_PUBLIC=1`（默认关闭）：把上述端点挂回 core，仅供开发与单机试用 |

### 17. 控制台 API（摘要）

```text
POST   /admin/api/login            {username,password} → Set-Cookie + {csrf}
POST   /admin/api/logout
GET    /admin/api/overview
GET    /admin/api/workspaces
POST   /admin/api/workspaces/{id}/pair        生成一次性配对码
POST   /admin/api/workspaces/{id}/drop        强制断开当前 link
POST   /admin/api/workspaces/{id}/disable     禁用（其入口返回 503）
GET    /admin/api/endpoints[?workspace_id=]
PATCH  /admin/api/endpoints/{id}              enabled / allowed_origins
POST   /admin/api/endpoints/{id}/rotate-secret
GET    /admin/api/usage?range=24h
GET    /admin/api/logs?tail=200
GET    /admin/api/settings
PATCH  /admin/api/settings                    log level / 限流阈值 / trust_proxy
POST   /admin/api/settings/tls                上传证书（PEM）并热加载
GET    /admin/api/audit[?limit=]
GET    /admin/metrics                         Prometheus（loopback 免登录）
```

### 18. 工作区接入流程（配对）

```text
① 控制台 → 工作区 → 生成配对码
   POST /admin/api/workspaces/{id}/pair → {"code":"K7M-2QX","expires_at":"…"}   （10 分钟有效，一次性）
② 工作区管理员在 core 设置页填入
   OPENFRONT_URL = wss://acme.example.com/link/v1
   OPENFRONT_CODE = K7M-2QX
③ core 用配对码换 workspace_token（走 link 的 hello 首帧，或一次性 HTTP POST /link/v1/pair）
④ core 建立 link → hello → welcome（回传已注册 endpoint 列表）→ 开始转发
⑤ 控制台工作区页状态变为 online；审计记一条 workspace.paired
```

配对码只用于**首次接入或重装**；重连用已换到的 `workspace_token`（存 core 侧）。

## 关键流程

**外部 webhook（以淘宝为例）**

```text
平台 → POST /i/ep_abc
openfront: 查 endpoint → 读 verify_spec → 校验签名与时间窗 → 限流/体量
        → 组装 req 帧 → link → 工作区
工作区:  验签二次确认（可选）→ 归一化 → 幂等落库 → 事件 → 推送
        → 202 {"ok":true}
openfront → 平台：原样回写状态码与 body
```

**访客消息**

```text
widget → POST /api/w/{key}/messages  {client_msg_id, content}
openfront: Origin 校验 → 限流 → link req → 工作区（写库 + 事件 + SSE 推送）
openfront → widget：{id, sort_key, …}
工作区 → link push / res.more → openfront → SSE 帧给同一会话的访客
```

**断线补齐**

```text
访客 SSE 断开 → 浏览器重连（EventSource 自动）→ 带 Last-Event-ID = sort_key
openfront → link req → 工作区 list_messages(after=sort_key) → 增量回放
工作区 link 断开期间：openfront 对受影响 endpoint 返回 503；访客侧仍可加载落地页
（展示 `offline_message`），消息不丢（在工作区里）
```

## 部署

```bash
# 单机
OPENFRONT_DB=/var/lib/openfront/openfront.db \
OPENFRONT_ADDR=0.0.0.0:8443 \
OPENFRONT_TLS_CERT=/etc/openfront/fullchain.pem \
OPENFRONT_TLS_KEY=/etc/openfront/privkey.pem \
actforce-openfront serve

# 容器
docker run -d --name openfront \
  -v openfront-data:/data -p 443:8443 -p 127.0.0.1:8090:8090 \
  -e OPENFRONT_ADDR=0.0.0.0:8443 -e OPENFRONT_TLS_CERT=/data/cert.pem -e OPENFRONT_TLS_KEY=/data/key.pem \
  ghcr.io/<org>/actforce-openfront:latest
```

- 首个管理员：`docker exec -it openfront actforce-openfront user add admin`；
- 备份：`openfront.db` + `secret.key` + 证书三样，`actforce-openfront backup` 打一个 tar；
- 迁移：启动自动执行（`OPENFRONT_AUTO_MIGRATE=0` 可关）；升级前 `actforce-openfront migrate --dry-run`；
- 健康：`GET /health`（公网，极简）+ 控制台 `/admin/api/overview`。

## Risks / Trade-offs

| 风险 | 影响 | 缓解 |
|---|---|---|
| 公网单点 | openfront 挂了所有对外入口都不可用 | 这是「所有外部连接集中」的必然代价；首版靠重启策略 + 备份；HA 是后续变更 |
| 一条 link 的队头阻塞 | 一个慢请求可能拖慢同工作区的其他人 | 每条请求独立超时 + `credit` 帧流控 + 大对象不进控制流；SSE 流不进 `req` 队列 |
| 控制台暴露 | 若把控制台 listener 绑到公网且口令弱 | 默认 loopback；绑 `0.0.0.0` 时启动打警告；argon2 + 登录限速 + 失败锁定 |
| openfront.db 泄露 | 可伪造 webhook（若 `verify_secret` 可解） | `secret.key` 与 DB 分离存放（0600）；支持轮换；可选接 OS 钥匙串（后续） |
| 版本漂移 | 工作区与 openfront 协议不一致 | `protocol` 字段强校验，不兼容直接 `upgrade_required`；分别独立升级 |
| 工作区离线的体验 | 访客看到 503/离场文案 | 落地页使用 `offline_message`；widget 显示「服务未启用/稍后再试」 |
| 内存限流不精确 | 多副本或重启后阈值不准 | 首版单实例；后续接共享计数（redis 或 DB） |
| 无 ACME | 自建者必须自备证书 | 文档给出 caddy/nginx 反代配方；ACME 列为后续变更 |

## Migration Plan

1. 先落 `crates/actforce-openfront` 骨架 + 迁移 + 控制台登录 + `/health` + link（无业务端点）；
   core 侧不动；
2. 再落 endpoint 注册、`/i/{id}` 转发、`/api/w/{key}/*` 转发与 SSE；
3. 最后落 widget 前端工程与内嵌资源、`/` 落地页；
4. `add-support-channels` 的公开端点任务改由本变更承接，core 保留
   `SUPPORT_LOCAL_PUBLIC=1` 仅供开发；生产路径只走 openfront；
5. 回滚：openfront 独立部署，移除它只影响公网入口，不影响工作区数据；core 侧开关可临时打开
   本机直连以恢复联调。

## Open Questions

1. widget bundle 要不要复用主站 `web/src/locales/*` 文案（共享文案 vs 完全隔离）？
2. 控制台是否需要「多管理员 + 角色细分」（首版 `admin`/`viewer` 两档够不够）？
3. `usage_buckets` 30 天保留是否够，还是需要一个导出（CSV）？
4. 是否需要 `POST /link/v1/pair` 的一次性 HTTP 换 token（除 hello 首帧之外）？
5. ACME（`rustls-acme`）是否排进下一个变更，还是长期只支持「证书文件 / 反代」？
