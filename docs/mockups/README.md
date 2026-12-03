# 前端设计样张（v1）

静态可视化样张，用于评审 **顶部导航、紧凑间距、小圆角、无阴影、明暗主题、中英双语、聊天/文件布局**。不参与构建，不依赖后端。

- 主文件：`frontend-v1.html`（纯 HTML/CSS/JS，浏览器直接打开）
- 规格文档：`../frontend-redesign-spec.md`

## 评审入口

| 视图 | 链接 |
|---|---|
| 聊天 · 亮色 | `frontend-v1.html` |
| 聊天 · 暗色 | `frontend-v1.html?theme=dark` |
| 文件 · 亮色 | `frontend-v1.html?view=files` |
| 文件 · 暗色 | `frontend-v1.html?view=files&theme=dark` |
| 中文 | `frontend-v1.html?lang=zh` |
| 移动端抽屉 | `frontend-v1.html?drawer=1`（窄窗口） |

可组合，例如 `?view=files&theme=dark&lang=zh`。

页面内也可交互：切换 Chat/Files、明暗、EN/中文、点选会话与文件行；窄屏汉堡按钮打开会话抽屉。

## 截图

| 文件 | 说明 |
|---|---|
| `screens/chat-light.png` | 1440×900，聊天 + 产物面板 |
| `screens/chat-dark.png` | 1440×900，暗色 |
| `screens/files-light.png` | 1440×900，文件 + 预览面板 |
| `screens/files-dark.png` | 1440×900，暗色 |
| `screens/chat-mobile.png` | 390×844，单栏 |
| `screens/chat-mobile-drawer.png` | 390×844，会话抽屉 |

## 重新生成截图

```bash
cd docs/mockups
base="file://$PWD/frontend-v1.html"
chromium --headless --disable-gpu --no-sandbox --hide-scrollbars \
  --window-size=1440,900 --screenshot=screens/chat-light.png "$base"
# 其他组合替换 URL 参数即可
```

## 设计要点（与规格一致）

- 顶栏 44px，一级导航 Chat / Files；当前项 2px 珊瑚底边，发送/提交统一珊瑚。
- 圆角只用 2/4/6/8；卡片、顶栏、侧栏、消息、表格**无阴影**。
- 间距 4px 网格；列表行 32、控件 28/32、页面 padding 16/20。
- 亮/暗两套 HSL token；A 方案单强调色：珊瑚负责导航/选中/发送；soft 底文字用 `--primary-text`。
- 侧栏 240–280、产物面板 340–380；<1200 隐藏产物面板，<900 会话改抽屉。
- 文案走 `data-i18n` 占位，真实实现用 `en.json` / `zh-CN.json`。
