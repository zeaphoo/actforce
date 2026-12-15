# Tasks

> 范围：独立服务 **元力场 OpenFront**（`actforce-openfront`）：自有 SQLite、控制台、公网入口
> （widget / webhook / SSE）、`openfront/1` link 协议。
> 前置：无（不依赖 `add-support-channels` 的代码；两者通过 link 协议在运行时对接）。
> 设计见 `design.md`；规格见 `specs/openfront-{service,ingress,console}/spec.md`。

## 1. 项目骨架与进程

- [ ] 1.1 新增 workspace 成员 `crates/actforce-openfront`（`Cargo.toml` 独立依赖，不引用 `actforce-core`）；二进制 `actforce-openfront`，并挂 `actforce openfront …` 子命令
- [ ] 1.2 配置引导：`OPENFRONT_ADDR` / `OPENFRONT_ADMIN_ADDR` / `OPENFRONT_DB` / `OPENFRONT_SECRET_KEY` / `OPENFRONT_TLS_CERT` / `OPENFRONT_TLS_KEY` / `OPENFRONT_TRUST_PROXY` / `OPENFRONT_AUTO_MIGRATE`；解析、默认值、校验（错误给出明确 code）
- [ ] 1.3 CLI 骨架：`serve`、`migrate [--dry-run]`、`user add|passwd|disable`、`pair create`、`backup`、`doctor`、`version`
- [ ] 1.4 进程生命周期：启动顺序（配置 → 密钥 → 迁移 → 两个 listener → 清理任务）、优雅关闭、健康检查、退出码语义
- [ ] 1.5 结构化日志与 `request_id` 中间件；日志字段白名单（无 body / 无 token / 无原始 IP）
- [ ] 1.6 关键单测：env 覆盖 DB、非法配置拒绝启动、`OPENFRONT_AUTO_MIGRATE=0` 且库落后时返回 `migration_required` 且不服务公网请求

## 2. 数据层与迁移

- [ ] 2.1 新增 `crates/actforce-openfront/migrations/0001_init.{up,down}.sql`：`workspaces`、`ingress_endpoints`、`console_users`、`console_sessions`、`settings`、`pairing_codes`、`usage_buckets`、`audit_log`（DDL 见 design.md §8）
- [ ] 2.2 迁移运行器：启动自动迁移、文件锁、`--dry-run`、down 往返；在空库与有数据库上各跑一次 up → down → up
- [ ] 2.3 数据访问层：`workspaces`、`ingress_endpoints`、`console_users`/`console_sessions`、`settings`、`pairing_codes`、`usage_buckets`、`audit_log` 的最小 DAO；全部接收连接句柄，便于测试用内存库
- [ ] 2.4 `usage_buckets` 写入与 30 天清理任务；`audit_log` 180 天清理
- [ ] 2.5 统计查询：`overview`（活跃 link / endpoint / 今日请求错误拒绝）、`usage?range=24h|7d`
- [ ] 2.6 单测：唯一约束冲突、级联删除（工作区删 → 入口删）、迁移 down 不触碰无关表

## 3. 密钥与配置优先级

- [ ] 3.1 `secret.key` 管理：`OPENFRONT_SECRET_KEY` 优先，否则数据目录首次生成（0600），并打印「请备份该文件」
- [ ] 3.2 `verify_secret` 以 AEAD 加密落库、读取解密；密文格式带版本号；密钥缺失时给出 `secret_key_missing` 而不是静默返回空
- [ ] 3.3 配置解析顺序 env > DB > 默认值，且 `PATCH /admin/api/settings` 写库后立即生效（无需重启）
- [ ] 3.4 `workspace_token` 与 `pairing_code` 只存 sha256；生成、校验、吊销、轮换
- [ ] 3.5 单测：env 覆盖 DB；轮换 token 后旧值立即失效；密钥未配置时启封失败

## 4. 控制台：账号与登录

- [ ] 4.1 `console_users` 创建/修改密码/禁用；argon2id 参数与哈希单测
- [ ] 4.2 `POST /admin/api/login`、`POST /admin/api/logout`：`HttpOnly` + `SameSite=Strict`（TLS 时 `Secure`）cookie、`csrf` token 下发
- [ ] 4.3 会话中间件：`/admin/api/*` 除 login 外一律要求有效会话；写操作（非 GET）要求 `X-CSRF-Token`
- [ ] 4.4 登录失败限速：5 次失败锁 5 分钟；返回 429 并写 `audit_log`
- [ ] 4.5 角色：`admin` / `viewer`；viewer 只读，写接口返回 403
- [ ] 4.6 单测：未登录 401、缺 CSRF 403、锁定生效、viewer 只读、cookie 属性断言

## 5. 控制台：API 与页面

- [ ] 5.1 `GET /admin/api/overview`：版本、监听地址、活跃 link、endpoint 数、今日请求/错误/拒绝、证书到期、最近错误
- [ ] 5.2 工作区 API：`GET /admin/api/workspaces`、`POST …/pair`（一次性码，10 分钟）、`POST …/drop`、`POST …/disable`
- [ ] 5.3 入口 API：`GET /admin/api/endpoints[?workspace_id=]`、`PATCH …/{id}`（enabled、allowed_origins）、`POST …/{id}/rotate-secret`
- [ ] 5.4 其他 API：`GET /admin/api/usage`、`GET /admin/api/logs?tail=200`、`GET/PATCH /admin/api/settings`、`POST /admin/api/settings/tls`、`GET /admin/api/audit`
- [ ] 5.5 `GET /admin/metrics`（Prometheus 文本，loopback 免登录）；标签不使用 `public_key` 原值
- [ ] 5.6 静态控制台页面（`include_str!`，无前端构建）：登录页 + 概览 / 工作区 / 入口 / 连接器 / 用量与日志 / 设置 / 审计 七页，原生 fetch + 3s 轮询
- [ ] 5.7 `POST /admin/api/settings/tls`：校验 cert/key 配对、原子替换、热加载、失败保留旧证书并返回错误
- [ ] 5.8 单测/接口测试：鉴权矩阵（未登录/ viewer / admin）、配对码流程、停用入口、轮换密钥、证书热加载失败回滚

## 6. link 协议

- [ ] 6.1 `GET /link/v1`（WebSocket upgrade）：`Authorization: Bearer <workspace_token>`；校验与拒绝码（`invalid_workspace_token`）
- [ ] 6.2 握手：`hello`（protocol / workspace / endpoints）→ `welcome`（workspace_id / 已登记 endpoints）；版本不符返回 `upgrade_required` 并关闭
- [ ] 6.3 帧类型：`req`/`res`/`res.more`/`res.end`/`push`/`credit`/`endpoint.upsert`/`endpoint.remove`/`ping`/`pong`；单帧 256 KiB 上限
- [ ] 6.4 入口注册：`hello` 与 `endpoint.upsert` 写入 `ingress_endpoints`（含 `verify_secret` 加密落库）；`endpoint.remove` 删除；`verify_spec` 校验（未知 scheme / connector 缺验签规则 → 拒绝注册）
- [ ] 6.5 心跳与超时：20s ping、60s 超时、指数退避重连；断链后入口转离线
- [ ] 6.6 流控：按请求 `credit` 窗口，耗尽暂停；`req` 独立超时 30s；SSE 首帧 5s 超时
- [ ] 6.7 多工作区隔离：每 link 独立队列与计数，慢工作区不阻塞其他工作区
- [ ] 6.8 集成测试（真实 listener + `tokio-tungstenite`）：握手、注册、请求往返、推送、流控、心跳超时、版本不匹配、令牌无效

## 7. 公网入口与转发

- [ ] 7.1 路由骨架与前置校验链：定位 endpoint → enabled → 来源/签名 → 限流 → 体量 → 转发；统一错误 `{"code","message"}`
- [ ] 7.2 `/api/w/{public_key}/*` 转发（方法、头、体、状态码、响应头）；客户端信息注入（`ip_hash`、截断 UA）
- [ ] 7.3 `GET /api/w/{public_key}/events`（SSE）：`res` + `res.more` 帧映射为 SSE；`Last-Event-ID` → 游标转发；空闲超时与断开清理
- [ ] 7.4 `POST /i/{endpoint_id}` 转发：响应状态码与响应体原样回写；未知 endpoint 404 不泄露存在性
- [ ] 7.5 `GET /health`（极简）；`GET /` 落地页三态（在线 / 离线 / 未配置），预留公告与 FAQ 占位
- [ ] 7.6 白名单路径转发：非白名单路径 404 且不进 link；验证不存在「任意路径转发」
- [ ] 7.7 单测：离线 503、禁用 503、未知 key 404、体量 413、帧超限断链

## 8. 验签、限流与安全

- [ ] 8.1 声明式验签执行器：`hmac-sha256` / `hmac-sha1` / `none`；`encoding`（hex/base64）、`prefix`、`signed`（body / body+timestamp）、`timestamp_header` + `tolerance_sec`
- [ ] 8.2 验签失败处理：401 `invalid_signature`、计入拒绝、30 次/5min 暂禁 5 分钟并写审计
- [ ] 8.3 边界头处理：剥掉客户端 `X-Forwarded-*` 与 `X-OpenFront-*`；`OPENFRONT_TRUST_PROXY=1` 时拒绝直连并只读反代来源
- [ ] 8.4 限流：单 IP 60 req/min（登录 5 req/min）、单 endpoint 600 req/min、单工作区 6000 req/min；内存滑动窗 + `Retry-After`
- [ ] 8.5 Origin 校验与 CSP：`allowed_origins` 精确匹配（scheme+host+port）、preflight、`frame-ancestors` 生成；为空时 `*` 并在控制台提示风险
- [ ] 8.6 隐私：日志字段白名单单测（无正文、无令牌、无原始 IP）；`ip_hash` 每日轮换盐
- [ ] 8.7 TLS：证书文件模式 + 反代模式；启动校验证书可读且与私钥配对

## 9. widget 工程与内嵌资源

- [ ] 9.1 新增独立前端工程 `web/openfront-widget/`（vite，JS/JSX，无 TS；独立入口，不引主站 store/router/api）；`pnpm build` 流水线接入
- [ ] 9.2 `w.js` loader（手写内联，≤ 1.5 KiB）：注入悬浮按钮 + iframe；`data-key` 传 `public_key`
- [ ] 9.3 访客界面：消息列表（向上分页游标）、输入框、发送态、SSE 重连与 `after` 补齐、i18n、移动端全屏
- [ ] 9.4 附件与卡片槽位：上传（预签名 URL 路径）、图片预览；卡片类消息的 `payload` 渲染；文本按纯文本渲染（防 XSS）
- [ ] 9.5 资源内嵌：`build.rs` 把 `web/openfront-widget/dist` 以版本哈希目录内嵌；`/w/{key}` 引用当前版本；旧版本保留 30 天策略说明
- [ ] 9.6 体积预算校验（≤ 60 KiB gzip）与构建缺失时的明确报错（不静默降级）
- [ ] 9.7 与工作区侧 6 条 API 前置约定对齐（分页双向、`payload` 槽位、会话令牌刷新、`typing`/`read`/`case.update` 事件、附件预签名、CSP 与 allowed_origins）——在 `add-support-channels` 路由契约中体现

## 10. 可观测、运维与发布

- [ ] 10.1 Prometheus 指标清单与实现：请求/错误/拒绝计数、活跃 link、活跃 SSE、转发时延直方图
- [ ] 10.2 审计写入点覆盖：登录失败、配置变更、配对码生成、断开、禁用、轮换密钥、证书上传
- [ ] 10.3 `actforce-openfront backup`：`openfront.db` + `secret.key` + 证书打 tar；`doctor` 自检（端口、证书、密钥、DB、监听可达性）
- [ ] 10.4 Docker 镜像 `actforce-openfront`（多阶段构建，内嵌 widget 资源）、compose 示例、卷与端口约定
- [ ] 10.5 `docs/openfront.md` 运维手册：三种启动方式、配对流程、备份恢复、反代与证书、故障排查
- [ ] 10.6 升级/回滚说明：迁移 `--dry-run`、`OPENFRONT_AUTO_MIGRATE=0` 的升级顺序

## 11. 与既有变更的衔接

- [ ] 11.1 `add-support-channels` 口径修正：公开 widget 与 webhook 由 openfront 承载；core 侧保留 `SUPPORT_LOCAL_PUBLIC=1`（默认关闭）仅供本地调试
- [ ] 11.2 `add-support-channels` 的 `entitlement_guard` 公开白名单条目移除（core 无公开路径）；授权判定回到工作区业务响应（`license_required`）
- [ ] 11.3 `add-support-channels` 任务清单第 5 节（Web Widget 与公开端）标注「由 `add-openfront-service` 承接」
- [ ] 11.4 core 侧接入客户端：`OPENFRONT_URL` + 配对码/`workspace_token`，建 link、注册 endpoints、消费 `req` 帧并回 `res`/`push`
- [ ] 11.5 `docs/support-channels.md`、`docs/product-naming.md` 口径同步（命名定案 OpenFront，已排除词表）

## 12. 测试与验收

- [ ] 12.1 `cargo test -p actforce-openfront` 通过；`cargo clippy -p actforce-openfront` 无新增告警
- [ ] 12.2 迁移：空库 / 有数据 up → down → up；断言 down 只删本变更表
- [ ] 12.3 控制台：鉴权矩阵、锁定、CSRF、viewer 只读、证书热加载失败回滚
- [ ] 12.4 link：真实双端集成测试（握手 / 注册 / 转发 / 推送 / 流控 / 心跳 / 版本不符 / 多工作区隔离）
- [ ] 12.5 公网入口：离线 503、禁用 503、未知 key 404、验签失败 401 与暂禁、限流 429、体量 413、CSP/Origin、边界头剥离
- [ ] 12.6 隐私自检：日志与审计无正文、无令牌、无原始 IP；`/admin/metrics` 标签不含 `public_key` 原值
- [ ] 12.7 端到端烟测：起 openfront → 建管理员 → 生成配对码 → 工作区接入 → 注册 widget endpoint → 访客打开落地页发消息 → 工作区回消息 → 访客 SSE 收到 → 重连补齐；再跑一遍 connector 验签回调
- [ ] 12.8 运行 `openspec validate add-openfront-service --strict`

## 13. 后续独立变更（不阻塞本变更）

- [ ] 13.1 `add-openfront-ha`：多副本 / 会话路由 / 共享限流计数
- [ ] 13.2 `add-openfront-acme`：自动签发与续期证书（`rustls-acme`）
- [ ] 13.3 `add-openfront-portal`：落地页长成客户门户（公告、FAQ 自助、工单历史）
- [ ] 13.4 `add-support-widget-lite`：widget 增强（验证码、富媒体、主题定制、多语言包）
- [ ] 13.5 账号中心与计费（独立 SaaS 控制面，不在 openfront 进程内）
