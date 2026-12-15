mod tables;

use std::io::Cursor as IoCursor;

use super::DecodedMath;
use super::tex::{Tex, Variant, function_name};
use crate::error::ConvertError;
use crate::package::limits::MAX_RECORD_DEPTH;
use crate::shared::binary::{get_u16, get_u32, read_ole_stream};
use tables::{FontEncoding, MtCodeMapping, decode_8bit, map_mtcode_pua};

const MTEF_VERSION_5: u8 = 5;
const EQN_OLE_HDR_LEN: usize = 28;
const EQUATION_STREAMS: &[&str] = &["Equation Native", "EquationNative", "Equation"];

const MAX_MTEF_RECORDS: usize = 100_000;
const MAX_TEX_BYTES: usize = 1_048_576;
const MAX_EMBELLISHMENTS_PER_CHAR: usize = 16;

const REC_END: u8 = 0;
const REC_LINE: u8 = 1;
const REC_CHAR: u8 = 2;
const REC_TMPL: u8 = 3;
const REC_PILE: u8 = 4;
const REC_MATRIX: u8 = 5;
const REC_EMBELL: u8 = 6;
const REC_RULER: u8 = 7;
const REC_FONT_STYLE_DEF: u8 = 8;
const REC_SIZE: u8 = 9;
const REC_FULL: u8 = 10;
const REC_SUBSYM: u8 = 14;
const REC_COLOR: u8 = 15;
const REC_COLOR_DEF: u8 = 16;
const REC_FONT_DEF: u8 = 17;
const REC_EQN_PREFS: u8 = 18;
const REC_ENCODING_DEF: u8 = 19;
const REC_FUTURE_MIN: u8 = 100;

const OPT_NUDGE: u8 = 0x08;
const OPT_CHAR_EMBELL: u8 = 0x01;
const OPT_CHAR_FUNC_START: u8 = 0x02;
const OPT_CHAR_ENC_CHAR_8: u8 = 0x04;
const OPT_CHAR_ENC_CHAR_16: u8 = 0x10;
const OPT_CHAR_ENC_NO_MTCODE: u8 = 0x20;
const OPT_LINE_NULL: u8 = 0x01;
const OPT_LP_RULER: u8 = 0x02;
const OPT_LINE_LSPACE: u8 = 0x04;
const OPT_COLOR_CMYK: u8 = 0x01;
const OPT_COLOR_NAME: u8 = 0x04;

const FN_TEXT: i32 = 1;
const FN_FUNCTION: i32 = 2;
const FN_LCGREEK: i32 = 4;
const FN_UCGREEK: i32 = 5;
const FN_SYMBOL: i32 = 6;
const FN_VECTOR: i32 = 7;
const FN_USER1: i32 = 9;
const FN_USER2: i32 = 10;
const FN_MTEXTRA: i32 = 11;
const FN_TEXT_FE: i32 = 12;

/// Convert raw MTEF 5 bytes to LaTeX.
///
/// Returns `Ok(None)` if the input is not MTEF version 5, is truncated/corrupt,
/// contains unsupported constructs, or produces empty LaTeX. Fatal safety-limit
/// errors (`ConvertError::ResourceLimit`) always propagate.
#[allow(dead_code)]
pub fn mtef_to_tex(bytes: &[u8]) -> Result<Option<DecodedMath>, ConvertError> {
    let Some(doc) = parse_mtef5(bytes)? else {
        return Ok(None);
    };
    let mut emitter = Emitter::new();
    let Some(tex) = emitter.emit_doc(&doc)? else {
        return Ok(None);
    };
    if tex.is_empty() {
        return Ok(None);
    }
    Ok(Some(DecodedMath { tex, display: doc.display }))
}

/// Extract and convert an embedded MathType OLE2 compound file (`Equation Native`
/// stream with a 28-byte `EQNOLEFILEHDR` prefix) to LaTeX.
///
/// Non-CFB bytes, missing equation streams, non-MTEF5 payloads (such as
/// Equation Editor 3.x MTEF3), and malformed payloads return `Ok(None)`.
/// Fatal safety-limit errors (`ConvertError::ResourceLimit`) always propagate.
#[allow(dead_code)]
pub fn ole_mathtype_to_tex(ole_bytes: &[u8]) -> Result<Option<DecodedMath>, ConvertError> {
    let Ok(mut ole) = cfb::CompoundFile::open(IoCursor::new(ole_bytes)) else {
        return Ok(None);
    };
    for name in EQUATION_STREAMS {
        let stream = match read_ole_stream(&mut ole, name) {
            Ok(bytes) => bytes,
            Err(e) if e.is_fatal() => return Err(e),
            Err(_) => continue,
        };
        if let Some(mtef) = extract_ole_mtef(&stream)
            && let Some(decoded) = mtef_to_tex(mtef)?
        {
            return Ok(Some(decoded));
        }
    }
    Ok(None)
}

fn extract_ole_mtef(stream: &[u8]) -> Option<&[u8]> {
    if get_u16(stream, 0) != Some(EQN_OLE_HDR_LEN as u16) {
        return None;
    }
    let cb_object = usize::try_from(get_u32(stream, 8)?).ok()?;
    let payload = stream.get(EQN_OLE_HDR_LEN..)?;
    if cb_object > payload.len() {
        return None;
    }
    if cb_object > 0 { payload.get(..cb_object) } else { Some(payload) }
}

struct MtefDoc {
    display: bool,
    items: Vec<Item>,
}

enum Item {
    Char(MtefChar),
    Template(MtefTemplate),
    Pile(MtefPile),
    Matrix(MtefMatrix),
    Line(Vec<Item>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CharRole {
    Text,
    Function,
    Vector,
    Math,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct CharStyle {
    bold: bool,
    italic: bool,
}

impl CharStyle {
    fn from_bits(bits: u8) -> Self {
        Self { bold: (bits & 0x01) != 0, italic: (bits & 0x02) != 0 }
    }
}

struct MtefChar {
    code: u16,
    role: CharRole,
    style: CharStyle,
    font_hint: Option<Variant>,
    func_start: bool,
    embellishments: Vec<Embellishment>,
}

struct MtefTemplate {
    kind: TemplateKind,
    slots: Vec<Vec<Item>>,
    chars: Vec<MtefChar>,
}

struct MtefPile {
    lines: Vec<Vec<Item>>,
}

struct MtefMatrix {
    rows: u8,
    cols: u8,
    cells: Vec<Vec<Item>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FenceDelim {
    Angle,
    Paren,
    Brace,
    Bracket,
    Bar,
    DoubleBar,
    Floor,
    Ceiling,
    OpenBracket,
}

impl FenceDelim {
    fn left_tex(self) -> &'static str {
        match self {
            Self::Angle => "\\langle",
            Self::Paren => "(",
            Self::Brace => "\\{",
            Self::Bracket => "[",
            Self::Bar => "|",
            Self::DoubleBar => "\\Vert",
            Self::Floor => "\\lfloor",
            Self::Ceiling => "\\lceil",
            Self::OpenBracket => "\\llbracket",
        }
    }

    fn right_tex(self) -> &'static str {
        match self {
            Self::Angle => "\\rangle",
            Self::Paren => ")",
            Self::Brace => "\\}",
            Self::Bracket => "]",
            Self::Bar => "|",
            Self::DoubleBar => "\\Vert",
            Self::Floor => "\\rfloor",
            Self::Ceiling => "\\rceil",
            Self::OpenBracket => "\\rrbracket",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum IntervalDelim {
    LeftParen,
    RightParen,
    LeftBracket,
    RightBracket,
}

impl IntervalDelim {
    fn from_nibble(nibble: u16) -> Self {
        match nibble & 0x03 {
            0 => Self::LeftParen,
            1 => Self::RightParen,
            2 => Self::LeftBracket,
            _ => Self::RightBracket,
        }
    }

    fn tex(self) -> &'static str {
        match self {
            Self::LeftParen => "(",
            Self::RightParen => ")",
            Self::LeftBracket => "[",
            Self::RightBracket => "]",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ArrowStyle {
    SingleLeft,
    SingleRight,
    SingleBoth,
    Double,
    Harpoon,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum IntegralLoop {
    None,
    Plain,
    Clockwise,
    CounterClockwise,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BigOpKind {
    Integral { count: u8, loop_style: IntegralLoop },
    Sum,
    Prod,
    Coprod,
    Union,
    Inter,
    CustomIntegral,
    CustomSum,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ScriptKind {
    Sub,
    Sup,
    SubSup,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum VecDirection {
    Left,
    Right,
    Both,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StrikeStyle {
    Horizontal,
    Up,
    Down,
    Both,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TemplateKind {
    Fence { delim: FenceDelim, left: bool, right: bool },
    Interval { left: IntervalDelim, right: IntervalDelim },
    Root { nth: bool },
    Fraction { slash: bool },
    Underbar { double: bool },
    Overbar { double: bool },
    Arrow { style: ArrowStyle },
    BigOp { op: BigOpKind, sum_limits: bool, has_lower: bool, has_upper: bool },
    Limit,
    HorizBrace { top: bool },
    HorizBracket { top: bool },
    LongDiv,
    Script { kind: ScriptKind, precedes: bool },
    Dirac { left: bool, right: bool },
    Vector { dir: VecDirection, under: bool, harpoon: bool },
    Tilde,
    Hat,
    Arc,
    JointStatus,
    Strike(StrikeStyle),
    Box,
    Unknown,
}

impl TemplateKind {
    fn decode(selector: u8, variation: u16) -> Self {
        let fence = |delim: FenceDelim| Self::Fence {
            delim,
            left: (variation & 0x0001) != 0,
            right: (variation & 0x0002) != 0,
        };
        let sum_limits = (variation & 0x0040) != 0;
        let has_lower = (variation & 0x0010) != 0;
        let has_upper = (variation & 0x0020) != 0;
        match selector {
            0 => fence(FenceDelim::Angle),
            1 => fence(FenceDelim::Paren),
            2 => fence(FenceDelim::Brace),
            3 => fence(FenceDelim::Bracket),
            4 => fence(FenceDelim::Bar),
            5 => fence(FenceDelim::DoubleBar),
            6 => fence(FenceDelim::Floor),
            7 => fence(FenceDelim::Ceiling),
            8 => fence(FenceDelim::OpenBracket),
            9 => Self::Interval {
                left: IntervalDelim::from_nibble(variation),
                right: IntervalDelim::from_nibble(variation >> 4),
            },
            10 => Self::Root { nth: (variation & 0x0001) != 0 },
            11 => Self::Fraction { slash: (variation & 0x0002) != 0 },
            12 => Self::Underbar { double: (variation & 0x0001) != 0 },
            13 => Self::Overbar { double: (variation & 0x0001) != 0 },
            14 => {
                let style = match variation & 0x0003 {
                    1 => ArrowStyle::Double,
                    2 => ArrowStyle::Harpoon,
                    _ => match ((variation & 0x0010) != 0, (variation & 0x0020) != 0) {
                        (true, true) => ArrowStyle::SingleBoth,
                        (true, false) => ArrowStyle::SingleLeft,
                        _ => ArrowStyle::SingleRight,
                    },
                };
                Self::Arrow { style }
            }
            15 => {
                let count = match variation & 0x0003 {
                    2 => 2,
                    3 => 3,
                    _ => 1,
                };
                let loop_style = match variation & 0x000C {
                    0x0004 => IntegralLoop::Plain,
                    0x0008 => IntegralLoop::Clockwise,
                    0x000C => IntegralLoop::CounterClockwise,
                    _ => IntegralLoop::None,
                };
                Self::BigOp {
                    op: BigOpKind::Integral { count, loop_style },
                    sum_limits,
                    has_lower,
                    has_upper,
                }
            }
            16 => Self::BigOp { op: BigOpKind::Sum, sum_limits, has_lower, has_upper },
            17 => Self::BigOp { op: BigOpKind::Prod, sum_limits, has_lower, has_upper },
            18 => Self::BigOp { op: BigOpKind::Coprod, sum_limits, has_lower, has_upper },
            19 => Self::BigOp { op: BigOpKind::Union, sum_limits, has_lower, has_upper },
            20 => Self::BigOp { op: BigOpKind::Inter, sum_limits, has_lower, has_upper },
            21 => Self::BigOp { op: BigOpKind::CustomIntegral, sum_limits, has_lower, has_upper },
            22 => Self::BigOp { op: BigOpKind::CustomSum, sum_limits, has_lower, has_upper },
            23 => Self::Limit,
            24 => Self::HorizBrace { top: (variation & 0x0001) != 0 },
            25 => Self::HorizBracket { top: (variation & 0x0001) != 0 },
            26 => Self::LongDiv,
            27 => Self::Script { kind: ScriptKind::Sub, precedes: (variation & 0x0001) != 0 },
            28 => Self::Script { kind: ScriptKind::Sup, precedes: (variation & 0x0001) != 0 },
            29 => Self::Script { kind: ScriptKind::SubSup, precedes: (variation & 0x0001) != 0 },
            30 => Self::Dirac { left: (variation & 0x0001) != 0, right: (variation & 0x0002) != 0 },
            31 => {
                let dir = match ((variation & 0x0001) != 0, (variation & 0x0002) != 0) {
                    (true, true) => VecDirection::Both,
                    (true, false) => VecDirection::Left,
                    _ => VecDirection::Right,
                };
                Self::Vector {
                    dir,
                    under: (variation & 0x0004) != 0,
                    harpoon: (variation & 0x0008) != 0,
                }
            }
            32 => Self::Tilde,
            33 => Self::Hat,
            34 => Self::Arc,
            35 => Self::JointStatus,
            36 => {
                let style = if (variation & 0x0001) != 0 {
                    StrikeStyle::Horizontal
                } else {
                    match ((variation & 0x0002) != 0, (variation & 0x0004) != 0) {
                        (true, true) => StrikeStyle::Both,
                        (false, true) => StrikeStyle::Down,
                        _ => StrikeStyle::Up,
                    }
                };
                Self::Strike(style)
            }
            37 => Self::Box,
            _ => Self::Unknown,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Embellishment {
    Dot1,
    Dot2,
    Dot3,
    Prime1,
    Prime2,
    BackPrime,
    Tilde,
    Hat,
    Not,
    RightArrow,
    LeftArrow,
    BothArrow,
    RightHarpoon,
    LeftHarpoon,
    MidBar,
    OverBar,
    Prime3,
    Frown,
    Smile,
    CrossBars,
    UpBar,
    DownBar,
    Dot4,
    UnderDot1,
    UnderDot2,
    UnderDot3,
    UnderDot4,
    UnderBar,
    UnderTilde,
    UnderFrown,
    UnderSmile,
    UnderRightArrow,
    UnderLeftArrow,
    UnderBothArrow,
    UnderRightHarpoon,
    UnderLeftHarpoon,
}

impl Embellishment {
    fn from_code(code: u8) -> Option<Self> {
        Some(match code {
            2 => Self::Dot1,
            3 => Self::Dot2,
            4 => Self::Dot3,
            5 => Self::Prime1,
            6 => Self::Prime2,
            7 => Self::BackPrime,
            8 => Self::Tilde,
            9 => Self::Hat,
            10 => Self::Not,
            11 => Self::RightArrow,
            12 => Self::LeftArrow,
            13 => Self::BothArrow,
            14 => Self::RightHarpoon,
            15 => Self::LeftHarpoon,
            16 => Self::MidBar,
            17 => Self::OverBar,
            18 => Self::Prime3,
            19 => Self::Frown,
            20 => Self::Smile,
            21 => Self::CrossBars,
            22 => Self::UpBar,
            23 => Self::DownBar,
            24 => Self::Dot4,
            25 => Self::UnderDot1,
            26 => Self::UnderDot2,
            27 => Self::UnderDot3,
            28 => Self::UnderDot4,
            29 => Self::UnderBar,
            30 => Self::UnderTilde,
            31 => Self::UnderFrown,
            32 => Self::UnderSmile,
            33 => Self::UnderRightArrow,
            34 => Self::UnderLeftArrow,
            35 => Self::UnderBothArrow,
            36 => Self::UnderRightHarpoon,
            37 => Self::UnderLeftHarpoon,
            _ => return None,
        })
    }

    fn is_prime(self) -> bool {
        matches!(self, Self::Prime1 | Self::Prime2 | Self::Prime3)
    }
}

#[derive(Clone)]
struct FontDef {
    encoding: FontEncoding,
    variant_hint: Option<Variant>,
}

#[derive(Debug, Clone, Copy)]
struct StyleDef {
    font_def_idx: u16,
    style: CharStyle,
}

struct OneBased<T>(Vec<T>);

impl<T> OneBased<T> {
    fn new() -> Self {
        Self(Vec::new())
    }

    fn from_vec(values: Vec<T>) -> Self {
        Self(values)
    }

    fn push(&mut self, value: T) {
        self.0.push(value);
    }

    fn get(&self, index: usize) -> Option<&T> {
        index.checked_sub(1).and_then(|i| self.0.get(i))
    }
}

struct FontTable {
    default_text_encoding: FontEncoding,
    encodings: OneBased<FontEncoding>,
    fonts: OneBased<FontDef>,
    prefs_styles: OneBased<Option<StyleDef>>,
    font_styles: OneBased<StyleDef>,
}

impl FontTable {
    fn new(platform: u8) -> Self {
        let default_text_encoding =
            if platform == 0 { FontEncoding::MacRoman } else { FontEncoding::Windows1252 };
        Self {
            default_text_encoding,
            encodings: OneBased::from_vec(vec![
                FontEncoding::MtCode,
                FontEncoding::Unknown,
                FontEncoding::Symbol,
                FontEncoding::MtExtra,
            ]),
            fonts: OneBased::new(),
            prefs_styles: OneBased::new(),
            font_styles: OneBased::new(),
        }
    }

    fn push_encoding(&mut self, name: &str) {
        self.encodings.push(FontEncoding::from_name(name));
    }

    fn push_font(&mut self, enc_def_idx: u16, name: &str) {
        let mut encoding =
            self.encodings.get(usize::from(enc_def_idx)).copied().unwrap_or(FontEncoding::Unknown);
        if encoding == FontEncoding::Unknown {
            let inferred = FontEncoding::from_name(name);
            if inferred != FontEncoding::Unknown {
                encoding = inferred;
            }
        }
        let lower = name.to_ascii_lowercase();
        let variant_hint = if lower.contains("courier")
            || lower.contains("mono")
            || lower.contains("consolas")
            || lower.contains("menlo")
        {
            Some(Variant::Monospace)
        } else {
            None
        };
        self.fonts.push(FontDef { encoding, variant_hint });
    }

    fn push_font_style(&mut self, font_def_idx: u16, style_bits: u8) {
        self.font_styles.push(StyleDef { font_def_idx, style: CharStyle::from_bits(style_bits) });
    }

    fn set_prefs_styles(&mut self, styles: Vec<Option<StyleDef>>) {
        self.prefs_styles = OneBased::from_vec(styles);
    }

    fn resolve_typeface(
        &self,
        typeface: i32,
    ) -> (CharRole, FontEncoding, CharStyle, Option<Variant>) {
        if typeface < 0 {
            if let Some(sd) = self.font_styles.get(typeface.unsigned_abs() as usize) {
                let font = self.fonts.get(usize::from(sd.font_def_idx));
                let encoding = font.map_or(self.default_text_encoding, |f| f.encoding);
                let hint = font.and_then(|f| f.variant_hint);
                return (CharRole::Math, encoding, sd.style, hint);
            }
            return (CharRole::Math, self.default_text_encoding, CharStyle::default(), None);
        }

        let role = match typeface {
            FN_TEXT | FN_TEXT_FE => CharRole::Text,
            FN_FUNCTION => CharRole::Function,
            FN_VECTOR => CharRole::Vector,
            _ => CharRole::Math,
        };

        let style_def = usize::try_from(typeface)
            .ok()
            .and_then(|t| self.prefs_styles.get(t).copied().flatten());

        let style = match style_def {
            Some(sd) => sd.style,
            None if typeface == FN_VECTOR => CharStyle { bold: true, italic: false },
            None => CharStyle::default(),
        };

        let font = style_def.and_then(|sd| self.fonts.get(usize::from(sd.font_def_idx)));
        let encoding = font.map(|f| f.encoding).unwrap_or(match typeface {
            FN_LCGREEK | FN_UCGREEK | FN_SYMBOL => FontEncoding::Symbol,
            FN_MTEXTRA => FontEncoding::MtExtra,
            _ => self.default_text_encoding,
        });

        let hint = if matches!(typeface, FN_USER1 | FN_USER2) {
            font.and_then(|f| f.variant_hint)
        } else {
            None
        };

        (role, encoding, style, hint)
    }
}

struct Cursor<'a> {
    data: &'a [u8],
    pos: usize,
    records: usize,
    fonts: FontTable,
    limit_error: Option<ConvertError>,
}

impl<'a> Cursor<'a> {
    fn new(data: &'a [u8], platform: u8) -> Self {
        Self { data, pos: 0, records: 0, fonts: FontTable::new(platform), limit_error: None }
    }

    fn remaining(&self) -> usize {
        self.data.len().saturating_sub(self.pos)
    }

    fn peek(&self) -> Option<u8> {
        self.data.get(self.pos).copied()
    }

    fn read_u8(&mut self) -> Option<u8> {
        let b = *self.data.get(self.pos)?;
        self.pos += 1;
        Some(b)
    }

    fn read_u16(&mut self) -> Option<u16> {
        let val = get_u16(self.data, self.pos)?;
        self.pos += 2;
        Some(val)
    }

    fn skip(&mut self, n: usize) -> Option<()> {
        let end = self.pos.checked_add(n)?;
        if end > self.data.len() {
            return None;
        }
        self.pos = end;
        Some(())
    }

    fn read_mt_uint(&mut self) -> Option<u16> {
        let b = self.read_u8()?;
        if b < 0xFF { Some(u16::from(b)) } else { self.read_u16() }
    }

    fn read_mt_sint(&mut self) -> Option<i32> {
        let b = self.read_u8()?;
        if b < 0xFF { Some(i32::from(b) - 128) } else { Some(i32::from(self.read_u16()?) - 32768) }
    }

    fn read_strz(&mut self) -> Option<String> {
        let rest = self.data.get(self.pos..)?;
        let nul = rest.iter().position(|&b| b == 0)?;
        let bytes = &rest[..nul];
        self.pos += nul + 1;
        Some(String::from_utf8_lossy(bytes).into_owned())
    }

    fn skip_nudge(&mut self) -> Option<()> {
        let dx = self.read_u8()?;
        let dy = self.read_u8()?;
        if dx == 128 && dy == 128 {
            self.skip(4)?;
        }
        Some(())
    }

    fn skip_ruler_body(&mut self) -> Option<()> {
        let n_stops = usize::from(self.read_u8()?);
        self.skip(n_stops * 3)
    }

    fn skip_embedded_ruler(&mut self) -> Option<()> {
        if self.peek() == Some(REC_RULER) {
            self.read_u8()?;
        }
        self.skip_ruler_body()
    }

    fn skip_dim_array(&mut self) -> Option<()> {
        let count = self.read_u8()?;
        let mut high_next = true;
        let mut current = 0u8;
        let mut next_nibble = |cur: &mut Cursor<'a>| -> Option<u8> {
            if high_next {
                current = cur.read_u8()?;
                high_next = false;
                Some(current >> 4)
            } else {
                high_next = true;
                Some(current & 0x0F)
            }
        };
        for _ in 0..count {
            let _unit = next_nibble(self)?;
            loop {
                if next_nibble(self)? == 0x0F {
                    break;
                }
            }
        }
        Some(())
    }

    fn check_depth(&mut self, depth: usize) -> Option<()> {
        if depth > MAX_RECORD_DEPTH {
            self.limit_error = Some(ConvertError::ResourceLimit {
                limit: "max_record_depth",
                detail: format!("MTEF record nesting exceeds {MAX_RECORD_DEPTH}"),
            });
            return None;
        }
        Some(())
    }

    fn bump_record(&mut self) -> Option<()> {
        self.records += 1;
        if self.records > MAX_MTEF_RECORDS {
            self.limit_error = Some(ConvertError::ResourceLimit {
                limit: "max_mtef_records",
                detail: format!("MTEF record count exceeds {MAX_MTEF_RECORDS}"),
            });
            return None;
        }
        Some(())
    }

    fn parse_object_list(&mut self, depth: usize) -> Option<Vec<Item>> {
        self.check_depth(depth)?;
        let mut items = Vec::new();
        while self.remaining() > 0 {
            let tag = self.read_u8()?;
            self.bump_record()?;
            if tag == REC_END {
                return Some(items);
            }
            if let Some(item) = self.parse_record(tag, depth)? {
                items.push(item);
            }
        }
        if depth > 0 { None } else { Some(items) }
    }

    fn parse_record(&mut self, tag: u8, depth: usize) -> Option<Option<Item>> {
        match tag {
            REC_LINE => Some(Some(Item::Line(self.parse_line(depth + 1)?))),
            REC_CHAR => Some(Some(Item::Char(self.parse_char(depth + 1)?))),
            REC_TMPL => Some(Some(Item::Template(self.parse_tmpl(depth + 1)?))),
            REC_PILE => Some(Some(Item::Pile(self.parse_pile(depth + 1)?))),
            REC_MATRIX => Some(Some(Item::Matrix(self.parse_matrix(depth + 1)?))),
            REC_EMBELL => {
                self.parse_embell()?;
                Some(None)
            }
            REC_RULER => {
                self.skip_ruler_body()?;
                Some(None)
            }
            REC_FONT_STYLE_DEF => {
                let font_def_idx = self.read_mt_uint()?;
                let style_bits = self.read_u8()?;
                self.fonts.push_font_style(font_def_idx, style_bits);
                Some(None)
            }
            REC_SIZE => {
                let sel = self.read_u8()?;
                match sel {
                    101 => self.skip(2)?,
                    100 => self.skip(3)?,
                    _ => self.skip(1)?,
                }
                Some(None)
            }
            REC_FULL..=REC_SUBSYM => Some(None),
            REC_COLOR => {
                let _idx = self.read_mt_uint()?;
                Some(None)
            }
            REC_COLOR_DEF => {
                let opts = self.read_u8()?;
                let comps = if (opts & OPT_COLOR_CMYK) != 0 { 4 } else { 3 };
                self.skip(comps * 2)?;
                if (opts & OPT_COLOR_NAME) != 0 {
                    let _name = self.read_strz()?;
                }
                Some(None)
            }
            REC_FONT_DEF => {
                let enc_idx = self.read_mt_uint()?;
                let name = self.read_strz()?;
                self.fonts.push_font(enc_idx, &name);
                Some(None)
            }
            REC_EQN_PREFS => {
                self.parse_eqn_prefs()?;
                Some(None)
            }
            REC_ENCODING_DEF => {
                let name = self.read_strz()?;
                self.fonts.push_encoding(&name);
                Some(None)
            }
            REC_FUTURE_MIN..=u8::MAX => {
                let len = usize::from(self.read_mt_uint()?);
                self.skip(len)?;
                Some(None)
            }
            _ => None,
        }
    }

    fn parse_line(&mut self, depth: usize) -> Option<Vec<Item>> {
        self.check_depth(depth)?;
        let opts = self.read_u8()?;
        if (opts & OPT_NUDGE) != 0 {
            self.skip_nudge()?;
        }
        if (opts & OPT_LINE_LSPACE) != 0 {
            self.skip(2)?;
        }
        if (opts & OPT_LP_RULER) != 0 {
            self.skip_embedded_ruler()?;
        }
        if (opts & OPT_LINE_NULL) != 0 {
            return Some(Vec::new());
        }
        self.parse_object_list(depth)
    }

    fn parse_char(&mut self, depth: usize) -> Option<MtefChar> {
        self.check_depth(depth)?;
        let opts = self.read_u8()?;
        if (opts & OPT_NUDGE) != 0 {
            self.skip_nudge()?;
        }
        let typeface = self.read_mt_sint()?;
        let mtcode =
            if (opts & OPT_CHAR_ENC_NO_MTCODE) == 0 { Some(self.read_u16()?) } else { None };
        let enc8 = if (opts & OPT_CHAR_ENC_CHAR_8) != 0 { Some(self.read_u8()?) } else { None };
        let enc16 = if (opts & OPT_CHAR_ENC_CHAR_16) != 0 { Some(self.read_u16()?) } else { None };

        let embellishments =
            if (opts & OPT_CHAR_EMBELL) != 0 { self.parse_embell_list(depth)? } else { Vec::new() };

        let (role, encoding, style, font_hint) = self.fonts.resolve_typeface(typeface);
        let code = match mtcode {
            Some(c) if c != 0 => c,
            _ => enc8.and_then(|b| decode_8bit(encoding, b)).or(enc16).unwrap_or(0),
        };

        Some(MtefChar {
            code,
            role,
            style,
            font_hint,
            func_start: (opts & OPT_CHAR_FUNC_START) != 0,
            embellishments,
        })
    }

    fn parse_embell(&mut self) -> Option<Option<Embellishment>> {
        let opts = self.read_u8()?;
        if (opts & OPT_NUDGE) != 0 {
            self.skip_nudge()?;
        }
        let code = self.read_u8()?;
        Some(Embellishment::from_code(code))
    }

    fn parse_embell_list(&mut self, depth: usize) -> Option<Vec<Embellishment>> {
        self.check_depth(depth)?;
        let mut out = Vec::new();
        while self.remaining() > 0 {
            let tag = self.read_u8()?;
            self.bump_record()?;
            if tag == REC_END {
                return Some(out);
            }
            if tag == REC_EMBELL {
                if let Some(emb) = self.parse_embell()?
                    && out.len() < MAX_EMBELLISHMENTS_PER_CHAR
                {
                    out.push(emb);
                }
            } else {
                let _ = self.parse_record(tag, depth + 1)?;
            }
        }
        None
    }

    fn parse_tmpl(&mut self, depth: usize) -> Option<MtefTemplate> {
        self.check_depth(depth)?;
        let opts = self.read_u8()?;
        if (opts & OPT_NUDGE) != 0 {
            self.skip_nudge()?;
        }
        let selector = self.read_u8()?;
        let v1 = self.read_u8()?;
        let variation = if (v1 & 0x80) != 0 {
            let v2 = self.read_u8()?;
            u16::from(v1 & 0x7F) | (u16::from(v2) << 8)
        } else {
            u16::from(v1)
        };
        let _tmpl_opts = self.read_u8()?;

        let mut slots = Vec::new();
        let mut chars = Vec::new();
        while self.remaining() > 0 {
            let tag = self.read_u8()?;
            self.bump_record()?;
            if tag == REC_END {
                return Some(MtefTemplate {
                    kind: TemplateKind::decode(selector, variation),
                    slots,
                    chars,
                });
            }
            if let Some(item) = self.parse_record(tag, depth)? {
                match item {
                    Item::Line(slot) => slots.push(slot),
                    Item::Char(ch) => chars.push(ch),
                    other => slots.push(vec![other]),
                }
            }
        }

        None
    }

    fn parse_pile(&mut self, depth: usize) -> Option<MtefPile> {
        self.check_depth(depth)?;
        let opts = self.read_u8()?;
        if (opts & OPT_NUDGE) != 0 {
            self.skip_nudge()?;
        }
        let _halign = self.read_u8()?;
        let _valign = self.read_u8()?;
        if (opts & OPT_LP_RULER) != 0 {
            self.skip_embedded_ruler()?;
        }
        let raw = self.parse_object_list(depth)?;
        let lines = raw
            .into_iter()
            .map(|item| match item {
                Item::Line(line) => line,
                other => vec![other],
            })
            .collect();
        Some(MtefPile { lines })
    }

    fn parse_matrix(&mut self, depth: usize) -> Option<MtefMatrix> {
        self.check_depth(depth)?;
        let opts = self.read_u8()?;
        if (opts & OPT_NUDGE) != 0 {
            self.skip_nudge()?;
        }
        let _valign = self.read_u8()?;
        let _h_just = self.read_u8()?;
        let _v_just = self.read_u8()?;
        let rows = self.read_u8()?;
        let cols = self.read_u8()?;
        self.skip((usize::from(rows) + 4) / 4)?;
        self.skip((usize::from(cols) + 4) / 4)?;
        let raw = self.parse_object_list(depth)?;
        let cells = raw
            .into_iter()
            .map(|item| match item {
                Item::Line(cell) => cell,
                other => vec![other],
            })
            .collect();
        Some(MtefMatrix { rows, cols, cells })
    }

    fn parse_eqn_prefs(&mut self) -> Option<()> {
        let _opts = self.read_u8()?;
        self.skip_dim_array()?;
        self.skip_dim_array()?;
        let styles_count = usize::from(self.read_u8()?);
        let mut styles = Vec::with_capacity(styles_count);
        for _ in 0..styles_count {
            let font_def_idx = self.read_mt_uint()?;
            if font_def_idx != 0 {
                let style_bits = self.read_u8()?;
                styles
                    .push(Some(StyleDef { font_def_idx, style: CharStyle::from_bits(style_bits) }));
            } else {
                styles.push(None);
            }
        }
        self.fonts.set_prefs_styles(styles);
        Some(())
    }
}

fn parse_mtef5(bytes: &[u8]) -> Result<Option<MtefDoc>, ConvertError> {
    if bytes.len() < 7 {
        return Ok(None);
    }
    let mut cur = Cursor::new(bytes, bytes[1]);
    let Some(version) = cur.read_u8() else {
        return Ok(None);
    };
    if version != MTEF_VERSION_5 {
        return Ok(None);
    }
    let (
        Some(_platform),
        Some(_product),
        Some(_product_version),
        Some(_product_subversion),
        Some(_app_key),
        Some(eq_opts),
    ) = (
        cur.read_u8(),
        cur.read_u8(),
        cur.read_u8(),
        cur.read_u8(),
        cur.read_strz(),
        cur.read_u8(),
    )
    else {
        return Ok(None);
    };
    let display = (eq_opts & 0x01) == 0;

    let Some(mut items) = cur.parse_object_list(0) else {
        return match cur.limit_error {
            Some(err) => Err(err),
            None => Ok(None),
        };
    };
    if matches!(items.as_slice(), [Item::Line(_)])
        && let Some(Item::Line(inner)) = items.pop()
    {
        items = inner;
    }
    Ok(Some(MtefDoc { display, items }))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AlignMode {
    Normal,
    Aligned,
}

#[derive(Default)]
struct LineState {
    has_atom: bool,
    has_sub: bool,
    has_sup: bool,
}

impl LineState {
    fn atom() -> Self {
        Self { has_atom: true, has_sub: false, has_sup: false }
    }
}

struct Emitter {
    overflow: bool,
    incomplete: bool,
    budget_used: usize,
}

impl Emitter {
    fn new() -> Self {
        Self { overflow: false, incomplete: false, budget_used: 0 }
    }

    fn charge(&mut self, bytes: usize) -> bool {
        self.budget_used = self.budget_used.saturating_add(bytes);
        if self.budget_used > MAX_TEX_BYTES {
            self.overflow = true;
            return false;
        }
        true
    }

    fn check_tex(&mut self, tex: &Tex) -> bool {
        if tex.len() > MAX_TEX_BYTES {
            self.overflow = true;
            return false;
        }
        !self.overflow
    }

    fn emit_doc(&mut self, doc: &MtefDoc) -> Result<Option<String>, ConvertError> {
        let mut tex = Tex::new();
        let mut saw_align = false;
        self.emit_items(&doc.items, &mut tex, AlignMode::Normal, &mut saw_align);
        if self.overflow || !self.check_tex(&tex) {
            return Err(ConvertError::ResourceLimit {
                limit: "max_tex_bytes",
                detail: format!("decoded MTEF equation exceeds {MAX_TEX_BYTES} bytes"),
            });
        }
        if self.incomplete {
            return Ok(None);
        }
        Ok(Some(tex.finish()))
    }

    fn emit_slot(&mut self, items: &[Item], mode: AlignMode, saw_align: &mut bool) -> Tex {
        let mut tex = Tex::new();
        self.emit_items(items, &mut tex, mode, saw_align);
        self.charge(tex.len());
        tex
    }

    fn emit_items(&mut self, items: &[Item], tex: &mut Tex, mode: AlignMode, saw_align: &mut bool) {
        let mut state = LineState::default();
        let mut i = 0;

        while i < items.len() && !self.overflow && self.check_tex(tex) {
            match &items[i] {
                Item::Char(ch) if is_groupable_text(ch) => {
                    let mut text = String::new();
                    while let Some(Item::Char(c)) = items.get(i) {
                        if !is_groupable_text(c) {
                            break;
                        }
                        if let Some(uc) = char::from_u32(u32::from(c.code)) {
                            text.push(uc);
                        }
                        i += 1;
                    }
                    if !text.is_empty() {
                        tex.push_text_mode(&text);
                        state = LineState::atom();
                    }
                }
                Item::Char(ch) if is_groupable_function(ch) => {
                    let mut name = String::new();
                    if let Some(uc) = char::from_u32(u32::from(ch.code)) {
                        name.push(uc);
                    }
                    i += 1;
                    while let Some(Item::Char(c)) = items.get(i) {
                        if !is_groupable_function(c) || c.func_start {
                            break;
                        }
                        if let Some(uc) = char::from_u32(u32::from(c.code)) {
                            name.push(uc);
                        }
                        i += 1;
                    }
                    if let Some(cmd) = function_name(&name) {
                        tex.push_macro(&cmd);
                    } else {
                        tex.push_math_text(&name);
                    }
                    state = LineState::atom();
                }
                Item::Char(ch) if groupable_style(ch).is_some() => {
                    let target = groupable_style(ch).unwrap();
                    let mut run = Tex::new();
                    while let Some(Item::Char(c)) = items.get(i) {
                        if groupable_style(c) != Some(target) {
                            break;
                        }
                        let mut dummy = false;
                        self.push_resolved_char(c, &mut run, mode, &mut dummy, true);
                        i += 1;
                    }
                    if !run.is_empty() {
                        tex.push_command(target.command(), &run);
                        state = LineState::atom();
                    }
                }
                Item::Char(ch) => {
                    let before = tex.len();
                    let primed = ch.embellishments.iter().any(|e| e.is_prime());
                    let next_has_sup = matches!(
                        items.get(i + 1),
                        Some(Item::Template(MtefTemplate {
                            kind: TemplateKind::Script {
                                kind: ScriptKind::Sup | ScriptKind::SubSup,
                                precedes: false,
                            },
                            ..
                        }))
                    );
                    if primed && next_has_sup {
                        let mut atom = Tex::new();
                        self.emit_char(ch, &mut atom, mode, saw_align);
                        tex.push_group(&atom);
                        state = LineState::atom();
                    } else {
                        self.emit_char(ch, tex, mode, saw_align);
                        if tex.len() > before {
                            state = LineState { has_atom: true, has_sub: false, has_sup: primed };
                        }
                    }
                    i += 1;
                }
                Item::Template(tmpl) => {
                    self.emit_template(tmpl, tex, mode, saw_align, &mut state);
                    i += 1;
                }
                Item::Pile(pile) => {
                    self.emit_pile(pile, tex, false);
                    state = LineState::atom();
                    i += 1;
                }
                Item::Matrix(matrix) => {
                    self.emit_matrix(matrix, tex);
                    state = LineState::atom();
                    i += 1;
                }
                Item::Line(line) => {
                    self.emit_items(line, tex, mode, saw_align);
                    state = LineState::atom();
                    i += 1;
                }
            }
        }
    }

    fn emit_template(
        &mut self,
        tmpl: &MtefTemplate,
        tex: &mut Tex,
        mode: AlignMode,
        saw_align: &mut bool,
        state: &mut LineState,
    ) {
        let req_slot = |emitter: &mut Self, idx: usize| -> Tex {
            let mut ignored = false;
            match tmpl.slots.get(idx) {
                Some(s) => emitter.emit_slot(s, AlignMode::Normal, &mut ignored),
                None => {
                    emitter.incomplete = true;
                    Tex::new()
                }
            }
        };
        let opt_slot = |emitter: &mut Self, idx: usize| -> Tex {
            let mut ignored = false;
            tmpl.slots
                .get(idx)
                .map(|s| emitter.emit_slot(s, AlignMode::Normal, &mut ignored))
                .unwrap_or_default()
        };

        match tmpl.kind {
            TemplateKind::Fence { delim, left, right } => {
                if delim == FenceDelim::Brace
                    && left
                    && !right
                    && let Some(pile) = single_pile_slot(tmpl.slots.first())
                {
                    self.emit_pile(pile, tex, true);
                } else {
                    let Some(first) = tmpl.slots.first() else {
                        self.incomplete = true;
                        return;
                    };
                    let body = self.emit_slot(first, mode, saw_align);
                    tex.push_macro("\\left");
                    tex.push_str(if left { delim.left_tex() } else { "." });
                    tex.push_tex(&body);
                    tex.push_macro("\\right");
                    tex.push_str(if right { delim.right_tex() } else { "." });
                }
            }
            TemplateKind::Interval { left, right } => {
                let body = req_slot(self, 0);
                tex.push_macro("\\left");
                tex.push_str(left.tex());
                tex.push_tex(&body);
                tex.push_macro("\\right");
                tex.push_str(right.tex());
            }
            TemplateKind::Root { nth } => {
                let radicand = req_slot(self, 0);
                let degree = if nth { req_slot(self, 1) } else { opt_slot(self, 1) };
                tex.push_macro("\\sqrt");
                if !degree.is_empty() {
                    tex.push_char('[');
                    tex.push_tex(&degree);
                    tex.push_char(']');
                }
                tex.push_group(&radicand);
            }
            TemplateKind::Fraction { slash } => {
                let num = req_slot(self, 0);
                let den = req_slot(self, 1);
                if slash {
                    tex.push_group(&num);
                    tex.push_char('/');
                    tex.push_group(&den);
                } else {
                    tex.push_macro("\\frac");
                    tex.push_group(&num);
                    tex.push_group(&den);
                }
            }
            TemplateKind::Underbar { double } => {
                let body = req_slot(self, 0);
                if double {
                    let mut inner = Tex::new();
                    inner.push_command("\\underline", &body);
                    tex.push_command("\\underline", &inner);
                } else {
                    tex.push_command("\\underline", &body);
                }
            }
            TemplateKind::Overbar { double } => {
                let body = req_slot(self, 0);
                if double {
                    let mut inner = Tex::new();
                    inner.push_command("\\overline", &body);
                    tex.push_command("\\overline", &inner);
                } else {
                    tex.push_command("\\overline", &body);
                }
            }
            TemplateKind::Arrow { style } => {
                let top = req_slot(self, 0);
                let bottom = opt_slot(self, 1);
                emit_arrow(style, &top, &bottom, tex);
            }
            TemplateKind::BigOp { op, sum_limits, has_lower, has_upper } => {
                let main = req_slot(self, 0);
                let lower = if has_lower { req_slot(self, 1) } else { opt_slot(self, 1) };
                let upper = if has_upper { req_slot(self, 2) } else { opt_slot(self, 2) };
                let has_limits = !lower.is_empty() || !upper.is_empty();
                let is_integral =
                    matches!(op, BigOpKind::Integral { .. } | BigOpKind::CustomIntegral);

                match op {
                    BigOpKind::Integral { count, loop_style } => match (loop_style, count) {
                        (IntegralLoop::Plain, 2) => tex.push_macro("\\oiint"),
                        (IntegralLoop::Plain, 3) => tex.push_macro("\\oiiint"),
                        (IntegralLoop::Plain, _) => tex.push_macro("\\oint"),
                        (IntegralLoop::Clockwise, _) => tex.push_str("\\mathop{∲}"),
                        (IntegralLoop::CounterClockwise, _) => tex.push_str("\\mathop{∳}"),
                        (IntegralLoop::None, 2) => tex.push_macro("\\iint"),
                        (IntegralLoop::None, 3) => tex.push_macro("\\iiint"),
                        (IntegralLoop::None, _) => tex.push_macro("\\int"),
                    },
                    BigOpKind::Sum => tex.push_macro("\\sum"),
                    BigOpKind::Prod => tex.push_macro("\\prod"),
                    BigOpKind::Coprod => tex.push_macro("\\coprod"),
                    BigOpKind::Union => tex.push_macro("\\bigcup"),
                    BigOpKind::Inter => tex.push_macro("\\bigcap"),
                    BigOpKind::CustomIntegral | BigOpKind::CustomSum => {
                        let mut op_tex = Tex::new();
                        let mut ignored = false;
                        for ch in &tmpl.chars {
                            self.emit_char(ch, &mut op_tex, AlignMode::Normal, &mut ignored);
                        }
                        if op_tex.is_empty() {
                            tex.push_macro(if is_integral { "\\int" } else { "\\sum" });
                        } else if is_builtin_big_op(op_tex.as_str()) {
                            tex.push_tex(&op_tex);
                        } else {
                            tex.push_command("\\mathop", &op_tex);
                        }
                    }
                }

                if has_limits {
                    if is_integral && sum_limits {
                        tex.push_macro("\\limits");
                    } else if !is_integral && !sum_limits {
                        tex.push_macro("\\nolimits");
                    }
                }
                if !lower.is_empty() {
                    tex.push_char('_');
                    tex.push_group(&lower);
                }
                if !upper.is_empty() {
                    tex.push_char('^');
                    tex.push_group(&upper);
                }
                if !main.is_empty() {
                    tex.push_tex(&main);
                }
            }
            TemplateKind::Limit => {
                let main = req_slot(self, 0);
                let lower = opt_slot(self, 1);
                let upper = opt_slot(self, 2);
                if is_limit_operator_slot(tmpl.slots.first()) {
                    tex.push_tex(&main);
                    if !lower.is_empty() {
                        tex.push_char('_');
                        tex.push_group(&lower);
                    }
                    if !upper.is_empty() {
                        tex.push_char('^');
                        tex.push_group(&upper);
                    }
                } else {
                    let mut body = main;
                    if !lower.is_empty() {
                        let mut under = Tex::new();
                        under.push_macro("\\underset");
                        under.push_group(&lower);
                        under.push_group(&body);
                        body = under;
                    }
                    if !upper.is_empty() {
                        let mut over = Tex::new();
                        over.push_macro("\\overset");
                        over.push_group(&upper);
                        over.push_group(&body);
                        body = over;
                    }
                    tex.push_tex(&body);
                }
            }
            TemplateKind::HorizBrace { top } => {
                let main = req_slot(self, 0);
                let label = opt_slot(self, 1);
                tex.push_command(if top { "\\overbrace" } else { "\\underbrace" }, &main);
                if !label.is_empty() {
                    tex.push_char(if top { '^' } else { '_' });
                    tex.push_group(&label);
                }
            }
            TemplateKind::HorizBracket { top } => {
                let main = req_slot(self, 0);
                let label = opt_slot(self, 1);
                if label.is_empty() {
                    tex.push_command(if top { "\\overline" } else { "\\underline" }, &main);
                } else {
                    tex.push_macro(if top { "\\overset" } else { "\\underset" });
                    tex.push_group(&label);
                    tex.push_group(&main);
                }
            }
            TemplateKind::LongDiv => {
                let dividend = req_slot(self, 0);
                let quotient = opt_slot(self, 1);
                let mut div = Tex::new();
                div.push_str("\\overline{\\left)");
                div.push_tex(&dividend);
                div.push_str("\\right.}");
                if quotient.is_empty() {
                    tex.push_tex(&div);
                } else {
                    tex.push_macro("\\overset");
                    tex.push_group(&quotient);
                    tex.push_group(&div);
                }
            }
            TemplateKind::Script { kind, precedes } => {
                let sub = match kind {
                    ScriptKind::Sub | ScriptKind::SubSup => req_slot(self, 0),
                    ScriptKind::Sup => Tex::new(),
                };
                let sup = match kind {
                    ScriptKind::Sup | ScriptKind::SubSup => req_slot(self, 1),
                    ScriptKind::Sub => Tex::new(),
                };
                let want_sub = !sub.is_empty();
                let want_sup = !sup.is_empty();
                if !want_sub && !want_sup {
                    return;
                }
                if precedes
                    || !state.has_atom
                    || (want_sub && state.has_sub)
                    || (want_sup && state.has_sup)
                {
                    tex.push_str("{}");
                    state.has_sub = false;
                    state.has_sup = false;
                }
                if want_sub {
                    tex.push_char('_');
                    tex.push_group(&sub);
                    state.has_sub = true;
                }
                if want_sup {
                    tex.push_char('^');
                    tex.push_group(&sup);
                    state.has_sup = true;
                }
                state.has_atom = !precedes;
                return;
            }
            TemplateKind::Dirac { left, right } => {
                let lhs = if left { req_slot(self, 0) } else { opt_slot(self, 0) };
                let rhs = if right { req_slot(self, 1) } else { opt_slot(self, 1) };
                match (left, right) {
                    (true, true) => {
                        tex.push_macro("\\left\\langle");
                        tex.push_tex(&lhs);
                        tex.push_macro("\\middle|");
                        tex.push_tex(&rhs);
                        tex.push_macro("\\right\\rangle");
                    }
                    (true, false) => {
                        tex.push_macro("\\left\\langle");
                        tex.push_tex(&lhs);
                        tex.push_macro("\\right|");
                    }
                    (false, true) => {
                        tex.push_macro("\\left|");
                        tex.push_tex(&rhs);
                        tex.push_macro("\\right\\rangle");
                    }
                    (false, false) => {
                        tex.push_tex(&lhs);
                        tex.push_tex(&rhs);
                    }
                }
            }
            TemplateKind::Vector { dir, under, harpoon } => {
                let body = req_slot(self, 0);
                if harpoon {
                    let arrow = match dir {
                        VecDirection::Left => "\\leftharpoonup",
                        VecDirection::Right => "\\rightharpoonup",
                        VecDirection::Both => "\\leftrightarrow",
                    };
                    let mut mark = Tex::new();
                    mark.push_macro(arrow);
                    tex.push_macro(if under { "\\underset" } else { "\\overset" });
                    tex.push_group(&mark);
                    tex.push_group(&body);
                } else {
                    let cmd = match (under, dir) {
                        (false, VecDirection::Left) => "\\overleftarrow",
                        (false, VecDirection::Right) => "\\overrightarrow",
                        (false, VecDirection::Both) => "\\overleftrightarrow",
                        (true, VecDirection::Left) => "\\underleftarrow",
                        (true, VecDirection::Right) => "\\underrightarrow",
                        (true, VecDirection::Both) => "\\underleftrightarrow",
                    };
                    tex.push_command(cmd, &body);
                }
            }
            TemplateKind::Tilde => {
                let body = req_slot(self, 0);
                tex.push_command("\\widetilde", &body);
            }
            TemplateKind::Hat => {
                let body = req_slot(self, 0);
                tex.push_command("\\widehat", &body);
            }
            TemplateKind::Arc => {
                let body = req_slot(self, 0);
                tex.push_str("\\overset{\\frown}");
                tex.push_group(&body);
            }
            TemplateKind::JointStatus => {
                let body = req_slot(self, 0);
                tex.push_command("\\overline", &body);
            }
            TemplateKind::Strike(style) => {
                let body = req_slot(self, 0);
                let cmd = match style {
                    StrikeStyle::Both => "\\xcancel",
                    StrikeStyle::Down => "\\bcancel",
                    StrikeStyle::Horizontal | StrikeStyle::Up => "\\cancel",
                };
                tex.push_command(cmd, &body);
            }
            TemplateKind::Box => {
                let body = req_slot(self, 0);
                tex.push_command("\\boxed", &body);
            }
            TemplateKind::Unknown => {
                self.incomplete = true;
                return;
            }
        }
        *state = LineState::atom();
    }

    fn emit_pile(&mut self, pile: &MtefPile, tex: &mut Tex, as_cases: bool) {
        if !as_cases && pile.lines.len() == 1 {
            let mut ignored = false;
            let row = self.emit_slot(&pile.lines[0], AlignMode::Normal, &mut ignored);
            tex.push_tex(&row);
            return;
        }
        let mut saw_align = false;
        let rows: Vec<Tex> = pile
            .lines
            .iter()
            .map(|line| self.emit_slot(line, AlignMode::Aligned, &mut saw_align))
            .collect();
        if rows.iter().all(Tex::is_empty) {
            return;
        }
        let env = if as_cases {
            "cases"
        } else if saw_align {
            "aligned"
        } else {
            "gathered"
        };
        tex.push_str(&format!("\\begin{{{env}}}"));
        for (i, row) in rows.iter().enumerate() {
            if i > 0 {
                tex.push_str(" \\\\");
            }
            tex.push_char(' ');
            tex.push_tex(row);
        }
        tex.push_str(&format!(" \\end{{{env}}}"));
    }

    fn emit_matrix(&mut self, matrix: &MtefMatrix, tex: &mut Tex) {
        let cols = usize::from(matrix.cols);
        let declared_rows = usize::from(matrix.rows);
        if cols == 0 || declared_rows == 0 || matrix.cells.is_empty() {
            self.incomplete = true;
            return;
        }
        let rows = declared_rows.min(matrix.cells.len().div_ceil(cols));
        let mut ignored = false;
        tex.push_str("\\begin{matrix}");
        for r in 0..rows {
            if self.overflow || !self.check_tex(tex) {
                return;
            }
            if r > 0 {
                tex.push_str(" \\\\");
            }
            for c in 0..cols {
                tex.push_str(if c > 0 { " & " } else { " " });
                if let Some(cell) = matrix.cells.get(r * cols + c) {
                    let inner = self.emit_slot(cell, AlignMode::Normal, &mut ignored);
                    tex.push_tex(&inner);
                }
            }
        }
        tex.push_str(" \\end{matrix}");
    }

    fn emit_char(&mut self, ch: &MtefChar, tex: &mut Tex, mode: AlignMode, saw_align: &mut bool) {
        let mut atom = Tex::new();
        if let Some(v) = char_variant(ch) {
            let mut inner = Tex::new();
            self.push_resolved_char(ch, &mut inner, mode, saw_align, true);
            if !inner.is_empty() {
                atom.push_command(v.command(), &inner);
            }
        } else {
            self.push_resolved_char(ch, &mut atom, mode, saw_align, false);
        }

        if atom.is_empty() {
            return;
        }

        for &emb in &ch.embellishments {
            atom = apply_embellishment(emb, atom);
        }
        tex.push_tex(&atom);
    }

    fn push_resolved_char(
        &mut self,
        ch: &MtefChar,
        tex: &mut Tex,
        mode: AlignMode,
        saw_align: &mut bool,
        strip_styled_wrapper: bool,
    ) {
        if ch.code == 0 {
            self.incomplete = true;
            return;
        }
        if is_pua(ch.code) {
            match map_mtcode_pua(ch.code) {
                Some(MtCodeMapping::AlignMark) => {
                    if mode == AlignMode::Aligned {
                        *saw_align = true;
                        tex.push_str(" & ");
                    }
                }
                Some(MtCodeMapping::Ignore) => {}
                Some(MtCodeMapping::Latex(s)) => {
                    if s.starts_with('\\') {
                        tex.push_macro(s);
                    } else {
                        tex.push_str(s);
                    }
                }
                Some(MtCodeMapping::Char(c)) => tex.push_math_char(c),
                Some(MtCodeMapping::Styled(base, v)) => {
                    if strip_styled_wrapper {
                        tex.push_math_char(base);
                    } else {
                        let mut inner = Tex::new();
                        inner.push_math_char(base);
                        tex.push_command(v.command(), &inner);
                    }
                }
                None => {
                    self.incomplete = true;
                }
            }
            return;
        }
        if let Some(c) = char::from_u32(u32::from(ch.code)) {
            if strip_styled_wrapper {
                tex.push_math_char(c);
            } else {
                let mut buf = [0u8; 4];
                tex.push_math_text(c.encode_utf8(&mut buf));
            }
        } else {
            self.incomplete = true;
        }
    }
}

fn is_builtin_big_op(tex: &str) -> bool {
    matches!(
        tex,
        "\\sum"
            | "\\prod"
            | "\\coprod"
            | "\\int"
            | "\\iint"
            | "\\iiint"
            | "\\iiiint"
            | "\\oint"
            | "\\oiint"
            | "\\oiiint"
            | "\\bigcup"
            | "\\bigcap"
            | "\\bigvee"
            | "\\bigwedge"
            | "\\bigoplus"
            | "\\bigotimes"
            | "\\bigodot"
            | "\\biguplus"
            | "\\bigsqcup"
    )
}

fn single_pile_slot(slot: Option<&Vec<Item>>) -> Option<&MtefPile> {
    let items = slot?;
    let mut found = None;
    for item in items {
        match item {
            Item::Pile(p) if found.is_none() => found = Some(p),
            Item::Line(l) if l.is_empty() => {}
            _ => return None,
        }
    }
    found
}

fn is_limit_operator_slot(slot: Option<&Vec<Item>>) -> bool {
    const LIMIT_OPS: &[&str] =
        &["det", "gcd", "inf", "lim", "liminf", "limsup", "max", "min", "Pr", "sup"];
    let Some(items) = slot else { return false };
    let mut name = String::new();
    for item in items {
        let Item::Char(ch) = item else { return false };
        if !is_groupable_function(ch) {
            return false;
        }
        let Some(c) = char::from_u32(u32::from(ch.code)) else { return false };
        name.push(c);
    }
    LIMIT_OPS.contains(&name.as_str())
}

fn emit_arrow(style: ArrowStyle, top: &Tex, bottom: &Tex, tex: &mut Tex) {
    match style {
        ArrowStyle::SingleRight | ArrowStyle::SingleLeft | ArrowStyle::SingleBoth => {
            if top.is_empty() && bottom.is_empty() {
                let cmd = match style {
                    ArrowStyle::SingleLeft => "\\leftarrow",
                    ArrowStyle::SingleBoth => "\\leftrightarrow",
                    _ => "\\to",
                };
                tex.push_macro(cmd);
                return;
            }
            let cmd = match style {
                ArrowStyle::SingleLeft => "\\xleftarrow",
                ArrowStyle::SingleBoth => "\\xleftrightarrow",
                _ => "\\xrightarrow",
            };
            tex.push_macro(cmd);
            if !bottom.is_empty() {
                tex.push_char('[');
                tex.push_tex(bottom);
                tex.push_char(']');
            }
            tex.push_group(top);
        }
        ArrowStyle::Double | ArrowStyle::Harpoon => {
            let mut base = Tex::new();
            base.push_macro(if style == ArrowStyle::Double {
                "\\rightleftarrows"
            } else {
                "\\rightleftharpoons"
            });
            if !bottom.is_empty() {
                let mut under = Tex::new();
                under.push_macro("\\underset");
                under.push_group(bottom);
                under.push_group(&base);
                base = under;
            }
            if !top.is_empty() {
                let mut over = Tex::new();
                over.push_macro("\\overset");
                over.push_group(top);
                over.push_group(&base);
                base = over;
            }
            tex.push_tex(&base);
        }
    }
}

fn is_pua(code: u16) -> bool {
    (0xE000..=0xF8FF).contains(&code)
}

fn is_groupable_text(ch: &MtefChar) -> bool {
    ch.role == CharRole::Text
        && ch.embellishments.is_empty()
        && !ch.style.bold
        && ch.code >= 0x0020
        && !is_pua(ch.code)
        && char::from_u32(u32::from(ch.code)).is_some()
}

fn is_groupable_function(ch: &MtefChar) -> bool {
    ch.role == CharRole::Function
        && ch.embellishments.is_empty()
        && ch.code <= 0x007F
        && (ch.code as u8).is_ascii_alphabetic()
}

fn char_variant(ch: &MtefChar) -> Option<Variant> {
    if is_pua(ch.code) {
        return match map_mtcode_pua(ch.code) {
            Some(MtCodeMapping::Styled(_, v)) => Some(v),
            _ => None,
        };
    }
    if ch.role == CharRole::Vector || ch.style.bold {
        if char::from_u32(u32::from(ch.code)).is_some_and(char::is_whitespace) {
            return None;
        }
        let ascii_alnum = ch.code <= 0x007F && (ch.code as u8).is_ascii_alphanumeric();
        return Some(if ascii_alnum && !ch.style.italic {
            Variant::Bold
        } else {
            Variant::BoldItalic
        });
    }
    ch.font_hint
}

fn groupable_style(ch: &MtefChar) -> Option<Variant> {
    ch.embellishments.is_empty().then(|| char_variant(ch)).flatten()
}

fn apply_embellishment(emb: Embellishment, base: Tex) -> Tex {
    let mut out = Tex::new();
    match emb {
        Embellishment::Dot1 => out.push_command("\\dot", &base),
        Embellishment::Dot2 => out.push_command("\\ddot", &base),
        Embellishment::Dot3 => out.push_command("\\dddot", &base),
        Embellishment::Dot4 => out.push_command("\\ddddot", &base),
        Embellishment::Prime1 => {
            out.push_tex(&base);
            out.push_char('\'');
        }
        Embellishment::Prime2 => {
            out.push_tex(&base);
            out.push_str("''");
        }
        Embellishment::Prime3 => {
            out.push_tex(&base);
            out.push_str("'''");
        }
        Embellishment::BackPrime => {
            out.push_str("{}^{\\backprime}");
            out.push_tex(&base);
        }
        Embellishment::Tilde => out.push_command("\\tilde", &base),
        Embellishment::Hat => out.push_command("\\hat", &base),
        Embellishment::Not => out.push_command("\\not", &base),
        Embellishment::RightArrow => out.push_command("\\vec", &base),
        Embellishment::LeftArrow => out.push_command("\\overleftarrow", &base),
        Embellishment::BothArrow => out.push_command("\\overleftrightarrow", &base),
        Embellishment::RightHarpoon => {
            out.push_str("\\overset{\\rightharpoonup}");
            out.push_group(&base);
        }
        Embellishment::LeftHarpoon => {
            out.push_str("\\overset{\\leftharpoonup}");
            out.push_group(&base);
        }
        Embellishment::MidBar | Embellishment::UpBar => out.push_command("\\cancel", &base),
        Embellishment::DownBar => out.push_command("\\bcancel", &base),
        Embellishment::CrossBars => out.push_command("\\xcancel", &base),
        Embellishment::OverBar => out.push_command("\\bar", &base),
        Embellishment::Frown => {
            out.push_str("\\overset{\\frown}");
            out.push_group(&base);
        }
        Embellishment::Smile => out.push_command("\\breve", &base),
        Embellishment::UnderDot1 => {
            out.push_str("\\underset{\\cdot}");
            out.push_group(&base);
        }
        Embellishment::UnderDot2 => {
            out.push_str("\\underset{\\cdot\\cdot}");
            out.push_group(&base);
        }
        Embellishment::UnderDot3 => {
            out.push_str("\\underset{\\cdots}");
            out.push_group(&base);
        }
        Embellishment::UnderDot4 => {
            out.push_str("\\underset{\\cdot\\cdot\\cdot\\cdot}");
            out.push_group(&base);
        }
        Embellishment::UnderBar => out.push_command("\\underline", &base),
        Embellishment::UnderTilde => {
            out.push_str("\\underset{\\sim}");
            out.push_group(&base);
        }
        Embellishment::UnderFrown => {
            out.push_str("\\underset{\\frown}");
            out.push_group(&base);
        }
        Embellishment::UnderSmile => {
            out.push_str("\\underset{\\smile}");
            out.push_group(&base);
        }
        Embellishment::UnderRightArrow => out.push_command("\\underrightarrow", &base),
        Embellishment::UnderLeftArrow => out.push_command("\\underleftarrow", &base),
        Embellishment::UnderBothArrow => out.push_command("\\underleftrightarrow", &base),
        Embellishment::UnderRightHarpoon => {
            out.push_str("\\underset{\\rightharpoonup}");
            out.push_group(&base);
        }
        Embellishment::UnderLeftHarpoon => {
            out.push_str("\\underset{\\leftharpoonup}");
            out.push_group(&base);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    struct Builder {
        buf: Vec<u8>,
    }

    impl Builder {
        fn new(display: bool) -> Self {
            Self::with_platform(1, display)
        }

        fn with_platform(platform: u8, display: bool) -> Self {
            let mut buf = vec![5, platform, 0, 6, 8];
            buf.extend_from_slice(b"DSMT6\0");
            buf.push(if display { 0 } else { 1 });
            Self { buf }
        }

        fn finish(mut self) -> Vec<u8> {
            self.buf.push(REC_END);
            self.buf
        }

        fn raw(&mut self, bytes: &[u8]) -> &mut Self {
            self.buf.extend_from_slice(bytes);
            self
        }

        fn u16_le(&mut self, v: u16) -> &mut Self {
            self.buf.extend_from_slice(&v.to_le_bytes());
            self
        }

        fn mt_uint(&mut self, v: u16) -> &mut Self {
            if v < 0xFF {
                self.buf.push(v as u8);
            } else {
                self.buf.push(0xFF);
                self.u16_le(v);
            }
            self
        }

        fn mt_sint(&mut self, v: i32) -> &mut Self {
            if (-128..127).contains(&v) {
                self.buf.push((v + 128) as u8);
            } else {
                self.buf.push(0xFF);
                self.u16_le((v + 32768) as u16);
            }
            self
        }

        fn encoding_def(&mut self, name: &str) -> &mut Self {
            self.buf.push(REC_ENCODING_DEF);
            self.buf.extend_from_slice(name.as_bytes());
            self.buf.push(0);
            self
        }

        fn font_def(&mut self, enc_idx: u16, name: &str) -> &mut Self {
            self.buf.push(REC_FONT_DEF);
            self.mt_uint(enc_idx);
            self.buf.extend_from_slice(name.as_bytes());
            self.buf.push(0);
            self
        }

        fn font_style_def(&mut self, font_idx: u16, style: u8) -> &mut Self {
            self.buf.push(REC_FONT_STYLE_DEF);
            self.mt_uint(font_idx);
            self.buf.push(style);
            self
        }

        fn line(&mut self, f: impl FnOnce(&mut Self)) -> &mut Self {
            self.buf.extend_from_slice(&[REC_LINE, 0]);
            f(self);
            self.buf.push(REC_END);
            self
        }

        fn null_line(&mut self) -> &mut Self {
            self.buf.extend_from_slice(&[REC_LINE, OPT_LINE_NULL]);
            self
        }

        fn ch(&mut self, typeface: i32, mtcode: u16) -> &mut Self {
            self.ch_opts(0, typeface, Some(mtcode), None, &[])
        }

        fn ch_opts(
            &mut self,
            opts: u8,
            typeface: i32,
            mtcode: Option<u16>,
            enc8: Option<u8>,
            embells: &[u8],
        ) -> &mut Self {
            let mut flags = opts;
            if mtcode.is_none() {
                flags |= OPT_CHAR_ENC_NO_MTCODE;
            }
            if enc8.is_some() {
                flags |= OPT_CHAR_ENC_CHAR_8;
            }
            if !embells.is_empty() {
                flags |= OPT_CHAR_EMBELL;
            }
            self.buf.push(REC_CHAR);
            self.buf.push(flags);
            self.mt_sint(typeface);
            if let Some(c) = mtcode {
                self.u16_le(c);
            }
            if let Some(b) = enc8 {
                self.buf.push(b);
            }
            if !embells.is_empty() {
                for &code in embells {
                    self.buf.extend_from_slice(&[REC_EMBELL, 0, code]);
                }
                self.buf.push(REC_END);
            }
            self
        }

        fn tmpl(&mut self, selector: u8, variation: u16, f: impl FnOnce(&mut Self)) -> &mut Self {
            self.buf.extend_from_slice(&[REC_TMPL, 0, selector]);
            if variation < 0x80 {
                self.buf.push(variation as u8);
            } else {
                self.buf.push(((variation & 0x7F) as u8) | 0x80);
                self.buf.push((variation >> 8) as u8);
            }
            self.buf.push(0);
            f(self);
            self.buf.push(REC_END);
            self
        }

        fn pile(&mut self, f: impl FnOnce(&mut Self)) -> &mut Self {
            self.buf.extend_from_slice(&[REC_PILE, 0, 1, 1]);
            f(self);
            self.buf.push(REC_END);
            self
        }

        fn matrix(&mut self, rows: u8, cols: u8, f: impl FnOnce(&mut Self)) -> &mut Self {
            self.buf.extend_from_slice(&[REC_MATRIX, 0, 1, 2, 1, rows, cols]);
            self.buf.resize(self.buf.len() + (usize::from(rows) + 4) / 4, 0);
            self.buf.resize(self.buf.len() + (usize::from(cols) + 4) / 4, 0);
            f(self);
            self.buf.push(REC_END);
            self
        }
    }

    fn build_ole_equation(
        stream_name: &str,
        cb_hdr: u16,
        cb_object: u32,
        payload: &[u8],
    ) -> Vec<u8> {
        let mut cursor = IoCursor::new(Vec::new());
        {
            let mut ole = cfb::CompoundFile::create(&mut cursor).unwrap();
            let mut stream = ole.create_stream(stream_name).unwrap();
            let mut hdr = [0u8; EQN_OLE_HDR_LEN];
            hdr[0..2].copy_from_slice(&cb_hdr.to_le_bytes());
            hdr[2..6].copy_from_slice(&0x0002_0000u32.to_le_bytes());
            hdr[8..12].copy_from_slice(&cb_object.to_le_bytes());
            stream.write_all(&hdr).unwrap();
            stream.write_all(payload).unwrap();
        }
        cursor.into_inner()
    }

    #[test]
    fn official_quadratic_formula_spec_stream() {
        #[rustfmt::skip]
        const QUADRATIC: &[u8] = &[
            0x05, 0x01, 0x00, 0x04, 0x00, 0x44, 0x53, 0x4D, 0x54, 0x34, 0x00, 0x00, 0x13, 0x57, 0x69, 0x6E,
            0x41, 0x6C, 0x6C, 0x42, 0x61, 0x73, 0x69, 0x63, 0x43, 0x6F, 0x64, 0x65, 0x50, 0x61, 0x67, 0x65,
            0x73, 0x00, 0x11, 0x05, 0x54, 0x69, 0x6D, 0x65, 0x73, 0x20, 0x4E, 0x65, 0x77, 0x20, 0x52, 0x6F,
            0x6D, 0x61, 0x6E, 0x00, 0x11, 0x03, 0x53, 0x79, 0x6D, 0x62, 0x6F, 0x6C, 0x00, 0x11, 0x05, 0x43,
            0x6F, 0x75, 0x72, 0x69, 0x65, 0x72, 0x20, 0x4E, 0x65, 0x77, 0x00, 0x11, 0x04, 0x4D, 0x54, 0x20,
            0x45, 0x78, 0x74, 0x72, 0x61, 0x00, 0x12, 0x00, 0x08, 0x21, 0x2F, 0x45, 0x8F, 0x44, 0x2F, 0x41,
            0x50, 0xF4, 0x10, 0x0F, 0x47, 0x5F, 0x41, 0x50, 0xF2, 0x1F, 0x1E, 0x41, 0x50, 0xF4, 0x15, 0x0F,
            0x41, 0x00, 0xF4, 0x45, 0xF4, 0x25, 0xF4, 0x8F, 0x42, 0x5F, 0x41, 0x00, 0xF4, 0x10, 0x0F, 0x43,
            0x5F, 0x41, 0x00, 0xF4, 0x8F, 0x45, 0xF4, 0x2A, 0x5F, 0x48, 0xF4, 0x8F, 0x41, 0x00, 0xF4, 0x10,
            0x0F, 0x40, 0xF4, 0x8F, 0x41, 0x7F, 0x48, 0xF4, 0x10, 0x0F, 0x41, 0x2A, 0x5F, 0x44, 0x5F, 0x45,
            0xF4, 0x5F, 0x45, 0xF4, 0x5F, 0x41, 0x0F, 0x0C, 0x01, 0x00, 0x01, 0x00, 0x01, 0x02, 0x02, 0x02,
            0x02, 0x00, 0x02, 0x00, 0x01, 0x01, 0x01, 0x00, 0x03, 0x00, 0x01, 0x00, 0x04, 0x00, 0x00, 0x0A,
            0x01, 0x00, 0x03, 0x00, 0x0B, 0x00, 0x00, 0x01, 0x00, 0x02, 0x04, 0x86, 0x12, 0x22, 0x2D, 0x02,
            0x00, 0x83, 0x62, 0x00, 0x02, 0x04, 0x86, 0xB1, 0x00, 0xB1, 0x03, 0x00, 0x0A, 0x00, 0x00, 0x01,
            0x00, 0x02, 0x00, 0x83, 0x62, 0x00, 0x03, 0x00, 0x1C, 0x00, 0x00, 0x0B, 0x01, 0x01, 0x01, 0x00,
            0x02, 0x00, 0x88, 0x32, 0x00, 0x00, 0x00, 0x0A, 0x02, 0x04, 0x86, 0x12, 0x22, 0x2D, 0x02, 0x00,
            0x88, 0x34, 0x00, 0x02, 0x00, 0x83, 0x61, 0x00, 0x02, 0x00, 0x83, 0x63, 0x00, 0x00, 0x0B, 0x01,
            0x01, 0x00, 0x00, 0x0A, 0x01, 0x00, 0x02, 0x00, 0x88, 0x32, 0x00, 0x02, 0x00, 0x83, 0x61, 0x00,
            0x00, 0x00, 0x00, 0x00,
        ];
        assert_eq!(
            mtef_to_tex(QUADRATIC).unwrap(),
            Some(DecodedMath { tex: "\\frac{-b\\pm\\sqrt{b^{2}-4ac}}{2a}".into(), display: true })
        );
    }

    #[test]
    fn equation_options_distinguishes_inline_and_display() {
        let mut inline = Builder::new(false);
        inline.line(|b| {
            b.ch(3, b'x' as u16);
        });
        assert_eq!(
            mtef_to_tex(&inline.finish()).unwrap(),
            Some(DecodedMath { tex: "x".into(), display: false })
        );

        let mut display = Builder::new(true);
        display.line(|b| {
            b.ch(3, b'x' as u16);
        });
        assert_eq!(
            mtef_to_tex(&display.finish()).unwrap(),
            Some(DecodedMath { tex: "x".into(), display: true })
        );
    }

    #[test]
    fn fences_intervals_and_dirac_decode() {
        let mut b = Builder::new(true);
        b.line(|b| {
            for (sel, ch) in (0u8..=8).zip('a'..='i') {
                b.tmpl(sel, 0x03, |b| {
                    b.line(|b| {
                        b.ch(3, ch as u16);
                    });
                });
            }
            b.tmpl(4, 0x02, |b| {
                b.line(|b| {
                    b.ch(3, b'x' as u16);
                });
            });
            b.tmpl(9, 0x12, |b| {
                b.line(|b| {
                    b.ch(3, b'a' as u16);
                });
            });
            b.tmpl(9, 0x30, |b| {
                b.line(|b| {
                    b.ch(3, b'b' as u16);
                });
            });
            b.tmpl(9, 0x23, |b| {
                b.line(|b| {
                    b.ch(3, b'c' as u16);
                });
            });
            b.tmpl(30, 0x01, |b| {
                b.line(|b| {
                    b.ch(3, b'u' as u16);
                })
                .null_line();
            });
            b.tmpl(30, 0x02, |b| {
                b.null_line().line(|b| {
                    b.ch(3, b'v' as u16);
                });
            });
            b.tmpl(30, 0x03, |b| {
                b.line(|b| {
                    b.ch(3, b'u' as u16);
                })
                .line(|b| {
                    b.ch(3, b'v' as u16);
                });
            });
        });
        assert_eq!(
            mtef_to_tex(&b.finish()).unwrap().unwrap().tex,
            concat!(
                "\\left\\langle a\\right\\rangle\\left(b\\right)\\left\\{c\\right\\}",
                "\\left[d\\right]\\left|e\\right|\\left\\Vert f\\right\\Vert",
                "\\left\\lfloor g\\right\\rfloor\\left\\lceil h\\right\\rceil",
                "\\left\\llbracket i\\right\\rrbracket",
                "\\left.x\\right|",
                "\\left[a\\right)\\left(b\\right]\\left]c\\right[",
                "\\left\\langle u\\right|\\left|v\\right\\rangle\\left\\langle u\\middle|v\\right\\rangle"
            )
        );
    }

    #[test]
    fn radicals_fractions_bars_and_long_division_decode() {
        let mut b = Builder::new(true);
        b.line(|b| {
            b.tmpl(10, 1, |b| {
                b.line(|b| {
                    b.ch(3, b'x' as u16);
                })
                .line(|b| {
                    b.ch(8, b'3' as u16);
                });
            });
            b.tmpl(11, 0x02, |b| {
                b.line(|b| {
                    b.ch(3, b'a' as u16);
                })
                .line(|b| {
                    b.ch(3, b'b' as u16);
                });
            });
            b.tmpl(12, 0, |b| {
                b.line(|b| {
                    b.ch(3, b'u' as u16);
                });
            });
            b.tmpl(12, 1, |b| {
                b.line(|b| {
                    b.ch(3, b'v' as u16);
                });
            });
            b.tmpl(13, 0, |b| {
                b.line(|b| {
                    b.ch(3, b'w' as u16);
                });
            });
            b.tmpl(13, 1, |b| {
                b.line(|b| {
                    b.ch(3, b'z' as u16);
                });
            });
            b.tmpl(26, 1, |b| {
                b.line(|b| {
                    b.ch(8, b'9' as u16);
                })
                .line(|b| {
                    b.ch(8, b'3' as u16);
                });
            });
        });
        assert_eq!(
            mtef_to_tex(&b.finish()).unwrap().unwrap().tex,
            concat!(
                "\\sqrt[3]{x}{a}/{b}",
                "\\underline{u}\\underline{\\underline{v}}",
                "\\overline{w}\\overline{\\overline{z}}",
                "\\overset{3}{\\overline{\\left)9\\right.}}"
            )
        );
    }

    #[test]
    fn big_operators_limits_and_horizontal_fences_decode() {
        let mut b = Builder::new(true);
        b.line(|b| {
            b.tmpl(15, 0x0002 | 0x0004 | 0x0010 | 0x0020 | 0x0040, |b| {
                b.line(|b| {
                    b.ch(3, b'f' as u16);
                })
                .line(|b| {
                    b.ch(3, b'S' as u16);
                })
                .line(|b| {
                    b.ch(8, b'1' as u16);
                });
            });
            b.tmpl(16, 0x0010 | 0x0020, |b| {
                b.line(|b| {
                    b.ch(3, b'k' as u16);
                })
                .line(|b| {
                    b.ch(8, b'0' as u16);
                })
                .line(|b| {
                    b.ch(3, b'n' as u16);
                });
            });
            b.tmpl(17, 0x0040, |b| {
                b.line(|b| {
                    b.ch(3, b'p' as u16);
                });
            });
            b.tmpl(18, 0x0040, |b| {
                b.line(|b| {
                    b.ch(3, b'q' as u16);
                });
            });
            b.tmpl(19, 0x0040, |b| {
                b.line(|b| {
                    b.ch(3, b'A' as u16);
                });
            });
            b.tmpl(20, 0x0040, |b| {
                b.line(|b| {
                    b.ch(3, b'B' as u16);
                });
            });
            b.tmpl(22, 0x0010 | 0x0040, |b| {
                b.line(|b| {
                    b.ch(3, b'V' as u16);
                })
                .line(|b| {
                    b.ch(3, b'i' as u16);
                })
                .null_line()
                .ch(6, 0x2A01);
            });
            b.tmpl(23, 0x0010, |b| {
                b.line(|b| {
                    b.ch_opts(OPT_CHAR_FUNC_START, FN_FUNCTION, Some(b'l' as u16), None, &[])
                        .ch(FN_FUNCTION, b'i' as u16)
                        .ch(FN_FUNCTION, b'm' as u16);
                })
                .line(|b| {
                    b.ch(3, b'x' as u16).ch(6, 0x2192).ch(8, b'0' as u16);
                })
                .null_line();
            });
            b.tmpl(23, 0x0010 | 0x0020, |b| {
                b.line(|b| {
                    b.ch(3, b'x' as u16);
                })
                .line(|b| {
                    b.ch(3, b'a' as u16);
                })
                .line(|b| {
                    b.ch(3, b'b' as u16);
                });
            });
            b.tmpl(24, 1, |b| {
                b.line(|b| {
                    b.ch(3, b'x' as u16);
                })
                .line(|b| {
                    b.ch(3, b'n' as u16);
                });
            });
            b.tmpl(24, 0, |b| {
                b.line(|b| {
                    b.ch(3, b'y' as u16);
                })
                .line(|b| {
                    b.ch(3, b'm' as u16);
                });
            });
            b.tmpl(25, 1, |b| {
                b.line(|b| {
                    b.ch(3, b'a' as u16);
                })
                .line(|b| {
                    b.ch(3, b't' as u16);
                });
            });
            b.tmpl(25, 0, |b| {
                b.line(|b| {
                    b.ch(3, b'b' as u16);
                })
                .line(|b| {
                    b.ch(3, b's' as u16);
                });
            });
        });
        assert_eq!(
            mtef_to_tex(&b.finish()).unwrap().unwrap().tex,
            concat!(
                "\\oiint\\limits_{S}^{1}f",
                "\\sum\\nolimits_{0}^{n}k",
                "\\prod p\\coprod q\\bigcup A\\bigcap B\\bigoplus_{i}V",
                "\\lim_{x\\to0}",
                "\\overset{b}{\\underset{a}{x}}",
                "\\overbrace{x}^{n}\\underbrace{y}_{m}",
                "\\overset{t}{a}\\underset{s}{b}"
            )
        );
    }

    #[test]
    fn arrows_vectors_accents_strikes_and_boxes_decode() {
        let mut b = Builder::new(true);
        b.line(|b| {
            b.tmpl(14, 0x20 | 0x04 | 0x08, |b| {
                b.line(|b| {
                    b.ch(3, b'a' as u16);
                })
                .line(|b| {
                    b.ch(3, b'b' as u16);
                });
            });
            b.tmpl(14, 0x10 | 0x08, |b| {
                b.null_line().line(|b| {
                    b.ch(3, b'c' as u16);
                });
            });
            b.tmpl(14, 0x30 | 0x04, |b| {
                b.line(|b| {
                    b.ch(3, b'd' as u16);
                })
                .null_line();
            });
            b.tmpl(14, 0x01 | 0x04 | 0x08, |b| {
                b.line(|b| {
                    b.ch(3, b'e' as u16);
                })
                .line(|b| {
                    b.ch(3, b'f' as u16);
                });
            });
            b.tmpl(14, 0x02 | 0x04, |b| {
                b.line(|b| {
                    b.ch(3, b'g' as u16);
                })
                .null_line();
            });
            b.tmpl(31, 0x02, |b| {
                b.line(|b| {
                    b.ch(3, b'A' as u16).ch(3, b'B' as u16);
                });
            });
            b.tmpl(31, 0x01, |b| {
                b.line(|b| {
                    b.ch(3, b'u' as u16);
                });
            });
            b.tmpl(31, 0x03, |b| {
                b.line(|b| {
                    b.ch(3, b'v' as u16);
                });
            });
            b.tmpl(31, 0x02 | 0x04, |b| {
                b.line(|b| {
                    b.ch(3, b'w' as u16);
                });
            });
            b.tmpl(31, 0x02 | 0x08, |b| {
                b.line(|b| {
                    b.ch(3, b'h' as u16);
                });
            });
            b.tmpl(32, 0, |b| {
                b.line(|b| {
                    b.ch(3, b'a' as u16);
                });
            });
            b.tmpl(33, 0, |b| {
                b.line(|b| {
                    b.ch(3, b'b' as u16);
                });
            });
            b.tmpl(34, 0, |b| {
                b.line(|b| {
                    b.ch(3, b'c' as u16);
                });
            });
            b.tmpl(35, 0, |b| {
                b.line(|b| {
                    b.ch(3, b'x' as u16).ch(3, b'y' as u16);
                });
            });
            b.tmpl(36, 0x02, |b| {
                b.line(|b| {
                    b.ch(3, b'p' as u16);
                });
            });
            b.tmpl(36, 0x04, |b| {
                b.line(|b| {
                    b.ch(3, b'q' as u16);
                });
            });
            b.tmpl(36, 0x06, |b| {
                b.line(|b| {
                    b.ch(3, b'r' as u16);
                });
            });
            b.tmpl(37, 0x1E, |b| {
                b.line(|b| {
                    b.ch(3, b's' as u16);
                });
            });
        });
        assert_eq!(
            mtef_to_tex(&b.finish()).unwrap().unwrap().tex,
            concat!(
                "\\xrightarrow[b]{a}\\xleftarrow[c]{}\\xleftrightarrow{d}",
                "\\overset{e}{\\underset{f}{\\rightleftarrows}}\\overset{g}{\\rightleftharpoons}",
                "\\overrightarrow{AB}\\overleftarrow{u}\\overleftrightarrow{v}",
                "\\underrightarrow{w}\\overset{\\rightharpoonup}{h}",
                "\\widetilde{a}\\widehat{b}\\overset{\\frown}{c}\\overline{xy}",
                "\\cancel{p}\\bcancel{q}\\xcancel{r}\\boxed{s}"
            )
        );
    }

    #[test]
    fn scripts_handle_post_pre_primed_and_stacked_cases() {
        let mut b = Builder::new(true);
        b.line(|b| {
            b.tmpl(29, 0x01, |b| {
                b.line(|b| {
                    b.ch(8, b'1' as u16);
                })
                .line(|b| {
                    b.ch(8, b'2' as u16);
                });
            });
            b.ch(3, b'X' as u16);
            b.tmpl(29, 0x00, |b| {
                b.line(|b| {
                    b.ch(3, b'i' as u16);
                })
                .line(|b| {
                    b.ch(3, b'j' as u16);
                });
            });
            b.tmpl(27, 0x00, |b| {
                b.line(|b| {
                    b.ch(3, b'k' as u16);
                })
                .null_line();
            });
            b.ch_opts(0, 3, Some(b'x' as u16), None, &[5]);
            b.tmpl(28, 0x00, |b| {
                b.null_line().line(|b| {
                    b.ch(8, b'2' as u16);
                });
            });
        });
        assert_eq!(
            mtef_to_tex(&b.finish()).unwrap().unwrap().tex,
            "{}_{1}^{2}X_{i}^{j}{}_{k}{x'}^{2}"
        );
    }

    #[test]
    fn all_embellishment_codes_decode() {
        let mut b = Builder::new(true);
        b.line(|b| {
            for code in 2u8..=37 {
                b.ch_opts(0, 3, Some(b'x' as u16), None, &[code]);
            }
        });
        let tex = mtef_to_tex(&b.finish()).unwrap().unwrap().tex;
        for expected in [
            "\\dot{x}",
            "\\ddot{x}",
            "\\dddot{x}",
            "\\ddddot{x}",
            "x'",
            "x''",
            "x'''",
            "{}^{\\backprime}x",
            "\\tilde{x}",
            "\\hat{x}",
            "\\not{x}",
            "\\vec{x}",
            "\\overleftarrow{x}",
            "\\overleftrightarrow{x}",
            "\\bar{x}",
            "\\breve{x}",
            "\\xcancel{x}",
            "\\bcancel{x}",
            "\\underline{x}",
            "\\underrightarrow{x}",
            "\\underleftarrow{x}",
            "\\underleftrightarrow{x}",
        ] {
            assert!(tex.contains(expected), "missing {expected} in {tex}");
        }
    }

    #[test]
    fn piles_cases_and_matrices_decode() {
        let mut gathered = Builder::new(true);
        gathered.pile(|b| {
            b.line(|b| {
                b.ch(3, b'a' as u16);
            })
            .line(|b| {
                b.ch(3, b'b' as u16);
            });
        });
        assert_eq!(
            mtef_to_tex(&gathered.finish()).unwrap().unwrap().tex,
            "\\begin{gathered} a \\\\ b \\end{gathered}"
        );

        let mut aligned = Builder::new(true);
        aligned.pile(|b| {
            b.line(|b| {
                b.ch(3, b'x' as u16).ch(23, 0xEF00).ch(6, b'=' as u16).ch(8, b'1' as u16);
            })
            .line(|b| {
                b.ch(3, b'y' as u16).ch(23, 0xEF00).ch(6, b'=' as u16).ch(8, b'2' as u16);
            });
        });
        assert_eq!(
            mtef_to_tex(&aligned.finish()).unwrap().unwrap().tex,
            "\\begin{aligned} x & =1 \\\\ y & =2 \\end{aligned}"
        );

        let mut cases = Builder::new(true);
        cases.line(|b| {
            b.tmpl(2, 0x01, |b| {
                b.line(|b| {
                    b.pile(|b| {
                        b.line(|b| {
                            b.ch(3, b'x' as u16).ch(23, 0xEF00).ch(FN_TEXT, b'a' as u16);
                        })
                        .line(|b| {
                            b.ch(6, 0x2212)
                                .ch(3, b'x' as u16)
                                .ch(23, 0xEF00)
                                .ch(FN_TEXT, b'b' as u16);
                        });
                    });
                });
            });
        });
        assert_eq!(
            mtef_to_tex(&cases.finish()).unwrap().unwrap().tex,
            "\\begin{cases} x & \\text{a} \\\\ -x & \\text{b} \\end{cases}"
        );

        let mut mat = Builder::new(true);
        mat.line(|b| {
            b.matrix(2, 2, |b| {
                b.line(|b| {
                    b.ch(8, b'1' as u16);
                })
                .line(|b| {
                    b.ch(8, b'2' as u16);
                })
                .line(|b| {
                    b.ch(8, b'3' as u16);
                })
                .line(|b| {
                    b.ch(8, b'4' as u16);
                });
            });
        });
        assert_eq!(
            mtef_to_tex(&mat.finish()).unwrap().unwrap().tex,
            "\\begin{matrix} 1 & 2 \\\\ 3 & 4 \\end{matrix}"
        );
    }

    #[test]
    fn text_function_vector_and_explicit_font_styles_group_cleanly() {
        let mut b = Builder::new(true);
        b.font_def(1, "Times New Roman")
            .font_def(1, "Courier New")
            .font_style_def(1, 0x03)
            .font_style_def(2, 0x00);
        b.line(|b| {
            for c in "for all ".chars() {
                b.ch(FN_TEXT, c as u16);
            }
            b.ch_opts(OPT_CHAR_FUNC_START, FN_FUNCTION, Some(b's' as u16), None, &[])
                .ch(FN_FUNCTION, b'i' as u16)
                .ch(FN_FUNCTION, b'n' as u16)
                .ch_opts(OPT_CHAR_FUNC_START, FN_FUNCTION, Some(b'c' as u16), None, &[])
                .ch(FN_FUNCTION, b'o' as u16)
                .ch(FN_FUNCTION, b's' as u16)
                .ch(FN_FUNCTION, b'(' as u16)
                .ch(FN_VECTOR, b'v' as u16)
                .ch(FN_FUNCTION, b')' as u16)
                .ch(6, b'+' as u16)
                .ch(-1, b'x' as u16)
                .ch(-2, b'c' as u16);
        });
        assert_eq!(
            mtef_to_tex(&b.finish()).unwrap().unwrap().tex,
            "\\text{for all }\\sin\\cos(\\mathbf{v})+\\boldsymbol{x}\\mathtt{c}"
        );
    }

    #[test]
    fn mtcode_pua_alphabets_and_eight_bit_encodings_decode() {
        let mut b = Builder::with_platform(0, true);
        b.encoding_def("WinAllBasicCodePages")
            .encoding_def("MacRoman")
            .font_def(3, "Symbol")
            .font_def(4, "MT Extra")
            .font_def(5, "Times New Roman")
            .font_def(6, "Helvetica")
            .font_style_def(1, 0)
            .font_style_def(2, 0)
            .font_style_def(3, 0)
            .font_style_def(4, 0);
        b.line(|b| {
            b.ch(3, 0xF020)
                .ch(3, 0xF091)
                .ch(3, 0xF10B)
                .ch(3, 0xED10)
                .ch(24, 0xEF02)
                .ch(24, 0xEF01)
                .ch_opts(0, -1, None, Some(0x61), &[])
                .ch_opts(0, -1, None, Some(0xA5), &[])
                .ch_opts(0, -2, None, Some(0x68), &[])
                .ch_opts(0, -2, None, Some(0xA1), &[])
                .ch_opts(0, -3, None, Some(0xB1), &[])
                .ch_opts(0, -4, None, Some(0xB1), &[]);
        });
        let tex = mtef_to_tex(&b.finish()).unwrap().unwrap().tex;
        assert!(!tex.chars().any(|c| (0xE000..=0xF8FF).contains(&(c as u32))));
        assert_eq!(
            tex,
            "\\mathfrak{g}\\mathbb{R}\\mathcal{L}\\mathrm{d}\\,\\alpha\\infty\\hbar\\mathbb{R}\\pm\\pm"
        );

        let mut unmapped = Builder::new(true);
        unmapped.line(|b| {
            b.ch(3, 0xEE00).ch(3, b'x' as u16);
        });
        assert_eq!(mtef_to_tex(&unmapped.finish()).unwrap(), None);
    }

    #[test]
    fn non_content_records_and_long_future_comments_skip_cleanly() {
        let mut b = Builder::new(true);
        b.raw(&[100, 3, 0xAA, 0xBB, 0xCC]);
        b.raw(&[102]);
        b.mt_uint(300);
        b.raw(&vec![b'x'; 300]);
        b.raw(&[REC_COLOR_DEF, 0, 0, 0, 0, 0, 0, 0]);
        b.raw(&[REC_COLOR_DEF, OPT_COLOR_CMYK | OPT_COLOR_NAME, 0, 0, 0, 0, 0, 0, 0, 0])
            .raw(b"Blue\0");
        b.raw(&[REC_COLOR, 1]);
        b.raw(&[REC_SIZE, 101, 0x80, 0x01, REC_SIZE, 100, 0, 0x10, 0x00, REC_SIZE, 0, 130]);
        b.raw(&[REC_FULL, 11, 12, 13, REC_SUBSYM]);
        b.raw(&[REC_RULER, 1, 0, 0x20, 0x00]);
        b.raw(&[
            REC_LINE,
            OPT_NUDGE | OPT_LINE_LSPACE | OPT_LP_RULER,
            128,
            128,
            1,
            0,
            2,
            0,
            0x40,
            0x01,
            REC_RULER,
            1,
            0,
            0x10,
            0x00,
        ]);
        b.raw(&[REC_CHAR, OPT_NUDGE, 130, 126]);
        b.mt_sint(3).u16_le(b'y' as u16);
        b.raw(&[REC_END]);

        assert_eq!(mtef_to_tex(&b.finish()).unwrap().unwrap().tex, "y");
    }

    #[test]
    fn ole_mathtype_to_tex_validates_container_header_and_stream_names() {
        let mut valid_mtef = Builder::new(false);
        valid_mtef.line(|b| {
            b.ch(3, b'a' as u16).ch(6, b'+' as u16).ch(3, b'b' as u16);
        });
        let mtef_bytes = valid_mtef.finish();

        let ole = build_ole_equation("Equation Native", 28, mtef_bytes.len() as u32, &mtef_bytes);
        assert_eq!(
            ole_mathtype_to_tex(&ole).unwrap(),
            Some(DecodedMath { tex: "a+b".into(), display: false })
        );

        let ole_fallback = build_ole_equation("Equation", 28, 0, &mtef_bytes);
        assert_eq!(
            ole_mathtype_to_tex(&ole_fallback).unwrap(),
            Some(DecodedMath { tex: "a+b".into(), display: false })
        );

        let mtef3 = [3u8, 1, 1, 3, 0, 1, 0, 0];
        let ole_mtef3 = build_ole_equation("Equation Native", 28, mtef3.len() as u32, &mtef3);
        assert_eq!(ole_mathtype_to_tex(&ole_mtef3).unwrap(), None);

        let bad_hdr =
            build_ole_equation("Equation Native", 16, mtef_bytes.len() as u32, &mtef_bytes);
        assert_eq!(ole_mathtype_to_tex(&bad_hdr).unwrap(), None);

        let bad_len =
            build_ole_equation("Equation Native", 28, (mtef_bytes.len() + 10) as u32, &mtef_bytes);
        assert_eq!(ole_mathtype_to_tex(&bad_len).unwrap(), None);

        assert_eq!(ole_mathtype_to_tex(b"").unwrap(), None);
        assert_eq!(ole_mathtype_to_tex(b"\x89PNG\r\n\x1a\nnot-cfb").unwrap(), None);

        let other_stream =
            build_ole_equation("OtherStream", 28, mtef_bytes.len() as u32, &mtef_bytes);
        assert_eq!(ole_mathtype_to_tex(&other_stream).unwrap(), None);
    }

    #[test]
    fn adversarial_corrupt_truncated_and_bounded_inputs_never_panic() {
        assert_eq!(mtef_to_tex(&[]).unwrap(), None);
        assert_eq!(mtef_to_tex(&[3, 1, 1, 3, 0, 0, 0]).unwrap(), None);
        assert_eq!(mtef_to_tex(&[5, 1, 0, 6, 8, b'A', b'B', b'C']).unwrap(), None);
        let mut bad_tag = Builder::new(true);
        bad_tag.raw(&[42, 0]);
        assert_eq!(mtef_to_tex(&bad_tag.finish()).unwrap(), None);

        let mut bad_future = Builder::new(true);
        bad_future.raw(&[100, 0xFF, 0xFF, 0xFF, 0x01]);
        assert_eq!(mtef_to_tex(&bad_future.finish()).unwrap(), None);

        let mut rich = Builder::new(true);
        rich.encoding_def("WinAllBasicCodePages").font_def(5, "Times New Roman").line(|b| {
            b.tmpl(11, 0, |b| {
                b.line(|b| {
                    b.ch_opts(0, 3, Some(b'x' as u16), None, &[9, 5]);
                })
                .line(|b| {
                    b.tmpl(10, 1, |b| {
                        b.line(|b| {
                            b.ch(3, b'y' as u16);
                        })
                        .line(|b| {
                            b.ch(8, b'3' as u16);
                        });
                    });
                });
            });
        });
        let rich_bytes = rich.finish();
        for cut in 0..rich_bytes.len() {
            let _ = mtef_to_tex(&rich_bytes[..cut]);
        }

        let mut deep = Builder::new(true);
        for _ in 0..(MAX_RECORD_DEPTH + 5) {
            deep.raw(&[REC_LINE, 0]);
        }
        deep.ch(3, b'x' as u16);
        for _ in 0..(MAX_RECORD_DEPTH + 5) {
            deep.raw(&[REC_END]);
        }
        let deep_bytes = deep.finish();
        assert!(matches!(
            mtef_to_tex(&deep_bytes),
            Err(ConvertError::ResourceLimit { limit: "max_record_depth", .. })
        ));

        let mut huge_mat = Builder::new(true);
        huge_mat.line(|b| {
            b.matrix(255, 255, |_| {});
        });
        assert_eq!(mtef_to_tex(&huge_mat.finish()).unwrap(), None);

        let mut flood = Builder::new(true);
        flood.raw(&[REC_LINE, 0]);
        flood.raw(&vec![REC_FULL; MAX_MTEF_RECORDS + 10]);
        flood.ch(3, b'x' as u16);
        flood.raw(&[REC_END]);
        assert!(matches!(
            mtef_to_tex(&flood.finish()),
            Err(ConvertError::ResourceLimit { limit: "max_mtef_records", .. })
        ));

        let mut embell_flood = Builder::new(true);
        embell_flood.line(|b| {
            b.ch_opts(0, 3, Some(b'x' as u16), None, &vec![28; 500]);
        });
        let out = mtef_to_tex(&embell_flood.finish()).unwrap().unwrap();
        assert!(out.tex.len() < 1024);

        let deep_ole = build_ole_equation("Equation Native", 28, 0, &deep_bytes);
        assert!(matches!(
            ole_mathtype_to_tex(&deep_ole),
            Err(ConvertError::ResourceLimit { limit: "max_record_depth", .. })
        ));
    }

    #[test]
    fn contour_orientations_single_row_pile_and_custom_big_op_emit_valid_tex() {
        let mut contour = Builder::new(true);
        contour.line(|b| {
            for var in [0x05u8, 0x09, 0x0D] {
                b.tmpl(15, u16::from(var), |b| {
                    b.line(|b| {
                        b.ch(3, b'x' as u16);
                    })
                    .null_line()
                    .null_line();
                });
            }
        });
        assert_eq!(
            mtef_to_tex(&contour.finish()).unwrap().unwrap().tex,
            "\\oint x\\mathop{∲}x\\mathop{∳}x"
        );

        let mut pile1 = Builder::new(true);
        pile1.pile(|b| {
            b.line(|b| {
                b.ch(3, b'x' as u16).ch(24, 0xEF00).ch(6, b'=' as u16).ch(8, b'1' as u16);
            });
        });
        assert_eq!(mtef_to_tex(&pile1.finish()).unwrap().unwrap().tex, "x=1");

        let mut custom_int = Builder::new(true);
        custom_int.line(|b| {
            b.tmpl(21, 0x0010 | 0x0040, |b| {
                b.line(|b| {
                    b.ch(3, b'x' as u16);
                })
                .line(|b| {
                    b.ch(3, b'k' as u16);
                })
                .null_line()
                .ch(6, 0x2297);
            });
        });
        assert_eq!(
            mtef_to_tex(&custom_int.finish()).unwrap().unwrap().tex,
            "\\mathop{\\otimes}\\limits_{k}x"
        );

        let mut custom_sum = Builder::new(true);
        custom_sum.line(|b| {
            b.tmpl(22, 0x0010, |b| {
                b.line(|b| {
                    b.ch(3, b'x' as u16);
                })
                .line(|b| {
                    b.ch(3, b'k' as u16);
                })
                .null_line()
                .ch(6, 0x2297);
            });
        });
        assert_eq!(
            mtef_to_tex(&custom_sum.finish()).unwrap().unwrap().tex,
            "\\mathop{\\otimes}\\nolimits_{k}x"
        );
    }

    #[test]
    fn incomplete_templates_reject_while_explicit_null_slots_succeed() {
        let mut missing_den = Builder::new(true);
        missing_den.line(|b| {
            b.tmpl(11, 0, |b| {
                b.line(|b| {
                    b.ch(3, b'x' as u16);
                });
            });
        });
        assert_eq!(mtef_to_tex(&missing_den.finish()).unwrap(), None);

        let mut empty_den = Builder::new(true);
        empty_den.line(|b| {
            b.tmpl(11, 0, |b| {
                b.line(|b| {
                    b.ch(3, b'x' as u16);
                })
                .null_line();
            });
        });
        assert_eq!(mtef_to_tex(&empty_den.finish()).unwrap().unwrap().tex, "\\frac{x}{}");

        let mut unknown_tmpl = Builder::new(true);
        unknown_tmpl.line(|b| {
            b.tmpl(99, 0, |b| {
                b.line(|b| {
                    b.ch(3, b'x' as u16);
                });
            });
        });
        assert_eq!(mtef_to_tex(&unknown_tmpl.finish()).unwrap(), None);
    }
}
