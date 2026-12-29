//! Forgiving, zero-dependency messy HTML table parser.

use super::{GridCell, RawTable, Slot};
use crate::error::ConvertError;
use crate::package::limits;
use std::collections::HashMap;

#[derive(Debug, Clone, Copy)]
enum Section {
    Head,
    Body,
    Foot,
}

struct ActiveTable {
    caption: Option<String>,
    in_caption: bool,
    caption_buf: String,
    section: Section,
    role_presentation: bool,
    has_form_controls: bool,
    rows: Vec<Vec<Slot>>,
    pending: HashMap<(usize, usize), (usize, usize)>,
    head_row_count: usize,
    in_row: bool,
    active_cell: Option<CellBuilder>,
    expansion: u64,
    slots: u64,
}

struct CellBuilder {
    is_header: bool,
    is_footer: bool,
    row_span: u64,
    col_span: u64,
    text: String,
    bold_chars: usize,
    link_chars: usize,
    total_chars: usize,
    in_bold: usize,
    in_link: usize,
}

impl ActiveTable {
    fn new(attrs: &str) -> Self {
        let role = get_attr(attrs, "role").unwrap_or_default().to_ascii_lowercase();
        let role_presentation = role == "presentation" || role == "none";
        Self {
            caption: None,
            in_caption: false,
            caption_buf: String::new(),
            section: Section::Body,
            role_presentation,
            has_form_controls: false,
            rows: Vec::new(),
            pending: HashMap::new(),
            head_row_count: 0,
            in_row: false,
            active_cell: None,
            expansion: 0,
            slots: 0,
        }
    }

    fn flush_cell(&mut self) -> Result<(), ConvertError> {
        let Some(cb) = self.active_cell.take() else {
            return Ok(());
        };
        if !self.in_row {
            self.start_row()?;
        }
        let area = cb.row_span.max(1).saturating_mul(cb.col_span.max(1));
        self.expansion = self.expansion.saturating_add(area.saturating_sub(1));
        if self.expansion > limits::MAX_EXPANSION {
            return Err(ConvertError::ResourceLimit {
                limit: "max_expansion",
                detail: "HTML table span expansion exceeds the content budget".into(),
            });
        }
        self.slots = self.slots.saturating_add(area);
        if self.slots > limits::MAX_GRID_SLOTS {
            return Err(ConvertError::ResourceLimit {
                limit: "max_grid_slots",
                detail: "HTML table grid positions exceed the content budget".into(),
            });
        }
        let r = self.rows.len() - 1;
        while let Some((or, oc)) = self.pending.remove(&(r, self.rows[r].len())) {
            self.rows[r].push(Slot::Covered { origin_row: or, origin_col: oc });
        }
        let c = self.rows[r].len();
        let text = normalize_ws(&cb.text);
        let is_bold = cb.total_chars > 0 && cb.bold_chars * 2 >= cb.total_chars;
        let link_only = cb.total_chars > 0 && cb.link_chars * 10 >= cb.total_chars * 9;
        let row_span = usize::try_from(cb.row_span.max(1)).unwrap_or(usize::MAX);
        let col_span = usize::try_from(cb.col_span.max(1)).unwrap_or(usize::MAX);

        self.rows[r].push(Slot::Origin(GridCell {
            text,
            col_span,
            is_header: cb.is_header,
            is_footer: cb.is_footer,
            is_bold,
            link_only,
        }));

        for dr in 0..row_span {
            for dc in 0..col_span {
                if dr == 0 && dc == 0 {
                    continue;
                }
                if dr == 0 {
                    self.rows[r].push(Slot::Covered { origin_row: r, origin_col: c });
                } else {
                    self.pending.entry((r + dr, c + dc)).or_insert((r, c));
                }
            }
        }
        Ok(())
    }

    fn start_row(&mut self) -> Result<(), ConvertError> {
        self.flush_cell()?;
        if self.in_row {
            self.end_row()?;
        }
        self.rows.push(Vec::new());
        self.in_row = true;
        Ok(())
    }

    fn end_row(&mut self) -> Result<(), ConvertError> {
        self.flush_cell()?;
        if !self.in_row {
            return Ok(());
        }
        let r = self.rows.len() - 1;
        while let Some((or, oc)) = self.pending.remove(&(r, self.rows[r].len())) {
            self.rows[r].push(Slot::Covered { origin_row: or, origin_col: oc });
        }
        if matches!(self.section, Section::Head)
            && !self.rows[r].is_empty()
            && self.rows.len() == self.head_row_count + 1
        {
            self.head_row_count += 1;
        }
        self.in_row = false;
        Ok(())
    }

    fn finish(mut self) -> Result<RawTable, ConvertError> {
        self.end_row()?;
        self.rows.retain(|row| !row.is_empty());
        let caption = self.caption.map(|s| normalize_ws(&s)).filter(|s| !s.is_empty());
        Ok(RawTable {
            source: "html".into(),
            caption,
            page: None,
            grid: self.rows,
            explicit_header_rows: (self.head_row_count > 0).then_some(self.head_row_count),
            role_presentation: self.role_presentation,
            has_form_controls: self.has_form_controls,
            hint_layout: self.role_presentation,
        })
    }
}

pub(crate) fn parse_html_tables(html: &str) -> Result<Vec<RawTable>, ConvertError> {
    let bytes = html.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    let mut stack: Vec<ActiveTable> = Vec::new();
    let mut finished: Vec<(usize, RawTable)> = Vec::new();
    let mut order_seq = 0usize;
    let mut order_stack: Vec<usize> = Vec::new();

    while i < len {
        if bytes[i] == b'<' {
            if html[i..].starts_with("<!--") {
                if let Some(end) = html[i + 4..].find("-->") {
                    i += 4 + end + 3;
                    continue;
                }
                break;
            }
            let tag_end = find_tag_end(bytes, i + 1);
            let raw_tag = &html[i + 1..tag_end];
            i = if tag_end < len { tag_end + 1 } else { len };

            let trimmed = raw_tag.trim();
            if trimmed.is_empty() || trimmed.starts_with('!') || trimmed.starts_with('?') {
                continue;
            }
            let is_close = trimmed.starts_with('/');
            let body = if is_close { trimmed[1..].trim_start() } else { trimmed };
            let name_end =
                body.find(|ch: char| ch.is_ascii_whitespace() || ch == '/').unwrap_or(body.len());
            let tag_name = body[..name_end].to_ascii_lowercase();
            let attrs = &body[name_end..];

            if !is_close
                && matches!(tag_name.as_str(), "script" | "style" | "noscript" | "template")
                && !trimmed.ends_with('/')
            {
                let close_pat = format!("</{tag_name}");
                let rest_lower = html[i..].to_ascii_lowercase();
                if let Some(pos) = rest_lower.find(&close_pat) {
                    let after = i + pos + close_pat.len();
                    let close_end = find_tag_end(bytes, after);
                    i = if close_end < len { close_end + 1 } else { len };
                    continue;
                }
                break;
            }

            match (is_close, tag_name.as_str()) {
                (false, "table") => {
                    if stack.len() >= limits::MAX_XML_DEPTH {
                        return Err(ConvertError::ResourceLimit {
                            limit: "max_xml_depth",
                            detail: "HTML table nesting exceeds the depth budget".into(),
                        });
                    }
                    stack.push(ActiveTable::new(attrs));
                    order_stack.push(order_seq);
                    order_seq += 1;
                }
                (true, "table") => {
                    if let (Some(tbl), Some(ord)) = (stack.pop(), order_stack.pop()) {
                        let raw = tbl.finish()?;
                        if !raw.grid.is_empty() {
                            finished.push((ord, raw));
                        }
                    }
                }
                (false, "caption") => {
                    if let Some(tbl) = stack.last_mut() {
                        tbl.in_caption = true;
                        tbl.caption_buf.clear();
                    }
                }
                (true, "caption") => {
                    if let Some(tbl) = stack.last_mut() {
                        tbl.in_caption = false;
                        if tbl.caption.is_none() && !tbl.caption_buf.trim().is_empty() {
                            tbl.caption = Some(std::mem::take(&mut tbl.caption_buf));
                        }
                    }
                }
                (false, "thead") => {
                    if let Some(tbl) = stack.last_mut() {
                        tbl.end_row()?;
                        tbl.section = Section::Head;
                    }
                }
                (true, "thead") | (false, "tbody") | (true, "tfoot") => {
                    if let Some(tbl) = stack.last_mut() {
                        tbl.end_row()?;
                        tbl.section = Section::Body;
                    }
                }
                (false, "tfoot") => {
                    if let Some(tbl) = stack.last_mut() {
                        tbl.end_row()?;
                        tbl.section = Section::Foot;
                    }
                }
                (false, "tr") => {
                    if let Some(tbl) = stack.last_mut() {
                        tbl.start_row()?;
                    }
                }
                (true, "tr") => {
                    if let Some(tbl) = stack.last_mut() {
                        tbl.end_row()?;
                    }
                }
                (false, "th" | "td") => {
                    if let Some(tbl) = stack.last_mut() {
                        tbl.flush_cell()?;
                        if !tbl.in_row {
                            tbl.start_row()?;
                        }
                        tbl.active_cell = Some(CellBuilder {
                            is_header: tag_name == "th" || matches!(tbl.section, Section::Head),
                            is_footer: matches!(tbl.section, Section::Foot),
                            row_span: parse_span(attrs, "rowspan"),
                            col_span: parse_span(attrs, "colspan"),
                            text: String::new(),
                            bold_chars: 0,
                            link_chars: 0,
                            total_chars: 0,
                            in_bold: 0,
                            in_link: 0,
                        });
                    }
                }
                (true, "th" | "td") => {
                    if let Some(tbl) = stack.last_mut() {
                        tbl.flush_cell()?;
                    }
                }
                (false, "br" | "p" | "div" | "li" | "hr") => {
                    if let Some(cell) = stack.last_mut().and_then(|t| t.active_cell.as_mut())
                        && !cell.text.is_empty()
                        && !cell.text.ends_with(' ')
                    {
                        cell.text.push(' ');
                    }
                }
                (false, "b" | "strong") => {
                    if let Some(cell) = stack.last_mut().and_then(|t| t.active_cell.as_mut()) {
                        cell.in_bold += 1;
                    }
                }
                (true, "b" | "strong") => {
                    if let Some(cell) = stack.last_mut().and_then(|t| t.active_cell.as_mut()) {
                        cell.in_bold = cell.in_bold.saturating_sub(1);
                    }
                }
                (false, "a") => {
                    if let Some(cell) = stack.last_mut().and_then(|t| t.active_cell.as_mut()) {
                        cell.in_link += 1;
                    }
                }
                (true, "a") => {
                    if let Some(cell) = stack.last_mut().and_then(|t| t.active_cell.as_mut()) {
                        cell.in_link = cell.in_link.saturating_sub(1);
                    }
                }
                (false, "input" | "select" | "textarea" | "button" | "form") => {
                    if let Some(tbl) = stack.last_mut() {
                        tbl.has_form_controls = true;
                    }
                }
                _ => {}
            }
        } else {
            let start = i;
            while i < len && bytes[i] != b'<' {
                i += 1;
            }
            if let Some(tbl) = stack.last_mut() {
                let decoded = decode_entities(&html[start..i]);
                if tbl.in_caption {
                    tbl.caption_buf.push_str(&decoded);
                } else if let Some(cell) = tbl.active_cell.as_mut() {
                    let non_ws = decoded.chars().filter(|c| !c.is_whitespace()).count();
                    cell.total_chars += non_ws;
                    if cell.in_bold > 0 {
                        cell.bold_chars += non_ws;
                    }
                    if cell.in_link > 0 {
                        cell.link_chars += non_ws;
                    }
                    cell.text.push_str(&decoded);
                }
            }
        }
    }

    while let (Some(tbl), Some(ord)) = (stack.pop(), order_stack.pop()) {
        let raw = tbl.finish()?;
        if !raw.grid.is_empty() {
            finished.push((ord, raw));
        }
    }

    finished.sort_by_key(|(ord, _)| *ord);
    Ok(finished.into_iter().map(|(_, t)| t).collect())
}

fn find_tag_end(bytes: &[u8], mut i: usize) -> usize {
    let mut quote: Option<u8> = None;
    while i < bytes.len() {
        let b = bytes[i];
        match quote {
            Some(q) if b == q => quote = None,
            None if b == b'"' || b == b'\'' => quote = Some(b),
            None if b == b'>' => return i,
            _ => {}
        }
        i += 1;
    }
    bytes.len()
}

fn get_attr(attrs: &str, name: &str) -> Option<String> {
    let lower = attrs.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let target = name.as_bytes();
    let mut i = 0;
    while i + target.len() <= bytes.len() {
        if &bytes[i..i + target.len()] == target {
            let before_ok = i == 0 || !bytes[i - 1].is_ascii_alphanumeric();
            let mut j = i + target.len();
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            if before_ok && j < bytes.len() && bytes[j] == b'=' {
                j += 1;
                while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                    j += 1;
                }
                if j >= bytes.len() {
                    return None;
                }
                let orig = attrs.as_bytes();
                if orig[j] == b'"' || orig[j] == b'\'' {
                    let q = orig[j];
                    let start = j + 1;
                    let mut end = start;
                    while end < orig.len() && orig[end] != q {
                        end += 1;
                    }
                    return Some(attrs[start..end].to_string());
                }
                let start = j;
                let mut end = start;
                while end < orig.len()
                    && !orig[end].is_ascii_whitespace()
                    && orig[end] != b'/'
                    && orig[end] != b'>'
                {
                    end += 1;
                }
                return Some(attrs[start..end].to_string());
            }
        }
        i += 1;
    }
    None
}

fn parse_span(attrs: &str, name: &str) -> u64 {
    get_attr(attrs, name)
        .and_then(|v| v.trim().parse::<u64>().ok())
        .filter(|&n| n >= 1)
        .unwrap_or(1)
}

fn decode_entities(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'&'
            && let Some(rel) = s[i..].find(';')
            && rel > 1
            && rel <= 12
            && let Some(decoded) = decode_entity(&s[i + 1..i + rel])
        {
            out.push_str(&decoded);
            i += rel + 1;
            continue;
        }
        let ch = s[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn decode_entity(ent: &str) -> Option<String> {
    if let Some(hex) = ent.strip_prefix("#x").or_else(|| ent.strip_prefix("#X")) {
        let code = u32::from_str_radix(hex, 16).ok()?;
        return char::from_u32(code).map(|c| c.to_string());
    }
    if let Some(dec) = ent.strip_prefix('#') {
        let code = dec.parse::<u32>().ok()?;
        return char::from_u32(code).map(|c| c.to_string());
    }
    Some(
        match ent {
            "amp" => "&",
            "lt" => "<",
            "gt" => ">",
            "quot" => "\"",
            "apos" => "'",
            "nbsp" => " ",
            "ndash" | "mdash" | "minus" => "-",
            "rsquo" | "lsquo" => "'",
            "rdquo" | "ldquo" => "\"",
            "euro" => "€",
            "pound" => "£",
            "yen" => "¥",
            "copy" => "©",
            "reg" => "®",
            "deg" => "°",
            "times" => "×",
            "plusmn" => "±",
            _ => return None,
        }
        .to_string(),
    )
}

pub(crate) fn normalize_ws(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut prev_space = true;
    for ch in s.chars() {
        if ch.is_whitespace() || ch == '\u{00A0}' {
            if !prev_space {
                out.push(' ');
                prev_space = true;
            }
        } else {
            out.push(ch);
            prev_space = false;
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}
