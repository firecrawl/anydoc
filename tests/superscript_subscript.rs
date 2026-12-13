//! Superscript and subscript survive into the Markdown as `<sup>`/`<sub>`,
//! so an exponent is not read as part of the number before it (`10⁸` must
//! not come out as `108`). One minimal document per format that marks them.

use anydoc::{Format, to_markdown_bytes};
use std::io::{Cursor, Write};

const EXPECTED: &str = "Mass 10<sup>8</sup> M<sub>sun</sub>, water is H<sub>2</sub>O.";

fn zip(parts: &[(&str, &str)]) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let opts = zip::write::SimpleFileOptions::default();
    for (name, body) in parts {
        zip.start_file(*name, opts).unwrap();
        zip.write_all(body.as_bytes()).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

const W: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";

fn docx(paragraph: &str, styles: &str) -> Vec<u8> {
    zip(&[
        (
            "[Content_Types].xml",
            r#"<?xml version="1.0" encoding="UTF-8"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/><Override PartName="/word/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml"/></Types>"#,
        ),
        (
            "_rels/.rels",
            r#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#,
        ),
        (
            "word/_rels/document.xml.rels",
            r#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/></Relationships>"#,
        ),
        ("word/styles.xml", &format!(r#"<w:styles xmlns:w="{W}">{styles}</w:styles>"#)),
        (
            "word/document.xml",
            &format!(
                r#"<w:document xmlns:w="{W}"><w:body><w:p>{paragraph}</w:p></w:body></w:document>"#
            ),
        ),
    ])
}

fn w_run(text: &str, rpr: &str) -> String {
    format!(r#"<w:r><w:rPr>{rpr}</w:rPr><w:t xml:space="preserve">{text}</w:t></w:r>"#)
}

fn sup() -> &'static str {
    r#"<w:vertAlign w:val="superscript"/>"#
}

fn sub() -> &'static str {
    r#"<w:vertAlign w:val="subscript"/>"#
}

#[test]
fn docx_direct_vert_align() {
    let p = [
        w_run("Mass 10", ""),
        w_run("8", sup()),
        w_run(" M", ""),
        w_run("sun", sub()),
        w_run(", water is H", ""),
        w_run("2", sub()),
        w_run("O.", ""),
    ]
    .concat();
    let md = to_markdown_bytes(&docx(&p, ""), Format::Docx).unwrap();
    assert_eq!(md.trim_end(), EXPECTED);
}

#[test]
fn docx_character_style_vert_align_and_direct_baseline_cancels_it() {
    // A character style raises its runs through `basedOn`; direct
    // `baseline` on a run cancels it.
    let styles = r#"<w:style w:type="character" w:styleId="Raised"><w:rPr><w:vertAlign w:val="superscript"/></w:rPr></w:style><w:style w:type="character" w:styleId="Exponent"><w:basedOn w:val="Raised"/></w:style>"#;
    let p = [
        w_run("x", ""),
        w_run("2", r#"<w:rStyle w:val="Exponent"/>"#),
        w_run(" y", ""),
        w_run("3", r#"<w:rStyle w:val="Exponent"/><w:vertAlign w:val="baseline"/>"#),
    ]
    .concat();
    let md = to_markdown_bytes(&docx(&p, styles), Format::Docx).unwrap();
    assert_eq!(md.trim_end(), "x<sup>2</sup> y3");
}

#[test]
fn docx_paragraph_style_vert_align_is_inherited_and_direct_baseline_cancels_it() {
    // A paragraph style raises every run of the paragraph through `basedOn`;
    // a run with direct `baseline` sits on the line.
    let styles = r#"<w:style w:type="paragraph" w:styleId="RaisedPara"><w:rPr><w:vertAlign w:val="superscript"/></w:rPr></w:style><w:style w:type="paragraph" w:styleId="RaisedChild"><w:basedOn w:val="RaisedPara"/></w:style>"#;
    let p = [
        r#"<w:pPr><w:pStyle w:val="RaisedChild"/></w:pPr>"#.to_string(),
        w_run("up", ""),
        w_run("down", r#"<w:vertAlign w:val="baseline"/>"#),
    ]
    .concat();
    let md = to_markdown_bytes(&docx(&p, styles), Format::Docx).unwrap();
    assert_eq!(md.trim_end(), "<sup>up</sup>down");
}

const A: &str = "http://schemas.openxmlformats.org/drawingml/2006/main";
const P: &str = "http://schemas.openxmlformats.org/presentationml/2006/main";
const R: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";

fn pptx(paragraph: &str) -> Vec<u8> {
    zip(&[
        (
            "[Content_Types].xml",
            r#"<?xml version="1.0" encoding="UTF-8"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/ppt/presentation.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.presentation.main+xml"/><Override PartName="/ppt/slides/slide1.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.slide+xml"/></Types>"#,
        ),
        (
            "_rels/.rels",
            r#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="ppt/presentation.xml"/></Relationships>"#,
        ),
        (
            "ppt/presentation.xml",
            &format!(
                r#"<p:presentation xmlns:p="{P}" xmlns:r="{R}"><p:sldIdLst><p:sldId id="256" r:id="rId1"/></p:sldIdLst></p:presentation>"#
            ),
        ),
        (
            "ppt/_rels/presentation.xml.rels",
            r#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide" Target="slides/slide1.xml"/></Relationships>"#,
        ),
        (
            "ppt/slides/slide1.xml",
            &format!(
                r#"<p:sld xmlns:a="{A}" xmlns:p="{P}"><p:cSld><p:spTree><p:sp><p:nvSpPr><p:cNvPr id="2" name="Text"/><p:cNvSpPr/><p:nvPr/></p:nvSpPr><p:txBody><a:bodyPr/><a:p>{paragraph}</a:p></p:txBody></p:sp></p:spTree></p:cSld></p:sld>"#
            ),
        ),
    ])
}

fn a_run(text: &str, baseline: Option<&str>) -> String {
    let attr = baseline.map(|b| format!(r#" baseline="{b}""#)).unwrap_or_default();
    format!(r#"<a:r><a:rPr lang="en-US"{attr}/><a:t>{text}</a:t></a:r>"#)
}

#[test]
fn pptx_baseline_offset() {
    let p = [
        a_run("Mass 10", None),
        a_run("8", Some("30000")),
        a_run(" M", None),
        a_run("sun", Some("-25000")),
        a_run(", water is H", Some("0")),
        a_run("2", Some("-25%")),
        a_run("O.", None),
    ]
    .concat();
    let md = to_markdown_bytes(&pptx(&p), Format::Pptx).unwrap();
    assert_eq!(md.trim_end(), EXPECTED, "{md}");
}

fn odt(spans: &str) -> Vec<u8> {
    let content = format!(
        r#"<?xml version="1.0"?><office:document-content
        xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"
        xmlns:style="urn:oasis:names:tc:opendocument:xmlns:style:1.0"
        xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0"
        xmlns:fo="urn:oasis:names:tc:opendocument:xmlns:xsl-fo-compatible:1.0">
        <office:automatic-styles>
          <style:style style:name="Up" style:family="text"><style:text-properties style:text-position="super 58%"/></style:style>
          <style:style style:name="Down" style:family="text"><style:text-properties style:text-position="-33% 58%"/></style:style>
          <style:style style:name="BareSuper" style:family="text"><style:text-properties style:text-position="super"/></style:style>
          <style:style style:name="BareSub" style:family="text"><style:text-properties style:text-position="sub"/></style:style>
          <style:style style:name="Level" style:family="text" style:parent-style-name="Up"><style:text-properties style:text-position="0% 100%"/></style:style>
        </office:automatic-styles>
        <office:body><office:text><text:p>{spans}</text:p></office:text></office:body>
        </office:document-content>"#
    );
    zip(&[("mimetype", "application/vnd.oasis.opendocument.text"), ("content.xml", &content)])
}

#[test]
fn odt_text_position() {
    let md = to_markdown_bytes(
        &odt(r#"Mass 10<text:span text:style-name="Up">8</text:span> M<text:span text:style-name="Down">sun</text:span>, water is H<text:span text:style-name="Down">2</text:span>O."#),
        Format::Odt,
    )
    .unwrap();
    assert_eq!(md.trim_end(), EXPECTED);
}

#[test]
fn odt_bare_keywords_and_an_explicit_baseline_under_a_raised_parent() {
    let md = to_markdown_bytes(
        &odt(r#"a<text:span text:style-name="BareSuper">2</text:span> b<text:span text:style-name="BareSub">3</text:span> c<text:span text:style-name="Level">4</text:span>"#),
        Format::Odt,
    )
    .unwrap();
    assert_eq!(md.trim_end(), "a<sup>2</sup> b<sub>3</sub> c4");
}
