# Tasks

> 结论：**native 是唯一实现，外部工具依赖全部删除**（不再保留 poppler/mutool/pandoc/LibreOffice
> 分支）。已完成的部分见勾选；剩下的主要是三平台验收与语料回归。

## 0. 前置：pdf_oxide 升级

- [x] 0.1 `cargo update -p pdf_oxide --precise 0.3.78`：0.3.54 会把 markdown2pdf / LibreOffice
      产出的 PDF 渲染成上下颠倒
- [x] 0.2 `agent-doc` 单测、`cargo check --workspace --all-targets` 通过

## 1. PDF 页数（pdfinfo 移除）

- [x] 1.1 `agent-image::get_pdf_page_count` 改用 `pdf_oxide::PdfDocument::page_count()`
- [x] 1.2 单测：最小 PDF 页数为 1；页码越界报错；不再 spawn 子进程

## 2. PDF 渲染（poppler / mutool 移除）

- [x] 2.1 `pdf2img.rs` 重写为纯 Rust：`pdf_oxide::rendering::render_page` + 内存内裁白边/缩放，
      删除 `pdf_to_images_poppler` / `pdf_to_images_mutool` / `is_poppler_available` /
      `is_mutool_available` 与 `PdfBackend` 枚举
- [x] 2.2 CLI 去掉 `agent-image pdf2img --backend`
- [x] 2.3 单测：最小 PDF 渲染出 PNG（尺寸 ≥ MediaBox），无外部命令
- [ ] 2.4 语料回归：markdown2pdf / LibreOffice / wkhtmltopdf / pdfTeX / 扫描件 / 竖排；记录已知
      差异（pdfTeX 连字间距）

## 3. Markdown → PDF 字体（fc-match 移除）

- [x] 3.1 内嵌字体：`NotoSansSC-Regular-gb2312.ttf`（3.0 MB，OFL-1.1）+ `DroidSansFallbackFull.ttf`
      （4.0 MB，Apache-2.0）作为生僻字兜底；`assets/README.md` 记录子集生成命令
- [x] 3.2 `markdown_to_pdf.rs`：字体解析改为 `AGENT_DOC_CJK_FONT` → 内嵌 Noto 子集 → 内嵌 Droid，
      删除 `fc-match` 调用与字体名探测
- [x] 3.3 代码块中文：代码字体保持 Courier，`fallback_font_sources` 回退到内嵌字体（修掉 `???`）
- [x] 3.4 回归：中文标题/正文/表格/代码块/引号破折号 → PDF → 渲染成 PNG 目视检查通过

## 4. pandoc 移除

- [x] 4.1 删除 `convert/pandoc.rs` 与 `ConvertBackend`（auto/native/pandoc）
- [x] 4.2 CLI 去掉 `agent-doc convert --backend` 与 `--list-backends`；`--list-formats` 保留
- [x] 4.3 单测：`export_markdown` 出 PDF（`%PDF` 头、>1 KB）；未知格式报错
- [ ] 4.4 回归：复杂 Markdown（表格、脚注、图片、嵌套列表、代码块）→ PDF/DOCX；DOCX → Markdown

## 5. LibreOffice 移除

- [x] 5.1 `doc_preprocess.rs` 重写：只做「扩展名写错的 OOXML 改名」，删除 `soffice` 调用、ODF/UOF
      转换与 `locate_libreoffice`
- [x] 5.2 `.xls` / `.ods`：`extract_excel` 改用 `calamine::open_workbook_auto`（xls/xlsx/xlsb/ods）
- [x] 5.3 `.odt` / `.odp`：`zip` + `quick-xml` 读 `content.xml`（按段落/幻灯片/表格单元格排版）
- [x] 5.4 `.doc` / `.ppt`：报错提示「先另存为 .docx/.pptx」，不再尝试外部转换
- [x] 5.5 测试夹具：`testdata/a.odt`、`testdata/b.ods`（LibreOffice 生成，已提交），单测覆盖 ODT 文本、
      ODS 单元格、旧版二进制报错文案
- [ ] 5.6 UOF（`.uot/.uof/.uos/.uop`）：当前按不支持处理，如需支持再单独实现（XML 结构，纯 Rust 可做）

## 6. 收尾

- [x] 6.1 `app/README.md`：从「仍依赖系统安装」移除 pandoc/mutool/pdftoppm/pdfinfo/fc-match/LibreOffice，
      写明 `.doc`/`.ppt` 需另存；字体与渲染方案一并说明
- [x] 6.2 `CHANGELOG.md`：英文在前、中文在后，说明新增内嵌字体、纯 Rust 处理、移除外部依赖与 `--backend`
- [ ] 6.3 三平台验证：在**未安装** poppler/mupdf/pandoc/fontconfig/LibreOffice 的环境（或清空 PATH 的
      Linux 容器）里跑通 `agent-image pdf2img`、`agent-doc convert -f pdf`、ODS/ODT 提取、页数
- [x] 6.4 已知问题记录完毕：PDF 使用 **Type 1（PostScript/CFF）字体**时（LaTeX、ps2pdf/Ghostscript
      等），pdf_oxide 会在个别位置多出空格（`fi le`、`previ ew`）；与产出器无关，TrueType/CID 不受影响。
      解决路线见 [`pdf-render-compat`](../pdf-render-compat/proposal.md)（评估改用纯 Rust 的 hayro）。
