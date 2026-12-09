# Design

## Context

桌面安装包现在随包自家的 Rust 工具（`actforce`、`agent-doc`、`aupage`、`tansearch`、
`agent-image`、`agent-gui`），但文档/图片处理链路里还有一批外部命令。逐个看了调用点与替代
可能性，结论如下。

## 依赖清单与判定

| 外部工具 | 调用点 | 现在的作用 | 能否去掉 | 替代方案 |
| --- | --- | --- | --- | --- |
| `fc-match` | `agent-doc/src/convert/markdown_to_pdf.rs:109`（`get_font_file_via_fc_match`） | 把字体名解析成字体文件路径，供 `markdown2pdf` 嵌入 CJK 字体 | ✅ 能 | 内嵌一款 Noto Sans SC 子集，`FontSource::File(<resource>)`；`AGENT_DOC_CJK_FONT` 仍可覆盖；再用 `fontdb` 扫系统字体作兜底 |
| `pandoc` | `agent-doc/src/convert/mod.rs:79`（`resolve_backend` 有 pandoc 就优先）、`mod.rs:124`、`mod.rs:156`（md→pdf 的 native 失败后兜底）、`mod.rs:261`（`export_markdown`）；实现见 `convert/pandoc.rs` | md↔docx、md→pdf(xelatex) | ✅ 能 | native 后端本来就齐全：`markdown_to_docx.rs`（docx-rs）、`docx_to_markdown.rs`、`markdown_to_pdf.rs`（markdown2pdf）。把默认策略改成 native，`--backend pandoc` 保留为可选 |
| `mutool` | `agent-image/src/pdf2img.rs`（`pdf_to_images` 的 auto 第二顺位、`PdfBackend::MuPDF`）、`get_pdf_page_count` | PDF 渲染成 PNG | ✅ 能 | `pdf_oxide` 0.3.x 自带纯 Rust 渲染：`rendering::render_page(doc, page, &RenderOptions { dpi, format, background, render_annotations, .. })` → `RenderedImage { data, width, height, format }`，支持 PNG/JPEG/RawRgba8、`render_page_region`、`render_page_fit` |
| `pdftoppm` | `agent-image/src/pdf2img.rs`（auto 第一顺位、`PdfBackend::Poppler`） | 同上 | ✅ 能 | 同上。渲染后端收敛成一个 native 实现，`--backend poppler/mupdf` 保留给「系统装了且想要更高兼容性」的场景 |
| `pdfinfo` | `agent-image/src/pdf2img.rs:295` `get_pdf_page_count` | 读页数 | ✅ 能（最容易） | `pdf_oxide::PdfDocument::page_count()` / `page_count_u32()`，或 `lopdf` |
| `libreoffice` / `soffice` | `agent-doc/src/doc_preprocess.rs:246` `convert_with_libreoffice`，触发条件见 `target_ext_for`（OLE2 `.doc/.xls/.ppt`、ODF `.odt/.ods/.odp`、UOF `.uot/.uof/.uos/.uop`） | 转成 OOXML 再处理 | ⚠️ 部分能 | `.ods` → `calamine` 直读（已在依赖里）；`.odt/.odp` 与 UOF 是 zip+XML，可自研文本抽取；`.doc/.ppt` 旧二进制无成熟纯 Rust 解析，保留可选 |
| Chrome / Chromium | `aupage/src/main.rs:104,121`（`has_chrome()`） | HTML→PDF 的高质量路径 | ✅ 已经是可选 | native（`ironpress` / `html2pdf`）是默认回退，装 Chrome 只是更还原 |
| `nvidia-smi` | `actforce-core/src/system_metrics.rs:140` | GPU 指标 | ✅ 已经是可选 | 返回 `None` 即可，属于监控增强 |
| `qsv` | `agent-core/src/executor.rs:994`、`common/src/qsv.rs` | CSV SQL | ❌ 不划算 | 需要 polars；维持外部依赖（见 `desktop-bundled-runtime`） |

## 关键结论

1. **不需要引入 pdfium / MuPDF / poppler 之类 native 库。** `pdf_oxide` 已经在 `agent-doc` 的
   依赖树里（用于 PDF 文本抽取），版本 `0.3.x`，许可证 MIT OR Apache-2.0，渲染 API 完整；
   `agent-image` 直接复用同一 crate，构建成本几乎为零（同一份依赖只编一次）。
2. **`pdfinfo` 是最容易摘掉的**：一个 `page_count()` 调用，10 行以内。
3. **`pandoc` 只影响「默认优先谁」**：native 覆盖了 md→pdf / md→docx / docx→md，改默认策略即可，
   但要做一次复杂 Markdown（表格、脚注、图片、嵌套列表、代码块）与 DOCX 的回归对比。
4. **`fc-match` 的替代需要一次取舍**：
   - 内嵌字体：输出确定、Linux 无中文字体的机器也能出正确 PDF；代价 3–8 MB（子集）到 10 MB（全量）。
   - `fontdb` 扫系统字体：零体积，但 Linux AppImage 用户机器上可能没有任何中文字体，结果是豆腐块。
   - 建议：**内嵌子集 + `AGENT_DOC_CJK_FONT` 覆盖 + `fontdb` 兜底**，三者按优先级取。
5. **LibreOffice 是唯一无法完全摘掉的大件**（安装体积数百 MB，不可能随包）：
   - `.ods` 应该改走 `calamine`（今天绕道 LibreOffice 转 xlsx 是多余的一跳）；
   - `.odt` / `.odp` / UOF 的**文本抽取**可以纯 Rust 做（`zip` + `quick-xml` 读 `content.xml`）；
   - `.doc` / `.ppt` 的**提取**保留 LibreOffice，缺失时报一条明确错误（今天对 ODF 是 `warn` 后
     继续，最终表现成「提取失败」，容易误判）。

## 分阶段与优先级

1. **P0（小）**：`pdfinfo` → `pdf_oxide::page_count`；`fc-match` → 内嵌字体 + `AGENT_DOC_CJK_FONT`。
2. **P1（中）**：`pdf2img` 增加 native 后端并设为 auto 首选；poppler/mupdf 变可选。
3. **P2（中）**：`pandoc` 默认策略改为 native（保留显式后端），做 Markdown/DOCX 回归。
4. **P3（中）**：`.ods` 走 `calamine`；`.odt/.odp/UOF` 自研文本抽取。
5. **P4（不做）**：`.doc/.ppt` 纯 Rust 解析；`qsv`。

## Risks / Trade-offs

- **渲染兼容性**：`pdf_oxide` 是纯 Rust 渲染，复杂版式（透明度、渐变、特殊字体、表单）与
  poppler/MuPDF 会有像素级差异，需要固定样本回归（视觉对比 + 关键文本可提取）。
- **Markdown→PDF 质量**：`markdown2pdf` 对复杂表格/分页的控制不如 LaTeX（pandoc+xelatex），
  字体子集化后还要确认中文标点、CJK 断行、等宽字体（代码块）表现。
- **`--backend` 语义**：外部后端保留但不再是 auto 首选，需要在帮助文本与 README 里写清楚
  「装了才有用」。
- **内嵌字体许可证**：Noto Sans SC 是 OFL-1.1，随包需要带 `OFL.txt`，与随包运行时的许可证目录
  合并管理。

## Migration

- 无数据迁移。
- 行为变化（用户可感知）：不再需要安装 pandoc/poppler/mupdf 就有 PDF 转图、页数与中文 PDF 导出；
  显式传 `--backend pandoc` 但未安装时，报错文案要明确指出「该后端需要系统安装 pandoc」。
