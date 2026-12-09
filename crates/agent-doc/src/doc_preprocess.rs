//! 文档预处理：修正「扩展名写错」的 OOXML 文件，其余格式一律原样交给后续纯 Rust 解析。
//!
//! 以前这里会用 LibreOffice（`soffice`）把 `.doc` / `.xls` / `.ppt` / ODF / UOF 转成
//! OOXML。该外部依赖已删除：
//!
//! - `.docx` / `.xlsx` / `.pptx`（含扩展名写错的旧版文件名）：用魔数确认是 ZIP 后复制改名，
//!   纯 Rust 搞定；
//! - `.xls` / `.ods`：`calamine` 直接读；
//! - `.odt` / `.odp`：`zip` + `quick-xml` 读 `content.xml`；
//! - 真正的旧版二进制 `.doc` / `.ppt` 与 UOF：没有可用的纯 Rust 解析，交给调用方给出明确
//!   错误（详见 `extract` 的报错文案），不再静默依赖外部程序。
//!
//! 返回 [`PreprocessedDoc`]，它持有一个可选的 `_guard`，在 drop 时清理临时文件。

use std::io::Read;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use tracing::{debug, info};

/// 预处理后的文档路径（可能是原路径或临时目录中的新路径）。
pub struct PreprocessedDoc {
    path: PathBuf,
    /// 临时目录守卫：为 `Some` 时，drop 会递归删除该目录。
    _guard: Option<TempDirGuard>,
}

impl PreprocessedDoc {
    /// 返回用于后续处理的路径。
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// 如果内部使用了临时文件，则返回 `true`。
    pub fn is_temp(&self) -> bool {
        self._guard.is_some()
    }
}

/// 简单的临时目录 RAII 守卫。
pub struct TempDirGuard {
    dir: PathBuf,
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        if self.dir.exists() {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }
}

/// 识别出的文件实际容器格式（仅用于 MS Office 旧版格式检测）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OfficeContainer {
    /// OOXML：`.docx` / `.xlsx` / `.pptx`（ZIP）
    Ooxml,
    /// OLE2 Compound：`.doc` / `.xls` / `.ppt`（旧版二进制）
    Ole2,
    /// 其他（例如 RTF、HTML 伪装、损坏等）
    Unknown,
}

/// 通过魔数识别文件容器格式。
pub fn sniff_container<P: AsRef<Path>>(path: P) -> Result<OfficeContainer> {
    let mut f = std::fs::File::open(path.as_ref())
        .with_context(|| format!("无法打开文件: {:?}", path.as_ref()))?;
    let mut head = [0u8; 8];
    let n = f.read(&mut head).unwrap_or(0);

    if n >= 4 && &head[0..4] == b"PK\x03\x04" {
        return Ok(OfficeContainer::Ooxml);
    }

    if n >= 8 && head == [0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1] {
        return Ok(OfficeContainer::Ole2);
    }

    Ok(OfficeContainer::Unknown)
}

/// 旧版 Microsoft Office 扩展名 → 对应的 OOXML 扩展名映射（仅用于「扩展名写错」的改名）。
pub fn legacy_ms_ext(ext: &str) -> Option<&'static str> {
    match ext.to_ascii_lowercase().as_str() {
        "doc" => Some("docx"),
        "xls" => Some("xlsx"),
        "ppt" => Some("pptx"),
        _ => None,
    }
}

/// 主入口：只修正扩展名与实际容器不一致的 OOXML 文件，其余原样返回。
pub fn preprocess_doc<P: AsRef<Path>>(source: P) -> Result<PreprocessedDoc> {
    let source = source.as_ref();
    let ext = source
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();

    // 只有旧版 MS Office 扩展名需要做容器嗅探：真正的旧版二进制保持原样，
    // 由 extract 层给出「需要另存为 .docx/.pptx」的明确错误。
    let Some(target_ext) = legacy_ms_ext(&ext) else {
        return Ok(PreprocessedDoc {
            path: source.to_path_buf(),
            _guard: None,
        });
    };

    match sniff_container(source)? {
        OfficeContainer::Ooxml => {
            info!(
                "文件 {:?} 扩展名 .{} 但实际为 OOXML，按 .{} 处理",
                source, ext, target_ext
            );
            let (new_path, guard) = copy_to_temp_with_ext(source, target_ext)?;
            Ok(PreprocessedDoc {
                path: new_path,
                _guard: Some(guard),
            })
        }
        OfficeContainer::Ole2 => {
            debug!(
                "检测到旧版 Office 二进制文件 {:?}（.{}），本工程不再内置 LibreOffice，交由调用方报错",
                source, ext
            );
            Ok(PreprocessedDoc {
                path: source.to_path_buf(),
                _guard: None,
            })
        }
        OfficeContainer::Unknown => {
            debug!(
                "文件 {:?} 扩展名 .{} 既不是 OOXML 也不是 OLE2，按原格式尝试解析",
                source, ext
            );
            Ok(PreprocessedDoc {
                path: source.to_path_buf(),
                _guard: None,
            })
        }
    }
}

/// 在进程临时目录下创建唯一子目录。
fn new_temp_subdir(tag: &str) -> PathBuf {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "agent-doc-{}-{}-{}",
        tag,
        std::process::id(),
        n
    ));
    std::fs::create_dir_all(&dir).ok();
    dir
}

/// 复制文件到临时目录并使用新扩展名。
fn copy_to_temp_with_ext(source: &Path, new_ext: &str) -> Result<(PathBuf, TempDirGuard)> {
    let dir = new_temp_subdir("rename");
    let stem = source
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("input");
    let target = dir.join(format!("{stem}.{new_ext}"));
    std::fs::copy(source, &target)
        .with_context(|| format!("复制文件失败: {:?} -> {:?}", source, target))?;
    Ok((target, TempDirGuard { dir }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "agent-doc-pre-{tag}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// 最小 OOXML（ZIP）头：只要前 4 字节是 PK\x03\x04 就能被嗅探为 OOXML。
    fn write_fake_docx(path: &Path) {
        let mut bytes = b"PK\x03\x04".to_vec();
        bytes.extend_from_slice(&[0u8; 32]);
        std::fs::write(path, bytes).unwrap();
    }

    fn write_ole2(path: &Path) {
        let mut bytes = vec![0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1];
        bytes.extend_from_slice(&[0u8; 32]);
        std::fs::write(path, bytes).unwrap();
    }

    #[test]
    fn mislabelled_ooxml_is_renamed() {
        let dir = temp_dir("rename");
        let doc = dir.join("report.doc");
        write_fake_docx(&doc);
        let pre = preprocess_doc(&doc).unwrap();
        assert!(pre.is_temp());
        assert_eq!(pre.path().extension().unwrap(), "docx");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn real_legacy_binary_is_left_untouched() {
        let dir = temp_dir("ole2");
        let doc = dir.join("legacy.doc");
        write_ole2(&doc);
        let pre = preprocess_doc(&doc).unwrap();
        assert!(!pre.is_temp());
        assert_eq!(pre.path(), doc);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn native_formats_bypass_preprocessing() {
        let dir = temp_dir("native");
        // 纯 Rust 直接读的格式：不复制、不改名。
        for name in ["a.ods", "b.odt", "c.odp", "e.docx"] {
            let path = dir.join(name);
            write_fake_docx(&path);
            let pre = preprocess_doc(&path).unwrap();
            assert!(!pre.is_temp(), "{name} should not be copied");
            assert_eq!(pre.path(), path);
        }
        // 真正的 .xls 是 OLE2 容器：也不再经过 LibreOffice，保持原路径。
        let xls = dir.join("legacy.xls");
        write_ole2(&xls);
        let pre = preprocess_doc(&xls).unwrap();
        assert!(!pre.is_temp());
        assert_eq!(pre.path(), xls);
        let _ = std::fs::remove_dir_all(dir);
    }
}
