# Spec Delta

## Purpose

定义 ActForce 按 pi-star 当前版本新交互重做的模型配置体验：已连接服务概览、统一三路径添加流程
（三区块/固定工具栏/Show all）、区域化推荐与搜索、连接即用编排、模型列表后台刷新/缓存/实时元数据、
provider 用量摘要、本地运行时探测与连接、自定义端点渐进披露、空状态引导、服务端管理接口以及
界面/可访问性约束。

## ADDED Requirements

### Requirement: 已连接服务概览与高级编辑

Models 设置默认视图 SHALL 以紧凑自适应网格显示已连接模型服务卡片，每张卡片包含图标、名称、接入
类型（订阅 / API Key / 本地 / 自定义）、认证方式、状态（可用 / 已停用 / 无启用模型 / 需要重新
登录）、已启用模型数与总模型数、独立一行的默认模型信息（若持有）以及「管理」入口。卡片 MUST NOT
显示每张卡的启用全部开关（模型启停由「管理」详情逐项编辑）；0 个启用模型 MUST 显示为已停用状态。
概览 MUST NOT 在没有服务时留下空白主界面；已有高级树形编辑能力 MUST 保留且一步可达。

#### Scenario: 默认打开已连接概览
- **WHEN** 管理员从设置侧栏或导航打开 `/settings/admin/models` 且已有一个以上模型服务
- **THEN** 首屏 MUST 显示已连接服务卡片而非默认树形编辑器；打开面板 MUST 直接渲染当前缓存/数据库
  数据，不发起也不等待 provider 模型列表网络刷新

#### Scenario: 默认模型服务排序
- **WHEN** 一个 provider 持有当前全局默认模型，其他 provider 没有
- **THEN** 持有默认模型的卡片 MUST 排在最前，其余按当前地区推荐优先级再按本地化名称排序

#### Scenario: 概览卡片内容与状态
- **WHEN** 某服务已连接且启用模型数为 0
- **THEN** 卡片 MUST 显示已停用状态文字、模型计数、默认模型独立行（若适用）和「管理」，且 MUST NOT
  渲染行内启用全部开关

#### Scenario: 高级编辑入口位置
- **WHEN** 管理员查看已连接服务标题区
- **THEN** 「高级编辑」按钮 MUST 紧随「已连接服务」标题，区域选择与「添加服务」位于右侧控制区；
  点击高级编辑 MUST 打开完整原树形编辑器

#### Scenario: 空概览直接添加入口
- **WHEN** 数据库没有任何模型 provider
- **THEN** 概览区域 MUST 直接呈现「推荐 / 本地 / 自定义」添加入口，不需先点击一次「添加服务」

#### Scenario: 高级编辑完整保留
- **WHEN** 管理员选择「高级编辑」并打开一个 provider 或模型详情
- **THEN** 原有 provider/model 增删改、模型上下文字段、成本、headers/compat、thinking 映射、
  批量启停、测试、内置目录导入/填充、上游发现与设默认能力 MUST 保持可用且语义不变

### Requirement: 统一添加模型服务流程

系统 SHALL 在 Models 面板内提供单一的「添加模型服务」视图，包含「推荐」「本地」「自定义」三条
路径，并以它取代原 `AddProviderModal` 弹窗选择器。流程 MUST 由 `choose → auth（按需）→ connecting
→ done | error` 组成；返回 MUST 逐级回退且保留本次搜索词、地区偏好、滚动位置与展开状态（仅内存，
不持久化）；MUST NOT 使用叠加在设置面板之上的 provider 选择弹窗。添加视图 MUST 在同一固定工具栏
中放置分段切换与搜索框，工具栏不随内容滚动。

#### Scenario: 打开添加视图
- **WHEN** 管理员在概览点击「添加服务」
- **THEN** 视图 MUST 显示「推荐 / 本地 / 自定义」分段与固定工具栏，默认「推荐」，并显示返回控件
  与「推荐地区」选择器

#### Scenario: 搜索在推荐分段直接可用
- **WHEN** 管理员在推荐分段工具栏输入搜索词
- **THEN** 搜索 MUST 立即替换内容区为跨全部 provider（含本地/自定义关键词入口）的分组搜索结果，
  搜索框保持固定可见，清空搜索后回到推荐三区块视图

#### Scenario: 返回保留状态
- **WHEN** 管理员在添加视图输入搜索词、切换地区或进入下一状态后点击返回
- **THEN** 视图 MUST 只退回上一状态；从「显示全部」展开态返回 MUST 先回到 3 张预览态；搜索词、
  地区选择与滚动位置仍保留

#### Scenario: 服务卡片按钮不整卡误触
- **WHEN** 服务同时支持 OAuth 与 API Key
- **THEN** 卡片 MUST 并排显示「登录」与「API key」两个独立按钮，整张卡片本身 MUST NOT 触发认证；
  只有一种认证方式时显示一个按钮；本地/免认证仅显示「连接」；所有未连接动作 MUST 使用统一的柔和
  强调样式（`is-add` 语义），已连接管理动作使用更轻的次要样式（`is-manage` 语义）

#### Scenario: 已连接服务留在正常层级
- **WHEN** 某个 provider 已连接
- **THEN** 它 MUST 保留在其所属的推荐/常用/全部区块中并显示「已连接 · 管理」动作，MUST NOT 单列
  「已连接」区块或重复出现，点击进入该服务详情

#### Scenario: Escape 逐级后退
- **WHEN** 管理员在展开全部、搜索或认证步骤按 Escape
- **THEN** 焦点与视图 MUST 只后退一层；空概览根视图的 Escape 交给 Settings 关闭，不产生无效拦截

#### Scenario: 进入与返回焦点
- **WHEN** 管理员进入添加视图或从添加视图返回概览/高级编辑
- **THEN** 进入时焦点 MUST 落在标题，返回后 MUST 恢复到触发控件

### Requirement: 推荐三区块与全部预览

推荐分段在无搜索时 SHALL 按「推荐（Recommended）」「常用（Common）」「全部（All）」三个带标题
区块展示服务。当前地区推荐服务按目录顺序最多展示 8 张卡片；「全部」区块默认最多预览 3 张卡片，
若还有更多则追加「显示全部」虚线卡；展开后其余卡片追加显示且已显示卡片保持原槽位与相对顺序，
展开后不再显示该卡。

#### Scenario: 推荐/常用/全部三区块
- **WHEN** 管理员以中文界面、`auto` 地区、无搜索词打开推荐分段
- **THEN** 页面 MUST 依次显示三个带标题区块：Recommended（最多 8 张）、Common、All（最多 3 张
  预览 + 「显示全部」卡），且不显示任何叠加弹窗

#### Scenario: 显示全部保持槽位
- **WHEN** 管理员点击「全部」区块的「显示全部」
- **THEN** 其余服务 MUST 追加显示，原先已显示的卡片顺序与位置 MUST 不变，虚线卡消失；Escape 或
  返回 MUST 先回到 3 张预览态并保持滚动位置

### Requirement: 区域化服务目录与搜索

系统 SHALL 使用静态 provider 目录元数据按「自动 / 中国大陆 / 国际」地区偏好排序与搜索。`auto`
MUST 只由当前界面语言推导（中文 → 中国大陆，其余 → 国际），MUST NOT 读取 IP、时区或网络；
地区偏好 MUST NOT 过滤或隐藏任何 provider；未知或新增 provider MUST 归入 `extended` 按名称排序；
`opencode-go` MUST 在两个地区都作为推荐服务（排序 8）；推荐地区为 `auto` 时 MUST NOT 重复显示
解析后的地区文字。

#### Scenario: 切换地区立即重排
- **WHEN** 管理员把地区偏好从自动改为国际或中国大陆并保存
- **THEN** 推荐与全部服务顺序 MUST 立即按所选地区重排并保留偏好；服务集合不得因地区被删减；选择框
  在 `auto` 下 MUST NOT 渲染重复的解析后地区文本

#### Scenario: 搜索触达全部服务
- **WHEN** 管理员在推荐分段搜索一个属于其他地区或 `extended` 的服务 id、名称或说明
- **THEN** 搜索 MUST 立即替换内容区并包含该服务；搜索无结果时 SHOULD 显示可恢复空态；输入框保持
  固定可见

#### Scenario: 本地与自定义关键词
- **WHEN** 管理员在推荐分段搜索中输入本地或自定义相关关键词
- **THEN** 结果 MUST 提供进入本地/自定义分段的入口卡片，而不是丢弃该关键字

### Requirement: 连接即用编排与单 provider 合并

系统 SHALL 提供管理员接口 `POST /api/llm/providers/connect`，以单个 provider 描述在 SQLite 事务内
创建或合并 provider 并导入模型基线；提交后尽力请求上游 `/models` 发现并只追加缺失模型。连接
成功 MUST 视为凭据与基线已保存并可用；上游发现失败 MUST NOT 回滚 provider、凭据或目录模型，而
MUST 以可重试告警返回。系统 MUST NOT 覆盖已有 provider 非空字段或已有模型字段，MUST NOT 替换已有
默认模型，MUST NOT 修改其他 provider 的启停或模型。连接/认证写入后 MUST 使该 provider 的模型刷新
新鲜度失效，以便下一次机会式刷新重新获取上游列表。

#### Scenario: 推荐 provider 基线导入并发现追加
- **WHEN** 管理员连接一个内置目录推荐 provider 并完成 API Key 或 OAuth 认证
- **THEN** 系统 MUST 在事务中创建/合并 provider、导入内置离线目录模型作为基线、启用 provider 与
  新模型，再尽力请求上游 `/models` 只追加缺失模型；摘要 MUST 显示基线/发现/启用数量

#### Scenario: 发现失败不影响基线可用
- **WHEN** provider 已保存且目录基线模型已导入，但上游 `/models` 超时或返回非模型列表
- **THEN** provider 与基线模型 MUST 保持可用，接口返回 `discoveryWarning`；摘要 MUST 提示模型列表
  暂未取得并提供「重试」与「手动添加模型」，不得要求重新输入凭据

#### Scenario: 同地址幂等合并保留用户修改
- **WHEN** 管理员连接一个与现有 provider 规范化 Base URL 与接口格式相同的服务
- **THEN** 系统 MUST 复用现有 provider，只追加缺失 `(provider, model_id)` 模型，保留已有模型字段、
  上下文覆盖、成本、thinking 映射、启停与用户编辑，不产生重复 provider

#### Scenario: 无默认模型时确定性兜底
- **WHEN** 连接前不存在 `is_default=1` 的模型且新 provider 有启用模型
- **THEN** 系统 MUST 优先从目录推荐模型中选择已启用项，否则选择该 provider 排序后的第一个已启用
  模型设为默认；摘要 MUST 显示默认模型及是否自动设置

#### Scenario: 已有默认模型不被替换
- **WHEN** 连接前已存在默认模型
- **THEN** 连接流程 MUST NOT 修改默认模型，摘要按实际显示当前默认模型

#### Scenario: 名称冲突与非法输入不落库
- **WHEN** 请求使用已存在名称、非法 Base URL、不支持的协议或非法模型条目
- **THEN** 接口 MUST 返回结构化 4xx 校验错误且不创建/修改 provider 或模型

#### Scenario: 缺少连接所需认证
- **WHEN** 连接内置 provider 但既未提供 API Key 也未完成 OAuth 登录且该服务不支持免认证
- **THEN** 前端/服务端 MUST 提示需要认证并保留已填字段，不创建不可用 provider

#### Scenario: 完成摘要动作
- **WHEN** 连接完成并显示摘要
- **THEN** 摘要 MUST 提供「开始使用」（关闭设置/返回聊天并刷新模型目录）与「查看模型」（进入
  provider 详情）；摘要错误不得包含完整 API Key 或 OAuth token

### Requirement: 模型列表新鲜度与后台刷新

系统 SHALL 按 provider 维护模型列表新鲜度并机会式后台刷新：本地回环 5 分钟、自定义 1 小时、
已知网关 3 小时、内置目录 12 小时；失败从 5 分钟起指数退避至 6 小时。每个 provider 单飞，全局同一
时刻最多一个 stale sweep、并发最多 2 个 provider。刷新接口 MUST 为管理员接口
`POST /api/llm/models/refresh`（`{provider?, stale?}`），并返回 `completed`、`changed` 等结构化
结果。应用 MUST NOT 定时轮询刷新。

#### Scenario: 打开模型选择器触发后台刷新
- **WHEN** 用户在聊天页打开模型选择器
- **THEN** 客户端 MUST 以节流/单飞方式请求一次 stale 刷新，同时无条件先显示缓存模型列表；若刷新
  返回 `changed=true`，已挂载的模型选择器与 Models 面板 MUST 原地重新读取并更新

#### Scenario: 打开 Models 面板不触发刷新
- **WHEN** 管理员打开 `/settings/admin/models`
- **THEN** 面板 MUST 立即渲染当前缓存/数据库快照，不调用 `/api/llm/models/refresh`、不等待 provider
  网络；由其他生命周期触发的后台刷新完成后才原地更新面板

#### Scenario: 应用生命周期机会刷新
- **WHEN** 应用启动、窗口重新获得焦点、标签页恢复可见或网络恢复在线
- **THEN** 客户端 MUST 触发 stale 刷新（10 秒内重复触发被合并/节流），不阻塞界面交互

#### Scenario: 新鲜度与失败退避
- **WHEN** 某 provider 未超过其类型 TTL，或上次失败仍在退避区间内
- **THEN** stale 刷新 MUST 跳过该 provider 并返回 `changed=false`/skipped 信息，不发起上游请求；
  成功清除失败计数与退避，失败递增计数并拒绝后续到期前请求

#### Scenario: 单飞与并发限制
- **WHEN** 多个标签页或事件同时触发同一 provider 或全局 stale sweep
- **THEN** 同一 provider MUST 只有一个上游刷新在途；全局 sweep 同一时刻最多一个，provider 并发
  最多 2 个，其余触发返回 in-flight 结果而不是重复请求

### Requirement: 实时元数据合并与模型快照缓存

上游 `/models` 返回的名称、上下文/输出上限、推理能力/等级、输入模态与价格 SHALL 按「实时值 >
旧自动快照 > 内置离线目录」合并；管理员手动编辑过的字段 MUST 保留（字段级覆盖记录）。刷新 MUST
NOT 删除已有模型、MUST NOT 修改启停/默认/排序或覆盖用户字段、MUST NOT 用离线目录覆盖失败或无列表
能力的 provider。刷新或写入产生变化时 MUST 失效服务端模型快照缓存并通知客户端刷新已挂载视图；
`GET /api/llm/providers` 与 `GET /api/llm/catalog` MUST 从内存快照缓存返回，直到发生写入失效。

#### Scenario: 实时元数据优先但保留用户覆盖
- **WHEN** 上游 `/models` 返回与已有记录同名模型的更新名称/上下文/价格/推理等级，而管理员曾手动
  编辑其中某字段
- **THEN** 未手动覆盖的字段 MUST 更新为实时值；手动覆盖字段 MUST 保持管理员值；`is_enabled`、
  `is_default`、`sort_order` 与模型覆盖项 MUST 不被刷新改动

#### Scenario: 刷新失败保留旧快照
- **WHEN** provider `/models` 超时、非 2xx、返回空列表或无法解析
- **THEN** 已有模型 MUST 保持可用，失败写入退避状态，MUST NOT 用离线目录或其他来源覆盖它们；刷新
  响应 MUST 标明失败原因且不含完整密钥

#### Scenario: 写入失效与事件刷新
- **WHEN** 管理员保存 API Key/provider 编辑、完成 OAuth 登录/退出、完成 connect 或手动刷新发现
- **THEN** 该 provider 的刷新新鲜度 MUST 失效、服务端快照缓存 MUST 失效，下一次机会式刷新可以重新
  获取列表；客户端已挂载视图 MUST 在刷新/写入变化后重新读取

#### Scenario: 刷新不删除已有模型
- **WHEN** 上游列表不再包含某个已存在于 ActForce 的模型
- **THEN** 后台刷新 MUST NOT 自动删除该模型，避免破坏会话引用与管理员配置；仅由管理员在高级编辑
  显式删除

### Requirement: Provider 用量摘要

系统 SHALL 为支持用量的已连接 provider 提供用量摘要。管理员接口
`POST /api/llm/provider-usage/query` MUST 仅允许管理员调用，接受 `{providerId}`，使用该 provider
当前生效凭据（API Key 或 OAuth access token，必要时先刷新）请求对应用量端点，返回归一化的
`{status, report}`（百分比/额度/指标/重置时间/捕获时间）；不支持的 provider MUST 返回明确不可用。
上游请求 MUST 有界超时、限制响应大小、不跟随重定向、错误信息脱敏且不记录凭据。前端 Provider 详情
SHALL 仅为已连接/已配置且受支持的 provider 渲染用量摘要；打开详情时 MUST 自动查询一次（同时先显示
localStorage 中上一份快照），提供手动刷新与更新时间，失败显示可读错误；详情关闭或未连接时 MUST NOT
轮询，结果不得保存在服务端。

#### Scenario: 打开详情自动刷新用量
- **WHEN** 管理员打开已连接的受支持 provider（如 DeepSeek、OpenRouter、Kimi Coding 等）详情
- **THEN** 系统 MUST 自动发起一次用量查询，先显示缓存的上一份快照，成功后更新用量与时间并写入本地
  缓存；查询中显示忙碌状态，失败显示错误且可手动重试

#### Scenario: 未连接或关闭不轮询
- **WHEN** provider 未连接/未配置凭据，或管理员关闭详情/离开 Models 页面
- **THEN** 前端 MUST NOT 自动查询或轮询用量端点

#### Scenario: 用量凭据与权限保护
- **WHEN** 普通用户/匿名请求用量接口，或上游返回错误包含凭据
- **THEN** 服务端 MUST 返回 401/403 或脱敏后的可读错误，不泄露 API Key/OAuth token；用量接口使用
  的凭据刷新遵循 OAuth 凭据规则且不写入任何响应/日志

### Requirement: 本地模型探测与一键连接

系统 SHALL 提供管理员接口 `POST /api/llm/local-providers/probe` 并纳入「本地」分段。探测 MUST 只
访问固定回环预设（Ollama `127.0.0.1:11434`、LM Studio `127.0.0.1:1234`、共享 8080 的
llama.cpp/LocalAI/OpenAI-compatible、vLLM `127.0.0.1:8000`、SGLang `127.0.0.1:30000`），MUST 并发
执行并受单项约 1 秒、总体约 3 秒时限约束，MUST 使用只读 GET、不发送任何凭据、不跟随重定向、不
使用代理并限制响应体大小；MUST NOT 接受任意目标主机、扫描局域网/额外端口、安装/启动/下载运行时
或执行命令。

#### Scenario: 打开本地分段自动探测
- **WHEN** 管理员切换到「本地」分段
- **THEN** 前端 MUST 自动发起一次探测并展示探测中状态，随后显示已发现服务卡片（名称、地址、模型
  数、连接按钮）、四态（已连接/已发现未连接/未发现/错误）与「重新检测」

#### Scenario: 一键连接已发现本地服务
- **WHEN** 管理员点击已发现 Ollama/LM Studio/llama.cpp 等卡片上的「连接」
- **THEN** 系统 MUST 以 `openai-completions`、无 API Key、该回环地址创建或合并 provider 并导入
  探测/发现模型，随后走连接即用编排

#### Scenario: 同地址重复连接幂等
- **WHEN** 同一 Base URL 已存在于 provider 中，管理员再次连接本地服务
- **THEN** 系统 MUST 复用该 provider，只追加缺失模型并保留已有字段与模型编辑，不产生重复条目

#### Scenario: 未检测到本地服务
- **WHEN** 固定预设均不可达或返回无效响应
- **THEN** 视图 MUST 显示 Ollama / LM Studio / llama.cpp 的启动提示、可复制示例命令与文档链接，
  并始终可见手动地址输入；不得自动执行命令或安装

#### Scenario: 手动地址连接
- **WHEN** 管理员输入合法 http/https 地址并连接
- **THEN** 系统 MUST 校验 URL，非回环地址标注为手动地址，明文 `http` 给出警告但允许显式继续，
  连接成功后走同一连接即用编排

#### Scenario: 离开后停止探测
- **WHEN** 管理员在探测进行中离开本地分段或关闭设置
- **THEN** 未完成探测 MUST 被取消，结果不持久化、不轮询

### Requirement: 自定义端点渐进披露与预发现

系统 SHALL 为自定义兼容端点提供渐进披露表单：基础字段只有名称（可选）、接口格式、Base URL 与
可选 API Key；自定义 headers、compat、模型覆盖字段与手动模型行 MUST 默认折叠在高级设置中。
自定义连接 MUST 支持连接前无状态发现模型，发现不到模型时允许手动添加模型并继续；已有同规范化
Base URL 与接口格式的服务 MUST 复用合并而非重复创建。

#### Scenario: 只填基础字段完成预发现连接
- **WHEN** 管理员在自定义分段填写合法 Base URL 与可选 API Key 后点击「连接并获取模型」
- **THEN** 系统 MUST 先通过无状态发现接口获取模型，再调用单 provider 连接接口原子写入并进入连接
  即用摘要

#### Scenario: 未发现模型可手动继续
- **WHEN** 自定义地址可访问但 `/models` 返回空或不可解析
- **THEN** 表单 MUST 提示未获取到模型并切换到可手动添加模型行的模式，已填内容不丢失，添加模型后
  可继续连接

#### Scenario: 同地址复用
- **WHEN** 提交的自定义端点与已有 provider 规范化 Base URL 和接口格式相同
- **THEN** 系统 MUST 复用并合并该 provider，只追加缺失模型，保留已有配置

#### Scenario: 校验失败保留输入
- **WHEN** 提交非法 URL、不支持接口格式、名称冲突或非法模型字段
- **THEN** 系统 MUST 在对应字段附近显示可翻译错误、保持已填内容、不写入数据库

### Requirement: 连接前发现与服务端安全边界

系统 SHALL 提供管理员接口 `POST /api/llm/providers/discover` 进行无状态模型发现。发现、连接、刷新、
用量与本地探测接口 MUST 仅管理员可调用，MUST 复用现有模型发现解析、响应大小与超时限制，MUST 在
请求体中使用临时 API Key 或已存凭据且不落库；错误文本 MUST 脱敏且不得回显完整 API Key 或 OAuth
token；连接接口 MUST 在事务内校验并写入，失败回滚。

#### Scenario: 无状态发现不落库
- **WHEN** 管理员用某 Base URL 与 API Key 调用发现接口
- **THEN** 接口 MUST 返回解析后的模型列表与 endpoint，不创建 provider/模型记录

#### Scenario: 非管理员调用被拒绝
- **WHEN** 普通用户或匿名请求调用 discover、connect、refresh、local probe、provider usage、OAuth
  或 provider 写入接口
- **THEN** 服务端 MUST 返回 401/403 且不产生副作用

#### Scenario: 发现错误脱敏
- **WHEN** 上游错误文本或模型发现响应包含 API Key/OAuth token
- **THEN** 返回给客户端与写入日志的错误 MUST 不包含完整密钥

#### Scenario: 已有接口兼容
- **WHEN** 客户端仍使用现有 `/api/llm/providers` CRUD、`/providers/{id}/discover`、
  `/providers/{id}/models/import`、`/models/{id}/default` 与 `/api/llm/catalog`
- **THEN** 既有字段与语义 MUST 保持可用；新接口不要求迁移既有 provider/model 数据

### Requirement: 无模型空状态引导

聊天输入区模型选择器在没有可用模型时 SHALL 为管理员提供「配置模型」入口，直达 Models 的添加
视图；普通用户 MUST 只看到联系管理员配置的提示，不暴露管理设置入口。普通入口打开 Models MUST
仍落在已连接服务概览，不强制进入添加视图。

#### Scenario: 管理员从空选择器配置模型
- **WHEN** 已登录管理员在聊天页打开没有模型的模型选择器并点击「配置模型」
- **THEN** 系统 MUST 打开 `/settings/admin/models` 并直接落在添加视图（有可用推荐默认「推荐」，
  否则「本地」）

#### Scenario: 普通用户看到提示
- **WHEN** 普通用户在无模型时打开模型选择器
- **THEN** 界面 MUST 显示暂无可用模型及联系管理员的说明，不显示设置跳转按钮

#### Scenario: 普通入口行为不变
- **WHEN** 管理员通过侧栏或其他普通入口打开 Models 设置
- **THEN** 打开 MUST 是已连接服务概览或空概览添加入口，而不是被强制切到添加视图

#### Scenario: 连接后刷新输入区
- **WHEN** 管理员点击摘要「开始使用」关闭设置/返回聊天
- **THEN** 聊天模型目录 MUST 刷新，新连接服务与可用模型 MUST 出现在模型选择器中

### Requirement: 界面系统、可访问性与文案

新增与重做界面 SHALL 使用 ActForce 现有 Tailwind 设计 token 与 `models/ui.jsx` 基础样式，MUST NOT
使用字面颜色或仅靠颜色表达状态；状态 MUST 配合文字/图标与 ARIA。主要操作按钮 MUST 使用柔和的强调
样式而非整块高饱和实色，卡片与列表使用紧凑自适应网格/圆角选中态（与 pi-star 最新设置视觉语言
一致但映射到 ActForce token）。界面 MUST 支持键盘操作、可见焦点、逐级 Escape、加载/探测/连接/
成功/失败状态播报与可恢复错误，并在窄屏单列显示、主要触控目标不小于 44px。Kimi 图标 MUST 使用
品牌黑色底以保证浅色主题可见。所有新增文案 MUST 同时存在于 `en` 与 `zh` locale。

#### Scenario: 状态广播与错误可恢复
- **WHEN** 连接、刷新、发现或探测进行并随后成功或失败
- **THEN** 状态变化 MUST 通过 `aria-live="polite"` 区域播报，错误 MUST 以 `role="alert"` 呈现并
  带重试、返回或手动继续动作

#### Scenario: 窄屏与主题
- **WHEN** 设置面板在窄屏或现有主题（浅色/深色等）下打开
- **THEN** 概览与添加视图 MUST 单列/无横向溢出，状态颜色 MUST 来自设计 token 且文字对比可读；
  卡片网格在桌面自适应填充紧凑卡片宽度

#### Scenario: 双语文案完整
- **WHEN** 界面渲染任何新增文案、服务说明或错误提示
- **THEN** 对应 key MUST 同时存在于 `web/src/locales/en.js` 与 `zh.js`，缺失时测试 MUST 失败
