# OpenFront（元力场 OpenFront）

**ActForce 唯一面向公网的服务。** 所有对外连接都在这里终止：可嵌入的在线客服 widget、
外部平台 webhook（淘宝 / 飞书 / 企业微信 / 邮件回调 …）、访客实时通道。

它是一个**独立进程**（`actforce-openfront`），有自己的数据库、自己的控制台、自己的部署与
升级节奏；不依赖工作区（core）运行，也不共享工作区的数据库。

```text
       ┌───────── 公网 ─────────┐
访客 ──>│  openfront (公网 IP)   │──> /w.js  /w/{public_key}  /api/w/{key}/*  (widget)
平台 ──>│  TLS + 验签 + 限流     │──> /i/{endpoint_id}                      (webhook)
       │  控制台 :8090 /admin   │──> /  /health
       └──────────┬─────────────┘
                  │ ← 工作区发起的出站长连接（link）
         工作区 core（内网 / 本机，无公网地址）
```

设计全文见 `openspec/changes/add-openfront-service/design.md`；规格见
`openspec/changes/add-openfront-service/specs/`。

## 为什么是独立进程

| 原因 | 说明 |
|---|---|
| 工作区没有公网地址 | local-first：跑在用户机器/内网，没有域名、证书、端口映射 |
| 匿名流量不能进工作区 | 访客流量与 agent 争同一个事件循环和 SQLite 写锁 |
| 入口会越来越多 | 每个平台都要求「一个 URL」，都要验签、限流、来源校验 |
| 独立运维 | 单独升级、单独备份、单独看流量；工作区重启不影响落地页 |

连接方向是**工作区主动拨 openfront**，openfront 从不主动连接工作区。

## 进程

| 项 | 值 |
|---|---|
| 二进制 | `actforce-openfront`（也可 `actforce openfront …`） |
| 数据库 | `openfront.db`（SQLite，独立迁移 `crates/actforce-openfront/migrations/`） |
| 密钥 | `OPENFRONT_SECRET_KEY` 或数据目录 `secret.key`（0600，**必须与 DB 分开备份**） |
| 公网 listener | `OPENFRONT_ADDR`（如 `0.0.0.0:8443`） |
| 控制台 listener | `OPENFRONT_ADMIN_ADDR`（默认 `127.0.0.1:8090`，路径 `/admin`） |
| TLS | `OPENFRONT_TLS_CERT/KEY` 终止；或 `OPENFRONT_TRUST_PROXY=1` 放在反代后面 |

公网 listener 上**不存在** `/admin` 路由；控制台只在独立端口。

## 公网入口

```text
GET  /                        落地页（在线 / 离线 / 未配置三态；预留公告与 FAQ）
GET  /health                  {"status":"ok","version":"…"}
GET  /w.js                    widget loader（≤ 1.5 KiB，注入悬浮按钮 + iframe）
GET  /w/{public_key}          访客页面（资源版本化、CSP frame-ancestors）
     /api/w/{public_key}/*    访客 API（session / messages / events(SSE)）→ link
POST /i/{endpoint_id}         外部 webhook 入站（声明式验签）→ link
GET  /link/v1                 工作区拨入的长连接（WebSocket）
```

前置校验顺序固定：查明 endpoint → 启用状态 → 来源/签名 → 限流 → 体量 → 转发。
任何一步失败都不进 link。

## link 协议（`openfront/1`）

一条 WebSocket 承载该工作区的全部入口流量与推送：

```jsonc
→ {"op":"hello","protocol":1,"workspace":"张三的店","endpoints":[…]}
← {"op":"welcome","workspace_id":"w_1","endpoints":[…]}
→ {"op":"req","id":"r1","endpoint":"pk_abc","method":"POST","path":"…","headers":{…},
   "body_b64":"…","client":{"ip_hash":"…","ua":"…"}}
← {"op":"res","id":"r1","status":200,"headers":{…},"body_b64":"…"}
← {"op":"res.more","id":"r7","event":"message.create","data":{…}}   // SSE 流
← {"op":"credit","id":"r1","bytes":65536}                          // 流控
→ {"op":"endpoint.upsert","endpoint":{…}}  /  endpoint.remove
```

- 心跳 20s / 超时 60s；重连指数退避（1s → 30s + 抖动）；
- 单帧 ≤ 256 KiB，请求体 ≤ 8 MiB（按 endpoint 可覆盖）；大对象走预签名 URL；
- 版本不匹配返回 `upgrade_required` 并关闭；
- 断线期间不重放：访客用 SSE `Last-Event-ID`/`after=<sort_key>` 补齐（消息在工作区里，不会丢）。

## 验签：声明式，openfront 不认识 provider

平台差异由工作区注册成一段 JSON，openfront 通用执行：

```jsonc
{"scheme":"hmac-sha256","header":"X-Signature","prefix":"sha256=","encoding":"hex",
 "signed":"body","timestamp_header":"X-Timestamp","tolerance_sec":300}
```

`scheme ∈ {hmac-sha256, hmac-sha1, none}`；`none` 只允许用于配置了 `allowed_origins`
的 widget 类入口；connector 缺规则或 scheme 未知 → 注册直接失败（`verify_required`）。
**接一个新平台不需要改 openfront 代码。**

## 控制台

独立 listener，本地账号（argon2id），会话 cookie `HttpOnly` + `SameSite=Strict`，
写操作需 `X-CSRF-Token`，登录失败 5 次锁 5 分钟。

| 页 | 内容 |
|---|---|
| 概览 | 版本、监听地址、活跃工作区、入口数、今日请求/错误/拒绝、证书到期、最近错误 |
| 工作区 | 已接入工作区、状态、最后心跳、流量；生成配对码 / 断开 / 禁用 |
| 入口 | endpoint 清单：kind、key、provider、allowed_origins、24h 命中、拒绝数；启停 / 改来源 / 轮换密钥 |
| 连接器 | 验签规则只读、最近拒绝原因 |
| 用量与日志 | 小时桶折线（保留 30 天）、最近 200 条访问日志（无 body） |
| 设置 | 限流、log level、TLS 证书、trust_proxy、账号 |
| 审计 | 登录、配置变更、配对码、断开、禁用、轮换、证书（保留 180 天） |

边界：**业务配置不在这里**（招呼语、离线留言、坐席、FAQ 在**工作区**的设置页）。
控制台只读展示工作区注册上来的入口元信息。

## 数据（`openfront.db`）

| 表 | 用途 |
|---|---|
| `workspaces` | 接入的工作区、`token_hash`（sha256）、状态、最后心跳 |
| `ingress_endpoints` | 入口：`kind`(widget/connector)、`public_key`、`provider`、`allowed_origins`、`verify_spec`、`verify_secret`(AEAD)、展示名/招呼语/离线文案、启停 |
| `console_users` / `console_sessions` | 控制台账号（argon2id）与会话 |
| `settings` | 控制台可写配置（env > DB > 默认值） |
| `pairing_codes` | 一次性配对码（10 分钟，哈希存） |
| `usage_buckets` | 小时级用量（30 天） |
| `audit_log` | 审计（180 天） |

**不变式**：访客消息、工单、联系人等业务数据一律不在 openfront.db，它们在工作区。

## 部署

```bash
# 单机
OPENFRONT_DB=/var/lib/openfront/openfront.db \
OPENFRONT_ADDR=0.0.0.0:8443 \
OPENFRONT_TLS_CERT=/etc/openfront/fullchain.pem \
OPENFRONT_TLS_KEY=/etc/openfront/privkey.pem \
actforce-openfront serve

# 首个管理员
actforce-openfront user add --admin admin

# 容器
docker run -d --name openfront -v openfront-data:/data \
  -p 443:8443 -p 127.0.0.1:8090:8090 actforce-openfront
```

工作区接入（配对）：

```bash
# 1) 控制台 → 工作区 → 生成配对码（或 CLI）
actforce-openfront pair create --workspace "张三的店"     # → K7M-2QX（10 分钟，一次性）
# 2) 在工作区设置里填
OPENFRONT_URL=wss://acme.example.com/link/v1
OPENFRONT_CODE=K7M-2QX
```

备份三样：`openfront.db` + `secret.key` + 证书（`actforce-openfront backup` 打 tar）。

## 可观测与隐私

- `/admin/metrics`：Prometheus 文本（loopback 免登录，标签不含 `public_key` 原值）；
- 访问日志只含 `request_id` / `endpoint_id` / 路由模板 / 状态码 / 耗时 / 体量 / `ip_hash`；
- **不记录** 请求体、消息内容、query 中的令牌、原始 IP；UA 截断 200 字符；
- `ip_hash = sha256(ip + 每日盐)`，盐每日轮换。

## 与 `add-support-channels` 的关系

| 主题 | 归属 |
|---|---|
| 收件箱/工单/坐席/FAQ/联系人/出站队列 | 工作区（`/api/support/*`，`crates/actforce-core/src/channels/support/`） |
| widget 资源、访客 API、SSE、webhook 入站、验签、限流 | **OpenFront** |
| 授权判定（`license_required` 等） | 工作区在业务响应里返回（core 无公开路径） |
| 本地调试 | 工作区 `SUPPORT_LOCAL_PUBLIC=1`（默认关闭）把公开端点挂回 core |

## 尚未实现（本变更范围外）

ACME 自动签发证书、多副本 / HA、客户门户（`/` 目前只留占位）、计费与账号中心、
widget 富媒体增强、验证码。
