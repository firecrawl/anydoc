//! PDF via [pdf-inspector]: classification plus direct Markdown extraction.
//!
//! Unlike the other frontends, pdf-inspector emits Markdown itself, so PDFs
//! bypass the document model and the shared GFM writer. OCR is out of scope
//! here: a document with scanned or image-only pages errors naming them,
//! whether that is every page or one of a hundred, because output missing
//! those pages would read as complete.
//!
//! [pdf-inspector]: https://github.com/firecrawl/pdf-inspector

use crate::error::ConvertError;
use pdf_inspector::PdfError;

pub fn to_markdown(bytes: &[u8]) -> Result<String, ConvertError> {
    let result = pdf_inspector::process_pdf_mem(bytes).map_err(map_error)?;
    if !result.pages_needing_ocr.is_empty() {
        // Detection samples content streams and over-reports short or
        // image-heavy text pages; extraction knows which of them yielded none.
        let flagged: Vec<u32> = result.pages_needing_ocr.iter().map(|page| page - 1).collect();
        let pages = pdf_inspector::extract_pages_markdown_mem(bytes, Some(&flagged))
            .map_err(map_error)?
            .pages_needing_ocr;
        if !pages.is_empty() {
            if let Some(markdown) = try_ocr_merge(bytes, &pages)? {
                return Ok(markdown);
            }
            return Err(ConvertError::NeedsOcr { pages, page_count: result.page_count });
        }
    }
    if result.has_encoding_issues {
        log::warn!("broken font encodings detected; extracted text may be garbled");
    }
    match result.markdown {
        Some(mut markdown) if !markdown.trim().is_empty() => {
            if !markdown.ends_with('\n') {
                markdown.push('\n');
            }
            Ok(markdown)
        }
        _ => Err(ConvertError::Unsupported(format!(
            "PDF has no extractable text ({:?}, {} pages)",
            result.pdf_type, result.page_count
        ))),
    }
}

#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
fn try_ocr_merge(bytes: &[u8], ocr_pages: &[u32]) -> Result<Option<String>, ConvertError> {
    let Some(ocr_map) = super::pdf_ocr::ocr_pages(bytes, ocr_pages)? else {
        return Ok(None);
    };
    let extracted = pdf_inspector::extract_pages_markdown_mem(bytes, None).map_err(map_error)?;
    let mut parts = Vec::with_capacity(extracted.pages.len());
    for page in extracted.pages {
        let page_num = page.page + 1;
        let content = if let Some(ocr_text) = ocr_map.get(&page_num) {
            ocr_text.trim()
        } else {
            page.markdown.trim()
        };
        if !content.is_empty() {
            parts.push(content.to_string());
        } else if ocr_map.contains_key(&page_num) {
            return Ok(None);
        }
    }
    if parts.is_empty() {
        return Ok(None);
    }
    let mut merged = parts.join("\n\n");
    merged.push('\n');
    Ok(Some(merged))
}

#[cfg(not(all(feature = "ocr", not(target_arch = "wasm32"))))]
fn try_ocr_merge(_bytes: &[u8], _ocr_pages: &[u32]) -> Result<Option<String>, ConvertError> {
    Ok(None)
}

fn map_error(e: PdfError) -> ConvertError {
    match e {
        PdfError::Encrypted => ConvertError::Encrypted,
        PdfError::Io(e) => ConvertError::Io(e),
        PdfError::NotAPdf(detail) => ConvertError::malformed(format!("not a PDF: {detail}")),
        PdfError::InvalidStructure => ConvertError::malformed("invalid PDF structure"),
        PdfError::Parse(detail) => ConvertError::malformed(detail),
    }
}
