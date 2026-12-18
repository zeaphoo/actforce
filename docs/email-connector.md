# Email connector（邮箱连接器）

一个邮箱账号（IMAP 收 + SMTP 发）是一个**全局连接器**（凭证只存一份），通过
`channel_connectors` 绑定到一个或多个频道。一个账号只能有一个连接器
（`(provider, account_key)` 唯一），多个频道复用同一个 `connector.id`；
入站暂时归最早绑定的频道。

代码：`crates/actforce-core/src/channels/support/connectors/email/`；
线程归并规则见 [support-channels.md](support-channels.md)（同联系人 + 42 天静默窗口）。

## 配置

`POST /api/connectors`（全局凭证），然后 `POST /api/channels/{channel_id}/connectors {"connector_id": "…"}` 绑定：

```jsonc
{
  "provider": "email",
  "display_name": "客服邮箱",
  "config": {
    "imap_host": "imap.example.com",
    "imap_port": 993,            // 默认 993
    "imap_tls": "implicit",      // implicit（默认）| starttls；不允许明文
    "smtp_host": "smtp.example.com",
    "smtp_port": 587,            // 默认 587
    "smtp_tls": "starttls",      // starttls（默认）| implicit
    "username": "support@example.com",
    "from_address": "support@example.com",   // 必须是该账号允许的发件地址
    "poll_interval_secs": 30,    // 最小 10
    "mailbox": "INBOX"
  },
  "secrets": {
    "imap_password": "…",
    "smtp_password": "…"
  }
}
```

- `secrets` 以 XChaCha20-Poly1305 加密落库（AAD 绑定 `connector_id`），API 永远只回 `***`；
- 更新时按字段覆盖：`PATCH … {"secrets":{"imap_password":"新密码"}}`，`null` 删除某个键；
- 密钥来源：`ACTFORCE_SECRET_KEY`（base64，32 字节）→ `<data_root>/secrets.key`（首次自动生成，0600）。

## 常用配置示例

| 邮箱 | IMAP | SMTP |
|---|---|---|
| Gmail / Workspace | `imap.gmail.com:993` implicit | `smtp.gmail.com:587` starttls + 应用专用密码 |
| 腾讯企业邮 | `imap.exmail.qq.com:993` implicit | `smtp.exmail.qq.com:465` implicit（或 587 starttls） |
| 阿里企业邮 | `imap.qiye.aliyun.com:993` | `smtp.qiye.aliyun.com:465` |
| 自建 Postfix/Dovecot | `imap.<domain>:993` | `smtp.<domain>:587` |

密码优先用「应用专用密码 / 授权码」，不要用网页登录密码。

## 行为

| 事件 | 行为 |
|---|---|
| 新邮件 | 30s 轮询（`UID FETCH … BODY.PEEK[]`，不置已读，单轮 ≤50 封） |
| 同一联系人再次来信 | 复用同一工单（42 天窗口内），见 `docs/support-channels.md` |
| 直接回复旧邮件（`In-Reply-To` 命中） | 归回原工单并重开，不受窗口限制 |
| 自动回复 / 退信 / 群发 / 自发 / 空邮件 | 丢弃，不建单 |
| 工单里的回复（AI agent 或人） | 入 `outbox` → SMTP 发出；`Message-ID` 由本地消息 id 派生，`In-Reply-To` 指向客户最近一封 |
| 发信失败 | 退避重试 `5s→15s→60s→5m→30m→2h→6h`，10 次或 24h 后 `dead`，可在工单里看到失败 |
| 进程在发送中崩溃 | `locked_at` 超过 5 分钟由回收任务重新排队 |

## 发信信誉（必须由用户配置）

本实现**不做 DKIM 签名**。请使用企业邮箱或邮件中继，并配置：

- SPF：`v=spf1 include:<你的邮件服务商> -all`
- DKIM：由邮件服务商提供（Gmail/腾讯企业邮等默认可用）
- 发件地址（`from_address`）必须与 SPF/DKIM 的域一致，否则会被判为伪造。

## 排查

| 现象 | 原因 |
|---|---|
| `invalid_config` | 必填项缺失、端口为 0、用了明文 TLS，或 `from_address` 不是合法地址 |
| 收不到新邮件 | IMAP 主机/端口/TLS 模式错；用「测试连接」验证 IMAP 登录 + SELECT 邮箱 |
| 邮件重复入库 | 服务器 `UIDVALIDITY` 变化触发了重扫；`external_id` 幂等会去重，正常情况只会看到一次 |
| 回复发不出去 | 看工单里 outbox 的 `last_error`（已脱敏）；常见是 SMTP 认证失败或 `from_address` 不被允许 |
| `mailbox_already_bound` | 同一邮箱在同一方向已有一个连接器；复用请绑定到频道，或分别建收件/发件两个连接器 |
| `outbound_connector_exists` / `outbound_connector_required` | 客服频道有且只有一个发件邮箱：换发件人用 `replace: true`，不能解绑/删除最后一个发件邮箱 |
| `inbound_connector_required` | 客服频道至少保留一个收件邮箱 |

## 尚未实现

- 出站附件（会显式报错，不会静默丢弃）
- `Auto-Submitted` 之外的自动回复策略（AI 是否回复由 agent 侧决定）
- DKIM、退信自动处置、发信配额、IMAP IDLE、多邮箱别名合并
