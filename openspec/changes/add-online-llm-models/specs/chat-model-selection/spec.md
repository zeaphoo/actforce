# Spec Delta

## Purpose

让每个聊天会话保留自己的在线模型选择，并在聊天输入区提供按 provider 分组的模型选择器；运行时按会话模型解析，模型不可用时给出明确回退结果。

## ADDED Requirements

### Requirement: 会话模型持久化

系统 SHALL 在 `conversations` 保存可空的 `llm_model_id`，引用 `llm_models.id`。新会话 MUST 在创建时记录当前选择的模型；未指定时记录当前全局默认模型；没有默认模型时保持 `NULL`。旧会话的 `NULL` MUST 继续可读。

#### Scenario: 新会话选择模型

- **WHEN** 用户选择模型 B 后发送第一条消息创建会话
- **THEN** 新会话的 `llm_model_id` 为模型 B

#### Scenario: 新会话使用默认模型

- **WHEN** 用户未选择模型且存在全局默认模型 A
- **THEN** 新会话的 `llm_model_id` 为模型 A

#### Scenario: 没有默认模型

- **WHEN** 用户未选择模型且没有全局默认模型
- **THEN** 会话创建成功，`llm_model_id` 为 `NULL`

#### Scenario: 旧会话兼容

- **WHEN** 读取变更前创建的会话
- **THEN** 响应正常，`llm_model_id` 为 `NULL`，不报错

### Requirement: 用户模型目录

系统 SHALL 提供已认证用户可读的模型目录，按 provider 分组返回启用中的模型。目录 MUST 包含模型内部 ID、上游模型 ID、显示名、provider 名、上下文窗口、能力与默认标记，MUST NOT 包含 Base URL 中的凭证、API Key 或请求头。

#### Scenario: 读取目录

- **WHEN** 用户打开聊天页
- **THEN** 获得按 provider 分组的启用模型列表

#### Scenario: 隐藏停用项

- **WHEN** provider 或模型被禁用
- **THEN** 该 provider 或模型不出现在目录中

#### Scenario: 不泄露连接信息

- **WHEN** 任意已认证用户读取目录
- **THEN** 响应不包含 API Key、认证头或完整 provider 配置

### Requirement: 模型选择器

聊天输入区 SHALL 提供模型选择器，显示当前会话的有效模型，并按 provider 分组列出可选模型。任务运行中 MUST 禁止切换模型。新建但尚未落库的会话 SHALL 允许先选择模型，并在首次创建会话时提交。

#### Scenario: 切换已有会话模型

- **WHEN** 会话未运行，用户从模型 A 切换到模型 B
- **THEN** 会话模型更新为 B，下一轮请求使用 B

#### Scenario: 新建会话前选择

- **WHEN** 用户尚未创建会话，在输入区选择模型 B
- **THEN** 首次发送时创建的会话记录模型 B

#### Scenario: 运行中禁止切换

- **WHEN** 会话正在生成回复
- **THEN** 模型选择器被禁用，提交切换不会生效

#### Scenario: 无可用模型

- **WHEN** 目录为空
- **THEN** 选择器显示未配置状态，不提供虚假模型项

### Requirement: 会话模型更新

系统 SHALL 允许更新会话的 `llm_model_id`。更新 MUST 校验模型存在、启用且其 provider 启用；不满足时 MUST 返回可读的 4xx，且不修改会话。更新 MUST 只在下一轮请求生效，不得中断正在运行的生成。

#### Scenario: 更新成功

- **WHEN** 用户选择启用中的模型 B
- **THEN** 返回更新后的会话，`llm_model_id` 为 B

#### Scenario: 选择停用模型

- **WHEN** 用户提交已停用的模型
- **THEN** 返回 409，会话保持原模型

#### Scenario: 运行中提交

- **WHEN** 会话正在运行且客户端提交模型更新
- **THEN** 返回 409，当前生成不受影响

### Requirement: 运行时解析

每轮聊天开始前，系统 SHALL 按以下顺序解析模型：会话 `llm_model_id`、全局默认模型、第一个启用的模型、`LLM_*` 环境变量回退。解析结果 MUST 同时得到 provider 连接信息、协议类型与模型参数；全部缺失时 MUST 返回明确错误，不得静默使用空模型。

#### Scenario: 使用会话模型

- **WHEN** 会话模型 B 启用且其 provider 启用
- **THEN** 本轮请求使用 B 的 provider 与参数

#### Scenario: 会话模型已删除

- **WHEN** 会话的模型记录已删除，存在全局默认模型 A
- **THEN** 本轮使用 A，并在会话响应中标记发生了回退

#### Scenario: 回退环境变量

- **WHEN** 数据库没有可用模型，但存在 `LLM_BASE_URL` 与 `LLM_MODEL`
- **THEN** 本轮使用环境变量配置，行为与变更前一致

#### Scenario: 无模型可用

- **WHEN** 数据库与环境变量都没有可用模型
- **THEN** 请求返回可读错误，不发起上游请求

### Requirement: 不可用回退可见

当会话选择的模型或其 provider 被停用、删除时，系统 SHALL 在会话响应中同时返回请求模型与实际生效模型；前端 MUST 显示实际生效模型，并提示原选择已不可用。不得在用户不知情的情况下静默切换。

#### Scenario: 模型被停用

- **WHEN** 会话选择模型 B，管理员停用 B
- **THEN** 会话响应包含请求模型 B 与生效模型 A，选择器显示 A 并给出回退提示

#### Scenario: 无回退目标

- **WHEN** 会话模型不可用且没有默认或环境变量回退
- **THEN** 选择器显示不可用状态，发送时返回明确错误

### Requirement: 会话缓存失效

QuickPI 会话缓存 MUST 记录其创建时使用的模型与配置版本。解析出的模型、provider 连接信息或模型参数发生变化时，系统 MUST 在下一轮开始前丢弃旧会话并按 SQLite 历史重建；会话消息与工具状态 MUST 不丢失。

#### Scenario: 切换模型后重建

- **WHEN** 会话从模型 A 切换到模型 B 后发送消息
- **THEN** 旧 QuickPI 会话被丢弃，以历史重建并使用 B

#### Scenario: Provider 配置更新

- **WHEN** 管理员修改会话所用 provider 的 Base URL 或密钥
- **THEN** 下一次发送前重建会话，使用新配置

#### Scenario: 历史保留

- **WHEN** 因模型变化重建会话
- **THEN** 之前的用户与助手消息仍从 SQLite 加载，聊天记录不丢失
