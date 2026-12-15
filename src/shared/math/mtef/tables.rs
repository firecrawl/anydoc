use super::super::tex::Variant;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum FontEncoding {
    #[default]
    MtCode,
    Unknown,
    Symbol,
    MtExtra,
    Windows1252,
    MacRoman,
}

impl FontEncoding {
    pub(super) fn from_name(name: &str) -> Self {
        let lower = name.trim().to_ascii_lowercase();
        if lower.contains("mtextra") || lower.contains("mt extra") {
            Self::MtExtra
        } else if lower.contains("symbol") {
            Self::Symbol
        } else if lower.contains("mac") {
            Self::MacRoman
        } else if lower.contains("win") || lower.contains("1252") || lower.contains("ansi") {
            Self::Windows1252
        } else if lower.contains("mtcode") || lower.contains("unicode") {
            Self::MtCode
        } else {
            Self::Unknown
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum MtCodeMapping {
    AlignMark,
    Ignore,
    Latex(&'static str),
    Char(char),
    Styled(char, Variant),
}

pub(super) fn map_mtcode_pua(code: u16) -> Option<MtCodeMapping> {
    use MtCodeMapping::*;

    if (0xF000..=0xF019).contains(&code) {
        return Some(Styled((b'A' + (code - 0xF000) as u8) as char, Variant::Fraktur));
    }
    if (0xF01A..=0xF033).contains(&code) {
        return Some(Styled((b'a' + (code - 0xF01A) as u8) as char, Variant::Fraktur));
    }

    if (0xF080..=0xF099).contains(&code) {
        return Some(Styled((b'A' + (code - 0xF080) as u8) as char, Variant::DoubleStruck));
    }
    if (0xF09A..=0xF0B3).contains(&code) {
        return Some(Styled((b'a' + (code - 0xF09A) as u8) as char, Variant::DoubleStruck));
    }
    if (0xF0C0..=0xF0C9).contains(&code) {
        return Some(Styled((b'0' + (code - 0xF0C0) as u8) as char, Variant::DoubleStruck));
    }

    if (0xF100..=0xF119).contains(&code) {
        return Some(Styled((b'A' + (code - 0xF100) as u8) as char, Variant::Script));
    }
    if (0xF11A..=0xF133).contains(&code) {
        return Some(Styled((b'a' + (code - 0xF11A) as u8) as char, Variant::Script));
    }

    Some(match code {
        0xF0CA => Latex("\\nabla"),
        0xF0CB => Styled('e', Variant::DoubleStruck),

        0xEF00 => AlignMark,
        0xEF01 => Ignore,
        0xEF02 | 0xEF07 | 0xEF08 => Latex("\\,"),
        0xEF03 => Latex("\\:"),
        0xEF04 => Latex("\\;"),
        0xEF05 => Latex("\\quad"),
        0xEF06 => Latex("\\qquad"),
        0xEF80 => Latex("\\oint"),
        0xEF81..=0xEF83 => Latex("\\int"),
        0xEF91 => Char('0'),

        // ED04..=ED08 (MTCode XML) alias ED10..=ED13 and ED16 (MTCode 2001; ED14..=ED15 are unassigned).
        0xED02 => Latex("\\jmath"),
        0xED03 => Latex("\\digamma"),
        0xED04 | 0xED10 => Latex("\\mathrm{d}"),
        0xED05 | 0xED11 => Latex("\\mathrm{e}"),
        0xED06 | 0xED12 => Latex("\\mathrm{i}"),
        0xED07 | 0xED13 => Latex("\\mathrm{j}"),
        0xED08 | 0xED16 => Latex("\\mathrm{D}"),

        0xEC07 | 0xEC08 => Char('|'),
        0xEC09 | 0xEC0A => Char('‖'),
        0xEC30 => Latex("\\{"),
        0xEC31 => Latex("\\}"),

        0xEB00 => Ignore,
        0xEB01 | 0xEB02 => Latex("\\rightleftarrows"),
        0xEB03 | 0xEB04 => Latex("\\rightleftharpoons"),
        0xEB05 => Latex("\\nearrow"),
        0xEB06 => Latex("\\searrow"),
        0xEB19 => Latex("\\rightharpoondown"),
        0xEB1A => Latex("\\leftharpoondown"),

        0xE901 => Latex("\\overset{+}{=}"),
        0xE902 => Latex("\\underset{+}{=}"),
        0xE903 => Latex("\\overset{+}{\\sim}"),
        0xE904 => Latex("\\underset{+}{\\sim}"),
        0xE90A => Char('∋'),
        0xE90B => Char('⊇'),
        0xE90C => Char('⊆'),
        0xE912 => Char('∈'),
        0xE914 => Latex("\\supseteq"),
        0xE915 => Latex("\\subseteq"),
        0xE922 => Latex("\\lesseqgtr"),
        0xE928 | 0xE932 => Latex("\\lesssim"),
        0xE929 | 0xE933 => Latex("\\gtrsim"),
        0xE92D => Latex("\\gtreqless"),
        0xE92E => Char('|'),
        0xE92F => Char('‖'),
        0xE936 => Char('≪'),
        0xE937 => Char('≫'),
        0xE93A => Latex("\\precapprox"),
        0xE93B => Latex("\\succapprox"),
        0xE940 => Char('⪯'),
        0xE941 => Char('⪰'),
        0xE948 => Char('⊨'),
        0xE949 => Char('∼'),
        0xE94A => Char('⊣'),
        0xE94B => Latex("=="),
        0xE94C => Latex("==="),
        0xE94E => Char('≡'),
        0xE954 => Char('⊃'),
        0xE957 => Latex("\\supseteq"),
        0xE958 => Latex("\\subseteq"),
        0xE95C => Char('∨'),
        0xE95D => Char('∧'),
        0xE96D => Latex("\\bumpeq"),
        0xE981 => Latex("//"),
        0xE985 => Char('⊘'),
        0xE98F => Char('⋅'),

        0xF8EE => Latex("\\lceil"),
        0xF8F0 => Latex("\\lfloor"),
        0xF8F9 => Latex("\\rceil"),
        0xF8FB => Latex("\\rfloor"),
        0xF8E5..=0xF8FE => Ignore,

        _ => return None,
    })
}

pub(super) fn decode_8bit(encoding: FontEncoding, byte: u8) -> Option<u16> {
    match encoding {
        FontEncoding::Symbol => decode_symbol_8bit(byte),
        FontEncoding::MtExtra => decode_mtextra_8bit(byte),
        FontEncoding::MacRoman => decode_single_byte(encoding_rs::MACINTOSH, byte),
        FontEncoding::Windows1252 | FontEncoding::MtCode | FontEncoding::Unknown => {
            decode_single_byte(encoding_rs::WINDOWS_1252, byte)
        }
    }
}

fn decode_single_byte(encoding: &'static encoding_rs::Encoding, byte: u8) -> Option<u16> {
    if byte < 0x20 {
        return None;
    }
    if byte < 0x7F {
        return Some(byte as u16);
    }
    let buf = [byte];
    let (decoded, _, _) = encoding.decode(&buf);
    let ch = decoded.chars().next()?;
    u16::try_from(ch as u32).ok()
}

fn decode_symbol_8bit(byte: u8) -> Option<u16> {
    Some(match byte {
        0x20 => ' ' as u16,
        0x21 => '!' as u16,
        0x22 => '∀' as u16,
        0x23 => '#' as u16,
        0x24 => '∃' as u16,
        0x25 => '%' as u16,
        0x26 => '&' as u16,
        0x27 => '∍' as u16,
        0x28 => '(' as u16,
        0x29 => ')' as u16,
        0x2A => '∗' as u16,
        0x2B => '+' as u16,
        0x2C => ',' as u16,
        0x2D => '−' as u16,
        0x2E => '.' as u16,
        0x2F => '/' as u16,
        0x30..=0x3F => byte as u16,
        0x40 => '≅' as u16,
        0x41 => 'Α' as u16,
        0x42 => 'Β' as u16,
        0x43 => 'Χ' as u16,
        0x44 => 'Δ' as u16,
        0x45 => 'Ε' as u16,
        0x46 => 'Φ' as u16,
        0x47 => 'Γ' as u16,
        0x48 => 'Η' as u16,
        0x49 => 'Ι' as u16,
        0x4A => 'ϑ' as u16,
        0x4B => 'Κ' as u16,
        0x4C => 'Λ' as u16,
        0x4D => 'Μ' as u16,
        0x4E => 'Ν' as u16,
        0x4F => 'Ο' as u16,
        0x50 => 'Π' as u16,
        0x51 => 'Θ' as u16,
        0x52 => 'Ρ' as u16,
        0x53 => 'Σ' as u16,
        0x54 => 'Τ' as u16,
        0x55 => 'Υ' as u16,
        0x56 => 'ς' as u16,
        0x57 => 'Ω' as u16,
        0x58 => 'Ξ' as u16,
        0x59 => 'Ψ' as u16,
        0x5A => 'Ζ' as u16,
        0x5B => '[' as u16,
        0x5C => '∴' as u16,
        0x5D => ']' as u16,
        0x5E => '⊥' as u16,
        0x5F => '_' as u16,
        0x60 => 0xF8E5,
        0x61 => 'α' as u16,
        0x62 => 'β' as u16,
        0x63 => 'χ' as u16,
        0x64 => 'δ' as u16,
        0x65 => 'ε' as u16,
        0x66 => 'φ' as u16,
        0x67 => 'γ' as u16,
        0x68 => 'η' as u16,
        0x69 => 'ι' as u16,
        0x6A => 'ϕ' as u16,
        0x6B => 'κ' as u16,
        0x6C => 'λ' as u16,
        0x6D => 'μ' as u16,
        0x6E => 'ν' as u16,
        0x6F => 'ο' as u16,
        0x70 => 'π' as u16,
        0x71 => 'θ' as u16,
        0x72 => 'ρ' as u16,
        0x73 => 'σ' as u16,
        0x74 => 'τ' as u16,
        0x75 => 'υ' as u16,
        0x76 => 'ϖ' as u16,
        0x77 => 'ω' as u16,
        0x78 => 'ξ' as u16,
        0x79 => 'ψ' as u16,
        0x7A => 'ζ' as u16,
        0x7B => '{' as u16,
        0x7C => '|' as u16,
        0x7D => '}' as u16,
        0x7E => '∼' as u16,
        0xA1 => 'ϒ' as u16,
        0xA2 => '′' as u16,
        0xA3 => '≤' as u16,
        0xA4 => '⁄' as u16,
        0xA5 => '∞' as u16,
        0xA6 => 'ƒ' as u16,
        0xA7 => '♣' as u16,
        0xA8 => '♦' as u16,
        0xA9 => '♥' as u16,
        0xAA => '♠' as u16,
        0xAB => '↔' as u16,
        0xAC => '←' as u16,
        0xAD => '↑' as u16,
        0xAE => '→' as u16,
        0xAF => '↓' as u16,
        0xB0 => '°' as u16,
        0xB1 => '±' as u16,
        0xB2 => '″' as u16,
        0xB3 => '≥' as u16,
        0xB4 => '×' as u16,
        0xB5 => '∝' as u16,
        0xB6 => '∂' as u16,
        0xB7 => '•' as u16,
        0xB8 => '÷' as u16,
        0xB9 => '≠' as u16,
        0xBA => '≡' as u16,
        0xBB => '≈' as u16,
        0xBC => '…' as u16,
        0xBD => 0xF8E6,
        0xBE => 0xF8E7,
        0xBF => '↵' as u16,
        0xC0 => 'ℵ' as u16,
        0xC1 => 'ℑ' as u16,
        0xC2 => 'ℜ' as u16,
        0xC3 => '℘' as u16,
        0xC4 => '⊗' as u16,
        0xC5 => '⊕' as u16,
        0xC6 => '∅' as u16,
        0xC7 => '∩' as u16,
        0xC8 => '∪' as u16,
        0xC9 => '⊃' as u16,
        0xCA => '⊇' as u16,
        0xCB => '⊄' as u16,
        0xCC => '⊂' as u16,
        0xCD => '⊆' as u16,
        0xCE => '∈' as u16,
        0xCF => '∉' as u16,
        0xD0 => '∠' as u16,
        0xD1 => '∇' as u16,
        0xD2 => '®' as u16,
        0xD3 => '©' as u16,
        0xD4 => '™' as u16,
        0xD5 => '∏' as u16,
        0xD6 => '√' as u16,
        0xD7 => '⋅' as u16,
        0xD8 => '¬' as u16,
        0xD9 => '∧' as u16,
        0xDA => '∨' as u16,
        0xDB => '⇔' as u16,
        0xDC => '⇐' as u16,
        0xDD => '⇑' as u16,
        0xDE => '⇒' as u16,
        0xDF => '⇓' as u16,
        0xE0 => '⋄' as u16,
        0xE1 => '〈' as u16,
        0xE5 => '∑' as u16,
        0xE6..=0xEF => 0xF8EB + (byte - 0xE6) as u16,
        0xF1 => '〉' as u16,
        0xF2 => '∫' as u16,
        0xF3 => '⌠' as u16,
        0xF4 => 0xF8F5,
        0xF5 => '⌡' as u16,
        0xF6..=0xFE => 0xF8F6 + (byte - 0xF6) as u16,
        _ => return None,
    })
}

fn decode_mtextra_8bit(byte: u8) -> Option<u16> {
    Some(match byte {
        0x20 => ' ' as u16,
        0x23 => 0x0300,
        0x24 => 0x0302,
        0x25 => 0x0303,
        0x26 => 0x0307,
        0x28 => '⌣' as u16,
        0x29 => '⌢' as u16,
        0x31 => 0xEC00,
        0x32 => 0xEC01,
        0x33 => 0xEC02,
        0x34 => 0xEC03,
        0x35 => 0xEC0B,
        0x36 => 0xEC04,
        0x37 => 0xEC05,
        0x38 => 0xEC06,
        0x3A => '∼' as u16,
        0x3B => '≃' as u16,
        0x3C => '⊲' as u16,
        0x3D => '≪' as u16,
        0x3E => '⊳' as u16,
        0x3F => '≫' as u16,
        0x40 => '≜' as u16,
        0x41 => '≙' as u16,
        0x42 => '≐' as u16,
        0x43 => '∐' as u16,
        0x44 => 'ƛ' as u16,
        0x45 => 0xEC0E,
        0x46 => 0xEC0F,
        0x47 => 0xEC10,
        0x48 => 0xEC11,
        0x49 => '∩' as u16,
        0x4A => '℧' as u16,
        0x4B => '…' as u16,
        0x4C => '⋯' as u16,
        0x4D => '⋮' as u16,
        0x4E => '⋰' as u16,
        0x4F => '⋱' as u16,
        0x50 => '∥' as u16,
        0x51 => '∵' as u16,
        0x52 => '∡' as u16,
        0x53 => '∢' as u16,
        0x55 => '∪' as u16,
        0x56 => '△' as u16,
        0x57 => '□' as u16,
        0x58 => '▭' as u16,
        0x59 => '▱' as u16,
        0x5A => '↗' as u16,
        0x5B => '↙' as u16,
        0x5C => 0xEB05,
        0x5D => '↘' as u16,
        0x5E => '↖' as u16,
        0x5F => 0xEB06,
        0x60 => '‵' as u16,
        0x61 => '↦' as u16,
        0x62 => '↕' as u16,
        0x63 => '⇕' as u16,
        0x64 => '○' as u16,
        0x65 => '⊙' as u16,
        0x66 => '≻' as u16,
        0x67 => 0xE98F,
        0x68 => 'ℏ' as u16,
        0x69 => 0xEE00,
        0x6A => 0xEE01,
        0x6C => 'ℓ' as u16,
        0x6D => '∓' as u16,
        0x6F => '∘' as u16,
        0x70 => '≺' as u16,
        0x71 => 0xEB1A,
        0x72 => 0x20D7,
        0x73 => 0x20D6,
        0x74 => 0x20E1,
        0x75 => 0xEB00,
        0x76 => 0x20D1,
        0x77 => 0x20D0,
        0x78 => 0xEB19,
        0x7B => '︸' as u16,
        0x7C => 0xEC0C,
        0x7D => '︷' as u16,
        0x7E => 0xEC0D,
        0x80 => '⇄' as u16,
        0x81 => 0xEB01,
        0x82 => 0xEB02,
        0x83 => '⇌' as u16,
        0x84 => 0xEB03,
        0x85 => 0xEB04,
        0x86 => '⇀' as u16,
        0x87 => '↽' as u16,
        0x88 => 0xF8E7,
        0xA1 => 'ℝ' as u16,
        0xA2 => 'ℤ' as u16,
        0xA3 => 'ℂ' as u16,
        0xA4 => 'ℚ' as u16,
        0xA5 => 'ℕ' as u16,
        0xA7 => '〚' as u16,
        0xA8 => '〛' as u16,
        0xA9..=0xAE => 0xEC22 + (byte - 0xA9) as u16,
        0xB0..=0xB2 => 0xEE04 + (byte - 0xB0) as u16,
        0xB5..=0xB7 => 0xEE07 + (byte - 0xB5) as u16,
        0xBA..=0xBC => 0xEE0A + (byte - 0xBA) as u16,
        0xC0..=0xC3 => 0xEE0D + (byte - 0xC0) as u16,
        0xD1..=0xD3 => 0xEE11 + (byte - 0xD1) as u16,
        0xD5 => 0xEE15,
        0xD6 => 0xEE16,
        0xE8 => 'Š' as u16,
        0xE9 => 'Ý' as u16,
        0xEA => 'Þ' as u16,
        0xEB => 'Ð' as u16,
        0xEC => 'š' as u16,
        0xED => 'ý' as u16,
        0xEE => 'þ' as u16,
        0xEF => 'ð' as u16,
        0xF0 => 'ﬁ' as u16,
        0xF1 => 'ﬂ' as u16,
        0xF2 => 'ı' as u16,
        0xF3 => '¹' as u16,
        0xF4 => '²' as u16,
        0xF5 => '³' as u16,
        0xF6 => '½' as u16,
        0xF7 => '¼' as u16,
        0xF8 => '¾' as u16,
        0xF9 => '⁄' as u16,
        0xFA => '¦' as u16,
        0xFB => '˝' as u16,
        0xFC => '˘' as u16,
        0xFD => 'ˇ' as u16,
        0xFE => '˚' as u16,
        0xFF => '˛' as u16,
        _ => return None,
    })
}
