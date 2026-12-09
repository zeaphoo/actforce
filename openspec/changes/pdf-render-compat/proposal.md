# Proposal

## Why

上一轮把 PDF 处理全部换成纯 Rust 之后，`agent-image pdf2img` 用 `pdf_oxide::rendering` 光栅化。
实测发现：**PDF 里使用 Type 1（PostScript/CFF）字体时，渲染出的文字会在个别位置多出空格**
（`previ ew`、`fi nally`、`offi ces`）。

- 与 PDF 由谁生成**无关**：pdfTeX（TeX Live `preview.pdf`）和 Ghostscript `ps2pdf`（Times-Roman，
  Standard 编码）两个独立产出器都能复现；
- 原始 PDF 的 content stream 里没有空格（`[(preview)]TJ`），是渲染器算错字形推进宽度；
- Poppler / MuPDF / hayro 渲染同一批文件都正常；
- 当前只影响「用户上传 PDF → 渲染成图片 → 视觉模型识别」这一条路径，文本抽取与浏览器预览不受影响。

影响是"视觉模型偶尔把单词读错"，但这是用户可见的质量问题，需要一条明确的修复路线。

## What Changes

- 记录问题与候选方案对比（本变更的 design.md），作为后续决策依据。
- 推荐把**光栅化后端换成 `hayro`**（纯 Rust，MIT/Apache，`#![forbid(unsafe_code)]`）：
  实测同一批 PDF 渲染正确，性能 23–51 ms/页（2× 缩放），且它已经间接在我们依赖树里
  （`vello_cpu` 由 `ofd-file` 使用）。
- `pdf_oxide` 继续负责文本抽取；`agent-image` 的渲染与页数改用 `hayro`（页数用 `Pdf::pages().len()`）。
- 迁移前先建语料回归（见 tasks），确认 CJK、扫描件、表单、加密 PDF 与现有行为一致。

## Capabilities

### New Capabilities

- `pdf-rasterization`: PDF 页光栅化的后端契约——支持的字体类型、语料回归要求、失败时的行为。

### Modified Capabilities

<!-- 无：openspec/specs 目前为空。 -->

## Impact

- `crates/agent-image`：`pdf2img` 换后端；`pdf_oxide` 依赖移出（或仅保留页数用途，视迁移结果）。
- 依赖：新增 `hayro`（Apache-2.0/MIT）；`vello_cpu`、`kurbo` 等已在树里。
- 打包：二进制体积变化待测（`hayro` + `vello_cpu` 与 `ofd-file` 共用，增量应小于 `pdf_oxide`
  的 `rendering` feature 带来的 tiny-skia/hayro-jbig2/fontdb）。
- 文档：`app/README.md` 的已知问题删掉 Type 1 限制；`CHANGELOG` 记录修复。

## Out of Scope

- 用 MuPDF / Poppler / PDFium 作为后端（见 design.md 的许可证分析，MuPDF AGPL-3.0、Poppler GPL-2.0
  都不适合闭源分发；PDFium 是备选，但会引入 native 库）。
- 文本抽取后端替换（`agent-doc` 仍用 `pdf_oxide` / `kreuzberg`）。
- 自己给 `pdf_oxide` 提 PR 修 Type 1（可作为并行路线，见 tasks）。
