//! Structured table-to-JSON extraction for HTML, PDF, and Office documents.
//!
//! Turns messy HTML tables, text-based PDF tables (via `pdf-inspector`), and
//! Office/spreadsheet tables (via `anydoc::to_document`) into clean structured
//! JSON records offline, with zero ML model weights and zero network calls.

mod html;
mod records;

use crate::error::ConvertError;
use crate::model::{Block, CellSlot, Document, Inline, Table, TableKind, inlines_to_plain_text};
use crate::{Format, resolve_format};
use std::collections::BTreeMap;
use std::path::Path;

pub(crate) use html::normalize_ws;

/// One origin cell on a normalized 2D table grid.
#[derive(Debug, Clone, Default)]
pub(crate) struct GridCell {
    pub text: String,
    pub col_span: usize,
    pub is_header: bool,
    pub is_footer: bool,
    pub is_bold: bool,
    pub link_only: bool,
}

/// Slot on a normalized 2D grid: an origin cell or a span shadow.
#[derive(Debug, Clone)]
pub(crate) enum Slot {
    Origin(GridCell),
    Covered { origin_row: usize, origin_col: usize },
}

/// Source-neutral raw table grid before structuring into records.
#[derive(Debug, Clone, Default)]
pub(crate) struct RawTable {
    pub source: String,
    pub caption: Option<String>,
    pub page: Option<u32>,
    pub grid: Vec<Vec<Slot>>,
    pub explicit_header_rows: Option<usize>,
    pub role_presentation: bool,
    pub has_form_controls: bool,
    pub hint_layout: bool,
}

impl RawTable {
    pub fn n_rows(&self) -> usize {
        self.grid.len()
    }

    pub fn n_cols(&self) -> usize {
        self.grid.iter().map(Vec::len).max().unwrap_or(0)
    }

    pub fn cell_at(&self, r: usize, c: usize) -> Option<(usize, usize, &GridCell)> {
        let slot = self.grid.get(r)?.get(c)?;
        match slot {
            Slot::Origin(cell) => Some((r, c, cell)),
            Slot::Covered { origin_row, origin_col } => {
                match self.grid.get(*origin_row).and_then(|row| row.get(*origin_col)) {
                    Some(Slot::Origin(cell)) => Some((*origin_row, *origin_col, cell)),
                    _ => None,
                }
            }
        }
    }

    pub fn text_at(&self, r: usize, c: usize) -> &str {
        self.cell_at(r, c).map_or("", |(_, _, cell)| cell.text.as_str())
    }
}

/// Whether a data table is keyed by column headers or row labels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Orientation {
    /// Standard data table where leading rows define column header paths.
    Columns,
    /// Key-value or infobox table where column 0 holds field labels.
    Rows,
}

/// One structured row record inside an [`ExtractedTable::Data`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableRecord {
    /// Active section/group banner labels enclosing this row, outer to inner.
    pub path: Vec<String>,
    /// Key-value map from flattened column path (joined with `" > "`) to cell text.
    pub cells: BTreeMap<String, String>,
    /// Preserves source column order when serializing `cells` to JSON.
    pub column_order: Vec<String>,
    /// `true` when this row is a subtotal, total, or `<tfoot>` summary row.
    pub total: bool,
}

/// One extracted table, classified as either layout scaffolding or structured data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExtractedTable {
    /// A non-data layout table (presentation role, form layout, nav bar, calendar widget).
    Layout {
        /// Input format that produced this table (e.g. `"html"`, `"docx"`).
        source: String,
        /// 1-indexed page number for paginated sources (PDF).
        page: Option<u32>,
        /// Short human-readable reason the table was classified as layout.
        reason: String,
    },
    /// A structured data table with resolved header paths and row records.
    Data {
        /// Column-oriented or row-oriented (key-value) layout.
        orientation: Orientation,
        /// Caption or preceding section heading when present.
        caption: Option<String>,
        /// Input format that produced this table (e.g. `"html"`, `"pdf"`, `"xlsx"`).
        source: String,
        /// 1-indexed page number for paginated sources (PDF).
        page: Option<u32>,
        /// Hierarchical header path for each column, outer to inner.
        columns: Vec<Vec<String>>,
        /// Leading identifier column keys.
        stub: Vec<String>,
        /// Extracted row records in source order.
        records: Vec<TableRecord>,
        /// Footnote and source lines separated from data rows.
        notes: Vec<String>,
    },
}

impl ExtractedTable {
    /// Serialize this extracted table to compact RFC 8259 JSON.
    pub fn to_json(&self) -> String {
        let mut out = String::new();
        write_table_json(self, &mut out);
        out
    }
}

/// Serialize a slice of [`ExtractedTable`] values to a JSON array string.
pub fn to_json(tables: &[ExtractedTable]) -> String {
    let mut out = String::from("[");
    for (idx, table) in tables.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        write_table_json(table, &mut out);
    }
    out.push(']');
    out
}

/// Extract structured tables from an HTML string in source order, enforcing
/// [`crate::package::limits`] budgets on nesting depth, span expansion, and
/// grid size.
pub fn extract_html(input: &str) -> Result<Vec<ExtractedTable>, ConvertError> {
    Ok(html::parse_html_tables(input)?.iter().map(records::structure_table).collect())
}

/// Extract structured tables from an already-parsed [`Document`].
pub fn extract_document(doc: &Document, source: &str) -> Vec<ExtractedTable> {
    let mut raw = Vec::new();
    let mut last_heading = None;
    collect_blocks(&doc.blocks, source, &mut last_heading, &mut raw);
    raw.iter().map(records::structure_table).collect()
}

/// Extract structured tables from a file on disk (HTML, PDF, Office, or CSV).
pub fn extract_file(path: impl AsRef<Path>) -> Result<Vec<ExtractedTable>, ConvertError> {
    let path = path.as_ref();
    let bytes = std::fs::read(path)?;
    if path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(), "html" | "htm" | "xhtml"))
    {
        return extract_html(&String::from_utf8_lossy(&bytes));
    }
    let format = Format::from_bytes(&bytes).or_else(|| Format::from_path(path));
    extract_bytes(&bytes, format)
}

/// Extract structured tables from in-memory bytes (HTML, PDF, Office, or CSV).
///
/// When `format` is `None`, HTML is sniffed before falling back to
/// [`Format::from_bytes`]. Scanned PDFs return [`ConvertError::NeedsOcr`] so
/// callers can route them to hosted OCR.
pub fn extract_bytes(
    bytes: &[u8],
    format: impl Into<Option<Format>>,
) -> Result<Vec<ExtractedTable>, ConvertError> {
    let explicit = format.into();
    if explicit.is_none() && looks_like_html(bytes) {
        return extract_html(&String::from_utf8_lossy(bytes));
    }
    let fmt = resolve_format(bytes, explicit)?;
    if fmt == Format::Pdf {
        let md = crate::formats::pdf::to_markdown(bytes)?;
        let raw = parse_markdown_tables(&md);
        return Ok(raw.iter().map(records::structure_table).collect());
    }
    let doc = crate::to_document(bytes, fmt)?;
    let source = format!("{fmt:?}").to_ascii_lowercase();
    Ok(extract_document(&doc, &source))
}

fn looks_like_html(bytes: &[u8]) -> bool {
    let prefix = &bytes[..bytes.len().min(4096)];
    let Ok(text) = std::str::from_utf8(prefix) else {
        return false;
    };
    let lower = text.to_ascii_lowercase();
    lower.contains("<table")
        || lower.contains("<!doctype html")
        || lower.contains("<html")
        || lower.contains("<tr")
}

fn collect_blocks(
    blocks: &[Block],
    source: &str,
    last_heading: &mut Option<String>,
    out: &mut Vec<RawTable>,
) {
    for block in blocks {
        match block {
            Block::Heading { content, .. } => {
                let text = normalize_ws(&inlines_to_plain_text(content));
                if !text.is_empty() {
                    *last_heading = Some(text);
                }
            }
            Block::Table(table) => {
                let caption = last_heading.take();
                out.push(convert_anydoc_table(table, source, caption));
                for row in &table.grid {
                    for slot in row {
                        if let CellSlot::Origin(cell) = slot {
                            let mut nested = None;
                            collect_blocks(&cell.blocks, source, &mut nested, out);
                        }
                    }
                }
            }
            Block::BlockQuote(inner) => collect_blocks(inner, source, last_heading, out),
            Block::List(list) => {
                for item in &list.items {
                    collect_blocks(&item.blocks, source, last_heading, out);
                }
            }
            _ => {}
        }
    }
}

fn convert_anydoc_table(table: &Table, source: &str, caption: Option<String>) -> RawTable {
    let mut grid = Vec::with_capacity(table.grid.len());
    for (r, row) in table.grid.iter().enumerate() {
        let mut out_row = Vec::with_capacity(row.len());
        let is_header = r < table.header_rows;
        for slot in row {
            match slot {
                CellSlot::Origin(cell) => {
                    let (text, is_bold) = flatten_cell_blocks(&cell.blocks);
                    out_row.push(Slot::Origin(GridCell {
                        text,
                        col_span: (cell.col_span as usize).max(1),
                        is_header,
                        is_footer: false,
                        is_bold,
                        link_only: false,
                    }));
                }
                CellSlot::Covered { origin_row, origin_col } => {
                    out_row
                        .push(Slot::Covered { origin_row: *origin_row, origin_col: *origin_col });
                }
            }
        }
        grid.push(out_row);
    }

    RawTable {
        source: source.to_string(),
        caption,
        page: None,
        grid,
        explicit_header_rows: (table.header_rows > 0).then_some(table.header_rows),
        role_presentation: false,
        has_form_controls: false,
        hint_layout: table.kind == TableKind::Layout,
    }
}

fn flatten_cell_blocks(blocks: &[Block]) -> (String, bool) {
    let mut parts = Vec::new();
    let mut bold_chars = 0usize;
    let mut total_chars = 0usize;

    for block in blocks {
        match block {
            Block::Paragraph(inlines) | Block::Heading { content: inlines, .. } => {
                let text = normalize_ws(&inlines_to_plain_text(inlines));
                if !text.is_empty() {
                    parts.push(text);
                }
                count_bold(inlines, &mut bold_chars, &mut total_chars);
            }
            Block::CodeBlock { text, .. } | Block::Math(text) => {
                let cleaned = normalize_ws(text);
                if !cleaned.is_empty() {
                    parts.push(cleaned);
                }
            }
            Block::List(list) => {
                for item in &list.items {
                    let (t, _) = flatten_cell_blocks(&item.blocks);
                    if !t.is_empty() {
                        parts.push(t);
                    }
                }
            }
            Block::BlockQuote(inner) => {
                let (t, _) = flatten_cell_blocks(inner);
                if !t.is_empty() {
                    parts.push(t);
                }
            }
            Block::Table(_) | Block::Rule => {}
        }
    }

    (parts.join(" "), total_chars > 0 && bold_chars * 2 >= total_chars)
}

fn count_bold(inlines: &[Inline], bold_chars: &mut usize, total_chars: &mut usize) {
    for inline in inlines {
        match inline {
            Inline::Text { text, style } => {
                let count = text.chars().filter(|c| !c.is_whitespace()).count();
                *total_chars += count;
                if style.bold {
                    *bold_chars += count;
                }
            }
            Inline::Link { content, .. } => count_bold(content, bold_chars, total_chars),
            _ => {}
        }
    }
}

fn parse_markdown_tables(md: &str) -> Vec<RawTable> {
    let lines: Vec<&str> = md.lines().collect();
    let mut out = Vec::new();
    let mut page: u32 = 1;
    let mut i = 0;

    while i < lines.len() {
        let trimmed = lines[i].trim();
        if let Some(p) = parse_page_marker(trimmed) {
            page = p;
            i += 1;
            continue;
        }
        if is_pipe_row(trimmed) && i + 1 < lines.len() && is_separator_row(lines[i + 1].trim()) {
            let mut rows = vec![split_pipe_row(trimmed)];
            i += 2;
            while i < lines.len() && is_pipe_row(lines[i].trim()) {
                rows.push(split_pipe_row(lines[i].trim()));
                i += 1;
            }
            if rows.len() >= 2 {
                let grid = rows
                    .into_iter()
                    .enumerate()
                    .map(|(r, row)| {
                        row.into_iter()
                            .map(|text| {
                                Slot::Origin(GridCell {
                                    text: normalize_ws(&text),
                                    col_span: 1,
                                    is_header: r == 0,
                                    is_footer: false,
                                    is_bold: r == 0,
                                    link_only: false,
                                })
                            })
                            .collect()
                    })
                    .collect();
                out.push(RawTable {
                    source: "pdf".into(),
                    caption: None,
                    page: Some(page),
                    grid,
                    explicit_header_rows: None,
                    role_presentation: false,
                    has_form_controls: false,
                    hint_layout: false,
                });
            }
            continue;
        }
        i += 1;
    }

    out
}

fn parse_page_marker(line: &str) -> Option<u32> {
    let lower = line.to_ascii_lowercase();
    let rest = lower.strip_prefix("<!-- page ")?.strip_suffix("-->")?;
    rest.trim().parse().ok()
}

fn is_pipe_row(line: &str) -> bool {
    line.starts_with('|') && line.ends_with('|') && line.len() >= 3
}

fn is_separator_row(line: &str) -> bool {
    is_pipe_row(line)
        && line.chars().all(|c| matches!(c, '|' | '-' | ':' | ' '))
        && line.contains('-')
}

fn split_pipe_row(line: &str) -> Vec<String> {
    let inner = line.strip_prefix('|').unwrap_or(line);
    let inner = inner.strip_suffix('|').unwrap_or(inner);
    let mut cells = Vec::new();
    let mut cur = String::new();
    let mut escaped = false;
    for ch in inner.chars() {
        if escaped {
            cur.push(ch);
            escaped = false;
        } else if ch == '\\' {
            escaped = true;
        } else if ch == '|' {
            cells.push(cur.trim().to_string());
            cur.clear();
        } else {
            cur.push(ch);
        }
    }
    cells.push(cur.trim().to_string());
    cells
}

fn write_json_str(s: &str, out: &mut String) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                use std::fmt::Write;
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

fn write_str_array(items: &[String], out: &mut String) {
    out.push('[');
    for (idx, item) in items.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        write_json_str(item, out);
    }
    out.push(']');
}

fn write_table_json(table: &ExtractedTable, out: &mut String) {
    use std::fmt::Write;
    match table {
        ExtractedTable::Layout { source, page, reason } => {
            out.push_str("{\"kind\":\"layout\",\"source\":");
            write_json_str(source, out);
            if let Some(p) = page {
                let _ = write!(out, ",\"page\":{p}");
            }
            out.push_str(",\"reason\":");
            write_json_str(reason, out);
            out.push('}');
        }
        ExtractedTable::Data {
            orientation,
            caption,
            source,
            page,
            columns,
            stub,
            records,
            notes,
        } => {
            out.push_str("{\"kind\":\"data\",\"orientation\":");
            match orientation {
                Orientation::Columns => out.push_str("\"columns\""),
                Orientation::Rows => out.push_str("\"rows\""),
            }
            out.push_str(",\"caption\":");
            match caption {
                Some(c) => write_json_str(c, out),
                None => out.push_str("null"),
            }
            out.push_str(",\"source\":");
            write_json_str(source, out);
            if let Some(p) = page {
                let _ = write!(out, ",\"page\":{p}");
            }
            out.push_str(",\"columns\":[");
            for (idx, col) in columns.iter().enumerate() {
                if idx > 0 {
                    out.push(',');
                }
                write_str_array(col, out);
            }
            out.push_str("],\"stub\":");
            write_str_array(stub, out);
            out.push_str(",\"records\":[");
            for (idx, rec) in records.iter().enumerate() {
                if idx > 0 {
                    out.push(',');
                }
                out.push_str("{\"path\":");
                write_str_array(&rec.path, out);
                out.push_str(",\"cells\":{");
                let mut first = true;
                for key in &rec.column_order {
                    if let Some(val) = rec.cells.get(key) {
                        if !first {
                            out.push(',');
                        }
                        first = false;
                        write_json_str(key, out);
                        out.push(':');
                        write_json_str(val, out);
                    }
                }
                out.push('}');
                if rec.total {
                    out.push_str(",\"total\":true");
                }
                out.push('}');
            }
            out.push_str("],\"notes\":");
            write_str_array(notes, out);
            out.push('}');
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn html_cafe_nested_headers_and_total() {
        let html = r#"
        <table>
          <thead>
            <tr><th rowspan="2">Drink</th><th colspan="2">Cups sold</th><th rowspan="2">Revenue</th></tr>
            <tr><th>Sat</th><th>Sun</th></tr>
          </thead>
          <tbody>
            <tr><td>Latte</td><td>82</td><td>96</td><td>$890</td></tr>
            <tr><td>Espresso</td><td>54</td><td>68</td><td>$366</td></tr>
            <tr><td>Total</td><td>136</td><td>164</td><td>$1,256</td></tr>
          </tbody>
        </table>"#;
        let tables = extract_html(html).unwrap();
        assert_eq!(tables.len(), 1);
        match &tables[0] {
            ExtractedTable::Data { orientation, columns, stub, records, .. } => {
                assert_eq!(*orientation, Orientation::Columns);
                assert_eq!(columns[1], vec!["Cups sold", "Sat"]);
                assert_eq!(columns[2], vec!["Cups sold", "Sun"]);
                assert_eq!(stub, &vec!["Drink".to_string()]);
                assert_eq!(records.len(), 3);
                assert_eq!(records[0].cells["Cups sold > Sat"], "82");
                assert!(!records[0].total);
                assert!(records[2].total);
            }
            other => panic!("expected Data, got {other:?}"),
        }
        let json = to_json(&tables);
        assert!(json.contains("\"Cups sold > Sat\":\"82\""));
        assert!(json.contains("\"total\":true"));
    }

    #[test]
    fn html_messy_unclosed_with_sections_and_sec_currency_gutters() {
        let html = r#"
        <table>
          <caption>FY 2026 P&amp;L</caption>
          <tr><td><td><td><td colspan=2>FY 2026
          <tr><td>Line Item<td><td><td>Q3<td>Q4
          <tr><td colspan=5>Revenue
          <tr><td>API Usage<td>$<td>12.4M<td>$<td>18.9M
          <tr><td colspan=5>Operating Expenses
          <tr><td>Compute<td>$<td>3.1M<td>$<td>4.2M
          <tr><td>Subtotal<td>$<td>3.1M<td>$<td>4.2M
          <tr><td>Grand Total<td>$<td>15.5M<td>$<td>23.1M
          <tr><td colspan=5>Source: Unaudited internal figures.
        </table>"#;
        let tables = extract_html(html).unwrap();
        assert_eq!(tables.len(), 1);
        match &tables[0] {
            ExtractedTable::Data { caption, records, notes, .. } => {
                assert_eq!(caption.as_deref(), Some("FY 2026 P&L"));
                assert_eq!(records.len(), 4);
                assert_eq!(records[0].path, vec!["Revenue"]);
                assert_eq!(records[1].path, vec!["Operating Expenses"]);
                assert!(records[2].total);
                assert_eq!(records[2].path, vec!["Operating Expenses"]);
                assert!(records[3].total);
                assert!(records[3].path.is_empty());
                assert_eq!(notes, &vec!["Source: Unaudited internal figures."]);
            }
            other => panic!("expected Data, got {other:?}"),
        }
    }

    #[test]
    fn html_row_oriented_infobox() {
        let html = r#"
        <table>
          <tr><th colspan="2">Firecrawl</th></tr>
          <tr><th>Founded</th><td>2024</td></tr>
          <tr><th>Headquarters</th><td>San Francisco, CA</td></tr>
          <tr><th>License</th><td>MIT / AGPL-3.0</td></tr>
        </table>"#;
        let tables = extract_html(html).unwrap();
        assert_eq!(tables.len(), 1);
        match &tables[0] {
            ExtractedTable::Data { orientation, caption, records, .. } => {
                assert_eq!(*orientation, Orientation::Rows);
                assert_eq!(caption.as_deref(), Some("Firecrawl"));
                assert_eq!(records.len(), 3);
                assert_eq!(records[0].cells["Field"], "Founded");
                assert_eq!(records[0].cells["Value"], "2024");
            }
            other => panic!("expected row-oriented Data, got {other:?}"),
        }
    }

    #[test]
    fn html_layout_tables_filtered() {
        let html = r#"
        <table role="presentation">
          <tr><td><a href="/docs">Docs</a></td><td><a href="/pricing">Pricing</a></td></tr>
        </table>
        <table>
          <tr><td><a href="/a">Home</a></td><td><a href="/b">Blog</a></td></tr>
          <tr><td><a href="/c">Pricing</a></td><td><a href="/d">Login</a></td></tr>
        </table>"#;
        let tables = extract_html(html).unwrap();
        assert_eq!(tables.len(), 2);
        assert!(matches!(tables[0], ExtractedTable::Layout { .. }));
        assert!(matches!(tables[1], ExtractedTable::Layout { .. }));
    }

    #[test]
    fn html_excessive_nesting_hits_resource_limit() {
        let mut html = String::new();
        for _ in 0..260 {
            html.push_str("<table><tr><td>");
        }
        let err = extract_html(&html).unwrap_err();
        assert!(matches!(err, ConvertError::ResourceLimit { limit: "max_xml_depth", .. }));
    }

    #[test]
    fn html_excessive_span_expansion_hits_resource_limit() {
        let html = r#"<table><tr><td colspan="5000" rowspan="5000">bomb</td></tr></table>"#;
        let err = extract_html(html).unwrap_err();
        assert!(matches!(err, ConvertError::ResourceLimit { limit: "max_expansion", .. }));
    }

    #[test]
    fn office_fixtures_extract_structured_tables() {
        let docx = extract_file("tests/fixtures/docx/handmade-tables.docx").unwrap();
        assert!(
            docx.iter()
                .any(|t| matches!(t, ExtractedTable::Data { records, .. } if !records.is_empty()))
        );

        let xlsx = extract_file("tests/fixtures/xlsx/handmade-merged.xlsx").unwrap();
        assert!(
            xlsx.iter()
                .any(|t| matches!(t, ExtractedTable::Data { records, .. } if !records.is_empty()))
        );
    }

    #[test]
    fn scanned_pdf_returns_needs_ocr() {
        let err = extract_file("tests/fixtures/pdf/handmade-scanned.pdf").unwrap_err();
        assert!(matches!(err, ConvertError::NeedsOcr { .. }));
    }
}
