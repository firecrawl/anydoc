//! OCR fallback for scanned or image-only PDF pages using `pdftoppm` and `tesseract`.

use crate::error::ConvertError;
use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// RAII temporary directory that is removed when dropped.
struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new() -> io::Result<Self> {
        let id = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("anydoc-ocr-{}-{id}", std::process::id()));
        fs::create_dir_all(&dir)?;
        Ok(Self { path: dir })
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

/// Render each 1-indexed page in `pages` to a PNG via `pdftoppm` and extract text via `tesseract`.
///
/// Returns `Ok(None)` if `pdftoppm` or `tesseract` is not available on `PATH` so the caller can
/// preserve the `ConvertError::NeedsOcr` error.
pub fn ocr_pages(
    bytes: &[u8],
    pages: &[u32],
) -> Result<Option<HashMap<u32, String>>, ConvertError> {
    let temp = TempDir::new()?;
    let pdf_path = temp.path().join("input.pdf");
    fs::write(&pdf_path, bytes)?;

    let lang = std::env::var("ANYDOC_OCR_LANG").unwrap_or_else(|_| "eng".to_string());
    let mut results = HashMap::with_capacity(pages.len());

    for &page in pages {
        let prefix = temp.path().join(format!("page_{page}"));
        let page_str = page.to_string();

        let render_out = match Command::new("pdftoppm")
            .args(["-png", "-r", "200", "-f", &page_str, "-l", &page_str])
            .arg(&pdf_path)
            .arg(&prefix)
            .output()
        {
            Ok(out) => out,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                log::warn!("pdftoppm not found on PATH; skipping OCR");
                return Ok(None);
            }
            Err(e) => return Err(ConvertError::Io(e)),
        };

        if !render_out.status.success() {
            let stderr = String::from_utf8_lossy(&render_out.stderr);
            return Err(ConvertError::malformed(format!(
                "pdftoppm failed on page {page}: {}",
                stderr.trim()
            )));
        }

        let Some(png_path) = find_rendered_png(temp.path(), &format!("page_{page}"))? else {
            return Err(ConvertError::malformed(format!(
                "pdftoppm produced no PNG output for page {page}"
            )));
        };

        let ocr_out = match Command::new("tesseract")
            .arg(&png_path)
            .arg("stdout")
            .args(["-l", &lang, "--psm", "3"])
            .output()
        {
            Ok(out) => out,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                log::warn!("tesseract not found on PATH; skipping OCR");
                return Ok(None);
            }
            Err(e) => return Err(ConvertError::Io(e)),
        };

        if !ocr_out.status.success() {
            let stderr = String::from_utf8_lossy(&ocr_out.stderr);
            return Err(ConvertError::malformed(format!(
                "tesseract failed on page {page}: {}",
                stderr.trim()
            )));
        }

        let text = String::from_utf8_lossy(&ocr_out.stdout).trim().to_string();
        results.insert(page, text);
    }

    Ok(Some(results))
}

fn find_rendered_png(dir: &Path, prefix: &str) -> io::Result<Option<PathBuf>> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) == Some("png") {
            if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
                if stem == prefix || stem.starts_with(&format!("{prefix}-")) {
                    return Ok(Some(path));
                }
            }
        }
    }
    Ok(None)
}
