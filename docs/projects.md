# 项目（Project）

项目是**用户私有**的本地目录配置，用于给 AI 会话提供可读写的用户文件目录。项目不属于团队/频道，
也不共享给其他用户。

## 语义

- 每个用户自动拥有一个默认项目：
  - `root_dir` = 后端进程所在机器的用户本地根目录（`HOME` / `USERPROFILE`）；
  - `name` = `root_dir` 的目录名（basename）；
  - 默认项目不可删除，可修改名称与目录。
- 项目 `root_dir` 是**用户文件目录**，会话中的 Agent 可在其中读写；它与以下内部路径无关：
  - `ACTFORCE_DATA_ROOT` / SQLite 数据库；
  - `<data_root>/agent` 下的 QuickPI session 状态；
  - chat 附件目录 `<data_root>/files/chat`。
- **会话创建/更新只传目录 `cwd`，不传 `project_id`**。后端按 `cwd` 解析当前用户的
  project（目录不存在对应 project 时自动创建，名称为目录名），并写入 `project_id` 与 `cwd`；
  响应返回 `project_id`、`project_name`、`cwd`，侧边栏按 `project_id` 分组。
- 新会话不指定目录时使用默认项目（用户 home）；历史 `conversations.cwd/project_id = NULL`
  不迁移，读取/运行时按默认项目解释。
- 删除项目只删除快捷项，不删除磁盘目录和会话，也不清空会话 `cwd`；会话仍使用自己的目录。
- 修改项目 `root_dir` 不影响已有会话 `cwd`；修改会话 `cwd` 不检查运行中会话，当前运行继续使用
  原目录，后续新一轮执行使用新目录。
- **新建会话不在点击 `+` 时创建**：点击 `+` 只进入 `/chat` 新会话草稿态，可选目录、输入文字/附件；
  第一次发送时才 `POST /api/chat/conversations {cwd, llm_model_id?}` 创建会话，成功后加入侧边栏并
  跳转 `/chat/ai/:id`；未发送离开不产生会话。

## 数据模型

`projects`：

| 字段 | 说明 |
|---|---|
| `id` | 项目 ID |
| `owner_identity_id` | 归属用户 identity |
| `name` | 项目名称，默认目录 basename |
| `root_dir` | 规范化后的本地绝对目录 |
| `is_default` | 每用户最多一个默认项目 |
| `created_at` / `updated_at` | 时间 |

`conversations.project_id` 可空外键，`ON DELETE SET NULL`。索引：
`ux_projects_owner_root`、`ux_projects_default`、`ix_conversations_project`。

## 接口

```text
GET    /api/projects
POST   /api/projects            {root_dir, name?}
GET    /api/projects/{id}
PATCH  /api/projects/{id}       {name?, root_dir?}
DELETE /api/projects/{id}       # 默认项目 409 default_project_required

POST   /api/chat/conversations  {title?, llm_model_id?, cwd?}   # 只传目录，不传 project_id
PATCH  /api/chat/conversations/{id} {title?, llm_model_id?, cwd?}
GET    /api/chat/conversations?project_id=

GET    /api/fs/browse?path=&showHidden=0|1
POST   /api/fs/browse           {path, name}
```

项目错误码：`invalid_project_root`、`project_root_exists`、`default_project_required`、`not_found`。

## 运行时

`QuickPiRuntimeConfig.workspace_override` 接受会话有效项目目录：

- 工具 cwd = 项目 `root_dir`，并加入 allowed roots；
- session 状态仍在 `<data_root>/agent/sessions`，附件仍在 `<data_root>/files/chat/<conversation>`；
- `QuickPiManager` 缓存 fingerprint 包含模型指纹 + 有效 workspace 路径；项目切换或根目录修改后
  下一次执行重建缓存；
- 目录不存在时返回 `project_root_missing`，不会回退到内部 workspace 执行。

## 目录选择器（Web）

统一组件 `web/src/components/DirectoryPicker.jsx` 参考 Pi Star 设计，不使用系统目录选择器：

- 后端 `/api/fs/browse`：路径展开 `~`、相对路径补全、规范化；只列出目录（含 symlink 目录）并带
  `modifiedMs`；`showHidden=0` 隐藏 dot 目录和 Windows hidden attribute 目录；新建单个子目录；
- 纯函数 `web/src/lib/directory-picker.js`：排序（名称/修改时间）、路径输入过滤当前目录、大小写不敏感
  过滤、修改时间格式化；
- 交互：路径栏（上级/输入/转到）、Home、文件夹计数、排序/显示隐藏（`localStorage` 记忆）、
  仅目录列表、错误置顶、新建目录内嵌弹窗（创建后进入而非直接选中）、选择当前目录（路径输入未提交时
  禁用）、竞态请求序号与编辑计数保护、遮罩 pointerdown/click 判定、Escape 取消、busy 禁用；
- 会话输入区下方的项目选择器直接列出当前用户的已有项目目录（名称 + 路径）和「新项目」入口；
  选择「新项目」直接打开 DirectoryPicker，选定目录后以目录名作为项目名创建并立即切换到该项目，
  不需要先跳到设置页或填写中间表单。
- 项目设置页「设置 → 项目」也支持直接选择目录新建项目，并保留编辑/删除管理；侧边栏会话显示
  项目标记并支持按项目筛选/分组。

## 测试

- Rust：`projects::tests`、`fs_browse::tests`、`quickpi::runtime` workspace override 测试；
- Web：`node --test web/src/lib/directory-picker.test.mjs`（排序/过滤/时间格式化纯函数）。
