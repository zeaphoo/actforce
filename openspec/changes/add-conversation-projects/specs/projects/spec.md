# Spec Delta

## Purpose

定义用户私有的项目实体：项目主目录是用户本地可读写的文件目录，与内部会话/附件存储无关；每个用户有
一个默认项目，位于用户本地根目录，名称默认取目录名。项目不共享，所有接口按当前用户归属过滤。

## ADDED Requirements

### Requirement: 项目实体与用户归属

系统 SHALL 在 `projects` 表保存项目：`id`、`owner_identity_id`、`name`、`root_dir`、`is_default`、
`created_at`、`updated_at`。项目 MUST 归属于创建它的当前认证用户；所有项目查询、详情、修改、删除
MUST 按当前用户身份过滤，其他用户请求该项目 MUST 返回 404。项目 MUST NOT 提供共享、成员或工作区
可见范围。管理员默认 MUST NOT 跨用户读取项目。

#### Scenario: 创建自己的项目

- **WHEN** 已认证用户提交 `POST /api/projects`，`root_dir` 为已存在的本地目录
- **THEN** 返回 200，项目归属当前用户，后续仅该用户的项目列表可见

#### Scenario: 读取其他用户项目

- **WHEN** 用户 B 请求用户 A 的项目详情、修改或删除
- **THEN** 返回 404 `not_found`，响应不包含用户 A 的项目路径

#### Scenario: 项目不共享

- **WHEN** 用户 B 读取 `GET /api/projects`
- **THEN** 结果只包含用户 B 自己的项目，不包含用户 A 的项目

### Requirement: 默认项目与默认名称

每个用户 SHALL 拥有且仅拥有一个 `is_default = 1` 的默认项目。首次需要时系统 MUST 懒创建默认项目：
`root_dir` 为用户本地根目录（`HOME`，缺失时 `USERPROFILE`），`name` 为 `root_dir` 的 basename
（文件系统根则使用根路径本身）。默认项目 MUST NOT 被删除。项目创建/修改时 `name` 为空 MUST 默认
取 `root_dir` 的 basename。

#### Scenario: 首次访问生成默认项目

- **WHEN** 用户首次读取项目列表或创建未指定项目的会话
- **THEN** 系统创建该用户的默认项目，`root_dir` 等于用户本地根目录，`name` 等于其目录名

#### Scenario: 项目名称默认取目录名

- **WHEN** 用户提交 `POST /api/projects {root_dir: "/home/me/repo"}` 且未提供 `name` 或 `name` 为空
- **THEN** 项目名称为 `repo`

#### Scenario: 默认项目不可删除

- **WHEN** 用户请求 `DELETE /api/projects/{默认项目 id}`
- **THEN** 返回 409 `default_project_required`，默认项目与外键引用保持不变

#### Scenario: 每个用户最多一个默认项目

- **WHEN** 并发或重复触发默认项目懒创建
- **THEN** 数据库中该用户最多存在一个 `is_default = 1` 的项目（由部分唯一索引保证）

### Requirement: 项目主目录语义与校验

`root_dir` MUST 是后端进程所在机器上存在且可访问的绝对目录路径，规范化后保存。它 MUST 是用户文件
目录，会话 Agent 可在其中读写文件；它 MUST NOT 指代或混用 `ACTFORCE_DATA_ROOT`、QuickPI session
状态目录、chat 附件目录或内部会话 workspace 目录。创建/更新项目时 MUST 校验路径存在且为目录，
不满足返回 400 `invalid_project_root`。同一用户的 `root_dir` MUST 唯一，重复返回 409
`project_root_exists`。不同用户可使用相同路径而互不影响。修改 `root_dir` MUST NOT 检查项目内是否
有运行中的会话。

#### Scenario: 目录不存在被拒绝

- **WHEN** 用户提交 `root_dir` 为不存在的路径或普通文件路径
- **THEN** 返回 400 `invalid_project_root`，不创建或修改项目

#### Scenario: 同一用户重复根目录

- **WHEN** 用户已有 `root_dir = "/home/me/repo"` 的项目，再创建同目录项目
- **THEN** 返回 409 `project_root_exists`

#### Scenario: 不同用户相同路径

- **WHEN** 用户 A 与用户 B 各自创建 `root_dir = "/home/me/repo"` 的项目
- **THEN** 两个项目均创建成功且各自只对自己可见

#### Scenario: 修改目录不检查运行中会话

- **WHEN** 项目的某个会话正在运行，用户 PATCH 该项目 `root_dir` 为另一个有效目录
- **THEN** 请求成功更新路径，不返回 busy 错误；后续新执行使用新目录

#### Scenario: 项目路径与内部存储解耦

- **WHEN** 项目 `root_dir` 设置为用户目录后发起会话
- **THEN** SQLite session 状态仍写入数据目录，附件仍写入原附件目录，项目目录只作为用户可读写文件目录

### Requirement: 项目 REST 契约

系统 SHALL 提供以下需要登录认证的接口：`GET /api/projects`、`POST /api/projects`、
`GET /api/projects/{id}`、`PATCH /api/projects/{id}`、`DELETE /api/projects/{id}`。创建接受
`{root_dir, name?}`；修改接受 `{name?, root_dir?}`，字段缺省保持原值；列表 MUST 默认项目在前，
其余按更新时间/创建时间倒序。错误 MUST 使用稳定错误码与可读消息。

#### Scenario: 修改项目名称

- **WHEN** 用户 PATCH `{name: "前端项目"}`
- **THEN** 名称更新，`root_dir` 保持不变，响应返回更新后的项目

#### Scenario: 修改默认项目目录

- **WHEN** 用户 PATCH 默认项目的 `root_dir` 为另一个有效目录
- **THEN** 默认项目根目录更新，`is_default` 保持为 true

#### Scenario: 未认证请求

- **WHEN** 不带有效登录凭据请求项目接口
- **THEN** 返回 401，不返回任何项目路径

### Requirement: 删除项目与回落

删除非默认项目 SHALL 只删除项目配置，MUST NOT 删除任何磁盘文件或会话记录。引用被删除项目的会话
MUST 通过外键置空或显式更新回落到默认项目，对外表现为使用默认项目根目录；默认项目 MUST 拒绝删除。
项目删除 MUST 清理或更新相关缓存/会话 fingerprint，使后续执行不继续使用已删除项目的目录。

#### Scenario: 删除自定义项目保留文件与会话

- **WHEN** 用户删除一个被若干会话引用的非默认项目
- **THEN** 项目记录删除，磁盘目录仍存在，会话仍存在且解析到默认项目

#### Scenario: 删除后默认项目仍可用

- **WHEN** 删除自定义项目后读取项目列表
- **THEN** 默认项目仍在列表首位并可继续用于会话
