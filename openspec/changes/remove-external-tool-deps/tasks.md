# Tasks

> 状态：分析结论已定，尚未实施。所有任务默认未勾选。

## 0. pdf_oxide 升级（P0，前置条件）

- [ ] 0.1 `cargo update -p pdf_oxide --precise 0.3.78` 并锁定；确认 `agent-doc` 单测与
      `cargo check --workspace --all-targets` 通过（本次分析已在本机验证过一遍）
- [ ] 0.2 清理 lock 里被牵连的依赖（`taffy`、`zip`、`uuid` 等）确认无行为差异
- [ ] 0.3 建立渲染语料：`markdown2pdf` / LibreOffice / wkhtmltopdf / pdfTeX / 扫描件 / 竖排，
      作为后续 native 渲染的回归基线（对比 poppler 输出）

## 1. pdfinfo（P0，最容易）

- [ ] 1.1 `agent-image/src/pdf2img.rs::get_pdf_page_count` 改用
      `pdf_oxide::PdfDocument::page_count()`；删除 `pdfinfo` / `mutool info` 子进程分支
- [ ] 1.2 单测：正常 PDF、加密 PDF、损坏 PDF、0 页；断言不再 spawn 子进程

## 2. fc-match（P0）

- [ ] 2.1 选一款 CJK 字体（Noto Sans SC，OFL-1.1），子集化到 3–8 MB，放进
      `crates/agent-doc/assets/`（或随包 resources），编译期 `include_bytes!` 或运行时按资源目录加载
- [ ] 2.2 `markdown_to_pdf.rs`：字体解析顺序改为 `AGENT_DOC_CJK_FONT` → 内嵌字体 → `fontdb`
      扫系统字体（纯 Rust），删除 `fc-match` 调用
- [ ] 2.3 回归：中文标题/正文/表格/代码块各出一份 PDF，检查字形、断行、标点挤压、等宽字体
- [ ] 2.4 随包 `OFL.txt`，并入 `licenses/` 管理

## 3. PDF 渲染（P1）

- [ ] 3.1 `agent-image` 增加 `pdf_oxide = { version = "0.3.78", features = ["rendering"] }`，
      新增 `pdf_to_images_native`（`RenderOptions{dpi, format, background, render_annotations}`）
- [ ] 3.2 `PdfBackend::Auto` 顺序改为 native → poppler → mupdf（外部两个作为兜底；native 失败时
      继续尝试下一个），并在日志里记录实际使用的后端
- [ ] 3.3 保留 `--backend poppler|mupdf`，未安装时错误文案写明「需要系统安装 poppler-utils / mupdf-tools」
- [ ] 3.4 回归样本：纯文字、扫描件、含矢量图/透明度的报告、竖排/镜像、超大页；与 poppler 输出
      做视觉与文本一致性对比，记录已知差异
- [ ] 3.5 测量单页渲染耗时与内存（DPI 150/288、A4），确认不慢于 mutool

## 4. pandoc（P2）

- [ ] 4.1 `convert/mod.rs`：`resolve_backend` 与 `markdown_to_docx` / `markdown_to_pdf` 的 auto
      策略改为 native 优先；`--backend pandoc` 仍走 pandoc
- [ ] 4.2 回归：复杂 Markdown（表格、脚注、图片、嵌套列表、代码块、HTML 片段）→ PDF/DOCX；
      DOCX → Markdown 往返；与 pandoc 输出做差异清单
- [ ] 4.3 文档/帮助文本：明确「pandoc 是可选外部后端」

## 5. 外部渲染后端的退场条件（P4）

- [ ] 5.0 pdf_oxide 修掉 pdfTeX 连字间距（`previ ew`、`fi le`）或语料回归全部通过后，删除
      `pdf_to_images_poppler` / `pdf_to_images_mutool`、`PdfBackend` 枚举与 `--backend` 参数，
      并把 `is_poppler_available` / `is_mutool_available` 探针一并删掉

## 6. LibreOffice 收敛（P3）

- [ ] 5.1 `.ods` 直接走 `calamine`，不再转 xlsx（改 `doc_preprocess::target_ext_for` 与
      `extract/native.rs` 的格式路由）
- [ ] 5.2 `.odt` / `.odp` 文本抽取：`zip` + `quick-xml` 读 `content.xml`，保留 LibreOffice 只用于
      「转出 OOXML」的场景
- [ ] 5.3 UOF（`.uot/.uof/.uos/.uop`）同样按 XML 抽取文本
- [ ] 5.4 LibreOffice 缺失时的行为从 `warn` 改为明确错误（或带原因的空结果），
      文案写清「需要 LibreOffice 才能处理 .doc/.ppt」
- [ ] 5.5 回归：`.ods/.odt/.odp` 抽取结果与 LibreOffice 路径对比；`.doc/.ppt` 缺失时错误可读

## 7. 收尾

- [ ] 6.1 `app/README.md`：从「仍依赖系统安装」列表移除 pdfinfo / mutool / pdftoppm / fc-match /
      pandoc，保留 LibreOffice（可选）、qsv、Chrome（可选）、llama-server
- [ ] 6.2 `CHANGELOG.md`：英文在前、中文在后，说明「PDF 转图/页数/中文 PDF 导出不再需要系统工具」
- [ ] 6.3 三平台验证：在一个**未安装** poppler/mupdf/pandoc/fontconfig 的环境里跑通
      `agent-image pdf2img`、`agent-doc convert -f pdf`、页面计数
