# Spec Delta

## Purpose

为频道与线程提供已读游标与未读数：游标按身份持久化，未读数由消息推导而不是计数器，
因此删除、重放、断线补齐都不会让未读漂移。

## ADDED Requirements

### Requirement: 已读游标

系统 SHALL 按 `(identity_id, scope_kind, scope_id)` 持久化已读游标，`scope_kind` MUST 为
`channel` 或 `thread`。游标 MUST 只前进；提交更早的位置 MUST 不改变已存值。
未提供 `last_message_id` 时，游标 MUST 设为该范围内最新消息的位置。

#### Scenario: 标记整个频道已读

- **WHEN** 身份 A 调用 `POST /api/channels/{id}/read` 且不带消息 id
- **THEN** 游标推进到该频道主时间线的最新消息，未读数归零

#### Scenario: 游标不回退

- **WHEN** 已读到消息 M5，随后提交 M2 作为游标
- **THEN** 存储的游标仍是 M5，未读数不变

#### Scenario: 跨范围游标被拒绝

- **WHEN** 用线程外的消息 id 标记该线程已读
- **THEN** 返回 400 `invalid_cursor`，游标不变

### Requirement: 未读数推导

未读数 MUST 由「比游标新、且不是本人发送」的消息数推导，MUST NOT 使用独立计数器。
未读数 MUST 同时覆盖频道主时间线与线程，并 MUST 按调用者的可见性过滤；
私有线程的未读数 MUST 只返回给其成员、owner 与管理员。

#### Scenario: 本人消息不计入

- **WHEN** 身份 A 在频道里发消息后再查询未读
- **THEN** 该消息不增加 A 的未读数

#### Scenario: 线程未读独立

- **WHEN** 某频道主时间线已读，但其线程有新消息
- **THEN** 频道未读为 0，该线程未读大于 0

#### Scenario: 私有线程不泄露

- **WHEN** 身份 B 不是私有线程成员
- **THEN** `GET /api/channels/unread` 不返回该线程的未读条目

### Requirement: 打开即已读

客户端打开频道或线程时 SHALL 在消息加载完成后标记已读；浏览期间到达的新消息
SHALL 自动推进游标。断线重连或增量同步完成后 SHALL 重新拉取未读数，
以服务端结果为准。

#### Scenario: 打开线程清空未读

- **WHEN** 用户打开有未读的线程且消息加载完成
- **THEN** 该线程未读归零，侧边栏与线程列表的徽标消失

#### Scenario: 浏览中收到新消息

- **WHEN** 用户正停留在某个频道，另一位成员发来消息
- **THEN** 消息直接显示，且该频道未读保持为 0
