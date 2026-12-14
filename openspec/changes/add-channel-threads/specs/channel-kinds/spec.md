# Spec Delta

## Purpose

把「频道类型」从枚举值升级为能力声明：每种类型声明自己是否接受频道消息、是否允许线程、
有哪些专属设置、以什么形式展现。服务端 MUST 下发这份元数据，客户端 MUST 据此渲染，
不得在客户端硬编码类型分支。

## ADDED Requirements

### Requirement: 能力声明

系统 SHALL 为每种频道类型声明四项能力：频道消息策略、线程策略、设置规格、展现形式。
能力 MUST 由服务端在创建、读取与元数据接口中提供。未知类型 MUST 被拒绝。

#### Scenario: 读取能力

- **WHEN** 请求 `GET /api/channel-kinds`
- **THEN** 返回全部受支持类型及其四项能力

#### Scenario: 频道详情携带能力

- **WHEN** 请求 `GET /api/channels/{id}`
- **THEN** 响应包含该频道的 `capabilities`，客户端无需再查表

#### Scenario: 未知类型

- **WHEN** 创建频道时提交未支持的 `kind`
- **THEN** 返回 400 `invalid_kind`，不写记录

### Requirement: 频道消息策略

频道消息策略 MUST 为 `allowed` / `threads_only` / `forbidden` 之一。

- `allowed`：可以直接向主时间线发消息；
- `threads_only`：主时间线 MUST NOT 接受消息，发消息 MUST 返回 400 `use_thread_endpoint`；
- `forbidden`：MUST 拒绝任何消息，返回 400 `not_a_message_channel`。

#### Scenario: 文字频道允许

- **WHEN** 向 `kind = chat` 的频道发消息
- **THEN** 消息写入主时间线

#### Scenario: 论坛只允许线程

- **WHEN** 向 `kind = forum` 的频道主时间线发消息
- **THEN** 返回 400 `use_thread_endpoint`，不写消息

#### Scenario: 分类不接受消息

- **WHEN** 向 `kind = category` 的频道发消息
- **THEN** 返回 400 `not_a_message_channel`

#### Scenario: 语音不接受频道消息

- **WHEN** 向 `kind = voice` 的频道主时间线发消息
- **THEN** 返回 400 `not_a_message_channel`

### Requirement: 线程策略

线程能力 MUST 以数组表示，元素取自 `public` / `private` / `posts`，顺序无关；
空数组 MUST 表示该类型不支持线程。

- `public`：任何频道可见者可创建公开线程；
- `private`：可创建私有线程；
- `posts`：线程以「内容单元」形式创建（可带标题），主时间线不展示消息。

#### Scenario: 私聊不允许线程

- **WHEN** 向 `kind = dm` 的频道创建线程
- **THEN** 返回 400 `threads_not_supported`

#### Scenario: 文字频道允许公开与私有

- **WHEN** 向 `kind = chat` 的频道创建线程
- **THEN** 公开与私有线程都可创建

#### Scenario: 论坛以帖子形式创建

- **WHEN** 向 `kind = forum` 的频道创建线程并带 `name`
- **THEN** 线程创建成功，`name` 被保存，主时间线仍为空

### Requirement: 设置规格

频道设置 MUST 存储于 `channels.settings`（JSON），并 MUST 按类型校验。
未知字段 MUST 导致 400 `invalid_settings`。设置只增不删：新增字段 MUST 有默认值，
删除字段 MUST 通过迁移完成。

#### Scenario: 合法设置

- **WHEN** 为 `kind = chat` 提交 `{"topic":"产品讨论","slowmode_secs":30}`
- **THEN** 保存成功，读取时原样返回

#### Scenario: 未知字段

- **WHEN** 为 `kind = chat` 提交 `{"slow_mode":30}`（拼写错误）
- **THEN** 返回 400 `invalid_settings` 并指出字段，不写记录

#### Scenario: 类型专属设置

- **WHEN** 为 `kind = voice` 提交 `{"bitrate":64000,"user_limit":10}`
- **THEN** 保存成功

#### Scenario: 跨类型设置被拒绝

- **WHEN** 为 `kind = voice` 提交 `{"slowmode_secs":30}`
- **THEN** 返回 400 `invalid_settings`

### Requirement: 展现形式

展现形式 MUST 为 `timeline` / `thread_list` / `gallery` / `voice_room` / `stage` / `grouping`
之一，并 MUST 随能力一起下发。客户端 MUST 依据该字段选择视图。

#### Scenario: 论坛渲染帖子列表

- **WHEN** 频道 `kind = forum`
- **THEN** 能力中 `presentation = thread_list`，客户端渲染帖子列表而非时间线

#### Scenario: 语音渲染房间

- **WHEN** 频道 `kind = voice`
- **THEN** 能力中 `presentation = voice_room`，客户端渲染语音房间

### Requirement: 内置类型矩阵

系统 SHALL 为内置类型提供固定的能力矩阵，且 MUST 由测试逐项断言：
时间线类（`chat` / `announcement` / `dm` / `group_dm`）允许频道消息；
仅线程类（`forum` / `media` / `support`）只允许线程；
禁止消息类（`voice` / `stage` / `category`）不接受任何消息与线程。

#### Scenario: 时间线类

- **WHEN** 读取 `chat` / `announcement` / `dm` / `group_dm` 的能力
- **THEN** `channel_messages = allowed`、`presentation = timeline`，且 `dm` / `group_dm` 的 `threads` 为空数组

#### Scenario: 仅线程类

- **WHEN** 读取 `forum` / `media` / `support` 的能力
- **THEN** `channel_messages = threads_only`、`threads` 包含 `posts`；`forum` 与 `support` 为 `thread_list`，`media` 为 `gallery`

#### Scenario: 禁止消息类

- **WHEN** 读取 `voice` / `stage` / `category` 的能力
- **THEN** `channel_messages = forbidden`、`threads` 为空数组

#### Scenario: 文字频道支持私有线程

- **WHEN** 读取 `chat` 的能力
- **THEN** `threads` 同时包含 `public` 与 `private`

### Requirement: 类型命名与迁移

频道类型的 `chat` MUST 表示「一条连续消息流」，MUST NOT 暗示内容类型限制：
该类型 MUST 允许图片、视频、文件与嵌入卡片。存量 `kind = 'text'` MUST 被迁移为 `chat`，
过渡期解析 MUST 同时接受 `text` 且写入时一律存 `chat`。

#### Scenario: 聊天频道可发附件

- **WHEN** 向 `kind = chat` 的频道发送带图片附件的消息
- **THEN** 消息创建成功，附件元数据原样返回

#### Scenario: 旧值迁移

- **WHEN** 升级前存在 `kind = 'text'` 的频道
- **THEN** 迁移后该频道 `kind = 'chat'`，历史消息与频道设置不变

#### Scenario: 过渡期兼容

- **WHEN** 旧客户端以 `kind = "text"` 创建频道
- **THEN** 创建成功，落库为 `chat`，响应返回 `chat`

### Requirement: 兼容既有行为

`chat` / `dm` / `group_dm` MUST 继续允许频道消息；`category` MUST 继续拒绝消息。
既有客户端不读取 `capabilities` 时，行为 MUST NOT 改变。

#### Scenario: 旧客户端不受影响

- **WHEN** 客户端只调用 `GET /api/channels` 与消息接口、忽略 `capabilities`
- **THEN** 文字频道与私聊的收发行为与升级前一致
