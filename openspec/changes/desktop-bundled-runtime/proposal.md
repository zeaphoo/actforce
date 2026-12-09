# Proposal

## Why

桌面版（`app/`）现在只随包自家 Rust 工具（`actforce`、`agent-doc`、`aupage`、`tansearch`、
`agent-image`、`agent-gui`、`ofd-file`），agent 日常要用的 `git` / `rg` / `fd` / `node` /
`python` 仍靠用户机器自己装。Windows 上这个问题最严重：

- `quickpi-tools` 的 shell 探测**没有 `cmd.exe` 回退**（`os_env.rs` 模块注释），找不到 bash 就直接
  `ExecutionError::ShellUnavailable`。也就是说没装 Git for Windows 的 Windows 用户，agent 的
  bash 工具完全不可用。
- `quickpi-tools::os_env::windows_probe_bash` 已经会去找「可执行文件旁边的 `git/`」和
  `PI_STAR_GIT_HOME`，只是桌面壳一直没把 Git 放进去。
- agent-core 的 bash 白名单里有 `git` / `rg` / `node` / `npm` / `python` / `python3` / `pip`，
  缺了这些二进制，模型的常规命令要么报错要么落到「命令未找到」。

目标与 pi-star 一致：**安装包自带运行时，目标机器不需要预装 Node、Python、Git**。

## What Changes

- 新增 `packaging/tools.json`：钉住 node / python / fd / ripgrep / MinGit 的版本、下载地址与
  sha256，作为唯一版本源。
- 新增 `scripts/prepare-desktop-tools.mjs`（参照 pi-star 的 `prepare-pi-runtime.mjs`）：按平台
  下载、校验、解压到 `app/.bundle-stage/`，并写入许可证与 `TOOLS-NOTICE.txt`。
- 随包内容（三平台）：
  - `node`：官方 Node.js 22 LTS 发行包整目录（npm 需要 `lib/node_modules`）。
  - `python`：`astral-sh/python-build-standalone` 的 `install_only` 构建，含 `pip`。
  - `fd`、`ripgrep`：官方 release 二进制（复用 pi-star 的 target 映射表）。
  - `git`：Windows 用 **MinGit**（自带 `git.exe` + `usr/bin/bash.exe` + coreutils）；Linux/macOS
    优先用系统 git，随包 git 作为兜底（静态构建方式待 spike 验证）。
- 桌面壳注入运行环境：`<resources>/bin`、`<resources>/node/bin`、`<resources>/python/bin`、
  Windows 再加 `<resources>/git/{cmd,usr/bin,bin}`；并设置 `PI_STAR_GIT_HOME` / `PI_STAR_BASH`
  指向随包 Git，供 `quickpi-tools` 现有的探测逻辑直接命中。
- `scripts/package-desktop.sh` 调用 prepare 脚本；CI 以 `packaging/tools.json` 的哈希做缓存，
  并支持 `SKIP_TOOLS=1` 复用已有暂存目录。
- 安装包体积会明显增长（预估 +60–100 MB 压缩后），在文档中写明。

## Capabilities

### New Capabilities

- `desktop-runtime`: 桌面安装包随包运行时的内容、版本钉法、目录布局、PATH/环境变量注入、
  许可证与体积预算契约；三平台「装上即用」的验收标准。

### Modified Capabilities

<!-- 无：openspec/specs 目前为空。

现有 app/README.md「随包依赖」一节按本变更收尾后更新为最终事实。 -->

## Impact

- 打包：新增 `packaging/tools.json`、`scripts/prepare-desktop-tools.mjs`；改
  `scripts/package-desktop.sh`、`.github/workflows/release.yml`（缓存与 SKIP 开关）。
- 桌面壳：`app/src/config.rs` 增加运行时目录解析与 PATH 拼装；`app/src/supervisor.rs` 注入
  `PI_STAR_GIT_HOME` / `PI_STAR_BASH`。
- 文档：`app/README.md`、根 `README.md`（桌面一节）补充随包内容与体积。
- 体积：deb 约 75 MB → 150–180 MB；dmg/exe 同量级增长。CI 单平台构建时间增加（下载 + 解压）。
- 法律：新增 node / python / git / fd / ripgrep 的许可证文件与 `TOOLS-NOTICE.txt`，Git 需附源码
  获取地址（GPL-2.0）。

## Out of Scope

- **qsv 不随包**（本次明确不做）：需要 polars，二进制约 44 MB（Linux musl 实测），且官方 x86_64
  预编译按 `x86-64-v3`（AVX2/FMA/BMI）编译，老 CPU / 保守 CPU 模型的虚拟机会 SIGILL；另外 Docker
  里钉的 12.0.0 与上游 30.0.0 存在版本漂移。后续单独变更处理。
- `agent-crawl`、`teamchat-server` 不随包（前者按产品决定，后者是企业版服务）。
- `llama-server`、`pandoc`、`mutool`、`pdftoppm`、`pdfinfo`、`fc-match`、Chrome/Chromium、
  `jq`、`make` 仍依赖系统安装。
- 不做「运行时版本自更新」；升级靠重新发版。
