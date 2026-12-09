# Design

## Context

桌面安装包现在随包自家的 Rust 工具（`actforce`、`agent-doc`、`aupage`、`tansearch`、
`agent-image`、`agent-gui`），但文档/图片处理链路里还有一批外部命令。逐个看了调用点与替代
可能性，结论如下。

## 实测（2026-12-09，写这份分析时跑的）

只读 API 文档是不够的，先用真实语料把「纯 Rust 渲染器能不能替掉 poppler/mutool」跑了一遍。
测试方法是给 `agent-doc` 临时加一个 example（已删除），用 `pdf_oxide::rendering::render_page`
渲染第 1 页，再用 `pdftoppm` 渲染同一页做肉眼对比。

语料与结果：

| PDF 产出器 | pdf_oxide 0.3.54 | pdf_oxide 0.3.78 |
| --- | --- | --- |
| `markdown2pdf`（我们自己的 md→PDF） | ❌ 整页文字上下颠倒 | ✅ 正确，中文正常 |
| LibreOffice 24.2（CJK） | ❌ 整页文字上下颠倒 | ✅ 正确（标题有轻微字距问题） |
| wkhtmltopdf / Qt 5.15（CJK） | ✅ 正确 | ✅ 正确 |
| pdfTeX（TeX Live 的 `preview.pdf`，29 页） | ⚠️ 连字处插入空格：`previ ew`、`fi le`、`t i ght`、`web-defi ned` | ⚠️ **仍然存在**（输出字节数完全一致） |

结论：

- **必须先升级到 0.3.78**（当前 lock 是 0.3.54）：0.3.54 对 markdown2pdf / LibreOffice 产出的
  PDF 会把文字整体上下翻转，直接不可用。`cargo update -p pdf_oxide --precise 0.3.78` 之后这两类
  恢复正常，`agent-doc` 的 30 个单测也通过。
- `page_count()` 实测与 `pdfinfo`/`pdftoppm` 一致（1 / 29 / 1 页），`pdfinfo` 可以立刻摘掉。
- `pdfTeX` 类 PDF 的**连字/字距**缺陷在 0.3.78 仍然存在，属于渲染保真度问题，不是崩溃。影响是
  PDF→图片后文字里多出空格（如果下游是 OCR/视觉模型，会看到 `fi le` 这种词）。
- `pdf_oxide` 的 `rendering` feature 依赖 `tiny-skia`、`fast_image_resize`、`hayro-jbig2`、
  `fontdb` + `rustybuzz`，**全是纯 Rust**，不链接 fontconfig/poppler，随包没有 native 库负担。
- 顺手测出 `markdown2pdf` 自己的一个 bug：代码块字体写死 `FontSource::Builtin("Courier")`，
  里面出现中文就变 `???`（poppler 与 pdf_oxide 渲染都一样，不是渲染器的问题）。

## 依赖清单与判定

| 外部工具 | 调用点 | 现在的作用 | 能否去掉 | 替代方案 |
| --- | --- | --- | --- | --- |
| `fc-match` | `agent-doc/src/convert/markdown_to_pdf.rs:109`（`get_font_file_via_fc_match`） | 把字体名解析成字体文件路径，供 `markdown2pdf` 嵌入 CJK 字体 | ✅ 能 | 内嵌一款 Noto Sans SC 子集，`FontSource::File(<resource>)`；`AGENT_DOC_CJK_FONT` 仍可覆盖；再用 `fontdb` 扫系统字体作兜底 |
| `pandoc` | `agent-doc/src/convert/mod.rs:79`（`resolve_backend` 有 pandoc 就优先）、`mod.rs:124`、`mod.rs:156`（md→pdf 的 native 失败后兜底）、`mod.rs:261`（`export_markdown`）；实现见 `convert/pandoc.rs` | md↔docx、md→pdf(xelatex) | ✅ 能 | native 后端本来就齐全：`markdown_to_docx.rs`（docx-rs）、`docx_to_markdown.rs`、`markdown_to_pdf.rs`（markdown2pdf）。把默认策略改成 native，`--backend pandoc` 保留为可选 |
| `mutool` | `agent-image/src/pdf2img.rs`（`pdf_to_images` 的 auto 第二顺位、`PdfBackend::MuPDF`）、`get_pdf_page_count` | PDF 渲染成 PNG | ⚠️ 现在还不能完全替代 | `pdf_oxide` **0.3.78** 的 `rendering::render_page` 对我们自己的、LibreOffice、Qt 产出的 PDF 都正确，但 **pdfTeX 产出的 PDF 连字处会多出空格**（见上表）。所以：native 设为 auto 首选，poppler/mutool 先保留为兜底/显式后端 |
| `pdftoppm` | `agent-image/src/pdf2img.rs`（auto 第一顺位、`PdfBackend::Poppler`） | 同上 | ⚠️ 同上 | 同上；等 pdf_oxide 修掉连字间距 or 语料回归通过后再删 |
| `pdfinfo` | `agent-image/src/pdf2img.rs:295` `get_pdf_page_count` | 读页数 | ✅ 能（最容易） | `pdf_oxide::PdfDocument::page_count()` / `page_count_u32()`，或 `lopdf` |
| `libreoffice` / `soffice` | `agent-doc/src/doc_preprocess.rs:246` `convert_with_libreoffice`，触发条件见 `target_ext_for`（OLE2 `.doc/.xls/.ppt`、ODF `.odt/.ods/.odp`、UOF `.uot/.uof/.uos/.uop`） | 转成 OOXML 再处理 | ⚠️ 部分能 | `.ods` → `calamine` 直读（已在依赖里）；`.odt/.odp` 与 UOF 是 zip+XML，可自研文本抽取；`.doc/.ppt` 旧二进制无成熟纯 Rust 解析，保留可选 |
| Chrome / Chromium | `aupage/src/main.rs:104,121`（`has_chrome()`） | HTML→PDF 的高质量路径 | ✅ 已经是可选 | native（`ironpress` / `html2pdf`）是默认回退，装 Chrome 只是更还原 |
| `nvidia-smi` | `actforce-core/src/system_metrics.rs:140` | GPU 指标 | ✅ 已经是可选 | 返回 `None` 即可，属于监控增强 |
| `qsv` | `agent-core/src/executor.rs:994`、`common/src/qsv.rs` | CSV SQL | ❌ 不划算 | 需要 polars；维持外部依赖（见 `desktop-bundled-runtime`） |

## 关键结论

1. **不需要引入 pdfium / MuPDF / poppler 之类 native 库。** `pdf_oxide` 已经在 `agent-doc` 的
   依赖树里（用于 PDF 文本抽取），许可证 MIT OR Apache-2.0，`rendering` feature 也是纯 Rust；
   `agent-image` 直接复用同一 crate，构建成本几乎为零（同一份依赖只编一次）。**前提是升到
   0.3.78**：0.3.54 会把我们自己的 PDF 渲染成上下颠倒。
2. **`pdfinfo` 是最容易摘掉的**：一个 `page_count()` 调用，10 行以内，实测页数与 pdfinfo 一致。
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

### 关于「native 路线」

「native 路线」不是外部工具缺席时的备选分支，而是**唯一能随包、能在三平台一致、能自己测的实现**；
真正要被删掉的是外部工具那条分支。但顺序不能倒过来：

- 先把 native 做到能覆盖全部必需用例（含我们自己 `markdown2pdf` 产出的 PDF——这次踩到的
  「渲染器看不懂自己 writer 的输出」就是典型例子），再删外部后端；
- 外部后端保留的成本很低（`is_available()` 探针 + 两个函数 + `--backend` 分支，约 30 行），
  而且还能当调试/对照用（本次分析就是靠 `pdftoppm` 对照才发现翻转 bug 的）；
- 在 pdfTeX 连字间距修好之前，直接删掉 poppler/mutool 会让「用户上传的 TeX 论文」转出来的图片
  带多余空格，属于可感知的质量回退。

所以短期结论：**native 当默认，外部工具当兜底**（不再是「有就用」的首选）；等语料回归全绿，
再删外部分支并把 `--backend` 收敛成 `native`。

## 分阶段与优先级

1. **P0（小）**：`pdf_oxide` 升到 0.3.78；`pdfinfo` → `page_count()`；`fc-match` → 内嵌字体 +
   `AGENT_DOC_CJK_FONT`（顺带修 `markdown2pdf` 代码块 CJK 变 `???` 的字体配置）。
2. **P1（中）**：`pdf2img` 增加 native 后端并设为 auto 首选，poppler/mupdf 退到兜底；建立语料
   回归（markdown2pdf / LibreOffice / Qt / pdfTeX / 扫描件）。
3. **P2（中）**：`pandoc` 默认策略改为 native（保留显式后端），做 Markdown/DOCX 回归。
4. **P3（中）**：`.ods` 走 `calamine`；`.odt/.odp/UOF` 自研文本抽取。
5. **P4（待上游）**：pdf_oxide 的 pdfTeX 连字间距问题；修好且语料通过后，删掉 poppler/mupdf 分支
   与 `PdfBackend` 枚举。
6. **不做**：`.doc/.ppt` 纯 Rust 解析；`qsv`。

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
