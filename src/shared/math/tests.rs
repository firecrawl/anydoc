use super::*;
use crate::package::xml::{Element, parse_xml};

fn omml(body: &str) -> String {
    let xml = format!(
        r#"<m:oMath xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math">{body}</m:oMath>"#
    );
    let root = parse_xml(xml.as_bytes()).unwrap();
    omath_to_tex(root.child_elems().next().unwrap())
}

fn mathml(body: &str) -> String {
    let xml = format!(r#"<math xmlns="http://www.w3.org/1998/Math/MathML">{body}</math>"#);
    let root: Element = parse_xml(xml.as_bytes()).unwrap();
    mathml_to_tex(root.child_elems().next().unwrap())
}

#[test]
fn omml_structures_map_to_latex_commands() {
    let tex = omml(concat!(
        "<m:f><m:num><m:r><m:t>a</m:t></m:r></m:num><m:den><m:r><m:t>b</m:t></m:r></m:den></m:f>",
        "<m:sSup><m:e><m:r><m:t>x</m:t></m:r></m:e><m:sup><m:r><m:t>2</m:t></m:r></m:sup></m:sSup>",
        "<m:rad><m:radPr><m:degHide m:val=\"1\"/></m:radPr><m:deg/><m:e><m:r><m:t>y</m:t></m:r></m:e></m:rad>",
        "<m:nary><m:naryPr><m:chr m:val=\"∑\"/><m:limLoc m:val=\"undOvr\"/></m:naryPr>",
        "<m:sub><m:r><m:t>i=1</m:t></m:r></m:sub><m:sup><m:r><m:t>n</m:t></m:r></m:sup>",
        "<m:e><m:r><m:t>i</m:t></m:r></m:e></m:nary>",
        "<m:d><m:dPr><m:begChr m:val=\"⟨\"/><m:endChr m:val=\"⟩\"/></m:dPr><m:e><m:r><m:t>α</m:t></m:r></m:e></m:d>",
        "<m:func><m:fName><m:r><m:rPr><m:sty m:val=\"p\"/></m:rPr><m:t>sin</m:t></m:r></m:fName>",
        "<m:e><m:r><m:t>θ</m:t></m:r></m:e></m:func>",
    ));
    assert_eq!(
        tex,
        "\\frac{a}{b}x^{2}\\sqrt{y}\\sum_{i=1}^{n}{i}\\left\\langle\\alpha\\right\\rangle\\sin{\\theta}"
    );
}

#[test]
fn omml_normal_text_and_styled_alphanumerics() {
    let tex = omml(concat!(
        "<m:r><m:rPr><m:nor/></m:rPr><m:t>for all </m:t></m:r>",
        "<m:r><m:t>𝐱 ∈ ℝ</m:t></m:r>",
    ));
    assert_eq!(tex, "\\text{for all }\\mathbf{x} \\in \\mathbb{R}");
}

#[test]
fn omml_rtf_shaped_tree_reads_values_from_text() {
    // rtf math destinations carry a property value as element text, a run's
    // text directly in the run, and run properties as numbered children.
    let tex = omml(concat!(
        "<m:f><m:fPr><m:type>lin</m:type></m:fPr>",
        "<m:num><m:r>a</m:r></m:num><m:den><m:r><m:sty>0</m:sty>b</m:r></m:den></m:f>",
    ));
    assert_eq!(tex, "{a}/{\\mathrm{b}}");
}

#[test]
fn mathml_prefers_a_tex_annotation_and_drops_the_rest() {
    let tex = mathml(concat!(
        "<semantics><mrow><mi>x</mi><mo>=</mo><mn>1</mn></mrow>",
        "<annotation encoding=\"application/x-tex\">x = 1</annotation>",
        "<annotation encoding=\"StarMath 5.0\">x = 1</annotation></semantics>",
    ));
    assert_eq!(tex, "x = 1");
}

#[test]
fn mathml_presentation_tree_converts() {
    let tex = mathml(concat!(
        "<mrow><mi>f</mi><mo>⁡</mo><mfenced><mi>x</mi></mfenced><mo>=</mo>",
        "<munderover><mo>∑</mo><mrow><mi>k</mi><mo>=</mo><mn>0</mn></mrow><mi>∞</mi></munderover>",
        "<mfrac><msup><mi>x</mi><mi>k</mi></msup><mrow><mi>k</mi><mo>!</mo></mrow></mfrac>",
        "<mo>+</mo><msqrt><mi>π</mi></msqrt>",
        "<mover><mi>v</mi><mo>→</mo></mover><mi>sin</mi><mtext>for</mtext></mrow>",
    ));
    assert_eq!(
        tex,
        "f\\left(x\\right)=\\sum_{k=0}^{\\infty}\\frac{x^{k}}{k!}+\\sqrt{\\pi}\\vec{v}\\sin\\text{for}"
    );
}

#[test]
fn mathml_display_attribute_selects_block_layout() {
    let xml =
        r#"<math xmlns="http://www.w3.org/1998/Math/MathML" display="block"><mi>x</mi></math>"#;
    let root = parse_xml(xml.as_bytes()).unwrap();
    assert!(mathml_is_display(root.child_elems().next().unwrap()));
}

#[test]
fn metafile_to_tex_decodes_mtef5_and_falls_back_to_mathml() {
    let mtef =
        [5u8, 1, 0, 6, 8, b'D', b'S', b'M', b'T', b'6', 0, 1, 1, 0, 2, 0, 131, b'x', 0, 0, 0];
    let mut legacy_comment = Vec::new();
    legacy_comment.extend_from_slice(b"MathType");
    legacy_comment.extend_from_slice(&0x5555u16.to_le_bytes());
    legacy_comment.extend_from_slice(&(mtef.len() as u16).to_le_bytes());
    legacy_comment.extend_from_slice(&mtef);

    let mut wmf = Vec::new();
    wmf.extend_from_slice(&1u16.to_le_bytes());
    wmf.extend_from_slice(&9u16.to_le_bytes());
    wmf.extend_from_slice(&0x0300u16.to_le_bytes());
    wmf.extend_from_slice(&[0u8; 12]);
    let pad = legacy_comment.len() % 2;
    let rwords = ((10 + legacy_comment.len() + pad) / 2) as u32;
    wmf.extend_from_slice(&rwords.to_le_bytes());
    wmf.extend_from_slice(&0x0626u16.to_le_bytes());
    wmf.extend_from_slice(&0x000Fu16.to_le_bytes());
    wmf.extend_from_slice(&(legacy_comment.len() as u16).to_le_bytes());
    wmf.extend_from_slice(&legacy_comment);
    if pad == 1 {
        wmf.push(0);
    }
    wmf.extend_from_slice(&3u32.to_le_bytes());
    wmf.extend_from_slice(&0u16.to_le_bytes());

    assert_eq!(
        metafile_to_tex(&wmf).unwrap(),
        Some(DecodedMath { tex: "x".into(), display: false })
    );

    let mathml = br#"<?xml version="1.0"?><math xmlns="http://www.w3.org/1998/Math/MathML" display="block"><mfrac><mi>a</mi><mi>b</mi></mfrac></math>"#;
    let mut comment = Vec::new();
    comment.extend_from_slice(b"AppsMFCC");
    comment.extend_from_slice(&1u16.to_le_bytes());
    comment.extend_from_slice(&(mathml.len() as u32).to_le_bytes());
    comment.extend_from_slice(&(mathml.len() as u32).to_le_bytes());
    comment.extend_from_slice(b"Design Science, Inc.\0");
    comment.extend_from_slice(mathml);

    let mut emf = vec![0u8; 88];
    emf[0..4].copy_from_slice(&1u32.to_le_bytes());
    emf[4..8].copy_from_slice(&88u32.to_le_bytes());
    emf[40..44].copy_from_slice(&0x464D_4520u32.to_le_bytes());
    let emf_pad = (4 - (comment.len() % 4)) % 4;
    let rsize = (12 + comment.len() + emf_pad) as u32;
    emf.extend_from_slice(&0x0000_0046u32.to_le_bytes());
    emf.extend_from_slice(&rsize.to_le_bytes());
    emf.extend_from_slice(&(comment.len() as u32).to_le_bytes());
    emf.extend_from_slice(&comment);
    emf.resize(emf.len() + emf_pad, 0);
    emf.extend_from_slice(&0x0000_000Eu32.to_le_bytes());
    emf.extend_from_slice(&20u32.to_le_bytes());
    emf.extend_from_slice(&[0u8; 12]);

    assert_eq!(
        metafile_to_tex(&emf).unwrap(),
        Some(DecodedMath { tex: "\\frac{a}{b}".into(), display: true })
    );
    assert_eq!(metafile_to_tex(b"\x89PNG\r\n\x1a\nnot a metafile").unwrap(), None);
}

fn emf_with_apps_mfcc(payloads: &[&[u8]]) -> Vec<u8> {
    let mut emf = vec![0u8; 88];
    emf[0..4].copy_from_slice(&1u32.to_le_bytes());
    emf[4..8].copy_from_slice(&88u32.to_le_bytes());
    emf[40..44].copy_from_slice(&0x464D_4520u32.to_le_bytes());
    for payload in payloads {
        let mut comment = Vec::new();
        comment.extend_from_slice(b"AppsMFCC");
        comment.extend_from_slice(&1u16.to_le_bytes());
        comment.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        comment.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        comment.extend_from_slice(b"Design Science, Inc.\0");
        comment.extend_from_slice(payload);
        let pad = (4 - (comment.len() % 4)) % 4;
        let rsize = (12 + comment.len() + pad) as u32;
        emf.extend_from_slice(&0x0000_0046u32.to_le_bytes());
        emf.extend_from_slice(&rsize.to_le_bytes());
        emf.extend_from_slice(&(comment.len() as u32).to_le_bytes());
        emf.extend_from_slice(&comment);
        emf.resize(emf.len() + pad, 0);
    }
    emf.extend_from_slice(&0x0000_000Eu32.to_le_bytes());
    emf.extend_from_slice(&20u32.to_le_bytes());
    emf.extend_from_slice(&[0u8; 12]);
    emf
}

#[test]
fn metafile_falls_back_to_mathml_on_incomplete_mtef_and_validates_namespaces_and_limits() {
    let incomplete_mtef = [
        5u8, 1, 0, 6, 8, b'D', b'S', b'M', b'T', b'6', 0, 0, 1, 0, 2, 0, 131, 0x00, 0xEE, 2, 0,
        131, b'x', 0, 0, 0,
    ];
    let mathml_ccw =
        r#"<math xmlns="http://www.w3.org/1998/Math/MathML" display="block"><mo>∳</mo><mi>x</mi></math>"#
            .as_bytes();
    let dual = emf_with_apps_mfcc(&[&incomplete_mtef, mathml_ccw]);
    assert_eq!(
        metafile_to_tex(&dual).unwrap(),
        Some(DecodedMath { tex: "∳x".into(), display: true })
    );

    let prefixed =
        br#"<m:math xmlns:m="http://www.w3.org/1998/Math/MathML"><m:mi>x</m:mi><m:mo>+</m:mo><m:mi>y</m:mi></m:math>"#;
    assert_eq!(
        metafile_to_tex(&emf_with_apps_mfcc(&[prefixed])).unwrap(),
        Some(DecodedMath { tex: "x+y".into(), display: false })
    );

    let mut utf16_le = vec![0xFF, 0xFE];
    for unit in
        "<math xmlns=\"http://www.w3.org/1998/Math/MathML\"><mi>x</mi><mo>+</mo><mi>y</mi></math>"
            .encode_utf16()
    {
        utf16_le.extend_from_slice(&unit.to_le_bytes());
    }
    assert_eq!(
        metafile_to_tex(&emf_with_apps_mfcc(&[&utf16_le])).unwrap(),
        Some(DecodedMath { tex: "x+y".into(), display: false })
    );

    let foreign = br#"<math xmlns="urn:statistics"><mi>total</mi></math>"#;
    assert_eq!(metafile_to_tex(&emf_with_apps_mfcc(&[foreign])).unwrap(), None);

    let mut deep = vec![5u8, 1, 0, 6, 8, b'D', b'S', 0, 0];
    for _ in 0..(crate::package::limits::MAX_RECORD_DEPTH + 4) {
        deep.extend_from_slice(&[1, 0]);
    }
    deep.extend_from_slice(&[2, 0, 131, b'x', 0]);
    deep.resize(deep.len() + crate::package::limits::MAX_RECORD_DEPTH + 5, 0);
    assert!(matches!(
        metafile_to_tex(&emf_with_apps_mfcc(&[&deep])),
        Err(ConvertError::ResourceLimit { limit: "max_record_depth", .. })
    ));
}
