//! Markdown → PDF（纯 Rust，无外部工具）
//!
//! 用 `markdown2pdf` 渲染，字体**内嵌**在二进制里，不再调用 `fc-match` 探测系统
//! 字体，也不依赖 pandoc/xelatex：
//!
//! 1. 正文字体：`AGENT_DOC_CJK_FONT`（用户覆盖）→ 内嵌 Noto Sans CJK SC 子集
//!    （GB2312 + 拉丁 + 标点 + 箭头 + 全角，OFL-1.1）
//! 2. 代码块：PDF 内置 Courier（等宽），缺字时回退到内嵌字体
//! 3. 兜底字体：内嵌 Droid Sans Fallback（Apache-2.0，覆盖 GB2312 之外的生僻字）
//!
//! 之前代码块里的中文会渲染成 `???`，就是因为代码字体只有 Courier 而没有回退。

use std::path::Path;

use anyhow::{Context, Result};
use markdown2pdf::fonts::FontSource;

/// 正文/标题字体：Noto Sans CJK SC 子集（OFL-1.1，见 assets/LICENSE-NotoSansCJK.txt）。
const BODY_FONT_BYTES: &[u8] = include_bytes!("../../assets/NotoSansSC-Regular-gb2312.ttf");
/// 兜底字体：Droid Sans Fallback（Apache-2.0），覆盖子集之外的生僻字。
const FALLBACK_FONT_BYTES: &[u8] = include_bytes!("../../assets/DroidSansFallbackFull.ttf");

// Re-export for convenience
pub use markdown2pdf::config::ConfigSource;
pub use markdown2pdf::fonts::FontConfig;

/// Native PDF converter using markdown2pdf (pure Rust).
pub struct MarkdownToPdfConverter;

impl Default for MarkdownToPdfConverter {
    fn default() -> Self {
        Self::new()
    }
}

impl MarkdownToPdfConverter {
    pub fn new() -> Self {
        Self
    }

    /// Convert markdown text to PDF bytes using markdown2pdf (native).
    pub fn convert(&self, markdown_text: &str) -> Result<Vec<u8>> {
        let font_config = build_font_config();
        let style_config = ConfigSource::Embedded(PDF_STYLE_TOML);
        let bytes = markdown2pdf::parse_into_bytes(
            markdown_text.to_string(),
            style_config,
            Some(&font_config),
        )
        .with_context(|| "markdown2pdf 转换失败")?;
        Ok(bytes)
    }

    /// Convert markdown text to PDF file using markdown2pdf (native).
    pub fn convert_to_file<P: AsRef<Path>>(&self, markdown_text: &str, output: P) -> Result<()> {
        let font_config = build_font_config();
        let style_config = ConfigSource::Embedded(PDF_STYLE_TOML);
        markdown2pdf::parse_into_file(
            markdown_text.to_string(),
            output.as_ref(),
            style_config,
            Some(&font_config),
        )
        .with_context(|| "markdown2pdf 转换失败")?;
        Ok(())
    }

    /// Convert markdown file to PDF file using markdown2pdf (native).
    pub fn convert_file(&self, input: &Path, output: &Path) -> Result<()> {
        let markdown_text = std::fs::read_to_string(input)
            .with_context(|| format!("无法读取文件: {:?}", input))?;
        self.convert_to_file(&markdown_text, output)
    }
}

/// 构造 PDF 字体配置：内嵌正文/兜底字体，没有外部工具依赖。
fn build_font_config() -> FontConfig {
    let default_source = match std::env::var("AGENT_DOC_CJK_FONT") {
        Ok(path) if Path::new(&path).is_file() => FontSource::File(path.into()),
        _ => FontSource::Bytes(BODY_FONT_BYTES),
    };

    let mut config = FontConfig::new()
        .with_default_font_source(default_source)
        .with_code_font_source(FontSource::Builtin("Courier"));
    // 代码块中文、以及子集之外的生僻字都回退到这里。
    config
        .fallback_font_sources
        .push(FontSource::Bytes(FALLBACK_FONT_BYTES));
    config
}

/// Convenience function: native converter
pub fn markdown_to_pdf(markdown_text: &str) -> Result<Vec<u8>> {
    let converter = MarkdownToPdfConverter::new();
    converter.convert(markdown_text)
}

/// PDF style configuration matching the DOCX converter's heading hierarchy:
/// H1: 22pt, H2: 18pt, H3+: 14pt, all bold. Body at 10.5pt (standard Chinese doc).
/// Code blocks at 10pt with gray background. Links in gray with underline.
const PDF_STYLE_TOML: &str = r##"
[defaults]
font_size_pt = 10.5

[page]
margins = 25.0

[headings.h1]
font_size_pt = 22.0
font_weight = "bold"
margin_before_pt = 16.0
margin_after_pt = 8.0

[headings.h2]
font_size_pt = 18.0
font_weight = "bold"
margin_before_pt = 14.0
margin_after_pt = 6.0

[headings.h3]
font_size_pt = 14.0
font_weight = "bold"
margin_before_pt = 12.0
margin_after_pt = 4.0

[headings.h4]
font_size_pt = 14.0
font_weight = "bold"
margin_before_pt = 10.0
margin_after_pt = 4.0

[headings.h5]
font_size_pt = 14.0
font_weight = "bold"
margin_before_pt = 8.0
margin_after_pt = 4.0

[headings.h6]
font_size_pt = 14.0
font_weight = "bold"
margin_before_pt = 6.0
margin_after_pt = 4.0

[paragraph]
margin_before_pt = 4.0
margin_after_pt = 4.0

[code_block]
font_size_pt = 10.0
background_color = "#F5F5F5"

[code_inline]
font_size_pt = 10.0

[link]
text_color = "#505050"
underline = true

[table]
cell_padding = [4.0, 6.0, 4.0, 6.0]
margin_before_pt = 8.0
margin_after_pt = 8.0

[blockquote]
text_color = "#666666"
font_style = "italic"
"##;
