# Spec Delta

## Purpose

定义 AI 会话的项目属性、默认回落、运行时工作目录集成与 UI 选择行为。会话仍归用户所有；项目仅作为
会话的本地用户文件目录上下文，与内部会话存储无关。

## ADDED Requirements

### Requirement: 会话目录、项目解析与默认回落

会话创建/更新请求 MUST 只接受目录 `cwd`，MUST NOT 接受 `project_id`。系统 SHALL 在 `conversations`
保存 `cwd` 与由后端解析的 `project_id`：`cwd` 已有当前用户项目时复用，不存在时 MUST 自动创建名称
为目录 basename 的用户项目并写入 `project_id`；未传目录/空值 MUST 使用用户默认项目（home）。
历史 `cwd/project_id` 为 `NULL` 的会话 MUST 可读并按默认项目解释（不做历史批量迁移）。
所有会话响应 MUST 返回 `cwd`、`project_id` 与 `project_name`。删除项目 MUST NOT 修改会话 `cwd`。

#### Scenario: 新会话默认项目

- **WHEN** 用户创建会话且请求未提供 `project_id`
- **THEN** 会话关联当前用户的默认项目，响应中包含默认项目 id 与名称

#### Scenario: 历史会话 null

- **WHEN** 读取变更前 `project_id = NULL` 的历史会话
- **THEN** 响应正常，有效项目解析为该用户的默认项目（根目录为用户本地根目录）

#### Scenario: 显式指定项目

- **WHEN** 用户创建会话并传入自己的项目 id
- **THEN** 会话 `project_id` 等于该项目 id，有效项目信息匹配该项目

#### Scenario: 按目录自动解析项目

- **WHEN** 用户创建会话传入 `{cwd: "/home/me/demo"}` 且尚无该项目
- **THEN** 系统自动创建名为 `demo` 的用户项目，会话响应 `cwd` 为规范化路径、`project_id` 为新项目 id、`project_name = "demo"`

#### Scenario: 删除项目不影响会话目录

- **WHEN** 用户删除一个被会话引用的项目
- **THEN** 会话仍存在且 `cwd` 不变，`project_id` 置空，后续仍可在原目录运行

### Requirement: 会话项目 API 更新与列表过滤

`POST /api/chat/conversations` SHALL 接受 `{title?, llm_model_id?, cwd?}`；`PATCH /api/chat/conversations/{id}`
SHALL 接受 `{cwd?}`（`null` 表示回到默认项目 home）。`GET /api/chat/conversations` SHALL 支持
`?project_id=` 过滤（按解析后的 `project_id` 分组）。目录切换 MUST NOT 因为会话正在运行而拒绝，
且 MUST NOT 中断当前运行。

#### Scenario: 切换会话项目

- **WHEN** 会话 PATCH `{cwd: "/home/me/other"}`
- **THEN** 返回更新后的会话，`cwd` 为新目录，`project_id`/`project_name` 为对应/自动创建的项目

#### Scenario: 运行中切换目录

- **WHEN** 会话正在运行，用户 PATCH `{cwd}`
- **THEN** 更新成功，不返回 409 或 busy；当前运行继续，下一轮使用新目录

#### Scenario: 清空目录回落到默认

- **WHEN** 用户 PATCH `{cwd: null}`
- **THEN** 会话 `cwd` 为用户默认项目 home，`project_id` 为默认项目

#### Scenario: 列表按项目过滤

- **WHEN** 客户端请求 `GET /api/chat/conversations?project_id={默认项目 id}`
- **THEN** 返回默认项目下的会话以及 `project_id = NULL` 且有效项目为默认项目的会话

### Requirement: 运行时工作目录与内部存储隔离

会话执行前系统 MUST 解析有效项目：有归属项目用其 `root_dir`，否则用用户默认项目 `root_dir`。
本轮工具 cwd MUST 为该 `root_dir`，并 MUST 将其加入 allowed roots；现有附件目录、disks 等 allowed
roots 继续保留。QuickPI session 状态 MUST 继续保存在 `<data_root>/agent`，会话附件 MUST 继续保存在
`<data_root>/files/chat/<conversation>`，两者 MUST NOT 被写入项目目录。`root_dir` 不存在或不是目录时
必须返回明确错误 `project_root_missing`，不得静默退回内部 workspace 执行。

#### Scenario: 项目会话的 cwd

- **WHEN** 项目 `root_dir = "/home/me/work/demo"` 的会话发送消息
- **THEN** 本轮工具 cwd 为 `/home/me/work/demo`，该目录在 allowed roots 中

#### Scenario: 默认项目会话的 cwd

- **WHEN** 历史 `project_id = NULL` 会话发送消息且用户默认项目根目录为 `$HOME`
- **THEN** 本轮工具 cwd 为 `$HOME`

#### Scenario: 内部状态不进项目目录

- **WHEN** 会话在项目目录中运行并写入文件
- **THEN** session jsonl 仍在数据目录的 agent/sessions 下，附件仍在原 chat 附件目录，项目目录只含用户文件/工具输出

#### Scenario: 项目目录缺失

- **WHEN** 项目 `root_dir` 被外部删除后该会话发送消息
- **THEN** 请求返回可读错误 `project_root_missing`，不落到内部 workspace 执行

### Requirement: 会话缓存失效与项目变更

QuickPI 会话缓存 MUST 将模型指纹与有效项目身份及规范化 `root_dir` 一起纳入重建条件。项目 `root_dir`
被修改后，后续执行 MUST 使用新目录并从历史重建会话上下文；`project_id` 切换或删除项目回落后同样
MUST 使后续执行使用新的有效目录。正在运行中的旧会话 MUST 允许按原 cwd 完成，不得被强制杀死。

#### Scenario: 修改项目目录后下轮生效

- **WHEN** 项目根目录从 A 修改为 B，随后向该项目会话发送新消息
- **THEN** 新一轮运行使用 B 作为 cwd，历史消息保留

#### Scenario: 切换会话项目后重建

- **WHEN** 会话从项目 A 切换到项目 B 后发送新消息
- **THEN** 会话缓存被重建，工具 cwd 为项目 B 的 root_dir

#### Scenario: 删除项目后回落

- **WHEN** 会话所属的非默认项目被删除，随后会话发送消息
- **THEN** 使用默认项目根目录运行

### Requirement: 会话项目 UI 选择、分组与延迟创建

AI 会话输入区下方项目选择器 SHALL 直接列出当前用户已有项目目录（名称 + `root_dir`）与「新项目（选择目录…）」。
选择已有项目或目录 MUST 将 `root_dir` 写入会话/草稿 `cwd`；选择「新项目」MUST 直接打开统一
`DirectoryPicker` 并回填目录；会话创建请求 MUST 只传 `cwd`，项目 id 由后端解析。侧边栏 AI 会话行
MUST 显示 `project_name` 并支持按 `project_id` 筛选/分组。点击 `+` MUST NOT 创建后端会话，只进入
新会话草稿 UI；第一次发送时才创建会话，创建成功后加入侧边栏并跳转真实会话；未发送离开不产生会话。

#### Scenario: 点击加号不创建会话

- **WHEN** 用户点击侧边栏 `+`
- **THEN** 只进入 `/chat` 新会话草稿 UI，不发送 `POST /api/chat/conversations`，侧边栏不新增会话

#### Scenario: 新会话先选目录再发送

- **WHEN** 用户在新会话草稿选择目录 `/home/me/demo`、输入文字并点击发送
- **THEN** 首次发送才 `POST /api/chat/conversations {cwd:"/home/me/demo", ...}`；响应包含解析的
  `project_id` 与 `project_name`；会话加入侧边栏并跳转 `/chat/ai/:id`

#### Scenario: 新项目直接选择目录

- **WHEN** 用户在项目选择器点击「新项目」并在 DirectoryPicker 选择 `/home/me/demo`
- **THEN** 草稿 `cwd` 立即设为该目录，无需先建项目；首次发送后后端按目录复用/创建项目并返回
  `project_id` 与 `project_name`

#### Scenario: 已有会话切换目录

- **WHEN** 用户在已有会话项目选择器选择另一个项目目录
- **THEN** 客户端 PATCH `{cwd}`，返回后更新会话 `cwd/project_id/project_name` 并刷新项目列表

#### Scenario: 按项目 id 分组

- **WHEN** 会话列表按项目分组/筛选
- **THEN** 使用会话响应的 `project_id` 与 `project_name` 分组显示，不依赖创建请求传 project_id

#### Scenario: 未发送离开

- **WHEN** 用户在新会话草稿输入文字后切换到其他会话或离开
- **THEN** 后端没有新增会话记录与空会话条目
