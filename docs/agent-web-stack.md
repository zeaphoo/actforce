# Agent 生成 Web 应用 · 技术栈方案

> 场景：提供一个 agent 帮非技术客户写 web。客户不懂前端/后端/部署/安全。
> 评价标准与普通团队开发不同：**agent 一次写对的成功率、失败可自纠、客户零运维、默认安全**。

## 选定方案

```
Vite + React + TS + Tailwind + shadcn/ui   # 前端，纯静态 SPA
TanStack Query                             # 数据层 + 轮询当实时
Drizzle ORM + better-sqlite3（或 libsql）  # 数据访问 + 迁移
better-auth                                # 登录 / cookie session / 邮箱 + OAuth
Hono（@hono/node-server + zod）             # 服务端 API 框架，固化不用 Express
本地磁盘 + 自签 URL                         # 文件存储：/data/projects/{id}/files/
Litestream → S3 兼容存储                    # SQLite 连续备份 + 时间点恢复
rclone sync → 同一 S3 兼容存储               # 文件定时同步备份
```

部署形态：**一客户一容器 + 一个 `.db` 文件 + 一个 `files/` 目录**，长驻进程（自建 Docker / 内网主机；云 VM 亦可），按子域名路由。

## 为什么是这个组合

| 决策 | 理由 |
|---|---|
| SPA 而非 Next.js/RSC | RSC 的 `"use client"` / hydration / Server Action 边界是 LLM 生成代码的头号运行时错误源，且客户看不懂报错；Vite 构建秒级，利于 agent 多轮自纠 |
| TanStack Query | 数据层显式、类型强、行为可预测，比手写 `useEffect + fetch` 稳定；`refetchInterval` 轮询覆盖多数"实时"需求 |
| 不用 TanStack Start | 太新，LLM 训练数据少，会大量幻觉 API |
| SQLite 而非 Supabase | 一项目一文件 → 天然隔离，**消除 RLS 越权风险**（agent 最容易忘开 RLS / 写 `using (true)`）；全程本地可跑可测，agent 闭环快；客户可下载 `.db`，数据可携带 |
| 不用 RSC/RLS 默认模板 | Supabase 官方模板 = Next.js RSC + 浏览器直连 anon key + RLS 当唯一防线；三者对非技术客户叠加风险 |
| Drizzle 而非 Prisma | 贴近 SQL、纯 TS 类型推导、迁移是 SQL 文件、**无 codegen 步骤**，不拖慢自纠循环 |
| better-auth | 替代 Supabase Auth；cookie session + Drizzle adapter |
| Hono 而非 Express | handler 是 `(c) => Response` 的强类型函数，`c.req.json()` 配合 zod middleware 出类型；原生 async 异常不用 try/catch 包装（Express 4 会漏成 unhandled rejection）；`hc` 客户端把后端路由类型直接推导到前端 fetch，agent 不手写接口类型；同一套代码后续可搬 Cloudflare Workers（配合 D1/libSQL 迁移路线）；无 decorator/元编程，LLM 不易幻觉 API |
| 本地磁盘存文件 | 单机单卷零额外服务，与 SQLite 一样可离线本地跑；对象不可变（改文件写新 key，不覆盖） |
| Litestream + rclone 备到 S3 兼容 | DB 与文件统一备份到一个 S3 兼容桶（本地部署用 MinIO，或云 S3）；恢复时间点明确，agent 误删可找回 |

## 明确的取舍（接受这些代价）

- **舍弃 serverless 部署**：SQLite 要长驻进程 + 持久卷，用不了 Vercel 函数。
  若要 serverless，改用 Cloudflare D1 + Drizzle，或 Turso（libSQL）。
- **单写者**：开 WAL，接受单写；不适合高并发写入的服务。
- **自建 auth / 文件 / 备份**三件事，不依赖 BaaS。
- **不可用多实例同时读写同一卷**；读副本/多节点不在本方案范围。
- **备份全部落到 S3 兼容服务**：`project.db`（Litestream）与 `files/`（rclone）都同步到外部 S3 兼容桶；不自建第二套备份体系。

## 必须固化的工程保障

### 1. 安全（客户不懂，因此默认必须安全）
- 所有表/资源**默认私有**，一切访问经过服务端鉴权。
- 默认要求登录；默认不开 CORS `*`；提交前扫描并禁止泄露 key / secret。
- 每个项目独立 DB 文件 / 独立 schema，杜绝跨项目连带事故。

### 2. 文件上传（模板固化，禁止 agent 现编）
文件只存本地磁盘 `/data/projects/{projectId}/files/`。提供固定接口，agent 只调用、不碰存储实现：

```ts
createUploadUrl()   // 服务端按 session.projectId 拼 key，签发上传 token（HMAC，60s）
confirmUpload(key)  // stat 校验存在 + 大小/类型，写 DB
getDownloadUrl(key) // 签发下载 token（60~300s）
```

关键点：
- `files/` 目录**不可被静态暴露/列出**；所有读取经 token 或 session 校验。
- **key 前缀由服务端拼**，不接受客户端传路径；key 含随机 UUID，**对象不可变**（改文件 = 写新 key + DB 换引用）。
- DB 只存 `object_key`，不存 URL；URL 是 bearer token，**不写日志**。
- 上传后必须服务端 `stat` 确认大小并按魔数/白名单校验类型，不信任客户端声明。
- 小文件（< 50KB）可直接入 SQLite blob，大文件落 `files/`；设单文件上限 + 项目配额。
- 大文件/断点续传用本地 **tusd**（本地目录存储）或分片上传接口。
- 大文件下发用 Nginx `X-Accel-Redirect` 直出（支持 Range/断点续传），不让 Node 扛带宽。

### 3. Agent 自纠闭环
- 每次生成自动跑：`tsc --noEmit` + `vite build` + 关键 e2e。
- 失败则把编译错误原文喂回 agent，最多 N 轮重试。
- 对客户只显示"正在修复"，不暴露堆栈。

### 4. 数据与配额
- 改 schema 只能通过 Drizzle migration 文件，禁止裸 SQL；禁止 `drop` / `truncate`。
- 查询超时、行数上限、存储上限、函数调用上限。
- 写操作必须带显式分页/limit，避免 `select *` 全表拉。

### 5. 备份：DB + 文件都同步到 S3 兼容服务

本地部署用 **MinIO**（单二进制，S3 兼容）作备份目标；云上则用任意 S3 兼容桶。两边只需换 endpoint / bucket / key。

- **SQLite**：`litestream replicate` 写到该 S3 桶（`type: s3`）；容器入口 `litestream replicate -exec "/app/server"`，重启自动 restore。一进程管多库（`dbs:` 多条），小库拉长 `snapshot-interval`。
- **文件**：rclone 定时同步 `files/`：
  `rclone sync /data/projects/{id}/files s3:backup/{id}/files --checksum`
  目标桶开启 versioning，或加 `--backup-dir s3:backup/{id}/versions/$(date +%F)`，避免一次误删把备份同步删掉。
- **恢复**：DB 用 Litestream 选时间点；文件用 rclone 反向 `copy` 从对应版本目录拉回。恢复后对账孤儿 `object_key`（DB 无引用 → GC；DB 有 key 缺文件 → 从备份补）。
- 备份是兜底不是高可用；RPO 秒级但非零。备份目标不得在应用容器可写卷内。

### 6. 交付体验
- 生成完成即给可访问 URL（客户不理解"部署"）。
- 数据可导出（提供 `.db` 下载）。

## 针对性规则：项目的 schema

- 每个客户项目一个 SQLite 库：`/data/projects/{projectId}.db`
- 目录约定：

```
project/
  src/             # React + TS
  server/
    index.ts       # Hono app，唯一入口；挂 better-auth + 各 domain 路由
    routes/        # 一资源一路由文件，只调 service，不写 SQL
    middleware/    # session 校验、zod 校验、错误映射（统一 { error } JSON）
    services/      # 业务逻辑 + Drizzle 查询
  db/
    schema.ts      # Drizzle schema
    migrations/    # 纯 SQL 文件，唯一改库入口
  data/
    project.db
    files/         # 上传文件（唯一真理源，按 key 分片）
```

## 服务端框架：Hono（已固化，agent 不得更换）

- 运行时 / 进程：Node ≥ 20，单进程 `@hono/node-server`，同进程挂 better-auth handler；**不用** Express、Fastify、NestJS、Next API Routes。
- 路由类型契约：每个 domain 导出 `AppType`，前端用 `hc<AppType>()` 调接口；禁止手写 `fetch('/api/...')` 与手写响应类型。
- 输入校验：路由一律 `zValidator('json' | 'query' | 'param', schema)`，schema 放 `shared/` 供前后端共用；**未过校验的请求不进 service**。
- 鉴权：除 `/api/auth/*` 与显式白名单，全部走 session middleware；`session.projectId` 只从服务端 session 取，不接受 body/query 传 projectId。
- 错误：service 抛 `HttpError(status, code, message)`，统一 `app.onError` 映射为 `{ error: { code, message } }`，不把堆栈回给前端。
- 上传：按上文固定接口（`createUploadUrl` / `confirmUpload` / `getDownloadUrl`）实现为 Hono 路由，agent 只调用。
- Express 被否决的原因：类型靠 `@types/express` 补丁、handler 返回值类型弱、async 抛错在 v4 默认漏接、v5 通配符路由变更易写错；且无现成的端到端类型推导，agent 需手写两遍接口类型。

## 被否决的选项

| 选项 | 否决原因 |
|---|---|
| Next.js + Supabase（默认模板） | RSC 边界错误多 + RLS 漏配致全表泄漏 + 客户无感知 |
| TanStack Start | 生态/训练数据不足 |
| Prisma | codegen + engine 二进制拖慢自纠循环 |
| Express / Fastify / NestJS | Express 类型弱、async 错误易漏、v4/v5 行为差异；Fastify schema 样板多；NestJS 装饰器 + DI 对 LLM 生成是幻觉与样板来源 |
| Supabase 全量 | 仅 Auth/Storage 值得考虑，DB 层 RLS 是风险源 |
| 纯 Vercel serverless | 与 SQLite 长驻进程不兼容 |

## 一句话

> **Vite SPA + TanStack Query + Hono（Node） + Drizzle/SQLite（一项目一文件）+ better-auth + 本地磁盘存文件 + Litestream/rclone 备到 S3 兼容存储；完全本地可部署，换取 agent 高成功率、零 RLS 风险、数据可携带。**
