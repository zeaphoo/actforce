# Spec Delta

## Purpose

定义全端统一的 Web 目录选择器及其后端目录浏览接口。设计参考 Pi Star 的 `DirectoryPicker`、
`directory-picker.ts` 与 `/api/cwd/browse` 行为，但接入 ActForce 的认证、i18n 与 Tailwind token；
不使用系统原生目录选择器。

## ADDED Requirements

### Requirement: 目录浏览读取接口

系统 SHALL 提供已认证的 `GET /api/fs/browse`，接受可选 `path` 与 `showHidden`（`0|false` 隐藏，
缺省 true 兼容）。响应 MUST 为 JSON：`{path, homePath, parentPath, directories}`，其中 `directories`
每项 MUST 为 `{name, path, modifiedMs}` 且只包含目录（含指向目录的符号链接），`modifiedMs` 为毫秒或
null。响应 MUST 携带 `Cache-Control: no-store`。路径 MUST 规范化：展开 `~`/`~/`/`~\`，兼容 Windows
shell 盘符路径，相对路径相对后端进程当前目录补全，canonicalize 后返回（失败时 lexical 简化）。
缺少 `path` 或为空 MUST 从用户主目录开始。

#### Scenario: 列出指定目录

- **WHEN** 客户端请求 `GET /api/fs/browse?path=/tmp/projects`
- **THEN** 返回 200，`path` 为规范化的 `/tmp/projects`，`directories` 只列出子目录并带 `modifiedMs`

#### Scenario: 默认从主目录开始

- **WHEN** 客户端请求 `GET /api/fs/browse` 不带 `path`
- **THEN** 返回用户主目录的 `path`、`homePath` 与子目录列表

#### Scenario: 隐藏目录开关

- **WHEN** `showHidden=0` 且当前目录含 `.hidden` 或 Windows hidden attribute 目录
- **THEN** 这些目录不出现在 `directories`；`showHidden=1` 或缺省时出现

#### Scenario: 非目录/不存在路径

- **WHEN** 请求的 `path` 不存在或指向普通文件
- **THEN** 返回 4xx 错误码与可读错误，不泄露无关目录列表

#### Scenario: 未认证访问

- **WHEN** 未登录客户端请求 `/api/fs/browse`
- **THEN** 返回 401

### Requirement: 目录创建接口

系统 SHALL 提供已认证的 `POST /api/fs/browse {path, name}`，在 `path` 目录下创建单个子目录并返回
`{success:true, path}`。`name` MUST 去除首尾空白后非空，MUST NOT 为 `.` 或 `..`，MUST NOT 含 `/` 或
`\`。父路径不存在/不是目录 MUST 返回 4xx；同名已存在 MUST 返回 409；不得递归创建父目录。

#### Scenario: 新建子目录成功

- **WHEN** 客户端 POST `{path:"/tmp/projects", name:"demo"}`
- **THEN** 返回 200 与 `/tmp/projects/demo`，磁盘上目录存在

#### Scenario: 重复目录名

- **WHEN** 已存在 `/tmp/projects/demo` 后再次 POST 同名
- **THEN** 返回 409，不覆盖现有目录

#### Scenario: 非法目录名

- **WHEN** `name` 为 `..`、`a/b`、`a\\b` 或空白
- **THEN** 返回 400，不创建任何目录

### Requirement: 目录选择器纯函数规则

前端 MUST 提供可独立测试的纯函数模块，语义与 Pi Star `directory-picker.ts` 对齐：
`sortDirectoryEntries`（按名称 locale 数字/忽略大小写排序；按修改时间倒序，时间相同按名称）、
`directoryFilterText`（从路径输入提取当前目录的过滤词）、`filterDirectoryEntries`（大小写不敏感、
空查询返回副本并保持顺序）与 `formatDirectoryModified`（当天显示时间，同年显示月日，跨年显示年月日）。

#### Scenario: 按名称与修改时间排序

- **WHEN** 传入名称与 `modifiedMs` 混合的目录项
- **THEN** `sortDirectoryEntries(..., "name")` 按名称排序，`"modified"` 按修改时间降序且同时间按名称排序

#### Scenario: 路径输入过滤当前目录

- **WHEN** 当前显示 `/home/me`，路径输入为 `/home/me/pro`、`pro` 或 `/home/me/src/co`
- **THEN** 过滤词分别为 `pro`、`pro`、`src`

#### Scenario: 无关输入不过滤

- **WHEN** 路径输入为 `/srv/other`、`~/pro`、`..` 或以分隔符结尾的当前路径
- **THEN** 过滤词为空，显示全部目录

#### Scenario: 修改时间格式化

- **WHEN** 修改时间在当天、同年与跨年
- **THEN** 分别输出时间、月日、年月日；null/非法值输出空串

### Requirement: 目录选择器界面布局与导航

Web UI SHALL 提供统一 `DirectoryPicker` 弹窗组件，portal 到 `document.body`，覆盖全视口，不使用
系统目录选择器；`initialPath` 缺省从用户主目录开始。布局 MUST 包含：标题与关闭按钮、路径表单
（上级按钮、路径输入框、回车/「转到」提交）、Home 链接与文件夹计数、排序选择（名称/修改时间）、
显示隐藏文件夹勾选、仅目录列表、列表上方错误区、footer（新建目录、取消、选择此文件夹）。
尺寸 MUST 对齐 Pi Star：宽上限 520px（小屏 `calc(100vw - 16px)`），高上限
`min(620px, 100dvh - 16px)`，内部列表滚动；样式 MUST 使用 ActForce 的 Tailwind token，移动端
可交互行/按钮最小 44px。路径输入 MUST 自动聚焦并可访问（视觉隐藏 label、关闭按钮 title/aria）。

#### Scenario: 打开选择器

- **WHEN** 用户在项目设置点击「选择目录」
- **THEN** 打开 DirectoryPicker 弹窗，自动加载 `initialPath` 或用户主目录并列出子目录

#### Scenario: 进入与返回目录

- **WHEN** 用户点击子目录行，再点击上级按钮
- **THEN** 列表依次切换到子目录并返回原目录；Home 链接回到 `homePath`，根目录/盘符根时上级禁用

#### Scenario: 路径输入跳转

- **WHEN** 用户在路径栏输入 `/tmp` 并按 Enter 或点击「转到」
- **THEN** 加载并显示 `/tmp`，成功路径回填规范化后的输入框

#### Scenario: 列表仅目录且展示修改时间

- **WHEN** 当前目录同时包含文件和文件夹
- **THEN** 列表只显示文件夹行（图标、名称、修改时间），点击行进入而不是直接选中

### Requirement: 目录选择器选择提交约束

「选择此文件夹」按钮 MUST 仅在 `currentPath` 非空、`busy` 为 false、无加载中且路径输入与当前打开路径
一致（`pathInput.trim() === currentPath`）时可用。存在未打开路径时 MUST 禁用并提供提示「选择前请先
打开此路径」。点击确认 MUST 以当前 `currentPath` 调用 `onSelect`；`busy` 时显示“检查中…”并禁用
撤销/提交相关操作。

#### Scenario: 直接选择当前目录

- **WHEN** 列表已加载 `/tmp/projects` 且路径输入仍为 `/tmp/projects`
- **THEN** 「选择此文件夹」可用，点击后回调 `/tmp/projects`

#### Scenario: 路径未提交时禁止选择

- **WHEN** 当前打开 `/tmp/projects`，用户在路径框输入 `/tmp/other` 但未回车/转到
- **THEN** 选择按钮禁用并显示先打开路径的提示

#### Scenario: busy 状态

- **WHEN** 组件收到 `busy=true`
- **THEN** 选择按钮显示“检查中…”并禁用，关闭/取消/遮罩/Escape 在 busy 期间不触发取消

### Requirement: 目录选择器新建目录

footer 的「新建目录」MUST 打开内嵌确认弹窗，要求输入单个目录名。提交成功 MUST 创建目录并自动进入
新目录，而不是直接选中；不改变 picker 的“选择此文件夹”唯一提交点。创建失败 MUST 在弹窗内显示错误；
创建中 MUST 禁用提交/关闭并防止重复提交。

#### Scenario: 新建并进入

- **WHEN** 当前目录 `/tmp/projects`，用户新建 `demo`
- **THEN** POST 创建 `/tmp/projects/demo` 成功后列表切换到该目录，等待用户确认选择

#### Scenario: 新建失败

- **WHEN** 同名目录已存在
- **THEN** 小弹窗内显示错误，picker 仍停留在原目录且可重试

### Requirement: 目录选择器竞态、错误与关闭交互

选择器 MUST 复刻 Pi Star 的保护逻辑：浏览请求递增序号，只有最新请求的响应能更新列表/loading/错误；
路径输入编辑计数保证旧请求返回时只更新目录列表/currentPath，不覆盖用户正在输入的文字；错误信息
MUST 固定在列表上方并可换行显示；遮罩点击只有 pointerdown 与 click 都发生在遮罩本身才取消，避免
路径输入拖选文本时误关闭；Escape 取消（busy 除外）。网络或接口错误 MUST 以可读消息显示，不留下
虚假目录列表。

#### Scenario: 旧响应不覆盖新目录

- **WHEN** 用户快速从目录 A 导航到 B，A 的响应晚于 B 返回
- **THEN** 界面保持 B 的路径与列表，不被 A 覆盖

#### Scenario: 输入不被旧响应覆盖

- **WHEN** 列表请求返回前用户已在路径框继续编辑
- **THEN** 目录列表更新但路径输入保留用户文字，直到用户提交

#### Scenario: 拖选路径文本不关闭

- **WHEN** 用户从路径输入框内按下鼠标并拖到遮罩上释放
- **THEN** 点击事件不触发取消；只有 pointerdown 与 click 都在遮罩上才关闭

#### Scenario: 错误置顶

- **WHEN** 请求 `/no/such/path` 失败
- **THEN** 列表上方显示 `role="alert"` 可读错误，不显示旧目录的虚假成功状态

### Requirement: 目录选择器偏好持久化

显示隐藏文件夹与排序方式 MUST 保存到浏览器 `localStorage`（ActForce 命名空间，读取失败或隐私模式
回落默认：不显示隐藏、按名称排序）。界面内切换 MUST 立即生效并重载当前目录（隐藏开关变化时）。

#### Scenario: 切换显示隐藏目录

- **WHEN** 用户勾选「显示隐藏文件夹」
- **THEN** 重新加载当前目录并出现 dot 开头目录，刷新/重新打开 picker 后保持勾选

#### Scenario: 切换排序方式

- **WHEN** 用户选择「修改时间」
- **THEN** 列表按修改时间重排，重新打开 picker 后保持该排序

### Requirement: 目录选择器复用与文档约束

DirectoryPicker MUST 作为可复用组件供项目设置及后续所有目录选择入口使用；项目设置必须通过它选择
`root_dir`，不得调用系统文件选择 API。组件文案 MUST 走 i18n（中英文至少覆盖 `directoryPicker.*` 与
项目提示文案）；文档 MUST 说明目录选择针对后端进程所在本地机器，不选择浏览器客户端目录。

#### Scenario: 项目设置使用统一选择器

- **WHEN** 用户在项目新建/编辑弹窗点击选择目录
- **THEN** 打开同一 DirectoryPicker，回填选中路径并可按规则自动更新项目名称

#### Scenario: 中英文完整性

- **WHEN** 切换应用语言为 English 或简体中文
- **THEN** 选择器所有标签、按钮、错误与空状态文案均无缺失 key
