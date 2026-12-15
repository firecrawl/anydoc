//! Formula conversion to LaTeX, the form [`Inline::Math`](crate::model::Inline::Math)
//! and [`Block::Math`](crate::model::Block::Math) carry.

mod mathml;
mod metafile;
mod mtef;
mod omml;
mod tex;

pub use mathml::{mathml_is_display, mathml_to_tex};
#[allow(unused_imports)]
pub use mtef::{mtef_to_tex, ole_mathtype_to_tex};
pub use omml::{omath_para_to_tex, omath_to_tex};

use crate::error::ConvertError;
use crate::model::Inline;
use crate::package::xml::{Element, ns};

/// Decoded formula ready for Markdown emission: LaTeX source without `$` / `$$`
/// delimiters, paired with whether the producer requested display layout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedMath {
    pub tex: String,
    pub display: bool,
}

/// Extract and convert an embedded MathType equation (MTEF 5 or MathML2) from
/// a WMF or EMF metafile. Non-metafiles and plain graphics return `Ok(None)`.
/// Fatal XML or resource-limit errors always propagate.
#[allow(dead_code)]
pub fn metafile_to_tex(bytes: &[u8]) -> Result<Option<DecodedMath>, ConvertError> {
    let payloads = metafile::extract_payloads(bytes);
    if payloads.is_empty() {
        return Ok(None);
    }
    for payload in &payloads {
        if let metafile::MetafilePayload::Mtef(raw) = payload
            && let Some(decoded) = mtef::mtef_to_tex(raw)?
        {
            return Ok(Some(decoded));
        }
    }
    for payload in &payloads {
        if let metafile::MetafilePayload::MathMl(raw) = payload {
            match crate::package::xml::parse_xml(raw) {
                Ok(root) => {
                    if let Some(math) = find_math_element(&root) {
                        let tex = mathml_to_tex(math);
                        if !tex.is_empty() {
                            return Ok(Some(DecodedMath { tex, display: mathml_is_display(math) }));
                        }
                    }
                }
                Err(e) if e.is_fatal() => return Err(e),
                Err(_) => {}
            }
        }
    }
    Ok(None)
}

fn find_math_element(root: &Element) -> Option<&Element> {
    root.first_descendant(ns::MATHML, "math")
        .or_else(|| root.descendant_elems().find(|e| e.ns.is_none() && e.local == "math"))
}

/// The equations of a paragraph that holds nothing else, for formats whose
/// math paragraphs arrive as inline content: such a paragraph is displayed
/// math, one block per equation.
pub fn math_lines(inlines: &[Inline]) -> Option<Vec<String>> {
    let lines: Vec<String> = inlines
        .iter()
        .filter_map(|i| match i {
            Inline::Math(tex) => Some(Some(tex.clone())),
            Inline::LineBreak => None,
            Inline::Text { text, .. } if text.trim().is_empty() => None,
            _ => Some(None),
        })
        .collect::<Option<Vec<String>>>()?;
    (!lines.is_empty()).then_some(lines)
}

#[cfg(test)]
mod tests;
