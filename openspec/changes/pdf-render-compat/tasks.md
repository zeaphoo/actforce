# Tasks

> 状态：仅记录问题与方案对比，尚未迁移。

## 1. 问题确认（已完成）

- [x] 1.1 复现：pdfTeX / Ghostscript 两个独立产出器都出现 Type 1 字体的多余空格
- [x] 1.2 排除产出器因素：原始 content stream 无空格（`[(preview)]TJ`），是渲染器推进宽度算错
- [x] 1.3 对照：poppler / MuPDF 正常，hayro 0.10 正常
- [x] 1.4 许可证核对：MuPDF = AGPL-3.0/商业（不可用），Poppler = GPL-2.0（不可用），
      hayro = MIT/Apache，pdfium-render = MIT/Apache 绑定 + BSD-3 库

## 2. 语料与基线

- [x] 2.1 `crates/agent-image/testdata/type1-times.pdf`（Ghostscript 生成的 base-14 Type 1 样本，2.5 KB）
      已提交；TeX/CJK 样本用本机语料人工验证（体积大，未提交）
- [x] 2.2 目视基线：TeX `preview.pdf`（29 页）、`ps2pdf` Type1、LibreOffice CJK、markdown2pdf CJK
      用旧后端（pdf_oxide）与新后端（hayro）各渲染一遍，已确认 hayro 全部正确
- [x] 2.3 CI 冒烟：`pdf2img` 单测覆盖 Type1 样本、最小 PDF、页码越界、页数

## 3. 迁移到 hayro

- [x] 3.1 `agent-image` 引入 `hayro = "=0.10.0"`；`pdf2img` 改为 `hayro::render` +
      `InterpreterSettings::default()`（内置标准 14 字体与 CMap）；页数用 `Pdf::pages().len()`
- [x] 3.2 没有保留双后端开关：迁移前后用同一批语料人工对比，确认 hayro 在 4 类样本上都正确，
      直接切换（少一份代码、少一条分支）
- [x] 3.3 `pdf_oxide` 从 `agent-image` 依赖中移除（`agent-doc` 仍用它的文本抽取）
- [x] 3.4 性能：29 页 TeX 文档首尾耗时与 pdf_oxide 同量级；`RenderCache` 跨页复用
- [x] 3.5 体积：`agent-image` release 28.5 MB（pdf_oxide）→ **22.1 MB**（hayro），与 `ofd-file`
      共用 `vello_cpu`
- [ ] 3.6 跟进：非嵌入 CJK 字体（老式中文 PDF）目前回退到内置拉丁字体，可能缺字；
      可在 `font_resolver` 里接 `agent-doc` 的内嵌 Noto 子集

## 4. 文档与收尾

- [x] 4.1 `app/README.md`：PDF 渲染改为 hayro 的说明，删掉 Type 1 已知问题
- [x] 4.2 `CHANGELOG.md`：英文在前、中文在后，说明「PDF→图片改用 hayro，Type 1 字体不再多空格」
- [x] 4.3 同步 `remove-external-tool-deps` 的 6.4（改为已完成并指向本变更）

## 5. 并行/备选

- [ ] 5.1 给 pdf_oxide 上游提 issue（附 TeX 与 ps2pdf 两个最小复现），跟踪 Type 1 修复
- [ ] 5.2 若 hayro 语料不达标：评估 `pdfium-render` + 预编译 `libpdfium`
      （每平台 +10–20 MB，macOS 随包签名）
- [ ] 5.3 明确不采用：MuPDF（AGPL/商业）、Poppler（GPL-2.0）
