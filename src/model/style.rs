/// Fully resolved character style. Tri-state deltas exist only during
/// frontend resolution (`shared::delta`); by the time content reaches the
/// model every toggle has a definite value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Style {
    /// Bold weight.
    pub bold: bool,
    /// Italic or oblique.
    pub italic: bool,
    /// Struck through.
    pub strike: bool,
    /// Monospace, from a code or teletype character style.
    pub code: bool,
    /// Raised or lowered off the baseline (an exponent, a chemical index).
    pub vert_align: VertAlign,
}

impl Style {
    /// No toggle set.
    pub const PLAIN: Style = Style {
        bold: false,
        italic: false,
        strike: false,
        code: false,
        vert_align: VertAlign::Baseline,
    };
}

/// Where a run sits relative to the baseline. Not emphasis: `10` followed by
/// a superscript `8` is 10⁸, and rendered as plain text it would read `108`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum VertAlign {
    /// On the baseline.
    #[default]
    Baseline,
    /// Raised: an exponent, an ordinal suffix, a footnote-style mark.
    Superscript,
    /// Lowered: a chemical or mathematical index.
    Subscript,
}
