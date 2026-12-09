# Proposal

## Why

桌面版的目标是「装上即用」，但内置 crate 仍有一批**外部命令行工具**依赖。每个外部工具都是一个
静默降级点：缺了不会报错，只会让某个功能返回空、返回错误，或者产出中文字体缺失的 PDF。上一轮
随包时我们已经踩过一次（`aupage`/`tansearch` 没随包，导出和全文检索直接不可用）。

现在梳理清楚哪些能用仓库里**已有的纯 Rust 依赖**替掉，把「必需的外部工具」压到最小。结论是：

- `fc-match`、`pandoc`、`mutool`、`pdftoppm`、`pdfinfo` 都可以去掉（或降级为可选）；
- `LibreOffice` 只能部分去掉（`.doc` / `.ppt` 旧二进制格式没有可用的纯 Rust 解析）；
- 不需要引入 pdfium / MuPDF 之类 native 库——`pdf_oxide`（已在 `agent-doc` 依赖树里，
  MIT/Apache-2.0）自带纯 Rust 渲染，但必须升到 0.3.78 才能正确渲染我们自己的 PDF。

## What Changes

- 先把 `pdf_oxide` 从 0.3.54 升到 0.3.78：0.3.54 会把 `markdown2pdf` / LibreOffice 产出的 PDF
  整页文字渲染成上下颠倒（本次实测），升级后恢复正常。
- `agent-image` 的 PDF 转图片增加原生渲染后端（`pdf_oxide::rendering`）并设为 auto 首选；
  `poppler`/`mupdf` 降级为兜底/显式后端——pdfTeX 类 PDF 的连字间距缺陷在 0.3.78 仍在，先不删。
- `agent-image::get_pdf_page_count` 改用 `pdf_oxide::PdfDocument::page_count()`，彻底去掉
  `pdfinfo` 子进程。
- `agent-doc` 的 Markdown→PDF 不再调用 `fc-match`：内嵌一款 CJK 字体（可用
  `AGENT_DOC_CJK_FONT` 覆盖），需要时再用 `fontdb` 扫系统字体兜底。
- `agent-doc` 的转换默认走 native 后端（`docx-rs` / `anytomd` / `markdown2pdf`），`pandoc` 仅
  作为显式可选后端（`--backend pandoc`），不再是「有就优先」。
- `agent-doc` 的 LibreOffice 依赖收敛：`.ods` 改走 `calamine`；`.odt` / `.odp` / UOF 用
  zip + XML 自研文本抽取；`.doc` / `.ppt` 保留「可选 LibreOffice，缺失时明确报错」。

## Capabilities

### New Capabilities

- `document-toolchain`: 文档与 PDF 处理的工具链契约——哪些格式由纯 Rust 处理、哪些命令是可选
  外部后端、缺失时的降级与报错行为。

### Modified Capabilities

<!-- 无：openspec/specs 目前为空。随包运行时见 desktop-bundled-runtime。 -->

## Impact

- `crates/agent-image`：`pdf2img.rs` 新增 native 后端；`Cargo.toml` 增加 `pdf_oxide`（与
  `agent-doc` 同版本，构建成本几乎为零）。
- `crates/agent-doc`：`convert/markdown_to_pdf.rs` 字体定位、`convert/mod.rs` 默认后端策略、
  `doc_preprocess.rs` 的格式分流。
- 资源：新增内嵌 CJK 字体（子集化后约 3–8 MB，若选全量 Noto Sans SC 约 10 MB）。
- 文档：`app/README.md` 的「仍依赖系统安装」列表收缩；`CHANGELOG.md` 说明用户可见变化。
- 不改变 CLI 参数：`agent-doc --backend native|pandoc|auto`、`agent-image --backend poppler|mupdf`
  继续可用（后两者需要系统安装对应工具）。

## Out of Scope

- `.doc` / `.ppt`（Word 97-2003 / PowerPoint 97-2003）纯 Rust 解析：无成熟实现，保留 LibreOffice
  作为可选依赖。
- `.odt` / `.odp` / UOF（`.uot/.uof/.uos/.uop`）**转出**为 OOXML：文本抽取可以做，但完整格式
  转换仍依赖 LibreOffice。
- `qsv`（polars，见 desktop-bundled-runtime 的记录）。
- `aupage` 的 Chrome/Chromium 高质量 PDF 路径：已经是可选增强，native 是默认回退。
- `nvidia-smi`（GPU 指标，已有 `None` 回退）。
