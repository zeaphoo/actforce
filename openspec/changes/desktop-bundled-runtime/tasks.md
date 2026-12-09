# Tasks

> 状态：仅记录结论，尚未实施。所有任务默认未勾选。

## 1. 版本与准备脚本

- [ ] 1.1 新增 `packaging/tools.json`：钉 node 22 LTS、python-build-standalone（`install_only`）、
      fd、ripgrep、MinGit 的版本 / 资产名 / sha256；写一个 `--verify` 模式校验所有资产存在且哈希匹配
- [ ] 1.2 新增 `scripts/prepare-desktop-tools.mjs`：按 `--platform/--arch/--out` 下载并解压到
      `app/.bundle-stage/{node,python,git,bin,licenses}`；已就绪（meta 一致）时跳过，`--force` 重建
- [ ] 1.3 生成 `TOOLS-NOTICE.txt` 与 `licenses/`（Node、PSF、GPL-2.0 源码地址、fd、ripgrep）；
      在 deb/dmg/NSIS 资源里随包
- [ ] 1.4 下载全部走 sha256 校验，失败即 `exit 1`；网络错误给出可读提示（不产出残包）

## 2. 桌面壳运行时注入

- [ ] 2.1 `app/src/config.rs`：新增运行时目录解析（`node`/`python`/`git` 是否存在），把
      node/python/(win)git 的 bin 目录按 D3 顺序拼进 `PathBuf` 列表
- [ ] 2.2 `app/src/supervisor.rs`：spawn 时注入 `PI_STAR_GIT_HOME`、`PI_STAR_BASH`（Windows）、
      `PYTHONNOUSERSITE=1`、`npm_config_prefix=<app data>/npm`；`PATH` 使用 2.1 的结果
- [ ] 2.3 Windows：确认 Tauri 把资源落在 exe 同级 `git/`，验证 `windows_probe_bash` 的两个分支
      （环境变量 / exe 旁目录）都能命中；补一个 `cargo test` 或脚本级断言
- [ ] 2.4 单测/脚本级检查：PATH 顺序在缺少某个运行时目录时不影响启动（缺啥少啥，不 panic）

## 3. 打包与 CI

- [ ] 3.1 `scripts/package-desktop.sh`：调用 prepare 脚本；支持 `SKIP_TOOLS=1`；把 node/python/git/
      licenses 一并写进 `.bundle-resources.json`
- [ ] 3.2 `.github/workflows/release.yml`：为 `app/.bundle-stage` 加 `actions/cache`，key 用
      `packaging/tools.json` 的哈希；Windows 保留 `core.longpaths`
- [ ] 3.3 `.github/workflows/ci.yml`：只校验 prepare 脚本可解析 / `packaging/tools.json` 合法，
      不做全量下载
- [ ] 3.4 体积报告：构建后打印各平台安装包大小，超过预算（deb 180 MB）时给出警告

## 4. git 的三平台策略

- [ ] 4.1 Windows：接入 MinGit，验证 `git --version`、`bash -lc 'uname -s'`、coreutils（`ls`/`grep`）
- [ ] 4.2 Linux：deb 增加 `Depends: git`；若要求完全自包含，spike「musl 静态 git」构建（预期
      ~15–20 MB，需裁剪 perl/python 依赖）
- [ ] 4.3 macOS：启动时检测 `git --version`，缺失给出可读提示；spike 静态 git + Developer ID 签名
      的可行性
- [ ] 4.4 依据 spike 结果，把「系统 git 优先 / 随包 git 兜底」的最终形态写回 `app/README.md`

## 5. 验收

- [ ] 5.1 Linux（deb 解包环境）：`node -v`、`npm -v`、`python3 -V`、`pip -V`、`rg --version`、
      `fd --version`、`git --version`、`bash -lc 'echo ok'` 全部来自资源目录
- [ ] 5.2 macOS（签名后的 .app）：同上，且公证后 `python3 -c "import ssl, sqlite3"` 正常
- [ ] 5.3 Windows（NSIS 安装）：`where git`、`where bash`、`git --version`、`bash -lc 'uname -s'`、
      `python -V`、`node -v` 全部命中安装目录
- [ ] 5.4 agent 端到端：QuickPI 的 bash 工具在无系统 git/node/python 的机器（或清空 PATH 的环境）
      上可以跑通 `git status`、`python3 -c "print(1)"`、`node -e "console.log(1)"`
- [ ] 5.5 体积与文档：安装包体积写进 `app/README.md`；`CHANGELOG.md` 补英文在前、中文在后两条

## 6. 明确不做（本变更范围外）

- [ ] 6.1 qsv：单独变更处理（polars 体积、x86-64-v3/AVX2 兼容性、Docker 与桌面版版本漂移）
- [ ] 6.2 `llama-server`、`pandoc`、`mutool`/`pdftoppm`/`pdfinfo`/`fc-match`、Chrome、`jq`、`make`
      仍依赖系统安装
- [ ] 6.3 `agent-crawl`、`teamchat-server` 不随包
