//! Structured table-to-JSON record engine.

use super::{ExtractedTable, GridCell, Orientation, RawTable, Slot, TableRecord};
use std::collections::{BTreeMap, HashMap};

pub(crate) fn structure_table(raw: &RawTable) -> ExtractedTable {
    if let Some(reason) = detect_layout_reason(raw) {
        return ExtractedTable::Layout { source: raw.source.clone(), page: raw.page, reason };
    }
    if is_row_oriented(raw) {
        return build_row_oriented(raw);
    }
    build_column_oriented(raw)
}

fn detect_layout_reason(raw: &RawTable) -> Option<String> {
    let n_rows = raw.n_rows();
    let n_cols = raw.n_cols();

    if raw.role_presentation || raw.hint_layout {
        return Some("presentation/layout role".into());
    }
    if raw.has_form_controls && n_rows <= 6 {
        return Some("form layout table".into());
    }
    if n_rows < 2 || n_cols < 2 {
        return Some(format!("degenerate grid ({n_rows}x{n_cols})"));
    }

    let mut non_empty = 0usize;
    let mut link_only_cells = 0usize;
    let mut long_prose_cells = 0usize;
    let total_slots = n_rows * n_cols;

    for r in 0..n_rows {
        for c in 0..n_cols {
            if let Some(Slot::Origin(cell)) = raw.grid.get(r).and_then(|row| row.get(c))
                && !cell.text.is_empty()
            {
                non_empty += 1;
                if cell.link_only {
                    link_only_cells += 1;
                }
                if cell.text.len() > 260 {
                    long_prose_cells += 1;
                }
            }
        }
    }

    if non_empty < 3 {
        return Some("fewer than 3 non-empty cells".into());
    }
    if raw.source == "html" && link_only_cells == non_empty && n_rows <= 3 {
        return Some("navigation link bar".into());
    }
    if raw.source == "html" && long_prose_cells * 2 >= non_empty && n_cols == 2 && n_rows <= 2 {
        return Some("two-column prose layout".into());
    }
    if total_slots >= 12 && non_empty * 5 < total_slots {
        return Some("sparse spacer grid".into());
    }
    if n_cols == 7 && is_calendar_header(raw) {
        return Some("calendar widget".into());
    }
    None
}

fn is_calendar_header(raw: &RawTable) -> bool {
    let days = ["sun", "mon", "tue", "wed", "thu", "fri", "sat"];
    (0..7).all(|c| {
        let t = raw.text_at(0, c).trim().to_ascii_lowercase();
        t.starts_with(days[c]) && t.len() <= 9
    })
}

fn is_row_oriented(raw: &RawTable) -> bool {
    let n_rows = raw.n_rows();
    let n_cols = raw.n_cols();
    if n_cols != 2 || n_rows < 2 {
        return false;
    }
    if raw.explicit_header_rows.is_some_and(|h| h >= 1) {
        return false;
    }

    let mut left_th = 0usize;
    let mut right_th = 0usize;
    let mut left_colon = 0usize;
    let mut left_num = 0usize;
    let mut non_banner = 0usize;

    for r in 0..n_rows {
        if let (Some((r0, c0, cell0)), Some((r1, c1, cell1))) =
            (raw.cell_at(r, 0), raw.cell_at(r, 1))
        {
            if r0 == r1 && c0 == c1 {
                continue;
            }
            non_banner += 1;
            if cell0.is_header || cell0.is_bold {
                left_th += 1;
            }
            if cell1.is_header {
                right_th += 1;
            }
            if cell0.text.ends_with(':') {
                left_colon += 1;
            }
            if is_numeric_like(&cell0.text) {
                left_num += 1;
            }
        }
    }

    if non_banner < 2 {
        return false;
    }

    let row0_both_th = raw.cell_at(0, 0).is_some_and(|(_, _, c)| c.is_header)
        && raw.cell_at(0, 1).is_some_and(|(_, _, c)| c.is_header)
        && raw.cell_at(0, 0).map(|(r, c, _)| (r, c)) != raw.cell_at(0, 1).map(|(r, c, _)| (r, c));
    if row0_both_th {
        return false;
    }

    (left_th * 3 >= non_banner * 2 && right_th == 0 && left_num == 0)
        || (left_colon * 2 >= non_banner && left_num == 0)
}

fn build_row_oriented(raw: &RawTable) -> ExtractedTable {
    let mut records = Vec::new();
    let mut notes = Vec::new();
    let mut current_path: Vec<String> = Vec::new();
    let mut caption = raw.caption.clone();
    let col_order = vec!["Field".to_string(), "Value".to_string()];

    for r in 0..raw.n_rows() {
        match (raw.cell_at(r, 0), raw.cell_at(r, 1)) {
            (Some((r0, c0, cell0)), Some((r1, c1, _))) if r0 == r1 && c0 == c1 => {
                let text = cell0.text.trim();
                if text.is_empty() {
                    continue;
                }
                if r == 0 && caption.is_none() {
                    caption = Some(text.to_string());
                } else if is_footnote_text(text) {
                    notes.push(text.to_string());
                } else {
                    current_path = vec![text.to_string()];
                }
            }
            (Some((_, _, cell0)), Some((_, _, cell1))) => {
                let k = cell0.text.trim().trim_end_matches(':').trim();
                let v = cell1.text.trim();
                if k.is_empty() && v.is_empty() {
                    continue;
                }
                if is_footnote_text(k) && v.is_empty() {
                    notes.push(k.to_string());
                    continue;
                }
                let mut cells = BTreeMap::new();
                cells.insert("Field".to_string(), k.to_string());
                cells.insert("Value".to_string(), v.to_string());
                records.push(TableRecord {
                    path: current_path.clone(),
                    cells,
                    column_order: col_order.clone(),
                    total: cell0.is_footer || is_total_label(k),
                });
            }
            _ => {}
        }
    }

    ExtractedTable::Data {
        orientation: Orientation::Rows,
        caption,
        source: raw.source.clone(),
        page: raw.page,
        columns: vec![vec!["Field".into()], vec!["Value".into()]],
        stub: vec!["Field".into()],
        records,
        notes,
    }
}

fn build_column_oriented(raw: &RawTable) -> ExtractedTable {
    let norm = compact_grid(raw);
    let n_rows = norm.n_rows();
    let n_cols = norm.n_cols();

    let mut start_row = 0usize;
    let mut caption = norm.caption.clone();
    if n_rows >= 3 && is_full_width_row(&norm, 0, n_cols) {
        let banner = norm.text_at(0, 0).trim();
        if !banner.is_empty() {
            if caption.is_none() {
                caption = Some(banner.to_string());
            }
            start_row = 1;
        }
    }

    let header_end = infer_header_end(&norm, start_row, n_rows, n_cols);

    let mut columns: Vec<Vec<String>> = Vec::with_capacity(n_cols);
    for c in 0..n_cols {
        let mut path = Vec::new();
        for r in start_row..header_end {
            let t = norm.text_at(r, c).trim();
            if !t.is_empty() && path.last().map(String::as_str) != Some(t) {
                path.push(t.to_string());
            }
        }
        columns.push(path);
    }

    let mut key_counts: HashMap<String, usize> = HashMap::new();
    let mut col_keys: Vec<String> = Vec::with_capacity(n_cols);
    for (idx, path) in columns.iter().enumerate() {
        let base = if path.is_empty() {
            if idx == 0 { String::new() } else { format!("Column {}", idx + 1) }
        } else {
            path.join(" > ")
        };
        let count = key_counts.entry(base.clone()).or_insert(0);
        *count += 1;
        if *count == 1 {
            col_keys.push(base);
        } else {
            col_keys.push(format!("{base} ({count})"));
        }
    }

    let stub = infer_stub_columns(&norm, header_end, n_rows, n_cols, &col_keys);

    let mut records = Vec::new();
    let mut notes = Vec::new();
    let mut current_path: Vec<String> = Vec::new();

    for r in header_end..n_rows {
        let row_texts: Vec<&str> = (0..n_cols).map(|c| norm.text_at(r, c).trim()).collect();
        if row_texts.iter().all(|s| s.is_empty()) {
            continue;
        }

        if is_single_value_row(&norm, r, n_cols) {
            let sole = row_texts.iter().find(|s| !s.is_empty()).copied().unwrap_or("");
            if is_footnote_text(sole) {
                notes.push(sole.to_string());
                continue;
            }
            if !is_total_label(sole) && !is_numeric_like(sole) {
                current_path = vec![sole.to_string()];
                continue;
            }
        }

        if is_repeated_header(&row_texts, &columns) {
            continue;
        }

        let is_footer =
            (0..n_cols).any(|c| norm.cell_at(r, c).is_some_and(|(_, _, cell)| cell.is_footer));
        let first_non_empty = row_texts.iter().find(|s| !s.is_empty()).copied().unwrap_or("");
        let total = is_footer || is_total_label(first_non_empty);

        let mut cells = BTreeMap::new();
        for c in 0..n_cols {
            cells.insert(col_keys[c].clone(), row_texts[c].to_string());
        }

        records.push(TableRecord {
            path: if total && is_grand_total(first_non_empty) {
                Vec::new()
            } else {
                current_path.clone()
            },
            cells,
            column_order: col_keys.clone(),
            total,
        });
    }

    ExtractedTable::Data {
        orientation: Orientation::Columns,
        caption,
        source: norm.source,
        page: norm.page,
        columns,
        stub,
        records,
        notes,
    }
}

#[derive(Clone)]
struct MatCell {
    text: String,
    is_header: bool,
    is_footer: bool,
    is_bold: bool,
    link_only: bool,
    origin_row: usize,
    origin_col: usize,
}

fn compact_grid(raw: &RawTable) -> RawTable {
    let rows0 = raw.n_rows();
    let cols0 = raw.n_cols();
    if rows0 == 0 || cols0 == 0 {
        return raw.clone();
    }

    let mut mat: Vec<Vec<MatCell>> = (0..rows0)
        .map(|r| {
            (0..cols0)
                .map(|c| {
                    if let Some((or, oc, cell)) = raw.cell_at(r, c) {
                        MatCell {
                            text: cell.text.clone(),
                            is_header: cell.is_header,
                            is_footer: cell.is_footer,
                            is_bold: cell.is_bold,
                            link_only: cell.link_only,
                            origin_row: or,
                            origin_col: oc,
                        }
                    } else {
                        MatCell {
                            text: String::new(),
                            is_header: false,
                            is_footer: false,
                            is_bold: false,
                            link_only: false,
                            origin_row: r,
                            origin_col: c,
                        }
                    }
                })
                .collect()
        })
        .collect();

    // 1. Drop all-empty rows
    mat.retain(|row| row.iter().any(|c| !c.text.trim().is_empty()));
    if mat.is_empty() {
        return raw.clone();
    }

    // 2. Drop all-empty columns
    let keep_cols: Vec<usize> =
        (0..cols0).filter(|&c| mat.iter().any(|row| !row[c].text.trim().is_empty())).collect();
    if keep_cols.is_empty() {
        return raw.clone();
    }
    mat = mat.into_iter().map(|row| keep_cols.iter().map(|&c| row[c].clone()).collect()).collect();

    // 3. Merge SEC-style narrow currency/paren gutter columns
    let mut kept_indices: Vec<usize> = Vec::new();
    let width = mat[0].len();
    let mut c = 0usize;
    while c < width {
        let non_empty: Vec<&str> =
            mat.iter().map(|row| row[c].text.trim()).filter(|t| !t.is_empty()).collect();
        let is_prefix = !non_empty.is_empty()
            && non_empty.iter().all(|t| matches!(*t, "$" | "€" | "£" | "¥" | "("));
        let is_suffix = !non_empty.is_empty() && non_empty.iter().all(|t| matches!(*t, ")" | "%"));

        if is_prefix && c + 1 < width {
            for row in &mut mat {
                let sym = row[c].text.trim().to_string();
                let nxt = row[c + 1].text.trim().to_string();
                if !sym.is_empty() && !nxt.is_empty() && sym != nxt {
                    row[c + 1].text = format!("{sym}{nxt}");
                }
            }
            c += 1;
            continue;
        }
        if is_suffix && let Some(&prev) = kept_indices.last() {
            for row in &mut mat {
                let sym = row[c].text.trim().to_string();
                let prev_txt = row[prev].text.trim().to_string();
                if !sym.is_empty() && !prev_txt.is_empty() && sym != prev_txt {
                    row[prev].text = format!("{prev_txt}{sym}");
                }
            }
            c += 1;
            continue;
        }
        kept_indices.push(c);
        c += 1;
    }

    mat = mat
        .into_iter()
        .map(|row| kept_indices.iter().map(|&idx| row[idx].clone()).collect())
        .collect();

    let new_rows = mat.len();
    let new_cols = mat[0].len();
    let mut new_grid = Vec::with_capacity(new_rows);
    for r in 0..new_rows {
        let mut out_row = Vec::with_capacity(new_cols);
        for ci in 0..new_cols {
            let cell = &mat[r][ci];
            if ci > 0
                && mat[r][ci - 1].origin_row == cell.origin_row
                && mat[r][ci - 1].origin_col == cell.origin_col
            {
                let mut oc = ci - 1;
                while oc > 0
                    && mat[r][oc - 1].origin_row == cell.origin_row
                    && mat[r][oc - 1].origin_col == cell.origin_col
                {
                    oc -= 1;
                }
                out_row.push(Slot::Covered { origin_row: r, origin_col: oc });
                continue;
            }
            if r > 0
                && mat[r - 1][ci].origin_row == cell.origin_row
                && mat[r - 1][ci].origin_col == cell.origin_col
            {
                let mut or = r - 1;
                while or > 0
                    && mat[or - 1][ci].origin_row == cell.origin_row
                    && mat[or - 1][ci].origin_col == cell.origin_col
                {
                    or -= 1;
                }
                out_row.push(Slot::Covered { origin_row: or, origin_col: ci });
                continue;
            }
            let mut cs = 1;
            while ci + cs < new_cols
                && mat[r][ci + cs].origin_row == cell.origin_row
                && mat[r][ci + cs].origin_col == cell.origin_col
            {
                cs += 1;
            }
            let mut rs = 1;
            while r + rs < new_rows
                && mat[r + rs][ci].origin_row == cell.origin_row
                && mat[r + rs][ci].origin_col == cell.origin_col
            {
                rs += 1;
            }
            out_row.push(Slot::Origin(GridCell {
                text: cell.text.clone(),
                row_span: rs,
                col_span: cs,
                is_header: cell.is_header,
                is_footer: cell.is_footer,
                is_bold: cell.is_bold,
                link_only: cell.link_only,
            }));
        }
        new_grid.push(out_row);
    }

    RawTable { grid: new_grid, ..raw.clone() }
}

fn infer_header_end(raw: &RawTable, start_row: usize, n_rows: usize, n_cols: usize) -> usize {
    if n_rows <= start_row + 1 {
        return (start_row + 1).min(n_rows);
    }

    if let Some(h) = raw.explicit_header_rows {
        let end = (start_row + h).min(n_rows - 1).max(start_row + 1);
        if end < n_rows - 1
            && row_has_colspan(raw, end - 1, n_cols)
            && row_looks_like_subheader(raw, end, n_cols)
        {
            return (end + 1).min(n_rows - 1);
        }
        return end;
    }

    let mut th_end = start_row;
    for r in start_row..(n_rows - 1).min(start_row + 4) {
        let mut th_cols = 0usize;
        let mut active_cols = 0usize;
        for c in 0..n_cols {
            if let Some((_, _, cell)) = raw.cell_at(r, c)
                && !cell.text.is_empty()
            {
                active_cols += 1;
                if cell.is_header {
                    th_cols += 1;
                }
            }
        }
        if active_cols > 0 && th_cols * 2 >= active_cols {
            th_end = r + 1;
        } else {
            break;
        }
    }
    if th_end > start_row {
        if th_end < n_rows - 1
            && row_has_colspan(raw, th_end - 1, n_cols)
            && row_looks_like_subheader(raw, th_end, n_cols)
        {
            th_end += 1;
        }
        return th_end;
    }

    let mut end = start_row + 1;
    while end < (n_rows - 1).min(start_row + 3) {
        let prev_has_span =
            row_has_colspan(raw, end - 1, n_cols) || row_has_rowspan_into(raw, end, n_cols);
        if prev_has_span && row_looks_like_subheader(raw, end, n_cols) {
            end += 1;
        } else {
            break;
        }
    }
    end
}

fn row_has_colspan(raw: &RawTable, r: usize, n_cols: usize) -> bool {
    (0..n_cols).any(|c| {
        matches!(
            raw.grid.get(r).and_then(|row| row.get(c)),
            Some(Slot::Origin(cell)) if cell.col_span > 1
        )
    })
}

fn row_has_rowspan_into(raw: &RawTable, r: usize, n_cols: usize) -> bool {
    (0..n_cols).any(|c| {
        matches!(
            raw.grid.get(r).and_then(|row| row.get(c)),
            Some(Slot::Covered { origin_row, .. }) if *origin_row < r
        )
    })
}

fn row_looks_like_subheader(raw: &RawTable, r: usize, n_cols: usize) -> bool {
    let mut origin_cells = 0usize;
    let mut numeric_cells = 0usize;
    for c in 0..n_cols {
        if let Some(Slot::Origin(cell)) = raw.grid.get(r).and_then(|row| row.get(c)) {
            let t = cell.text.trim();
            if !t.is_empty() {
                origin_cells += 1;
                if is_numeric_like(t) && !looks_like_year(t) {
                    numeric_cells += 1;
                }
            }
        }
    }
    origin_cells > 0 && numeric_cells == 0
}

fn infer_stub_columns(
    raw: &RawTable,
    header_end: usize,
    n_rows: usize,
    n_cols: usize,
    col_keys: &[String],
) -> Vec<String> {
    if n_cols == 0 || header_end >= n_rows {
        return Vec::new();
    }
    let mut stub = Vec::new();
    for (c, key) in col_keys.iter().enumerate().take(n_cols.min(2)) {
        let mut non_empty = 0usize;
        let mut numeric = 0usize;
        for r in header_end..n_rows {
            let t = raw.text_at(r, c).trim();
            if !t.is_empty() {
                non_empty += 1;
                if is_numeric_like(t) {
                    numeric += 1;
                }
            }
        }
        if non_empty > 0 && numeric * 4 <= non_empty {
            stub.push(key.clone());
        } else {
            break;
        }
    }
    if stub.len() == n_cols && !col_keys.is_empty() {
        return vec![col_keys[0].clone()];
    }
    stub
}

fn is_full_width_row(raw: &RawTable, r: usize, n_cols: usize) -> bool {
    if n_cols < 2 {
        return false;
    }
    let Some((or0, oc0, _)) = raw.cell_at(r, 0) else {
        return false;
    };
    (1..n_cols).all(|c| raw.cell_at(r, c).map(|(or, oc, _)| (or, oc)) == Some((or0, oc0)))
}

fn is_single_value_row(raw: &RawTable, r: usize, n_cols: usize) -> bool {
    if n_cols < 2 {
        return false;
    }
    if is_full_width_row(raw, r, n_cols) {
        return true;
    }
    let non_empty: Vec<usize> =
        (0..n_cols).filter(|&c| !raw.text_at(r, c).trim().is_empty()).collect();
    non_empty.len() == 1 && non_empty[0] == 0
}

fn is_repeated_header(row_texts: &[&str], columns: &[Vec<String>]) -> bool {
    let mut matches = 0usize;
    let mut non_empty = 0usize;
    for (i, &t) in row_texts.iter().enumerate() {
        if !t.is_empty() {
            non_empty += 1;
            if columns.get(i).and_then(|p| p.last()).map(String::as_str) == Some(t) {
                matches += 1;
            }
        }
    }
    non_empty >= 2 && matches == non_empty
}

fn is_numeric_like(s: &str) -> bool {
    let t = s.trim();
    if t.is_empty() || matches!(t, "-" | "—" | "–" | "N/A" | "n/a" | "NA") {
        return false;
    }
    let cleaned: String = t
        .chars()
        .filter(|c| {
            !matches!(c, '$' | '€' | '£' | '¥' | ',' | '%' | ' ' | '+' | '-' | '(' | ')' | '~')
        })
        .collect();
    if cleaned.is_empty() {
        return false;
    }
    let mut digits = 0usize;
    let mut dots = 0usize;
    for ch in cleaned.chars() {
        if ch.is_ascii_digit() {
            digits += 1;
        } else if ch == '.' {
            dots += 1;
        } else if !matches!(ch, 'K' | 'M' | 'B' | 'T' | 'k' | 'm' | 'b' | 'x' | 'X') {
            return false;
        }
    }
    digits > 0 && dots <= 1
}

fn looks_like_year(s: &str) -> bool {
    let t = s.trim();
    t.len() == 4
        && t.chars().all(|c| c.is_ascii_digit())
        && (t.starts_with("19") || t.starts_with("20"))
}

fn is_total_label(s: &str) -> bool {
    let lower = s.trim().to_ascii_lowercase();
    matches!(lower.as_str(), "total" | "subtotal" | "sub-total" | "grand total" | "sum")
        || lower.starts_with("total ")
        || lower.starts_with("subtotal ")
        || lower.starts_with("net total")
        || lower.ends_with(" total")
        || lower.ends_with(" subtotal")
}

fn is_grand_total(s: &str) -> bool {
    let lower = s.trim().to_ascii_lowercase();
    lower == "total" || lower == "grand total" || lower.starts_with("grand total")
}

fn is_footnote_text(s: &str) -> bool {
    let lower = s.trim().to_ascii_lowercase();
    lower.starts_with("source:")
        || lower.starts_with("sources:")
        || lower.starts_with("note:")
        || lower.starts_with("notes:")
        || lower.starts_with("* ")
        || lower.starts_with('†')
        || lower.starts_with('‡')
}
