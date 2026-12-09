//! 文档格式转换模块（纯 Rust，无外部工具）
//!
//! 支持 DOCX 与 Markdown 之间的双向转换，以及 Markdown 转 PDF：
//! - DOCX → Markdown：`docx_to_markdown`
//! - Markdown → DOCX：`markdown_to_docx`（docx-rs）
//! - Markdown → PDF：`markdown_to_pdf`（markdown2pdf + 内嵌 CJK 字体）
//!
//! 以前这里有 `auto`/`native`/`pandoc` 三种后端，`auto` 会在装了 pandoc 时优先用它。
//! 现在全部走本地实现，`pandoc` 依赖已删除（见
//! `openspec/changes/remove-external-tool-deps`）。

mod docx_to_markdown;
mod markdown_to_docx;
mod markdown_to_pdf;

pub use docx_to_markdown::DocxToMarkdownConverter;
pub use markdown_to_docx::MarkdownToDocxConverter;
pub use markdown_to_pdf::MarkdownToPdfConverter;

use anyhow::{Context, Result};
use std::path::Path;

/// 文档转换器 - 统一接口
#[derive(Default)]
pub struct DocumentConverter;

impl DocumentConverter {
    pub fn new() -> Self {
        Self
    }

    /// DOCX 转 Markdown
    pub fn docx_to_markdown<P: AsRef<Path>>(&self, path: P) -> Result<String> {
        DocxToMarkdownConverter::new().convert_file(path)
    }

    /// Markdown 转 DOCX
    pub fn markdown_to_docx<P: AsRef<Path>, Q: AsRef<Path>>(
        &self,
        markdown: &str,
        output_path: Q,
    ) -> Result<()> {
        let converter = MarkdownToDocxConverter::new();
        let docx_bytes = converter.convert(markdown)?;
        std::fs::write(output_path.as_ref(), &docx_bytes)
            .with_context(|| format!("无法写入文件: {:?}", output_path.as_ref()))?;
        Ok(())
    }

    /// Markdown 转 PDF
    pub fn markdown_to_pdf<P: AsRef<Path>, Q: AsRef<Path>>(
        &self,
        markdown: &str,
        output_path: Q,
    ) -> Result<()> {
        MarkdownToPdfConverter::new()
            .convert_to_file(markdown, output_path.as_ref())
            .with_context(|| format!("无法写入 PDF: {:?}", output_path.as_ref()))
    }

    /// 从文件转换（自动检测方向）
    pub fn convert_file<P: AsRef<Path>, Q: AsRef<Path>>(
        &self,
        input_path: P,
        output_path: Q,
    ) -> Result<()> {
        let input_path = input_path.as_ref();
        let output_path = output_path.as_ref();

        // 预处理：旧版二进制 / ODF / UOF 先转成 OOXML（纯 Rust，不再依赖 LibreOffice）。
        let upgraded = crate::doc_preprocess::preprocess_doc(input_path)?;
        let working_input = upgraded.path();

        let input_ext = working_input
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_lowercase();

        let output_ext = output_path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_lowercase();

        match (input_ext.as_str(), output_ext.as_str()) {
            ("docx", "md" | "markdown") => {
                let markdown = self.docx_to_markdown(working_input)?;
                std::fs::write(output_path, &markdown)
                    .with_context(|| format!("无法写入文件: {:?}", output_path))?;
                Ok(())
            }
            ("md" | "markdown", "docx") => {
                let markdown = std::fs::read_to_string(working_input)
                    .with_context(|| format!("无法读取文件: {:?}", working_input))?;
                self.markdown_to_docx::<&Path, _>(&markdown, output_path)
            }
            ("md" | "markdown", "pdf") => {
                let markdown = std::fs::read_to_string(working_input)
                    .with_context(|| format!("无法读取文件: {:?}", working_input))?;
                self.markdown_to_pdf::<&Path, _>(&markdown, output_path)
            }
            _ => {
                anyhow::bail!(
                    "不支持的转换: .{} -> .{} (支持: docx->md, md->docx, md->pdf)",
                    input_ext,
                    output_ext
                )
            }
        }
    }

    /// 获取支持的转换格式列表
    pub fn supported_conversions() -> Vec<(&'static str, &'static str)> {
        vec![
            ("docx", "md"),
            ("docx", "markdown"),
            ("md", "docx"),
            ("markdown", "docx"),
            ("md", "pdf"),
            ("markdown", "pdf"),
        ]
    }

    /// 检查是否支持指定的转换
    pub fn is_conversion_supported(input_ext: &str, output_ext: &str) -> bool {
        let supported = Self::supported_conversions();
        supported.iter().any(|&(i, o)| {
            i.to_lowercase() == input_ext.to_lowercase()
                && o.to_lowercase() == output_ext.to_lowercase()
        })
    }
}

/// 便捷函数：将 Markdown 文本直接导出为 PDF 或 DOCX 字节
///
/// # 参数
/// - `markdown_text`: Markdown 内容
/// - `format`: 输出格式，"pdf" 或 "docx"
///
/// # 返回
/// 转换后的文件字节（Vec<u8>）
pub fn export_markdown(markdown_text: &str, format: &str) -> Result<Vec<u8>> {
    let fmt = format.to_lowercase();
    match fmt.as_str() {
        "pdf" => MarkdownToPdfConverter::new().convert(markdown_text),
        "docx" => {
            let converter = DocumentConverter::new();
            let temp_dir = std::env::temp_dir();
            let out_path = temp_dir.join(format!("export_{}.docx", std::process::id()));
            converter
                .markdown_to_docx::<&str, _>(markdown_text, &out_path)
                .with_context(|| "DOCX 转换失败")?;
            let bytes = std::fs::read(&out_path)
                .with_context(|| format!("无法读取输出文件: {:?}", out_path))?;
            std::fs::remove_file(&out_path).ok();
            Ok(bytes)
        }
        _ => {
            anyhow::bail!("不支持的格式: {} (支持: pdf, docx)", format)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_supported_conversions() {
        let conversions = DocumentConverter::supported_conversions();
        assert!(!conversions.is_empty());
        assert!(DocumentConverter::is_conversion_supported("md", "pdf"));
    }

    #[test]
    fn export_markdown_pdf_uses_the_native_renderer() {
        let bytes = export_markdown("# 中文标题\n\n正文 **加粗**。", "pdf").unwrap();
        assert!(bytes.starts_with(b"%PDF"), "not a PDF: {:?}", &bytes[..8.min(bytes.len())]);
        assert!(bytes.len() > 1000);
    }

    #[test]
    fn export_markdown_rejects_unknown_formats() {
        assert!(export_markdown("x", "doc").is_err());
    }
}
