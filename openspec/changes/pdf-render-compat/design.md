# Design

## Context

`agent-image pdf2img` 现在的实现：`pdf_oxide 0.3.78` 的 `rendering::render_page` → PNG → `image`
解码 → 裁白边/缩放 → 落盘。功能没问题，问题是 **Type 1 字体的字形推进宽度算错**，表现为词内多
空格。

复现语料与结果（同一台机器，同一批次）：

| PDF | 字体（`pdffonts`） | pdf_oxide 0.3.78 | hayro 0.10 | poppler 参考 |
| --- | --- | --- | --- | --- |
| TeX Live `preview.pdf`（29 页，pdfTeX） | Type 1（CMR/CMTT，Builtin，嵌入子集） | ❌ `previ ew`、`fi le` | ✅ 正确 | ✅ 正确 |
| `ps2pdf` 生成的 Times-Roman | Type 1（Standard，**未嵌入**） | ❌ `fi nally`、`offi ces` | ✅ 正确 | ✅ 正确 |
| LibreOffice 导出（中文） | Type 1（CJK CFF 子集） | ✅（标题一处可疑间距） | ✅ 正确 | ✅ 正确 |
| markdown2pdf 导出（中文） | CID Type 0C + CID TrueType | ✅ 正确 | ✅ 正确 | ✅ 正确 |
| wkhtmltopdf（中文） | TrueType | ✅ 正确 | ✅（未逐像素比对） | ✅ 正确 |

hayro 的实测：`pdf.pages()` / `render(page, cache, &InterpreterSettings, &RenderSettings,
&PixmapSettings)` → `Pixmap::into_png()`；`preview.pdf` 51ms/页、`ps2pdf` 23ms/页、中文样例
23–28ms/页（2× 缩放，release 构建）。

## 候选方案对比

| 方案 | 许可证 | 形态 | 兼容性 | 体积/构建 | 结论 |
| --- | --- | --- | --- | --- | --- |
| **hayro** | **MIT / Apache-2.0** | 纯 Rust（`#![forbid(unsafe_code)]`），`vello_cpu` 光栅化 | 实测修掉 Type 1 问题；官方回归集 1500 个 PDF（pdf.js/PDFBox 语料） | 无 C 工具链；实测 `agent-image` 反而小了 6.4 MB | **已采用** |
| pdf_oxide（现状） | MIT / Apache-2.0 | 纯 Rust | Type 1 推进宽度 bug；其余良好 | 已引入 | 保留做文本抽取，渲染待修 |
| pdfium-render | MIT/Apache 绑定；PDFium 本体 BSD-3 | Rust 绑定 + native 库（`libpdfium`） | 最好（Chrome 同款） | 每平台 +10–20 MB native 库；macOS 需随包签名（现有 notarize 脚本可覆盖） | 备选，若 hayro 不达标 |
| mupdf / mupdf-sys（messense）、Artifex 官方 mupdf-rs | **AGPL-3.0 或商业授权** | Rust 绑定 + MuPDF C 源码，bindgen/clang | 极好 | 大（C 全量编译） | ❌ 闭源分发有许可证风险 |
| poppler-rs | 绑定 MIT，**poppler 本体 GPL-2.0** | Rust 绑定 + native 库 | 好 | 中 | ❌ GPL 传染 |
| 继续 pdf_oxide + 上游修复 / 自打补丁 | MIT/Apache | 纯 Rust | 未知周期 | 0 | 并行路线（可提 issue/PR） |

补充：`pdf_render`（pdfluent-sdk）仓库定位像商业 SDK，暂不评估。

## hayro 的接入方式（已验证可编译运行）

```rust
let pdf = hayro::hayro_syntax::Pdf::new(std::fs::read(path)?)?;
let pages = pdf.pages().len();

let settings = hayro::hayro_interpret::InterpreterSettings {
    // 标准 14 字体与 CJK 回退：直接用 hayro 内置的字体数据
    font_resolver: Arc::new(move |q| match q {
        FontQuery::Standard(s) => Some(s.get_font_data()),
        FontQuery::Fallback(f) => Some(f.pick_standard_font().get_font_data()),
    }),
    ..Default::default()
};

let cache = hayro::RenderCache::new();
let pixmap = hayro::render(
    &pdf.pages()[page],
    &cache,
    &settings,
    &hayro::RenderSettings::default(),
    &hayro::PixmapSettings { x_scale: dpi/72.0, y_scale: dpi/72.0, bg_color: WHITE },
);
std::fs::write(out, pixmap.into_png()?)?;
```

要点：

- `InterpreterSettings.font_resolver` 是**显式的字体回退入口**：标准字体用
  `StandardFont::get_font_data()`（内置替代字体），CJK CID 用 `pick_standard_font()`；后续若要
  更好的中文效果，可以在这里接我们自己内嵌的 Noto 字体（与 `agent-doc` 的资产复用）。
- `render` 返回 vello_cpu `Pixmap`，自带 `into_png()`；裁白边/缩放仍用 `agent-image::transform`。
- `RenderCache` 跨页复用；`RenderSettings { hinting, glyph_caching, .. }` 可调。
- 已知限制（上游文档）：isolated/knockout 透明组的支持仍不完整；API 版本 0.x，升级需跟 changelog。

## 迁移步骤（概要）

1. 建语料与基线：Type1（TeX/ps2pdf）、CJK（LibreOffice/markdown2pdf/wkhtmltopdf）、扫描件、
   表单/注释、加密 PDF、竖排/旋转页；记录每页 PNG 与 poppler 的差异（尺寸 + 目视）。
2. `agent-image` 加 `hayro`，`pdf2img` 实现两套后端（`hayro` / `pdf_oxide`）并做开关，
   先默认 `pdf_oxide`，跑语料对比。
3. 语料通过后默认切到 `hayro`，删掉 `pdf_oxide` 的 `rendering` feature 依赖，页数改用
   `Pdf::pages().len()`；保留 `agent-doc` 的 `pdf_oxide`（文本抽取）。
4. 更新 `app/README.md` 的已知问题、`CHANGELOG`、以及 `remove-external-tool-deps` 的 6.4。

## Risks / Trade-offs

- hayro 版本 0.x，API 可能变动；锁定精确版本（`=0.10.x`）并保留语料回归再升级。
- 透明组/混合模式支持不如 PDFium/MuPDF；若语料暴露问题，退回 pdfium 备选（native 库）。
- 体积：实测 `agent-image` release 从 28.5 MB（pdf_oxide rendering）降到 **22.1 MB**（hayro）。
  注意 `vello_cpu` 并未在 crate 间共用：`ofd-file` 锁 0.0.7、hayro 用 0.4.0，两份都会编进二进制。
- 性能：hayro 23–51ms/页（2×），与 pdf_oxide 同量级；多页 PDF 可并行（rayon/stream）。
