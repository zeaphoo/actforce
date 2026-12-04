# Spec Delta

## Purpose

让管理员在 ActForce 内注册、验证和维护在线大模型 provider 与模型，形成聊天模型选择器的唯一配置来源，同时保证密钥不会被读取接口泄露。

## ADDED Requirements

### Requirement: Provider 记录

系统 SHALL 在 `llm_providers` 表保存在线服务的名称、协议类型、Base URL、API Key、附加请求头、兼容配置、启停状态与排序。`name` MUST 大小写不敏感唯一；`base_url` MUST 非空；`api` MUST 属于系统支持的协议集合。

#### Scenario: 新增 provider

- **WHEN** 管理员提交名称 `openai`、协议 `openai-completions`、Base URL `https://api.openai.com/v1` 与 API Key
- **THEN** 创建成功，模型列表出现该 provider，API Key 不出现在响应中

#### Scenario: 名称重复

- **WHEN** 已存在 `openai`，管理员再创建 `OpenAI`
- **THEN** 返回 409，数据库不新增记录

#### Scenario: Base URL 缺失

- **WHEN** 管理员提交空 Base URL
- **THEN** 返回 400，不创建 provider

#### Scenario: 不支持的协议

- **WHEN** 管理员提交当前版本未实现的 `api` 值
- **THEN** 返回 400，不创建 provider

### Requirement: 模型记录

系统 SHALL 在 `llm_models` 表保存上游模型 ID、显示名、协议/Base URL 覆盖、推理能力、输入模态、上下文窗口、最大输出、成本、附加请求头、兼容配置、启停状态、默认标记与排序。`(provider_id, model_id)` MUST 唯一；成本四项 MUST 同时为空或同时有值。

#### Scenario: 新增模型

- **WHEN** 管理员在 `openai` 下添加 `gpt-4.1`
- **THEN** 该模型出现在 provider 下的模型列表，并可被设为默认

#### Scenario: 同一 provider 重复模型

- **WHEN** 同一 provider 下再次添加 `gpt-4.1`
- **THEN** 返回 409，数据库不新增记录

#### Scenario: 不同 provider 同名模型

- **WHEN** provider A 与 provider B 都添加 `gpt-4.1`
- **THEN** 两条记录都允许存在

#### Scenario: 成本不完整

- **WHEN** 管理员只填写输入成本，未填写输出、缓存读、缓存写
- **THEN** 返回 400，不保存该模型

### Requirement: 离线 Provider 预设

系统 SHALL 内置一组常用在线 provider 预设，包含名称、协议、Base URL 与常用模型。预设 MUST 编译在应用内，读取预设 MUST NOT 发起任何网络请求或访问第三方目录服务。选择预设后，系统 SHALL 用预设值填充新增 provider 表单，并保留所有字段可编辑；保存时仍执行正常的 provider/model 校验。

#### Scenario: 打开新增 Provider

- **WHEN** 管理员点击新增 provider
- **THEN** 立即看到内置预设列表与自定义 Provider 选项，不等待网络请求

#### Scenario: 选择预设

- **WHEN** 管理员选择 DeepSeek
- **THEN** 表单填入 DeepSeek 的协议、Base URL 与常用模型，管理员只需补充 API Key 并可修改任意字段

#### Scenario: 自定义 Provider

- **WHEN** 管理员选择自定义 Provider
- **THEN** 表单保持空白，由管理员手填协议与 Base URL

#### Scenario: 不访问第三方目录

- **WHEN** 管理员打开或使用预设列表
- **THEN** 服务端与浏览器都不请求 models.dev 或其他外部目录

### Requirement: 密钥保护

所有 provider 读取接口 MUST NOT 返回 API Key 明文。详情 SHALL 返回 `api_key_set` 与可选末四位提示。更新 MUST 支持三态：字段缺省表示保持原值，空字符串表示清除，非空字符串表示替换。服务端 MUST NOT 在日志、错误响应或模型目录中输出 API Key。

#### Scenario: 读取 provider

- **WHEN** 管理员读取已配置 API Key 的 provider
- **THEN** 响应包含 `api_key_set: true`，不包含 `api_key`

#### Scenario: 保持密钥

- **WHEN** 管理员只修改 Base URL，不提交 `api_key`
- **THEN** 原 API Key 保持不变

#### Scenario: 清除密钥

- **WHEN** 管理员提交 `api_key: ""`
- **THEN** 密钥被清除，`api_key_set` 变为 `false`

#### Scenario: 替换密钥

- **WHEN** 管理员提交新的非空 `api_key`
- **THEN** 新密钥生效，响应仍不返回明文

### Requirement: 管理权限

provider/model 的创建、修改、删除、测试、发现与设默认接口 MUST 仅允许 `admin` 角色调用。已认证普通用户 SHALL 能读取启用中的模型目录；匿名用户 MUST 被拒绝。

#### Scenario: 普通用户写入

- **WHEN** 普通用户调用新增 provider 接口
- **THEN** 返回 403，不产生修改

#### Scenario: 普通用户读取目录

- **WHEN** 已登录普通用户请求模型目录
- **THEN** 返回 200，且只包含启用的 provider 与模型

#### Scenario: 匿名读取目录

- **WHEN** 未登录请求模型目录
- **THEN** 返回 401

### Requirement: 连接验证

系统 SHALL 提供 provider 级与模型级测试。provider 测试 MUST 请求 `{base_url}/models` 并应用认证头；模型测试 MUST 发起一次最小聊天请求。测试 MUST 有超时与响应大小上限，并返回可读的成功或失败原因。

#### Scenario: Provider 测试成功

- **WHEN** 管理员测试可访问且凭证正确的 provider
- **THEN** 返回成功、HTTP 状态与耗时

#### Scenario: Provider 测试失败

- **WHEN** Base URL 不可达或凭证错误
- **THEN** 返回失败与可读错误，不修改数据库

#### Scenario: 模型测试

- **WHEN** 管理员测试已启用模型
- **THEN** 使用该模型发起一次最小请求，并返回成功或失败原因

### Requirement: 模型发现

系统 SHALL 支持从 provider 的 `GET {base_url}/models` 发现模型，并允许勾选后批量添加。已存在的 `(provider_id, model_id)` MUST 被跳过而不是重复插入；发现结果 MUST 限制条数与响应大小。

#### Scenario: 发现并添加

- **WHEN** provider 返回三个模型，管理员勾选两个
- **THEN** 只新增两个模型，列表立即可见

#### Scenario: 跳过已存在

- **WHEN** 发现结果包含已添加的模型
- **THEN** 该模型被标记为已存在，不重复插入

#### Scenario: 上游返回异常

- **WHEN** `/models` 返回非 2xx 或无法解析
- **THEN** 返回可读错误，不新增任何模型

### Requirement: 默认与启停

系统 SHALL 保证全局最多一个 `is_default = 1` 的模型，且默认模型及其 provider MUST 处于启用状态。禁用或删除默认模型时 MUST 清除默认标记；删除 provider MUST 级联删除其模型。

#### Scenario: 设默认

- **WHEN** 管理员把模型 B 设为默认
- **THEN** 模型 B 成为唯一默认，原默认模型被取消

#### Scenario: 禁用默认模型

- **WHEN** 管理员禁用当前默认模型
- **THEN** 默认标记被清除，不会留下禁用的默认模型

#### Scenario: 删除默认模型

- **WHEN** 管理员删除当前默认模型
- **THEN** 模型被删除，默认标记为空

#### Scenario: 删除 provider

- **WHEN** 管理员删除含多个模型的 provider
- **THEN** 这些模型一并删除，相关会话的模型引用被置空
