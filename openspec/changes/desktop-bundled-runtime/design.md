# Design

## Context

桌面壳 `app/` 启动 `actforce` 时已经会注入：

- `ACTFORCE_HOST/PORT/DATA_ROOT/PUBLIC_DIR`
- `PATH` = `<resources>/bin` + 继承的 PATH（`app/src/config.rs::child_path`）

也就是说**只要把运行时放进资源目录并加进 PATH，服务端和 agent 子进程就能用到**，不需要改业务
代码。`quickpi-tools` 的 Windows shell 探测已经支持两种「随包 Git」线索：`PI_STAR_GIT_HOME`
环境变量和可执行文件旁边的 `git/` 目录；也支持 `PI_STAR_BASH` / `PI_DESKTOP_BASH` 直接指定
bash 路径。这些是 pi-star 时期留下的兼容点，本变更直接复用。

当前随包二进制（上一个变更已完成）：`actforce`、`agent-doc`、`aupage`、`tansearch`、
`agent-image`、`agent-gui`，共约 177 MB（Linux release，实测；`ofd-file` 只作为库被链接，
不随包 CLI）。

## Goals / Non-Goals

**Goals**

- Linux / macOS / Windows 安装包里都带 `node`、`python`、`fd`、`rg`、`git`。
- Windows 上 agent 的 bash 工具开箱可用（MinGit 提供 `usr/bin/bash.exe`）。
- 版本可钉、可复现、可校验（sha256）、可离线缓存。
- 平台差异只体现在「放哪里 + 怎么找」，PATH 由桌面壳统一拼。

**Non-Goals**

- 不做运行时热更新、不跟随上游 nightly。
- 不解决 qsv / llama-server / 文档转换外部工具。
- 不在运行时内置 pip 源或 node 全局包。

## Decisions

### D1. 版本来源与钉法

新增 `packaging/tools.json`，格式参照 pi-star 的 `packaging/pi-runtime.json`：

```json
{
  "node": "22.20.0",
  "python": "3.12.9",
  "pythonRelease": "20250115",
  "fd": "10.5.2",
  "ripgrep": "16.0.0",
  "minGit": "2.56.0.4",
  "minGitTag": "v2.56.0.windows.4",
  "sha256": { "<asset 名>": "<hex>" }
}
```

- node：`https://nodejs.org/dist/v<ver>/node-v<ver>-<platform>-<arch>.{tar.xz,zip}`
- python：`astral-sh/python-build-standalone` 的 `install_only` 资产
  （`cpython-<ver>+<release>-<triple>-install_only.tar.gz`），三平台都提供；不选 `stripped` 变体以
  保留 `pip`/`tkinter` 之外的常用模块。
- fd：`sharkdp/fd` release；ripgrep：`BurntSushi/ripgrep` release（资产名映射与 pi-star
  `prepare-pi-runtime.mjs` 的 `toolTargets` 一致）。
- MinGit：`git-for-windows/git` 的 `MinGit-<ver>-64-bit.zip`（不含 32 位）。
- 每个下载都校验 sha256；资产缺失或校验失败即构建失败（不静默降级）。

### D2. 目录布局

```text
<resources>/
  bin/            actforce agent-doc aupage tansearch agent-image agent-gui
                  fd  rg  (+ 需要时的 git 兜底二进制)
  node/           官方 Node 发行包整目录（bin/node、bin/npm、lib/node_modules/npm、LICENSE）
  python/         python-build-standalone install_only 目录树（bin/python3、lib/python3.12、…）
  git/            Windows only：MinGit（cmd/git.exe、usr/bin/bash.exe、usr/bin/* 工具）
  web/            前端产物（已有）
  licenses/       node / python / git / fd / ripgrep 的许可证原文
  TOOLS-NOTICE.txt 汇总说明（含 Git 的 GPL-2.0 源码地址）
```

node 与 python 保持整目录（npm 依赖 `lib/node_modules`，python 依赖 `lib/pythonX.Y`），只在 PATH
里暴露它们的 `bin`。

### D3. PATH 与平台差异

桌面壳构造子进程 PATH 的顺序：

| 顺序 | Linux / macOS | Windows |
| --- | --- | --- |
| 1 | `<resources>/bin` | `<resources>/bin` |
| 2 | `<resources>/node/bin` | `<resources>/node` |
| 3 | `<resources>/python/bin` | `<resources>/python` |
| 4 | （系统 PATH） | `<resources>/git/cmd`、`<resources>/git/usr/bin`、`<resources>/git/bin` |
| 5 | — | （系统 PATH） |

另外设置：

- `PI_STAR_GIT_HOME=<resources>/git`（Windows）：`quickpi-tools` 会直接用它拼 `bin/bash.exe` /
  `usr/bin/bash.exe`，无需改 vendored 代码。
- `PI_STAR_BASH=<resources>/git/bin/bash.exe`（Windows）：显式优先，避免命中 WSL 的
  `System32\bash.exe`。
- Windows 上同时把 `git/` 放在安装目录根（Tauri 的 bundle resources 在 Windows 就落在 exe 同级），
  这样 `windows_probe_bash` 的「exe 旁边 git/」分支也能命中，覆盖没读到环境变量的场景。

macOS 的 `bash` 用系统 `/bin/bash`（本来就存在），不需要 MinGit。

### D4. git 在三平台的取舍

- **Windows：随包 MinGit**（必需）。它同时提供 `git.exe`、`bash.exe` 与 coreutils，是「agent 的
  bash 工具能用」的前提。
- **Linux/macOS：系统 git 优先，随包 git 兜底。** 这两个平台没有官方 portable git 发行版：
  - deb 侧直接 `Depends: git`（apt 一定装得上）；
  - macOS 首次启动检测 `git --version`，缺失时提示安装 Command Line Tools（不影响启动）；
  - 「完全自包含」需要在 CI 里构建静态 git（Linux musl 静态、macOS 静态 + 自签），属于待验证
    项（见 tasks 的 spike）。若 spike 成本过高，就保留「系统 git 优先」并明确写入文档。

### D5. 许可证与体积

- `licenses/` 放原始许可证文本；`TOOLS-NOTICE.txt` 汇总：Node（MIT + 第三方）、Python（PSF）、
  Git（GPL-2.0，附源码地址）、fd（MIT/Apache-2.0）、ripgrep（MIT/Unlicense）。
- 体积预算（压缩后，单平台）：node ≈ +25 MB、python ≈ +20–35 MB、MinGit ≈ +25 MB（仅 Windows）、
  fd+rg ≈ +4 MB。合计 deb 75 MB → 150–180 MB；构建脚本必须支持 `SKIP_TOOLS=1`。

### D6. macOS 签名与公证

`scripts/notarize-mac.sh` 已经遍历 `Contents` 下所有 Mach-O 逐个签名，因此 node / python 里的
可执行文件、`.dylib`、`.so` 会被一起用 Developer ID 重新签名并随应用公证——不需要额外改动，但
**必须确认**签名后 `python3 -c "import ssl"` 之类还能跑（hardened runtime + dyld 缓存场景）。

## Risks / Trade-offs

- **体积**：安装包翻倍，用户下载成本上升；用「按需下载运行时」可以缓解但会牺牲离线可用性。
- **下载稳定性**：三个外部 host（nodejs.org、GitHub releases、python-build-standalone）；CI 需要
  缓存，失败要显式报错而不是产出残包。
- **Python 隔离**：随包 python 可能被 `PYTHONPATH` / 用户 site-packages 污染；桌面壳应设
  `PYTHONNOUSERSITE=1`，并避免设置 `PYTHONHOME`。
- **Windows 路径长度**：`node/lib/node_modules/npm` 层级较深，CI 需要 `core.longpaths`（release
  workflow 已有），打包路径尽量短。
- **npm 行为**：随包 npm 的全局安装会写进 node 目录；桌面壳应设置 `npm_config_prefix` 到数据目录，
  避免写入只读的安装目录。

## Migration

无数据迁移。升级安装包即获得随包运行时；旧版本安装目录里的 `<resources>/bin` 增量替换。用户已
自己安装的 node/python/git 不会冲突，因为随包路径在 PATH 前面（这也是期望行为）。
