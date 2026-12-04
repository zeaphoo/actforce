# Tasks

## 1. 数据库与存储层

- [x] 1.1 新增 `0003_online_llm.up.sql` / `.down.sql`：创建 `llm_providers`、`llm_models`，为 `conversations` 增加 `llm_model_id`、唯一默认模型索引与查询索引；用 `sqlx migrate run` 在空库和现有库上验证，再执行 down 验证可回滚
- [x] 1.2 在 `database.rs` 的 SQLite 连接上启用 `foreign_keys`；用删除 provider 的测试验证模型级联删除、会话引用置空
- [x] 1.3 新增模型服务存储模块（provider/model row 类型、JSON 字段解析、成本完整性校验）；单测覆盖合法/非法记录与 JSON 往返
- [x] 1.4 实现 provider CRUD 存储函数（含名称大小写不敏感唯一、排序、启停）；单测覆盖重名、删除级联、列表顺序
- [x] 1.5 实现 model CRUD 存储函数（含 `(provider_id, model_id)` 唯一、成本四项、默认模型事务）；单测覆盖重复模型、跨 provider 同名、默认唯一、禁用默认清除
- [x] 1.6 实现 `get_conversation_llm_model` / `set_conversation_llm_model` 与创建会话时的模型快照；单测覆盖指定模型、默认模型、无模型、旧会话 `NULL`
- [x] 1.7 实现模型解析函数：会话模型 → 全局默认 → 第一个启用模型 → `LLM_*` → 错误；单测覆盖每条优先级与 provider/model 停用
- [x] 1.8 为解析结果实现运行配置 fingerprint（provider + model 运行字段）；单测证明 Base URL、密钥、模型参数变化会改变 fingerprint

## 2. 管理接口与密钥

- [x] 2.1 新增 `/api/llm/providers` 管理路由并接入管理员鉴权；测试匿名 401、普通用户 403、管理员 200
- [x] 2.2 实现 provider 列表/创建/修改/删除接口；测试名称重复 409、空 Base URL 400、不支持协议 400
- [x] 2.3 实现 API Key 三态更新与读取掩码（`api_key_set`、末四位）；测试缺省保持、空串清除、非空替换、响应与日志无明文
- [x] 2.4 实现 model 列表/创建/修改/删除/设默认/启停接口；测试重复模型 409、成本不完整 400、默认唯一、停用默认清除
- [x] 2.5 实现 provider 测试接口（`GET {base_url}/models`、认证头、超时、响应大小上限）；测试成功、401、超时、不可解析
- [x] 2.6 实现模型测试接口（最小聊天请求、超时）；测试成功、认证失败、上游错误、响应不泄露密钥
- [x] 2.7 实现模型发现与批量导入接口（过滤、全选、跳过已存在、条数上限）；测试新增、去重、上游异常不落库
- [x] 2.8 实现普通用户 `GET /api/llm/catalog`，只返回启用 provider 下的启用模型且不含连接信息；测试匿名 401、停用项隐藏、无密钥字段
- [x] 2.9 统一 `/api/llm/*` 的 4xx 错误体与前端可展示文案；测试校验失败、冲突、未找到、上游失败
- [x] 2.10 内置离线 provider 预设与 `GET /api/llm/provider-presets`；单测校验预设 id 唯一、协议受支持、Base URL 合法且不发起网络请求

## 3. 运行时与聊天 API

- [x] 3.1 扩展 `quickpi::ModelConfig`，从解析结果构造 api/model/base_url/key/headers/reasoning/input/context/max_tokens/compat；单测覆盖字段映射
- [x] 3.2 实现 QuickPI provider factory：`openai-completions`、`openai-responses`、`anthropic-messages`；单测断言每种协议生成对应 provider 与 model
- [ ] 3.3 给 `QuickPiSession` 增加 `model_fingerprint`，发送前比较并在变化时丢弃重建；测试切换模型、修改 provider、历史保留
- [x] 3.4 `chat.rs` 每轮发送改用模型解析器，移除直接读取 `LLM_*` 的路径，保留环境变量回退；测试数据库模型优先于环境变量
- [ ] 3.5 对 AgentCore 会话增加协议校验：非 `openai-completions` 返回明确错误；测试不发起上游请求
- [x] 3.6 扩展 `ConversationResponse` 的 `llm_model_id` / `effective_model_id` / `effective_model_name` / `model_fallback`；测试正常、回退、无模型三种响应
- [x] 3.7 `POST /api/chat/conversations` 接受可选 `llm_model_id`，校验启用后写入；测试指定模型、默认模型、无模型
- [x] 3.8 `PATCH /api/chat/conversations/{id}` 支持 JSON `llm_model_id`，保留 query title 兼容；测试更新成功、停用模型 409、运行中 409、越权 404
- [x] 3.9 会话列表与详情返回有效模型信息；测试旧会话 `NULL`、请求模型被删除、provider 停用后的回退标记

## 4. 系统管理模型页

- [x] 4.1 `AdminPage` 增加 `models` 分区、路由与导航项；测试 `/settings/admin/models` 可进入且非管理员不可见
- [x] 4.2 实现模型管理主从布局：左侧 provider 分组与模型行，右侧详情；验证 provider/model 数量、默认标记、`T` 标记、启停状态正确
- [x] 4.3 实现新增 provider 弹窗与 provider 详情编辑（名称、协议、Base URL、API Key、Headers）；测试创建后列表立即出现
- [x] 4.4 实现模型详情编辑（ID、显示名、能力、上下文、最大输出、成本、覆盖项、兼容配置）；测试保存后重新打开字段一致
- [x] 4.5 实现模型发现弹窗：加载、过滤、全选当前结果、跳过已存在、批量添加；测试只新增勾选且不重复
- [x] 4.6 实现 provider/model 测试按钮与结果提示（成功、HTTP 状态、耗时、失败原因）；测试失败不修改数据
- [x] 4.7 实现设默认、启停、删除与确认弹窗；测试默认唯一、停用默认清除、删除 provider 显示受影响模型数
- [x] 4.8 实现前端 `/api/llm/*` 客户端与统一错误处理；测试 409/400/403 显示可读提示
- [x] 4.9 补充模型管理的中英文文案与空状态；测试语言切换后无缺失 key
- [x] 4.10 新增 Provider 时展示离线预设选择器（搜索、常用 provider、自定义），选中后填入协议/Base URL/常用模型；烟测预设选中与保存后模型创建

## 5. 聊天会话模型选择

- [x] 5.1 新增模型目录客户端与缓存 hook，按 provider 分组返回启用模型；测试加载、空目录、失败重试
- [x] 5.2 在 Composer 底部增加模型选择器，显示当前生效模型并按 provider 分组；测试菜单分组、当前项勾选、停用项不出现
- [x] 5.3 已有会话切换模型时调用 `PATCH /api/chat/conversations/{id}` 并更新 thread store；测试切换后下一轮请求使用新模型
- [x] 5.4 新会话创建时提交所选模型（`llm_model_id`），没有选择时提交空值；测试创建请求体与返回值
- [x] 5.5 运行中禁用模型选择器，并阻止重复提交；测试生成期间菜单不可操作
- [x] 5.6 展示 `model_fallback`：生效模型与原选择不一致时显示回退提示；测试模型被停用/删除后的界面
- [x] 5.7 无模型状态：选择器显示未配置，发送返回可读错误；管理员可从提示跳转模型设置页
- [ ] 5.8 会话列表/标题区展示模型名称（可选但需稳定），测试旧会话不显示错误模型

## 6. 集成、文档与验收

- [x] 6.1 更新 `README.md` 与新增 `docs/online-llm-models.md`，说明 provider/model 配置、会话选择、环境变量回退与首版协议范围；按文档步骤实际配置一次
- [x] 6.2 运行 `cargo test -p actforce-core -p quickpi`，确认新增存储、解析、provider、会话 API 测试通过
- [x] 6.3 运行 `cd web && pnpm build` 与现有前端测试，确认 Chrome 84 基线构建通过
- [ ] 6.4 烟测管理员流程：新增 provider → 发现/添加模型 → 测试 → 设默认 → 普通用户目录可见
- [x] 6.5 烟测聊天流程：新会话选择模型 A → 发送 → 切换模型 B → 下一轮使用 B → 删除 B 后回退默认并提示
- [ ] 6.6 烟测兼容流程：清空数据库模型后仅用 `LLM_BASE_URL` / `LLM_API_KEY` / `LLM_MODEL` 仍可聊天
- [x] 6.7 安全检查：抓取 `/api/llm/providers`、`/api/llm/catalog`、错误响应与服务日志，确认无 API Key 明文
- [x] 6.8 运行 `openspec validate add-online-llm-models --strict`，确认 proposal、specs、design、tasks 全部通过

## 7. Workflow follow-up

- 完成实现与验收后，按项目评审要求归档该 OpenSpec change。
- 归档后确认 `openspec/specs/llm-providers/spec.md` 与 `openspec/specs/chat-model-selection/spec.md` 已生成。
