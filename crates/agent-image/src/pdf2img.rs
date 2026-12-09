//! PDF 转图片模块（纯 Rust，无外部工具）
//!
//! 用 `pdf_oxide` 的 `rendering` 后端把页面渲染成 PNG：不依赖 poppler / MuPDF，
//! 也没有子进程、临时前缀文件和 stdout 解析。
//!
//! 注意：`pdf_oxide` 必须 >= 0.3.70（0.3.54 会把 markdown2pdf / LibreOffice 产出的
//! PDF 渲染成上下颠倒）。
//!
//! 已知残留问题：PDF 里**使用 Type 1（PostScript/CFF）字体**时（LaTeX、`ps2pdf`/
//! Ghostscript 等产物），个别位置会多出空格（`fi le`、`previ ew`）。这取决于 PDF 内部
//! 的字体/编码结构，**与 PDF 由哪个软件生成无关**（已用 LaTeX 与 Ghostscript 两个独立
//! 产出器复现）；嵌入 TrueType / CID 字体的 PDF（Word、WPS、Chrome、我们自己的
//! markdown2pdf 导出）不受影响。属于渲染保真度问题，不影响文本抽取与预览。

use anyhow::{anyhow, Context, Result};
use image::{DynamicImage, GenericImageView};
use pdf_oxide::rendering::{render_page, RenderOptions};
use pdf_oxide::PdfDocument;
use std::path::{Path, PathBuf};
use tracing::{debug, info};

/// PDF 转图片选项
#[derive(Debug, Clone)]
pub struct PdfToImageOptions {
    /// 渲染 DPI，默认 288
    pub dpi: u32,
    /// 起始页码（从 1 开始）
    pub first_page: Option<u32>,
    /// 结束页码
    pub last_page: Option<u32>,
    /// 是否裁白边
    pub crop_border: bool,
    /// 裁白边阈值
    pub white_thresh: u8,
    /// 裁白边 padding
    pub padding: u32,
    /// 输出目录
    pub output_dir: Option<PathBuf>,
    /// 最大像素数，超过时等比例缩放（默认 1600）
    pub max_pixels: u32,
}

impl Default for PdfToImageOptions {
    fn default() -> Self {
        Self {
            dpi: 288,
            first_page: None,
            last_page: None,
            crop_border: true,
            white_thresh: 240,
            padding: 2,
            output_dir: None,
            max_pixels: 1600,
        }
    }
}

/// PDF 转图片的结果
pub struct PdfToImageResult {
    /// 生成的图片路径列表
    pub paths: Vec<PathBuf>,
}

/// 获取 PDF 页数（纯 Rust，替代 `pdfinfo` / `mutool info`）
pub fn get_pdf_page_count(pdf_path: &Path) -> Result<u32> {
    if !pdf_path.exists() {
        return Err(anyhow!("PDF 文件不存在: {}", pdf_path.display()));
    }
    let doc = PdfDocument::open(pdf_path)
        .with_context(|| format!("打开 PDF 失败: {}", pdf_path.display()))?;
    let pages = doc
        .page_count()
        .with_context(|| format!("读取 PDF 页数失败: {}", pdf_path.display()))?;
    Ok(pages as u32)
}

/// PDF 转图片的主入口：逐页渲染、裁白边、等比缩放，输出 PNG。
pub fn pdf_to_images(pdf_path: &Path, opts: &PdfToImageOptions) -> Result<PdfToImageResult> {
    if !pdf_path.exists() {
        return Err(anyhow!("PDF 文件不存在: {}", pdf_path.display()));
    }
    let out_dir = opts
        .output_dir
        .as_ref()
        .ok_or_else(|| anyhow!("必须指定输出目录"))?;
    std::fs::create_dir_all(out_dir)?;

    let doc = PdfDocument::open(pdf_path)
        .with_context(|| format!("打开 PDF 失败: {}", pdf_path.display()))?;
    let total_pages = doc
        .page_count()
        .with_context(|| format!("读取 PDF 页数失败: {}", pdf_path.display()))? as u32;
    if total_pages == 0 {
        return Err(anyhow!("PDF 没有任何页面: {}", pdf_path.display()));
    }

    let first_page = opts.first_page.unwrap_or(1).max(1);
    let last_page = opts.last_page.unwrap_or(total_pages).min(total_pages);
    if first_page > last_page {
        return Err(anyhow!(
            "页码范围非法: {}-{}（PDF 共 {} 页）",
            first_page,
            last_page,
            total_pages
        ));
    }

    info!(
        "原生渲染 PDF: {}（{}-{} / 共 {} 页，{} dpi）",
        pdf_path.display(),
        first_page,
        last_page,
        total_pages,
        opts.dpi
    );

    let stem = pdf_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("page");

    let mut paths = Vec::with_capacity((last_page - first_page + 1) as usize);
    for page in first_page..=last_page {
        // pdf_oxide 的页码从 0 开始
        let rendered = render_page(&doc, (page - 1) as usize, &RenderOptions::with_dpi(opts.dpi))
            .with_context(|| format!("渲染第 {} 页失败", page))?;
        let mut img = image::load_from_memory(&rendered.data)
            .with_context(|| format!("解码第 {} 页的渲染结果失败", page))?;

        if opts.crop_border {
            use crate::transform::{crop_white_border, CropWhiteParams};
            img = crop_white_border(
                &img,
                &CropWhiteParams {
                    white_thresh: opts.white_thresh,
                    padding: opts.padding,
                },
            );
        }
        if opts.max_pixels > 0 {
            img = scale_to_max_pixels(img, opts.max_pixels);
        }

        let path = out_dir.join(format!("{}_{}.png", stem, page));
        let bytes = crate::transform::encode_image(
            &img,
            crate::transform::OutputFormat::Png,
        )?;
        std::fs::write(&path, bytes)
            .with_context(|| format!("写入图片失败: {}", path.display()))?;
        debug!(
            "第 {} 页 -> {}（{}x{}）",
            page,
            path.display(),
            img.width(),
            img.height()
        );
        paths.push(path);
    }

    Ok(PdfToImageResult { paths })
}

/// 等比例缩放图片以不超过 `max_pixels`（长边）
fn scale_to_max_pixels(img: DynamicImage, max_pixels: u32) -> DynamicImage {
    let (w, h) = img.dimensions();
    if w <= max_pixels && h <= max_pixels {
        return img;
    }
    let scale = max_pixels as f32 / (w.max(h) as f32);
    let new_w = ((w as f32 * scale).round() as u32).max(1);
    let new_h = ((h as f32 * scale).round() as u32).max(1);
    img.resize(new_w, new_h, image::imageops::FilterType::Lanczos3)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 最小单页 PDF（PDF 1.4，一页 200x100，内容为空）。
    const MINIMAL_PDF: &[u8] = b"%PDF-1.4\n\
1 0 obj<</Type/Catalog/Pages 2 0 R>>endobj\n\
2 0 obj<</Type/Pages/Kids[3 0 R]/Count 1>>endobj\n\
3 0 obj<</Type/Page/Parent 2 0 R/MediaBox[0 0 200 100]>>endobj\n\
trailer<</Root 1 0 R>>\n\
%%EOF\n";

    fn write_pdf(tag: &str) -> (PathBuf, PathBuf) {
        let dir = std::env::temp_dir().join(format!(
            "agent-image-pdf-{tag}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let pdf = dir.join("sample.pdf");
        std::fs::write(&pdf, MINIMAL_PDF).unwrap();
        (dir, pdf)
    }

    #[test]
    fn page_count_uses_the_native_parser() {
        let (dir, pdf) = write_pdf("count");
        assert_eq!(get_pdf_page_count(&pdf).unwrap(), 1);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn renders_pages_without_external_tools() {
        let (dir, pdf) = write_pdf("render");
        let out = dir.join("out");
        let opts = PdfToImageOptions {
            dpi: 72,
            output_dir: Some(out.clone()),
            crop_border: false,
            max_pixels: 0,
            ..Default::default()
        };
        let result = pdf_to_images(&pdf, &opts).unwrap();
        assert_eq!(result.paths.len(), 1);
        let bytes = std::fs::read(&result.paths[0]).unwrap();
        let img = image::load_from_memory(&bytes).unwrap();
        assert!(img.width() >= 100, "宽度 {}", img.width());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn rejects_out_of_range_pages() {
        let (dir, pdf) = write_pdf("range");
        let opts = PdfToImageOptions {
            first_page: Some(3),
            last_page: Some(5),
            output_dir: Some(dir.join("out")),
            ..Default::default()
        };
        assert!(pdf_to_images(&pdf, &opts).is_err());
        let _ = std::fs::remove_dir_all(dir);
    }
}
