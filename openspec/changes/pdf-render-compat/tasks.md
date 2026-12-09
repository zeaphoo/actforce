# Tasks

> 状态：仅记录问题与方案对比，尚未迁移。

## 1. 问题确认（已完成）

- [x] 1.1 复现：pdfTeX / Ghostscript 两个独立产出器都出现 Type 1 字体的多余空格
- [x] 1.2 排除产出器因素：原始 content stream 无空格（`[(preview)]TJ`），是渲染器推进宽度算错
- [x] 1.3 对照：poppler / MuPDF 正常，hayro 0.10 正常
- [x] 1.4 许可证核对：MuPDF = AGPL-3.0/商业（不可用），Poppler = GPL-2.0（不可用），
      hayro = MIT/Apache，pdfium-render = MIT/Apache 绑定 + BSD-3 库

## 2. 语料与基线

- [ ] 2.1 建立 `crates/agent-image/testdata/pdf-corpus/`：Type1(TeX)、Type1(Ghostscript)、
      CJK(LibreOffice/markdown2pdf/wkhtmltopdf)、扫描件、表单/注释、加密、旋转/竖排（小体积样本）
- [ ] 2.2 基线记录：每页 PNG 尺寸 + 与 poppler 渲染的目视差异清单（不把 poppler 放进 CI）
- [ ] 2.3 CI 侧只做冒烟：语料每页能渲染成 PNG、尺寸在 MediaBox 的 ±1% 内、不 panic

## 3. 迁移到 hayro

- [ ] 3.1 `agent-image` 引入 `hayro = "=0.10"`；`pdf2img` 增加 `hayro` 实现（font_resolver 用
      `StandardFont::get_font_data()`，CJK 回退可接 `agent-doc` 的内嵌 Noto 子集）
- [ ] 3.2 临时开关（`AGENT_IMAGE_PDF_BACKEND=hayro|pdf_oxide`）跑语料对比
- [ ] 3.3 语料通过后默认切 hayro，删掉 `pdf_oxide` 的 `rendering` feature 与页数依赖，
      页数改用 `Pdf::pages().len()`
- [ ] 3.4 性能与内存：多页 PDF 串行/并行对比（23–51ms/页 @2×），确认 200 页文档不爆内存
- [ ] 3.5 二进制体积对比（迁移前后 `agent-image` 的 release 大小）

## 4. 文档与收尾

- [ ] 4.1 `app/README.md`：删掉「Type 1 字体渲染多空格」的已知问题
- [ ] 4.2 `CHANGELOG.md`：英文在前、中文在后，说明「PDF→图片支持 Type 1 字体，LaTeX/PS 文档不再多空格」
- [ ] 4.3 同步 `remove-external-tool-deps` 的 6.4（改为已完成并指向本变更）

## 5. 并行/备选

- [ ] 5.1 给 pdf_oxide 上游提 issue（附 TeX 与 ps2pdf 两个最小复现），跟踪 Type 1 修复
- [ ] 5.2 若 hayro 语料不达标：评估 `pdfium-render` + 预编译 `libpdfium`
      （每平台 +10–20 MB，macOS 随包签名）
- [ ] 5.3 明确不采用：MuPDF（AGPL/商业）、Poppler（GPL-2.0）
