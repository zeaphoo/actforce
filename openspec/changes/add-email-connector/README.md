# add-email-connector

在 `actforce-core` 内落地客服邮箱通道：connector 框架、入站管道、出站 outbox/SMTP、
凭据加密与最小 REST。邮箱线程归并规则为**同收件箱同联系人一条活跃工单**，
静默超过 42 天（`thread_silence_minutes = 60480`）后开新工单。
