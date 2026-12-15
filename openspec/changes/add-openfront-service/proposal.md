# Proposal

## Why

`add-support-channels` 定义了对外的一面：可嵌入的 widget、provider webhook 回调、访客实时通道。
这些入口有共同的前提——**公网可达**。而 ActForce 的形态决定了这件事不能塞进工作区进程：

- 产品定位是 local-first：工作区跑在用户自己的机器或内网，**没有公网地址**；
- 工作区进程持有业务数据与 agent 执行，把匿名公网流量放进去等于让陌生人和 agent 抢同一个
  事件循环与同一个 SQLite 写锁；
- 桌面安装形态没有证书、没有域名、也不该让用户去配；
- 将来接入的每一个平台（淘宝、飞书、企业微信、邮件回调、支付回调）都要求「一个能访问的 URL」，
  这些入口的共性是**都是机器对机器、都要验签、都不能信任**，应当由同一个进程统一承担。

所以对外那一面必须是一个**独立进程**：有自己的部署单元、自己的数据库、自己的控制台、
自己的升级节奏。它不能是工作区的附属进程（否则仍然需要工作区在线才能启动、也无法独立运维），
也不能只是反向代理配置（那样每个入口都要单独配一遍验签、限流、证书和路由）。

为什么名字是 `OpenFront`：它描述职责而不是比喻——**open**（对外开着的入口）+ **front**
（面向外面的那一面）。所有对外连接都在这一个进程里终止：widget、`/i/{connector_id}` webhook、
访客 SSE；它只做「不可信公网流量」的前置处理（TLS、验签、限流、来源校验、体量限制），
然后把请求送进 link 交给后面的工作区。

## What Changes

- 新增独立 crate **`crates/actforce-openfront`**，产出独立二进制 `actforce-openfront`
  （也可通过 `actforce openfront …` 子命令调用）。它 **不依赖 `actforce-core`**：
  两者只有一条线上协议，不共享数据库、不共享迁移、不共享状态。
- 新增 `openfront` 自有数据库（SQLite，`openfront.db`，独立迁移序列）：
  `workspaces`、`ingress_endpoints`、`console_users`、`console_sessions`、`settings`、
  `pairing_codes`、`usage_buckets`、`audit_log`。
- 公网 listener 只提供四类入口：
  - `/w.js`、`/w/{public_key}`：widget 资源与访客页面（资源来自独立前端工程，编译期内嵌）；
  - `/api/w/{public_key}/*`：访客会话、消息、SSE 事件（经 link 转发到工作区）；
  - `/i/{endpoint_id}`：外部 webhook 入站（按 endpoint 的声明式验签规则校验后经 link 转发）；
  - `/`、`/health`：落地页与健康检查。
- 新增上游 link：工作区（core）主动拨 `GET /link/v1`（WebSocket），携带工作区凭据；
  openfront **从不主动连接工作区**。link 承载注册、请求转发（`req`/`res`）、事件推送（`push`）、
  流控信用（`credit`）与心跳。
- 新增控制台：独立 listener（默认 `127.0.0.1:8090`，路径 `/admin`），本地账号体系
  （argon2 哈希、`HttpOnly` + `SameSite=Strict` 会话 cookie、CSRF token），
  页面为概览 / 工作区 / 入口 / 连接器 / 用量与日志 / 设置 / 审计。
- 新增声明式验签规则：provider 差异（HMAC 头、时间戳窗口、编码、签哪段）由工作区以 JSON
  描述并注册，openfront 保持 provider 无关，**不在 openfront 内写 provider 分支**。
- `add-support-channels` 的口径随之修正：**公开 widget 与 webhook 端点不再由 core 提供**，
  由 openfront 承载；core 只保留 `/api/support/*` 的工作区侧接口（收件箱、工单、坐席、FAQ），
  以及可选的「本机直连」开发模式开关（`SUPPORT_LOCAL_PUBLIC=1`，仅供本地调试，默认关闭）。
- 交付形态：单二进制 + 单 SQLite 文件 + 证书文件；Docker 镜像 `actforce-openfront`。

## Capabilities

### New Capabilities

- `openfront-service`: 独立进程边界、配置与存储、数据库模型与迁移、配对与凭据、
  `openfront/1` link 协议（注册、请求转发、推送、流控、重连）、生命周期与部署。
- `openfront-ingress`: 公网入口（widget 资源与访客 API、webhook 入站、落地页、健康检查）、
  声明式验签、来源与 CSP、限流、体量限制、日志与隐私边界。
- `openfront-console`: 控制台（独立 listener、本地账号与登录态、七个页面、只读/可写配置边界）、
  运行状态与用量、审计日志、Prometheus 指标。

### Modified Capabilities

<!-- 无：openspec/specs 仍为空。对 add-support-channels 中「公开端点」口径的修正
     记在本变更的 design.md §11，并在该变更的 design.md / tasks.md 中加注。 -->

## Impact

- **新 crate**：`crates/actforce-openfront`（axum + tokio + rusqlite/sqlx + argon2 + rustls +
  tokio-tungstenite），与 `actforce-core` 零共享代码；新增 workspace 成员。
- **新前端工程**：`web/openfront-widget/`（vite，JS/JSX，独立入口，不复用主站 store/router），
  产物由 `build.rs` 内嵌进 openfront 二进制；`web/` 主站构建不变。
- **数据库**：新增 `openfront.db`（独立迁移目录 `crates/actforce-openfront/migrations/`）；
  不动 `actforce-core` 的 `0001..0007`。
- **既有代码**：`crates/actforce-core` 仅做两处调整——`SUPPORT_LOCAL_PUBLIC` 开关（默认关闭）
  与文档口径；`add-support-channels` 任务清单第 5 节（Web Widget 与公开端）改由本变更承接。
- **部署**：新增 Dockerfile / compose 片段（`actforce-openfront` 单服务，卷 `openfront-data`），
  以及 `docs/openfront.md` 运维手册。
- **安全**：本变更把所有公网暴露面集中到一个进程，因此新增的验签、限流、CSP、TLS、
  控制台鉴权、密钥落库加密是本变更的主要风险面，见 design.md §9 / §14。
- **非目标**：ACME 自动签发证书（首版支持证书文件与反代模式）；多副本 / 无状态水平扩展
  （link 是有状态的，需要会话粘滞或转接机制，见 design.md §15）；计费与账号中心；
  客户门户（`/` 只留占位）；widget 富媒体增强；ISV / 多租户计费。
