use crate::shared::binary::{get_u16, get_u32};

const MAX_METAFILE_RECORDS: usize = 1_000_000;
const MAX_COMMENT_BYTES: usize = 8 * 1024 * 1024;
const MAX_SIGNATURE_BYTES: usize = 4096;

const ALDUS_KEY: u32 = 0x9AC6_CDD7;
const ALDUS_HEADER_LEN: usize = 22;
const WMF_HEADER_LEN: usize = 18;
const WMF_HEADER_WORDS: u16 = 9;
const WMF_EOF: u16 = 0x0000;
const WMF_ESCAPE: u16 = 0x0626;
const WMF_ESCAPE_MFCOMMENT: u16 = 0x000F;

const WMFC_ID: u32 = 0x4346_4D57;
const WMFC_TYPE_EMF: u32 = 1;
const WMFC_VERSION: u32 = 0x0001_0000;
const WMFC_HEADER_LEN: usize = 34;

const EMR_HEADER: u32 = 1;
const EMR_EOF: u32 = 0x0000_000E;
const EMR_GDICOMMENT: u32 = 0x0000_0046;
const EMF_SIGNATURE: u32 = 0x464D_4520;
const EMF_MIN_HEADER_LEN: u32 = 88;

const APPS_MFCC_MAGIC: &[u8] = b"AppsMFCC";
const APPS_MFCC_VERSION: u16 = 1;
const LEGACY_MTEF_MAGIC: &[u8] = b"MathType";
const LEGACY_MTEF_MARKER: u16 = 0x5555;
const MTEF_VERSION_5: u8 = 5;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum MetafilePayload {
    Mtef(Vec<u8>),
    MathMl(Vec<u8>),
}

#[cfg(test)]
pub(crate) fn is_metafile(bytes: &[u8]) -> bool {
    parse_header(bytes).is_some()
}

pub(crate) fn extract_payloads(bytes: &[u8]) -> Vec<MetafilePayload> {
    let mut out = Vec::new();
    match parse_header(bytes) {
        Some(MetafileHeader::Wmf { records_offset }) => {
            extract_wmf_records(bytes, records_offset, &mut out);
        }
        Some(MetafileHeader::Emf { records_offset }) => {
            extract_emf_records(bytes, records_offset, &mut out);
        }
        None => {}
    }
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MetafileHeader {
    Wmf { records_offset: usize },
    Emf { records_offset: usize },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PayloadKind {
    Mtef,
    MathMl,
}

impl PayloadKind {
    fn into_payload(self, bytes: Vec<u8>) -> MetafilePayload {
        match self {
            Self::Mtef => MetafilePayload::Mtef(bytes),
            Self::MathMl => MetafilePayload::MathMl(bytes),
        }
    }
}

fn parse_header(bytes: &[u8]) -> Option<MetafileHeader> {
    if bytes.len() >= ALDUS_HEADER_LEN + WMF_HEADER_LEN
        && get_u32(bytes, 0) == Some(ALDUS_KEY)
        && is_valid_wmf_header(bytes, ALDUS_HEADER_LEN, false)
    {
        return Some(MetafileHeader::Wmf { records_offset: ALDUS_HEADER_LEN + WMF_HEADER_LEN });
    }
    if bytes.len() >= WMF_HEADER_LEN && is_valid_wmf_header(bytes, 0, true) {
        return Some(MetafileHeader::Wmf { records_offset: WMF_HEADER_LEN });
    }
    parse_emf_header(bytes).map(|records_offset| MetafileHeader::Emf { records_offset })
}

fn is_valid_wmf_header(bytes: &[u8], off: usize, check_version: bool) -> bool {
    let Some(mt_type) = get_u16(bytes, off) else { return false };
    let Some(header_words) = get_u16(bytes, off + 2) else { return false };
    if !matches!(mt_type, 1 | 2) || header_words != WMF_HEADER_WORDS {
        return false;
    }
    if check_version {
        let Some(version) = get_u16(bytes, off + 4) else { return false };
        if !matches!(version, 0x0100 | 0x0300) {
            return false;
        }
    }
    true
}

fn parse_emf_header(bytes: &[u8]) -> Option<usize> {
    if bytes.len() < EMF_MIN_HEADER_LEN as usize {
        return None;
    }
    if get_u32(bytes, 0)? != EMR_HEADER {
        return None;
    }
    let size = get_u32(bytes, 4)?;
    if size < EMF_MIN_HEADER_LEN || size % 4 != 0 {
        return None;
    }
    if get_u32(bytes, 40)? != EMF_SIGNATURE {
        return None;
    }
    let header_len = usize::try_from(size).ok()?;
    (header_len <= bytes.len()).then_some(header_len)
}

fn extract_wmf_records(bytes: &[u8], mut pos: usize, out: &mut Vec<MetafilePayload>) {
    let mut apps_mfcc = AppsMfccAssembler::Idle;
    let mut embedded_emf = EmbeddedEmfAssembler::Idle;
    let mut records = 0usize;

    while pos < bytes.len() {
        records += 1;
        if records > MAX_METAFILE_RECORDS {
            break;
        }
        let Some(rest) = bytes.get(pos..) else { break };
        let Some(rsize_words) = get_u32(rest, 0) else { break };
        let Some(rfunc) = get_u16(rest, 4) else { break };
        if rfunc == WMF_EOF || rsize_words < 3 {
            break;
        }
        let Some(record_bytes) = rsize_words.checked_mul(2).and_then(|n| usize::try_from(n).ok())
        else {
            break;
        };
        let Some(rec) = rest.get(..record_bytes) else { break };
        pos += record_bytes;

        if rfunc == WMF_ESCAPE
            && get_u16(rec, 6) == Some(WMF_ESCAPE_MFCOMMENT)
            && let Some(byte_count) = get_u16(rec, 8)
            && let Some(comment) = rec.get(10..).and_then(|s| s.get(..usize::from(byte_count)))
            && !handle_math_comment(comment, &mut apps_mfcc, out)
            && is_wmfc_enhanced_metafile(comment)
            && let Some(emf_bytes) = embedded_emf.feed(comment)
        {
            extract_emf_payloads(&emf_bytes, out);
        }
    }
}

fn extract_emf_payloads(bytes: &[u8], out: &mut Vec<MetafilePayload>) {
    if let Some(records_offset) = parse_emf_header(bytes) {
        extract_emf_records(bytes, records_offset, out);
    }
}

fn extract_emf_records(bytes: &[u8], mut pos: usize, out: &mut Vec<MetafilePayload>) {
    let mut apps_mfcc = AppsMfccAssembler::Idle;
    let mut records = 0usize;

    while pos < bytes.len() {
        records += 1;
        if records > MAX_METAFILE_RECORDS {
            break;
        }
        let Some(rest) = bytes.get(pos..) else { break };
        let Some(rtype) = get_u32(rest, 0) else { break };
        let Some(rsize_u32) = get_u32(rest, 4) else { break };
        if rtype == EMR_EOF || rsize_u32 < 8 || rsize_u32 % 4 != 0 {
            break;
        }
        let Ok(rsize) = usize::try_from(rsize_u32) else { break };
        let Some(rec) = rest.get(..rsize) else { break };
        pos += rsize;

        if rtype == EMR_GDICOMMENT
            && let Some(data_size) = get_u32(rec, 8).and_then(|n| usize::try_from(n).ok())
            && let Some(comment) = rec.get(12..).and_then(|s| s.get(..data_size))
        {
            handle_math_comment(comment, &mut apps_mfcc, out);
        }
    }
}

fn handle_math_comment(
    comment: &[u8],
    apps_mfcc: &mut AppsMfccAssembler,
    out: &mut Vec<MetafilePayload>,
) -> bool {
    if comment.starts_with(APPS_MFCC_MAGIC) {
        if let Some(complete) = apps_mfcc.feed(comment)
            && let Some(kind) = classify_payload_kind(&complete)
        {
            out.push(kind.into_payload(complete));
        }
        return true;
    }
    if let Some(legacy) = parse_legacy_mtef(comment) {
        if let Some(kind) = classify_payload_kind(legacy) {
            out.push(kind.into_payload(legacy.to_vec()));
        }
        return true;
    }
    false
}

fn parse_legacy_mtef(comment: &[u8]) -> Option<&[u8]> {
    if !comment.starts_with(LEGACY_MTEF_MAGIC) {
        return None;
    }
    if get_u16(comment, 8)? != LEGACY_MTEF_MARKER {
        return None;
    }
    let len = usize::from(get_u16(comment, 10)?);
    comment.get(12..)?.get(..len)
}

struct AppsMfccChunk<'a> {
    signature: &'a [u8],
    total_len: usize,
    data: &'a [u8],
}

fn parse_apps_mfcc_chunk(comment: &[u8]) -> Option<AppsMfccChunk<'_>> {
    if !comment.starts_with(APPS_MFCC_MAGIC) {
        return None;
    }
    if get_u16(comment, 8)? != APPS_MFCC_VERSION {
        return None;
    }
    let total_len = usize::try_from(get_u32(comment, 10)?).ok()?;
    let data_len = usize::try_from(get_u32(comment, 14)?).ok()?;
    if total_len == 0 || total_len > MAX_COMMENT_BYTES || data_len == 0 || data_len > total_len {
        return None;
    }
    let rest = comment.get(18..)?;
    let nul = rest.iter().position(|&b| b == 0)?;
    if nul > MAX_SIGNATURE_BYTES {
        return None;
    }
    let signature = &rest[..nul];
    let data = rest.get(nul + 1..)?.get(..data_len)?;
    Some(AppsMfccChunk { signature, total_len, data })
}

enum AppsMfccAssembler {
    Idle,
    Collecting { signature: Vec<u8>, total_len: usize, buf: Vec<u8> },
}

impl AppsMfccAssembler {
    fn feed(&mut self, comment: &[u8]) -> Option<Vec<u8>> {
        let Some(chunk) = parse_apps_mfcc_chunk(comment) else {
            *self = Self::Idle;
            return None;
        };

        if let Self::Collecting { signature, total_len, buf } = self
            && signature.as_slice() == chunk.signature
            && *total_len == chunk.total_len
            && buf.len().checked_add(chunk.data.len()).is_some_and(|n| n <= *total_len)
        {
            buf.extend_from_slice(chunk.data);
            if buf.len() == *total_len {
                let complete = std::mem::take(buf);
                *self = Self::Idle;
                return Some(complete);
            }
            return None;
        }

        if chunk.data.len() == chunk.total_len {
            *self = Self::Idle;
            return Some(chunk.data.to_vec());
        }

        *self = Self::Collecting {
            signature: chunk.signature.to_vec(),
            total_len: chunk.total_len,
            buf: chunk.data.to_vec(),
        };
        None
    }
}

struct WmfcChunk<'a> {
    record_count: u32,
    total_len: usize,
    remaining_len: usize,
    data: &'a [u8],
}

fn is_wmfc_enhanced_metafile(comment: &[u8]) -> bool {
    get_u32(comment, 0) == Some(WMFC_ID)
        && get_u32(comment, 4) == Some(WMFC_TYPE_EMF)
        && get_u32(comment, 8) == Some(WMFC_VERSION)
}

fn parse_wmfc_chunk(comment: &[u8]) -> Option<WmfcChunk<'_>> {
    if !is_wmfc_enhanced_metafile(comment) {
        return None;
    }
    let record_count = get_u32(comment, 18)?;
    let current_size = usize::try_from(get_u32(comment, 22)?).ok()?;
    let remaining_len = usize::try_from(get_u32(comment, 26)?).ok()?;
    let total_len = usize::try_from(get_u32(comment, 30)?).ok()?;
    if record_count == 0
        || total_len == 0
        || total_len > MAX_COMMENT_BYTES
        || current_size == 0
        || current_size.checked_add(remaining_len).is_none_or(|n| n > total_len)
    {
        return None;
    }
    let data = comment.get(WMFC_HEADER_LEN..)?.get(..current_size)?;
    Some(WmfcChunk { record_count, total_len, remaining_len, data })
}

enum EmbeddedEmfAssembler {
    Idle,
    Collecting { record_count: u32, seen_records: u32, total_len: usize, buf: Vec<u8> },
}

impl EmbeddedEmfAssembler {
    fn feed(&mut self, comment: &[u8]) -> Option<Vec<u8>> {
        let Some(chunk) = parse_wmfc_chunk(comment) else {
            *self = Self::Idle;
            return None;
        };

        if chunk.record_count == 1 {
            *self = Self::Idle;
            if chunk.data.len() == chunk.total_len && chunk.remaining_len == 0 {
                return Some(chunk.data.to_vec());
            }
            return None;
        }

        let is_fresh_multi_start = chunk.remaining_len > 0
            && chunk.data.len().checked_add(chunk.remaining_len) == Some(chunk.total_len);

        if is_fresh_multi_start {
            *self = Self::Collecting {
                record_count: chunk.record_count,
                seen_records: 1,
                total_len: chunk.total_len,
                buf: chunk.data.to_vec(),
            };
            return None;
        }

        if let Self::Collecting { record_count, seen_records, total_len, buf } = self
            && *record_count == chunk.record_count
            && *total_len == chunk.total_len
            && let Some(new_len) = buf.len().checked_add(chunk.data.len())
            && new_len.checked_add(chunk.remaining_len) == Some(*total_len)
        {
            let next_seen = *seen_records + 1;
            let done = new_len == *total_len;
            if done && chunk.remaining_len == 0 && next_seen == *record_count {
                buf.extend_from_slice(chunk.data);
                let complete = std::mem::take(buf);
                *self = Self::Idle;
                return Some(complete);
            }
            if !done && chunk.remaining_len > 0 && next_seen < *record_count {
                buf.extend_from_slice(chunk.data);
                *seen_records = next_seen;
                return None;
            }
        }

        *self = Self::Idle;
        None
    }
}

fn classify_payload_kind(bytes: &[u8]) -> Option<PayloadKind> {
    if is_mtef5_payload(bytes) {
        Some(PayloadKind::Mtef)
    } else if is_mathml_payload(bytes) {
        Some(PayloadKind::MathMl)
    } else {
        None
    }
}

fn is_mtef5_payload(bytes: &[u8]) -> bool {
    if bytes.len() < 7 || bytes[0] != MTEF_VERSION_5 {
        return false;
    }
    if !matches!(bytes[1], 0 | 1) || !matches!(bytes[2], 0 | 1) {
        return false;
    }
    let tail = &bytes[5..];
    let Some(nul) = tail.iter().position(|&b| b == 0) else { return false };
    let app_key = &tail[..nul];
    app_key.iter().all(|b| b.is_ascii_graphic() || *b == b' ') && nul + 1 < tail.len()
}

fn is_mathml_payload(bytes: &[u8]) -> bool {
    let decoded;
    let text_bytes: &[u8] = if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        decoded = encoding_rs::UTF_16LE.decode_without_bom_handling(rest).0;
        decoded.as_bytes()
    } else if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        decoded = encoding_rs::UTF_16BE.decode_without_bom_handling(rest).0;
        decoded.as_bytes()
    } else {
        bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes)
    };
    let trimmed = text_bytes.trim_ascii_start();
    trimmed.starts_with(b"<") && contains_math_element(trimmed)
}

fn starts_with_tag(bytes: &[u8], tag: &[u8]) -> bool {
    bytes.strip_prefix(tag).and_then(|rest| rest.first()).is_some_and(|&b| is_xml_tag_boundary(b))
}

fn contains_math_element(bytes: &[u8]) -> bool {
    for (idx, &b) in bytes.iter().enumerate() {
        if b != b'<' {
            continue;
        }
        let rest = &bytes[idx + 1..];
        if starts_with_tag(rest, b"math") {
            return true;
        }
        let prefix_len = rest
            .iter()
            .take_while(|&&c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-' | b'.'))
            .count();
        if prefix_len > 0
            && rest.get(prefix_len) == Some(&b':')
            && starts_with_tag(&rest[prefix_len + 1..], b"math")
        {
            return true;
        }
    }
    false
}

fn is_xml_tag_boundary(b: u8) -> bool {
    matches!(b, b'>' | b'/' | b' ' | b'\t' | b'\r' | b'\n')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_mtef5() -> Vec<u8> {
        let mut v = vec![5, 1, 0, 6, 8];
        v.extend_from_slice(b"DSMT6\0");
        v.extend_from_slice(&[0x00, 0x13, b'x', 0x00]);
        v
    }

    fn sample_mathml() -> Vec<u8> {
        b"<?xml version=\"1.0\"?><math xmlns=\"http://www.w3.org/1998/Math/MathML\"><mi>x</mi><mo>+</mo><mn>1</mn></math>".to_vec()
    }

    fn wmf_header(mt_type: u16, version: u16) -> Vec<u8> {
        let mut h = Vec::with_capacity(18);
        h.extend_from_slice(&mt_type.to_le_bytes());
        h.extend_from_slice(&9u16.to_le_bytes());
        h.extend_from_slice(&version.to_le_bytes());
        h.extend_from_slice(&0u32.to_le_bytes());
        h.extend_from_slice(&0u16.to_le_bytes());
        h.extend_from_slice(&0u32.to_le_bytes());
        h.extend_from_slice(&0u16.to_le_bytes());
        h
    }

    fn aldus_header() -> Vec<u8> {
        let mut h = vec![0u8; 22];
        h[0..4].copy_from_slice(&ALDUS_KEY.to_le_bytes());
        h
    }

    fn wmf_escape_mfcomment(comment: &[u8]) -> Vec<u8> {
        let byte_count = u16::try_from(comment.len()).expect("comment fits u16");
        let padded_payload = comment.len() + (comment.len() % 2);
        let record_bytes = 10 + padded_payload;
        let record_words = u32::try_from(record_bytes / 2).expect("words fit u32");
        let mut rec = Vec::with_capacity(record_bytes);
        rec.extend_from_slice(&record_words.to_le_bytes());
        rec.extend_from_slice(&WMF_ESCAPE.to_le_bytes());
        rec.extend_from_slice(&WMF_ESCAPE_MFCOMMENT.to_le_bytes());
        rec.extend_from_slice(&byte_count.to_le_bytes());
        rec.extend_from_slice(comment);
        if comment.len() % 2 == 1 {
            rec.push(0);
        }
        rec
    }

    fn wmf_eof() -> Vec<u8> {
        let mut rec = Vec::with_capacity(6);
        rec.extend_from_slice(&3u32.to_le_bytes());
        rec.extend_from_slice(&WMF_EOF.to_le_bytes());
        rec
    }

    fn build_wmf(aldus: bool, records: &[Vec<u8>]) -> Vec<u8> {
        let mut out = Vec::new();
        if aldus {
            out.extend_from_slice(&aldus_header());
        }
        out.extend_from_slice(&wmf_header(1, 0x0300));
        for rec in records {
            out.extend_from_slice(rec);
        }
        out.extend_from_slice(&wmf_eof());
        out
    }

    fn emf_header(header_size: u32) -> Vec<u8> {
        let mut h = vec![0u8; header_size as usize];
        h[0..4].copy_from_slice(&EMR_HEADER.to_le_bytes());
        h[4..8].copy_from_slice(&header_size.to_le_bytes());
        h[40..44].copy_from_slice(&EMF_SIGNATURE.to_le_bytes());
        h
    }

    fn emf_gdicomment(comment: &[u8]) -> Vec<u8> {
        let data_size = u32::try_from(comment.len()).expect("comment fits u32");
        let pad = (4 - (comment.len() % 4)) % 4;
        let record_size = u32::try_from(12 + comment.len() + pad).expect("size fits u32");
        let mut rec = Vec::with_capacity(record_size as usize);
        rec.extend_from_slice(&EMR_GDICOMMENT.to_le_bytes());
        rec.extend_from_slice(&record_size.to_le_bytes());
        rec.extend_from_slice(&data_size.to_le_bytes());
        rec.extend_from_slice(comment);
        rec.resize(record_size as usize, 0);
        rec
    }

    fn emf_eof() -> Vec<u8> {
        let mut rec = vec![0u8; 20];
        rec[0..4].copy_from_slice(&EMR_EOF.to_le_bytes());
        rec[4..8].copy_from_slice(&20u32.to_le_bytes());
        rec
    }

    fn build_emf(header_size: u32, records: &[Vec<u8>]) -> Vec<u8> {
        let mut out = emf_header(header_size);
        for rec in records {
            out.extend_from_slice(rec);
        }
        out.extend_from_slice(&emf_eof());
        out
    }

    fn apps_mfcc_comment(sig: &[u8], total_len: u32, chunk: &[u8]) -> Vec<u8> {
        let data_len = u32::try_from(chunk.len()).expect("chunk fits u32");
        let mut c = Vec::new();
        c.extend_from_slice(APPS_MFCC_MAGIC);
        c.extend_from_slice(&APPS_MFCC_VERSION.to_le_bytes());
        c.extend_from_slice(&total_len.to_le_bytes());
        c.extend_from_slice(&data_len.to_le_bytes());
        c.extend_from_slice(sig);
        c.push(0);
        c.extend_from_slice(chunk);
        c
    }

    fn legacy_mtef_comment(marker: u16, payload: &[u8]) -> Vec<u8> {
        let mut c = Vec::new();
        c.extend_from_slice(LEGACY_MTEF_MAGIC);
        c.extend_from_slice(&marker.to_le_bytes());
        c.extend_from_slice(&u16::try_from(payload.len()).expect("len fits u16").to_le_bytes());
        c.extend_from_slice(payload);
        c
    }

    fn wmfc_comment(
        record_count: u32,
        chunk: &[u8],
        remaining: u32,
        total_emf_size: u32,
    ) -> Vec<u8> {
        let mut c = Vec::with_capacity(WMFC_HEADER_LEN + chunk.len());
        c.extend_from_slice(&WMFC_ID.to_le_bytes());
        c.extend_from_slice(&WMFC_TYPE_EMF.to_le_bytes());
        c.extend_from_slice(&WMFC_VERSION.to_le_bytes());
        c.extend_from_slice(&0u16.to_le_bytes());
        c.extend_from_slice(&0u32.to_le_bytes());
        c.extend_from_slice(&record_count.to_le_bytes());
        c.extend_from_slice(&u32::try_from(chunk.len()).expect("chunk fits u32").to_le_bytes());
        c.extend_from_slice(&remaining.to_le_bytes());
        c.extend_from_slice(&total_emf_size.to_le_bytes());
        c.extend_from_slice(chunk);
        c
    }

    #[test]
    fn is_metafile_detects_valid_and_rejects_invalid_headers() {
        let aldus_wmf = build_wmf(true, &[]);
        let raw_wmf_v3 = build_wmf(false, &[]);
        let mut raw_wmf_v1 = wmf_header(2, 0x0100);
        raw_wmf_v1.extend_from_slice(&wmf_eof());
        let emf_88 = build_emf(88, &[]);
        let emf_108 = build_emf(108, &[]);

        assert!(is_metafile(&aldus_wmf));
        assert!(is_metafile(&raw_wmf_v3));
        assert!(is_metafile(&raw_wmf_v1));
        assert!(is_metafile(&emf_88));
        assert!(is_metafile(&emf_108));

        assert!(!is_metafile(&[]));
        assert!(!is_metafile(b"\x89PNG\r\n\x1a\n00000000000000000000"));
        assert!(!is_metafile(&[0xFF; 128]));
        assert!(!is_metafile(&aldus_wmf[..39]));

        let mut bad_aldus = aldus_wmf.clone();
        bad_aldus[22..24].copy_from_slice(&3u16.to_le_bytes());
        assert!(!is_metafile(&bad_aldus));

        let bad_raw_ver = wmf_header(1, 0x0200);
        assert!(!is_metafile(&bad_raw_ver));

        let mut bad_emf_sig = emf_88.clone();
        bad_emf_sig[40..44].copy_from_slice(b"NOPE");
        assert!(!is_metafile(&bad_emf_sig));

        let mut bad_emf_align = emf_88.clone();
        bad_emf_align[4..8].copy_from_slice(&90u32.to_le_bytes());
        assert!(!is_metafile(&bad_emf_align));

        let mut bad_emf_small = emf_88.clone();
        bad_emf_small[4..8].copy_from_slice(&84u32.to_le_bytes());
        assert!(!is_metafile(&bad_emf_small));
    }

    #[test]
    fn wmf_aldus_and_raw_extract_single_and_multi_chunk_apps_mfcc() {
        let mtef = sample_mtef5();
        let mathml = sample_mathml();
        let split = 51;

        let mut save_dc = Vec::with_capacity(6);
        save_dc.extend_from_slice(&3u32.to_le_bytes());
        save_dc.extend_from_slice(&0x001Eu16.to_le_bytes());

        let mut other_escape = wmf_escape_mfcomment(b"ignored");
        other_escape[6..8].copy_from_slice(&0x0001u16.to_le_bytes());

        let records = vec![
            save_dc.clone(),
            wmf_escape_mfcomment(&apps_mfcc_comment(
                b"Design Science, Inc.",
                mtef.len() as u32,
                &mtef,
            )),
            other_escape,
            wmf_escape_mfcomment(&apps_mfcc_comment(
                b"Design Science, Inc.",
                mathml.len() as u32,
                &mathml[..split],
            )),
            save_dc,
            wmf_escape_mfcomment(&apps_mfcc_comment(
                b"Design Science, Inc.",
                mathml.len() as u32,
                &mathml[split..],
            )),
        ];

        let expected = vec![MetafilePayload::Mtef(mtef), MetafilePayload::MathMl(mathml)];
        assert_eq!(extract_payloads(&build_wmf(true, &records)), expected);
        assert_eq!(extract_payloads(&build_wmf(false, &records)), expected);
    }

    #[test]
    fn legacy_mtef_header_extracts_in_wmf_and_emf_and_ignores_non_0x5555() {
        let mtef = sample_mtef5();
        let baseline_comment = legacy_mtef_comment(0x0000, &mtef);
        let valid_comment = legacy_mtef_comment(0x5555, &mtef);

        let wmf = build_wmf(
            true,
            &[wmf_escape_mfcomment(&baseline_comment), wmf_escape_mfcomment(&valid_comment)],
        );
        let emf =
            build_emf(108, &[emf_gdicomment(&baseline_comment), emf_gdicomment(&valid_comment)]);

        let expected = vec![MetafilePayload::Mtef(mtef)];
        assert_eq!(extract_payloads(&wmf), expected);
        assert_eq!(extract_payloads(&emf), expected);
    }

    #[test]
    fn emf_gdicomment_extracts_single_and_multi_chunk_apps_mfcc() {
        let mtef = sample_mtef5();
        let mathml = sample_mathml();
        let s1 = 17;
        let s2 = 55;

        let emf = build_emf(
            100,
            &[
                emf_gdicomment(&apps_mfcc_comment(b"Wiris", mtef.len() as u32, &mtef)),
                emf_gdicomment(b"GDICunrelated public comment"),
                emf_gdicomment(&apps_mfcc_comment(
                    b"Design Science, Inc.",
                    mathml.len() as u32,
                    &mathml[..s1],
                )),
                emf_gdicomment(&apps_mfcc_comment(
                    b"Design Science, Inc.",
                    mathml.len() as u32,
                    &mathml[s1..s2],
                )),
                emf_gdicomment(&apps_mfcc_comment(
                    b"Design Science, Inc.",
                    mathml.len() as u32,
                    &mathml[s2..],
                )),
            ],
        );

        assert_eq!(
            extract_payloads(&emf),
            vec![MetafilePayload::Mtef(mtef), MetafilePayload::MathMl(mathml)]
        );
    }

    #[test]
    fn wmf_embedded_emf_single_and_multi_chunk_extracts_payloads() {
        let mtef = sample_mtef5();
        let mathml = sample_mathml();
        let inner_emf = build_emf(
            88,
            &[
                emf_gdicomment(&apps_mfcc_comment(
                    b"Design Science, Inc.",
                    mtef.len() as u32,
                    &mtef,
                )),
                emf_gdicomment(&apps_mfcc_comment(
                    b"Design Science, Inc.",
                    mathml.len() as u32,
                    &mathml,
                )),
            ],
        );

        let single_wmf = build_wmf(
            true,
            &[wmf_escape_mfcomment(&wmfc_comment(1, &inner_emf, 0, inner_emf.len() as u32))],
        );

        let c1 = inner_emf.len() / 3;
        let c2 = (inner_emf.len() * 2) / 3;
        let total = inner_emf.len() as u32;
        let multi_wmf = build_wmf(
            false,
            &[
                wmf_escape_mfcomment(&wmfc_comment(2, &inner_emf[..c1], total - c1 as u32, total)),
                wmf_escape_mfcomment(&wmfc_comment(3, &inner_emf[..c1], total - c1 as u32, total)),
                wmf_escape_mfcomment(&wmfc_comment(
                    3,
                    &inner_emf[c1..c2],
                    total - c2 as u32,
                    total,
                )),
                wmf_escape_mfcomment(&wmfc_comment(3, &inner_emf[c2..], 0, total)),
            ],
        );

        let expected = vec![MetafilePayload::Mtef(mtef), MetafilePayload::MathMl(mathml)];
        assert_eq!(extract_payloads(&single_wmf), expected);
        assert_eq!(extract_payloads(&multi_wmf), expected);
    }

    #[test]
    fn wmfc_rejects_mismatched_count_remaining_or_orphan_fragments() {
        let mtef = sample_mtef5();
        let inner_emf = build_emf(
            88,
            &[emf_gdicomment(&apps_mfcc_comment(
                b"Design Science, Inc.",
                mtef.len() as u32,
                &mtef,
            ))],
        );
        let total = inner_emf.len() as u32;
        let c1 = inner_emf.len() / 3;
        let c2 = (inner_emf.len() * 2) / 3;

        // Dropped middle chunk: chunk 1 of 3 followed directly by chunk 3 of 3.
        let dropped_mid = build_wmf(
            true,
            &[
                wmf_escape_mfcomment(&wmfc_comment(3, &inner_emf[..c1], total - c1 as u32, total)),
                wmf_escape_mfcomment(&wmfc_comment(3, &inner_emf[c2..], 0, total)),
            ],
        );
        assert!(extract_payloads(&dropped_mid).is_empty());

        // Count mismatch: claims 3 records but supplies 2 chunks summing to total_len.
        let wrong_count = build_wmf(
            true,
            &[
                wmf_escape_mfcomment(&wmfc_comment(3, &inner_emf[..c1], total - c1 as u32, total)),
                wmf_escape_mfcomment(&wmfc_comment(3, &inner_emf[c1..], 0, total)),
            ],
        );
        assert!(extract_payloads(&wrong_count).is_empty());

        // Single record with nonzero remaining_len or zero record_count.
        let bad_single = build_wmf(
            true,
            &[
                wmf_escape_mfcomment(&wmfc_comment(0, &inner_emf, 0, total)),
                wmf_escape_mfcomment(&wmfc_comment(1, &inner_emf[..c1], total - c1 as u32, total)),
            ],
        );
        assert!(extract_payloads(&bad_single).is_empty());

        // Orphan middle fragment when idle must not poison a subsequent valid sequence.
        let orphan_then_valid = build_wmf(
            true,
            &[
                wmf_escape_mfcomment(&wmfc_comment(
                    3,
                    &inner_emf[c1..c2],
                    total - c2 as u32,
                    total,
                )),
                wmf_escape_mfcomment(&wmfc_comment(2, &inner_emf[..c1], total - c1 as u32, total)),
                wmf_escape_mfcomment(&wmfc_comment(2, &inner_emf[c1..], 0, total)),
            ],
        );
        assert_eq!(extract_payloads(&orphan_then_valid), vec![MetafilePayload::Mtef(mtef)]);
    }

    #[test]
    fn inconsistent_apps_mfcc_chunks_are_discarded_and_subsequent_valid_extracts() {
        let mtef = sample_mtef5();
        let mathml = sample_mathml();
        let split = mathml.len() / 2;

        let mut bad_ver = apps_mfcc_comment(b"Design Science, Inc.", 10, &[1; 10]);
        bad_ver[8..10].copy_from_slice(&2u16.to_le_bytes());

        let wmf = build_wmf(
            true,
            &[
                wmf_escape_mfcomment(&apps_mfcc_comment(b"SigA", 200, &[0xAA; 40])),
                wmf_escape_mfcomment(&apps_mfcc_comment(b"SigB", mtef.len() as u32, &mtef)),
                wmf_escape_mfcomment(&apps_mfcc_comment(
                    b"Design Science, Inc.",
                    mathml.len() as u32,
                    &vec![b'Z'; mathml.len() - 5],
                )),
                wmf_escape_mfcomment(&apps_mfcc_comment(
                    b"Design Science, Inc.",
                    mathml.len() as u32,
                    &mathml[..split],
                )),
                wmf_escape_mfcomment(&apps_mfcc_comment(
                    b"Design Science, Inc.",
                    mathml.len() as u32,
                    &mathml[split..],
                )),
                wmf_escape_mfcomment(&apps_mfcc_comment(b"SigC", 100, &[0xBB; 30])),
                wmf_escape_mfcomment(&bad_ver),
                wmf_escape_mfcomment(&apps_mfcc_comment(b"SigC", mtef.len() as u32, &mtef)),
            ],
        );

        assert_eq!(
            extract_payloads(&wmf),
            vec![
                MetafilePayload::Mtef(mtef.clone()),
                MetafilePayload::MathMl(mathml),
                MetafilePayload::Mtef(mtef),
            ]
        );
    }

    #[test]
    fn non_metafile_plain_metafile_and_non_math_comments_return_empty() {
        assert!(extract_payloads(&[]).is_empty());
        assert!(extract_payloads(b"\x89PNG\r\n\x1a\nrandom image data").is_empty());
        assert!(extract_payloads(&[0x42; 256]).is_empty());
        assert!(extract_payloads(&build_wmf(true, &[])).is_empty());
        assert!(extract_payloads(&build_emf(88, &[])).is_empty());

        let non_math_comments = [
            b"<?xml version=\"1.0\"?><svg><rect/></svg>".as_slice(),
            b"<?xml version=\"1.0\"?><mathml/>".as_slice(),
            b"<?xml version=\"1.0\"?><p>ratio:math text</p>".as_slice(),
            b"<?xml version=\"1.0\"?><svg xmlns:math=\"http://example.com\"/>".as_slice(),
            b"<MATH><MI>x</MI></MATH>".as_slice(),
            &[4, 1, 0, 6, 8, b'D', b'S', 0, 0],
            &[5, 2, 0, 6, 8, b'D', b'S', 0, 0],
            &[5, 1, 2, 6, 8, b'D', b'S', 0, 0],
            &[5, 1, 0, 6, 8, b'D', b'S', 0],
            &[5, 1, 0, 6, 8, 0xFF, 0, 0],
            &[5, 1, 0, 6, 8, b'D', b'S'],
        ];
        let records: Vec<Vec<u8>> = non_math_comments
            .iter()
            .map(|c| wmf_escape_mfcomment(&apps_mfcc_comment(b"Sig", c.len() as u32, c)))
            .collect();
        assert!(extract_payloads(&build_wmf(true, &records)).is_empty());
    }

    #[test]
    fn mathml_variants_with_bom_whitespace_and_prefixes_extract() {
        let utf16_src = "<math xmlns=\"http://www.w3.org/1998/Math/MathML\"><mi>u</mi></math>";
        let mut utf16_le = vec![0xFF, 0xFE];
        for unit in utf16_src.encode_utf16() {
            utf16_le.extend_from_slice(&unit.to_le_bytes());
        }
        let cases: Vec<Vec<u8>> = vec![
            b"\xEF\xBB\xBF  \n\t<math><mi>a</mi></math>".to_vec(),
            b"  <mml:math xmlns:mml=\"http://www.w3.org/1998/Math/MathML\"><mml:mi>b</mml:mi></mml:math>"
                .to_vec(),
            b"<m:math xmlns:m=\"http://www.w3.org/1998/Math/MathML\"><m:mi>c</m:mi></m:math>"
                .to_vec(),
            b"<?xml version=\"1.0\"?><!-- comment --><m:math display=\"block\"><m:mn>1</m:mn></m:math>"
                .to_vec(),
            utf16_le,
        ];
        let records: Vec<Vec<u8>> = cases
            .iter()
            .map(|c| emf_gdicomment(&apps_mfcc_comment(b"Sig", c.len() as u32, c)))
            .collect();
        let payloads = extract_payloads(&build_emf(88, &records));
        let expected: Vec<MetafilePayload> =
            cases.into_iter().map(MetafilePayload::MathMl).collect();
        assert_eq!(payloads, expected);
    }

    #[test]
    fn minimal_7_byte_mtef5_extracts() {
        let minimal = vec![5, 0, 1, 4, 0, 0, 0];
        let wmf = build_wmf(true, &[wmf_escape_mfcomment(&legacy_mtef_comment(0x5555, &minimal))]);
        assert_eq!(extract_payloads(&wmf), vec![MetafilePayload::Mtef(minimal)]);
    }

    #[test]
    fn adversarial_bounds_never_panic_or_oom() {
        for bad_words in [0u32, 1, 2, 0x8000_0000, u32::MAX] {
            let mut wmf = aldus_header();
            wmf.extend_from_slice(&wmf_header(1, 0x0300));
            wmf.extend_from_slice(&bad_words.to_le_bytes());
            wmf.extend_from_slice(&WMF_ESCAPE.to_le_bytes());
            wmf.extend_from_slice(&[0u8; 32]);
            assert!(extract_payloads(&wmf).is_empty());
        }

        for bad_size in [0u32, 4, 7, 9, u32::MAX] {
            let mut emf = emf_header(88);
            emf.extend_from_slice(&EMR_GDICOMMENT.to_le_bytes());
            emf.extend_from_slice(&bad_size.to_le_bytes());
            emf.extend_from_slice(&[0u8; 32]);
            assert!(extract_payloads(&emf).is_empty());
        }

        let mut huge_hdr = emf_header(88);
        huge_hdr[4..8].copy_from_slice(&0xFFFF_FFFCu32.to_le_bytes());
        assert!(!is_metafile(&huge_hdr));
        assert!(extract_payloads(&huge_hdr).is_empty());

        let mut oob_data_len = apps_mfcc_comment(b"Sig", 100, b"abc");
        oob_data_len[14..18].copy_from_slice(&100u32.to_le_bytes());
        let data_gt_total = apps_mfcc_comment(b"Sig", 2, b"abcd");
        let mut no_nul = Vec::new();
        no_nul.extend_from_slice(APPS_MFCC_MAGIC);
        no_nul.extend_from_slice(&1u16.to_le_bytes());
        no_nul.extend_from_slice(&10u32.to_le_bytes());
        no_nul.extend_from_slice(&4u32.to_le_bytes());
        no_nul.extend_from_slice(b"NoTerminatorHere");

        let hostile_comments = [
            apps_mfcc_comment(b"Sig", u32::MAX, b"tiny"),
            apps_mfcc_comment(b"Sig", (MAX_COMMENT_BYTES + 1) as u32, b"tiny"),
            apps_mfcc_comment(b"Sig", MAX_COMMENT_BYTES as u32, b"tiny"),
            oob_data_len,
            data_gt_total,
            no_nul,
            wmfc_comment(1, b"tiny", 0, u32::MAX),
            wmfc_comment(1, b"tiny", 0, MAX_COMMENT_BYTES as u32),
        ];
        let wmf_records: Vec<Vec<u8>> =
            hostile_comments.iter().map(|c| wmf_escape_mfcomment(c)).collect();
        let emf_records: Vec<Vec<u8>> =
            hostile_comments.iter().map(|c| emf_gdicomment(c)).collect();
        assert!(extract_payloads(&build_wmf(true, &wmf_records)).is_empty());
        assert!(extract_payloads(&build_emf(88, &emf_records)).is_empty());

        let mut bad_wmf_bcnt = wmf_escape_mfcomment(b"short");
        bad_wmf_bcnt[8..10].copy_from_slice(&u16::MAX.to_le_bytes());
        assert!(extract_payloads(&build_wmf(true, &[bad_wmf_bcnt])).is_empty());

        let mut bad_emf_dsize = emf_gdicomment(b"short");
        bad_emf_dsize[8..12].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(extract_payloads(&build_emf(88, &[bad_emf_dsize])).is_empty());
    }

    #[test]
    fn truncated_metafiles_at_every_offset_never_panic() {
        let mtef = sample_mtef5();
        let mathml = sample_mathml();
        let inner_emf = build_emf(
            88,
            &[
                emf_gdicomment(&apps_mfcc_comment(b"Sig", mtef.len() as u32, &mtef)),
                emf_gdicomment(&legacy_mtef_comment(0x5555, &mtef)),
            ],
        );
        let wmf = build_wmf(
            true,
            &[
                wmf_escape_mfcomment(&apps_mfcc_comment(b"Sig", mathml.len() as u32, &mathml)),
                wmf_escape_mfcomment(&wmfc_comment(1, &inner_emf, 0, inner_emf.len() as u32)),
            ],
        );

        for cut in 0..=wmf.len() {
            let _ = is_metafile(&wmf[..cut]);
            let _ = extract_payloads(&wmf[..cut]);
        }
        for cut in 0..=inner_emf.len() {
            let _ = is_metafile(&inner_emf[..cut]);
            let _ = extract_payloads(&inner_emf[..cut]);
        }
    }

    #[test]
    fn wmfc_inside_emf_does_not_recurse() {
        let mtef = sample_mtef5();
        let innermost_emf =
            build_emf(88, &[emf_gdicomment(&apps_mfcc_comment(b"Sig", mtef.len() as u32, &mtef))]);
        let outer_emf = build_emf(
            88,
            &[emf_gdicomment(&wmfc_comment(1, &innermost_emf, 0, innermost_emf.len() as u32))],
        );
        assert!(extract_payloads(&outer_emf).is_empty());
    }
}
