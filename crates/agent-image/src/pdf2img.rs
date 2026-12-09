//! PDF 转图片模块（纯 Rust，无外部工具）
//!
//! 光栅化用 `hayro`（MIT/Apache-2.0，`#![forbid(unsafe_code)]`，自带 1500 份 PDF 回归语料），
//! 不依赖 poppler / MuPDF，也没有子进程与临时文件。
//!
//! 选 hayro 而不是 `pdf_oxide::rendering` 的原因：pdf_oxide 0.3.x 在渲染 **Type 1
//! （PostScript/CFF）字体** 的 PDF 时会把字形推进宽度算错，词内多出空格（`previ ew`、
//! `fi nally`）；pdfTeX、Ghostscript `ps2pdf`、PostScript 时代的资料都会中招。hayro 渲染
//! 同一批文件正确（详见 `openspec/changes/pdf-render-compat`）。
//!
//! `hayro` 的 `InterpreterSettings::default()` 已经内置标准 14 字体与 CMap 的解析
//! （`embed-fonts` / `embed-cmaps` feature 默认开启）。
//!
//! 已知限制：PDF 未嵌入 CJK 字体时，回退用的是内置拉丁字体，中文可能显示为缺字方块；
//! 后续可以在 `font_resolver` 里接 `agent-doc` 的内嵌 Noto 字体。

use anyhow::{anyhow, Context, Result};
use hayro::hayro_interpret::InterpreterSettings;
use hayro::hayro_syntax::Pdf;
use hayro::vello_cpu::color::palette::css::WHITE;
use hayro::{PixmapSettings, RenderCache, RenderSettings, render};
use image::{DynamicImage, GenericImageView};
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

/// 打开 PDF 并返回页数（纯 Rust，替代 `pdfinfo` / `mutool info`）
pub fn get_pdf_page_count(pdf_path: &Path) -> Result<u32> {
    let pdf = open_pdf(pdf_path)?;
    Ok(pdf.pages().len() as u32)
}

fn open_pdf(pdf_path: &Path) -> Result<Pdf> {
    if !pdf_path.exists() {
        return Err(anyhow!("PDF 文件不存在: {}", pdf_path.display()));
    }
    let bytes = std::fs::read(pdf_path)
        .with_context(|| format!("读取 PDF 失败: {}", pdf_path.display()))?;
    Pdf::new(bytes).with_context(|| format!("解析 PDF 失败: {}", pdf_path.display()))
}

/// PDF 转图片的主入口：逐页渲染、裁白边、等比缩放，输出 PNG。
pub fn pdf_to_images(pdf_path: &Path, opts: &PdfToImageOptions) -> Result<PdfToImageResult> {
    let out_dir = opts
        .output_dir
        .as_ref()
        .ok_or_else(|| anyhow!("必须指定输出目录"))?;
    std::fs::create_dir_all(out_dir)?;

    let pdf = open_pdf(pdf_path)?;
    let total_pages = pdf.pages().len() as u32;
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

    let scale = opts.dpi as f32 / 72.0;
    let pixmap_settings = PixmapSettings {
        x_scale: scale,
        y_scale: scale,
        bg_color: WHITE,
    };
    let interpreter_settings = InterpreterSettings::default();
    let render_settings = RenderSettings::default();
    // 跨页复用字形/对象缓存
    let cache = RenderCache::new();

    let stem = pdf_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("page");

    let mut paths = Vec::with_capacity((last_page - first_page + 1) as usize);
    for page_no in first_page..=last_page {
        let page = &pdf.pages()[(page_no - 1) as usize];
        let pixmap = render(
            page,
            &cache,
            &interpreter_settings,
            &render_settings,
            &pixmap_settings,
        );
        let png = pixmap
            .into_png()
            .with_context(|| format!("编码第 {} 页失败", page_no))?;
        let mut img = image::load_from_memory(&png)
            .with_context(|| format!("解码第 {} 页的渲染结果失败", page_no))?;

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

        let path = out_dir.join(format!("{}_{}.png", stem, page_no));
        let bytes =
            crate::transform::encode_image(&img, crate::transform::OutputFormat::Png)?;
        std::fs::write(&path, bytes)
            .with_context(|| format!("写入图片失败: {}", path.display()))?;
        debug!(
            "第 {} 页 -> {}（{}x{}）",
            page_no,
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

    fn testdata(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata").join(name)
    }

    fn out_dir(tag: &str, pdf: &Path) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "agent-image-pdf-{tag}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let _ = pdf;
        dir
    }

    #[test]
    fn page_count_uses_the_native_parser() {
        assert_eq!(get_pdf_page_count(&testdata("type1-times.pdf")).unwrap(), 1);
    }

    #[test]
    fn renders_pages_without_external_tools() {
        let dir = out_dir("render", &testdata("type1-times.pdf"));
        let out = dir.join("out");
        let opts = PdfToImageOptions {
            dpi: 72,
            output_dir: Some(out),
            crop_border: false,
            max_pixels: 0,
            ..Default::default()
        };
        let result = pdf_to_images(&testdata("type1-times.pdf"), &opts).unwrap();
        assert_eq!(result.paths.len(), 1);
        let bytes = std::fs::read(&result.paths[0]).unwrap();
        let img = image::load_from_memory(&bytes).unwrap();
        assert!(img.width() > 200, "宽度 {}", img.width());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn rejects_out_of_range_pages() {
        let dir = out_dir("range", &testdata("type1-times.pdf"));
        let opts = PdfToImageOptions {
            first_page: Some(3),
            last_page: Some(5),
            output_dir: Some(dir.join("out")),
            ..Default::default()
        };
        assert!(pdf_to_images(&testdata("type1-times.pdf"), &opts).is_err());
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Type 1（base-14）字体的 PDF：pdf_oxide 会渲染出多余空格，hayro 不会。
    /// 这里不比对像素，只锁住「能渲染 + 尺寸合理」，视觉回归靠语料（tasks 2.x）。
    #[test]
    fn renders_type1_base14_pdf() {
        let dir = out_dir("type1", &testdata("type1-times.pdf"));
        let opts = PdfToImageOptions {
            dpi: 150,
            output_dir: Some(dir.clone()),
            crop_border: false,
            max_pixels: 0,
            ..Default::default()
        };
        let result = pdf_to_images(&testdata("type1-times.pdf"), &opts).unwrap();
        assert_eq!(result.paths.len(), 1);
        let img = image::load_from_memory(&std::fs::read(&result.paths[0]).unwrap()).unwrap();
        // Letter 尺寸 612x792pt，150dpi ≈ 1275x1650
        assert!(img.width() > 1000 && img.height() > 1500, "{}x{}", img.width(), img.height());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn minimal_pdf_fixture_is_supported() {
        let dir = out_dir("minimal", Path::new("."));
        let pdf_path = dir.join("minimal.pdf");
        std::fs::write(&pdf_path, MINIMAL_PDF).unwrap();
        let opts = PdfToImageOptions {
            dpi: 72,
            output_dir: Some(dir.join("out")),
            crop_border: false,
            max_pixels: 0,
            ..Default::default()
        };
        let result = pdf_to_images(&pdf_path, &opts).unwrap();
        assert_eq!(result.paths.len(), 1);
        let _ = std::fs::remove_dir_all(dir);
    }
}
