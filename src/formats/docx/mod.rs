//! OOXML WordprocessingML (.docx / .docm).
//!
//! Resolution pipeline: package parts -> style/numbering models ->
//! spec-order property resolution -> document model.

mod content;
mod numbering;
mod styles;

use crate::error::ConvertError;
use crate::model::{Document, Note, NoteKind};
use crate::package::Package;
use crate::package::relationships::{Relationships, read_rels, rel_type, rels_part_for};
use crate::package::xml::ns;
use crate::shared::assets::AssetSink;
use content::{Ctx, MathCache};
use numbering::Counters;
use std::cell::RefCell;

pub fn parse(bytes: &[u8]) -> Result<Document, ConvertError> {
    let pkg = match Package::open(bytes) {
        Ok(p) => p,
        Err(e) => return Err(crate::package::archive::probe_ole(bytes).unwrap_or(e)),
    };
    let pkg = RefCell::new(pkg);

    // OPC part discovery: the main part comes from the package-level
    // officeDocument relationship; its own parts (styles, numbering, notes)
    // from the main part's typed relationships. Conventional paths are the
    // fallback for packages with missing or unusable rels.
    let root_rels = read_rels(&mut pkg.borrow_mut(), "_rels/.rels")?;
    let main_part = root_rels
        .first_of_type(rel_type::OFFICE_DOCUMENT)
        .and_then(|rel| crate::package::path::resolve("", &rel.target).ok())
        .map(|t| t.path)
        .unwrap_or_else(|| "word/document.xml".to_string());
    let doc_rels = read_rels(&mut pkg.borrow_mut(), &rels_part_for(&main_part))?;

    let styles_part = typed_part_path(&doc_rels, &main_part, rel_type::STYLES, "styles.xml");
    let styles_tree = pkg.borrow_mut().optional_xml_part(&styles_part)?;
    let styles =
        styles::Styles::parse_opt(styles_tree.as_ref().and_then(|t| t.find(ns::W, "styles")));

    let numbering_part =
        typed_part_path(&doc_rels, &main_part, rel_type::NUMBERING, "numbering.xml");
    let numbering_tree = pkg.borrow_mut().optional_xml_part(&numbering_part)?;
    let numbering = match numbering_tree.as_ref().and_then(|t| t.find(ns::W, "numbering")) {
        Some(root) => numbering::parse(root, &|style_id| styles.direct_num_id(style_id))?,
        None => Default::default(),
    };

    let doc_tree = pkg.borrow_mut().required_xml_part(&main_part)?;
    let body = doc_tree
        .find(ns::W, "document")
        .and_then(|d| d.find(ns::W, "body"))
        .ok_or_else(|| ConvertError::malformed_part(main_part.clone(), "no document body"))?;

    let counters = RefCell::new(Counters::default());
    let assets = RefCell::new(AssetSink::new());
    let math_cache = RefCell::new(MathCache::default());

    let footnotes_part =
        typed_part_path(&doc_rels, &main_part, rel_type::FOOTNOTES, "footnotes.xml");
    let endnotes_part = typed_part_path(&doc_rels, &main_part, rel_type::ENDNOTES, "endnotes.xml");

    let ctx = Ctx {
        pkg: &pkg,
        rels: doc_rels,
        base_part: main_part,
        styles: &styles,
        numbering: &numbering,
        counters: &counters,
        assets: &assets,
        math_cache: &math_cache,
    };
    let blocks = content::parse_blocks(body, &ctx)?;

    let mut notes = Vec::new();
    for (part, root_name, elem_name, prefix, kind) in [
        (footnotes_part, "footnotes", "footnote", "fn", NoteKind::Footnote),
        (endnotes_part, "endnotes", "endnote", "en", NoteKind::Endnote),
    ] {
        let Some(tree) = pkg.borrow_mut().optional_xml_part(&part)? else {
            continue;
        };
        let Some(root) = tree.find(ns::W, root_name) else {
            continue;
        };
        let note_rels = read_rels(&mut pkg.borrow_mut(), &rels_part_for(&part))?;
        let note_ctx = ctx.for_part(note_rels, part);
        for note in root.find_all(ns::W, elem_name) {
            if matches!(
                note.attr(ns::W, "type"),
                Some("separator") | Some("continuationSeparator") | Some("continuationNotice")
            ) {
                continue;
            }
            let Some(id) = note.attr(ns::W, "id") else { continue };
            notes.push(Note {
                id: format!("{prefix}{id}"),
                kind,
                blocks: content::parse_blocks(note, &note_ctx)?,
            });
        }
    }

    let assets = std::mem::take(&mut assets.borrow_mut().assets);
    Ok(Document { blocks, notes, assets })
}

/// Path of a typed related part, resolved against the main part; falls back
/// to the conventional sibling name when the relationship is absent.
fn typed_part_path(rels: &Relationships, base: &str, rel_type: &str, fallback: &str) -> String {
    let reference = rels.first_of_type(rel_type).map(|rel| rel.target.as_str()).unwrap_or(fallback);
    match crate::package::path::resolve(base, reference) {
        Ok(target) => target.path,
        Err(e) => {
            log::warn!("skipping unresolvable related-part target {reference:?}: {e}");
            crate::package::path::resolve(base, fallback)
                .map(|t| t.path)
                .unwrap_or_else(|_| fallback.to_string())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Block, ImageSource, Inline};
    use std::io::{Cursor, Write};

    fn docx_bin_parts(parts: &[(&str, &[u8])]) -> Vec<u8> {
        let mut w = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let opts = zip::write::SimpleFileOptions::default();
        for (name, body) in parts {
            w.start_file(*name, opts).unwrap();
            w.write_all(body).unwrap();
        }
        w.finish().unwrap().into_inner()
    }

    fn docx_parts(parts: &[(&str, &str)]) -> Vec<u8> {
        let bin: Vec<(&str, &[u8])> = parts.iter().map(|(n, b)| (*n, b.as_bytes())).collect();
        docx_bin_parts(&bin)
    }

    fn docx(document: &str, rels: &str) -> Vec<u8> {
        docx_parts(&[("word/document.xml", document), ("word/_rels/document.xml.rels", rels)])
    }

    const W: &str = r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main""#;

    fn find_image(blocks: &[Block]) -> Option<&Inline> {
        blocks.iter().find_map(|b| match b {
            Block::Paragraph(inlines) => inlines.iter().find(|i| matches!(i, Inline::Image { .. })),
            _ => None,
        })
    }

    #[test]
    fn linked_image_relationship_becomes_an_external_source() {
        // M9: `r:link` with an external-mode relationship must carry the URL
        // instead of failing the internal-part loader.
        let document = r#"<w:document
            xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"
            xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"
            xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main">
            <w:body><w:p><w:r><w:drawing>
                <a:blip r:link="rId9"/>
            </w:drawing></w:r></w:p></w:body></w:document>"#;
        let rels = r#"<Relationships
            xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
            <Relationship Id="rId9"
                Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image"
                Target="https://e.com/pic.png" TargetMode="External"/>
            </Relationships>"#;
        let doc = parse(&docx(document, rels)).unwrap();
        let image = find_image(&doc.blocks).expect("image inline");
        let Inline::Image { source, .. } = image else { unreachable!() };
        assert_eq!(*source, ImageSource::External("https://e.com/pic.png".into()));
        assert!(doc.assets.is_empty(), "external images are not retained as assets");
    }

    fn numbering_with_start(start: &str) -> String {
        format!(
            r#"<w:numbering {W}>
            <w:abstractNum w:abstractNumId="0"><w:lvl w:ilvl="0">
                <w:numFmt w:val="decimal"/><w:start w:val="{start}"/>
            </w:lvl></w:abstractNum>
            <w:num w:numId="1"><w:abstractNumId w:val="0"/></w:num>
            </w:numbering>"#
        )
    }

    fn numbered_paragraphs() -> String {
        let para = r#"<w:p><w:pPr><w:numPr><w:ilvl w:val="0"/><w:numId w:val="1"/></w:numPr></w:pPr>
            <w:r><w:t>item</w:t></w:r></w:p>"#;
        format!(r#"<w:document {W}><w:body>{para}{para}</w:body></w:document>"#)
    }

    #[test]
    fn huge_numbering_start_values_cannot_overflow() {
        // H2: w:start is ST_DecimalNumber (xsd:int); out-of-range values are
        // clamped so document-order increments can never overflow.
        for start in ["18446744073709551615", "-5", "2147483647"] {
            let bytes = docx_parts(&[
                ("word/document.xml", &numbered_paragraphs()),
                ("word/numbering.xml", &numbering_with_start(start)),
            ]);
            let doc = parse(&bytes).expect(start);
            assert!(!doc.blocks.is_empty());
        }
    }

    #[test]
    fn partial_num_pr_inherits_property_by_property() {
        // M1: a direct numPr carrying only ilvl merges with the style's
        // numId instead of suppressing numbering.
        let document = format!(
            r#"<w:document {W}><w:body>
            <w:p><w:pPr><w:pStyle w:val="Listy"/>
                <w:numPr><w:ilvl w:val="1"/></w:numPr></w:pPr>
                <w:r><w:t>second level</w:t></w:r></w:p>
            </w:body></w:document>"#
        );
        let styles = format!(
            r#"<w:styles {W}>
            <w:style w:type="paragraph" w:styleId="Listy">
                <w:pPr><w:numPr><w:numId w:val="1"/></w:numPr></w:pPr>
            </w:style></w:styles>"#
        );
        let numbering = format!(
            r#"<w:numbering {W}>
            <w:abstractNum w:abstractNumId="0">
                <w:lvl w:ilvl="0"><w:numFmt w:val="decimal"/><w:start w:val="1"/></w:lvl>
                <w:lvl w:ilvl="1"><w:numFmt w:val="lowerLetter"/><w:start w:val="1"/></w:lvl>
            </w:abstractNum>
            <w:num w:numId="1"><w:abstractNumId w:val="0"/></w:num>
            </w:numbering>"#
        );
        let bytes = docx_parts(&[
            ("word/document.xml", &document),
            ("word/styles.xml", &styles),
            ("word/numbering.xml", &numbering),
        ]);
        let doc = parse(&bytes).unwrap();
        let Some(Block::List(list)) = doc.blocks.first() else {
            panic!("expected a list, got {:?}", doc.blocks.first());
        };
        assert_eq!(
            list.marker,
            crate::model::MarkerKind::LowerAlpha,
            "level 1 of the style's numbering"
        );
    }

    #[test]
    fn unmarked_run_edge_whitespace_is_kept() {
        // Converters that never write xml:space carry inter-word spacing on
        // run edges; dropping it glues the words together.
        let document = format!(
            r#"<w:document {W}><w:body><w:p>
            <w:r><w:t>This</w:t></w:r>
            <w:r><w:t> by-law</w:t></w:r>
            <w:r><w:t> grants</w:t></w:r>
            </w:p></w:body></w:document>"#
        );
        let doc = parse(&docx_parts(&[("word/document.xml", &document)])).unwrap();
        let Some(Block::Paragraph(inlines)) = doc.blocks.first() else { panic!() };
        assert_eq!(crate::model::inlines_to_plain_text(inlines), "This by-law grants");
    }

    #[test]
    fn page_break_between_runs_keeps_the_word_boundary() {
        // A w:br is unrepresentable in Markdown whatever its type, but the
        // runs it separates must not merge into a word the document never
        // had. A break ending a paragraph still leaves no stray marker.
        let cases = [
            (
                r#"<w:p><w:r><w:t>Alfa</w:t><w:br w:type="page"/><w:t>Beta</w:t></w:r></w:p>"#,
                "Alfa\\\nBeta\n",
            ),
            (
                r#"<w:p><w:r><w:t>Alfa</w:t><w:br w:type="page"/></w:r></w:p>
                <w:p><w:r><w:t>Beta</w:t></w:r></w:p>"#,
                "Alfa\n\nBeta\n",
            ),
        ];
        for (body, expected) in cases {
            let document = format!(r#"<w:document {W}><w:body>{body}</w:body></w:document>"#);
            let bytes = docx_parts(&[("word/document.xml", &document)]);
            let markdown = crate::to_markdown_bytes(&bytes, crate::Format::Docx).unwrap();
            assert_eq!(markdown, expected, "body: {body}");
        }
    }

    #[test]
    fn numbered_heading_keeps_its_number() {
        // H1: a heading style with numbering shows its label and advances
        // the sequence.
        let document = format!(
            r#"<w:document {W}><w:body>
            <w:p><w:pPr><w:pStyle w:val="H1"/></w:pPr><w:r><w:t>Intro</w:t></w:r></w:p>
            <w:p><w:pPr><w:pStyle w:val="H1"/></w:pPr><w:r><w:t>Details</w:t></w:r></w:p>
            </w:body></w:document>"#
        );
        let styles = format!(
            r#"<w:styles {W}>
            <w:style w:type="paragraph" w:styleId="H1"><w:name w:val="heading 1"/>
                <w:pPr><w:numPr><w:numId w:val="1"/></w:numPr></w:pPr>
            </w:style></w:styles>"#
        );
        let numbering = format!(
            r#"<w:numbering {W}>
            <w:abstractNum w:abstractNumId="0">
                <w:lvl w:ilvl="0"><w:numFmt w:val="decimal"/><w:start w:val="1"/>
                    <w:lvlText w:val="%1."/><w:pStyle w:val="H1"/></w:lvl>
            </w:abstractNum>
            <w:num w:numId="1"><w:abstractNumId w:val="0"/></w:num>
            </w:numbering>"#
        );
        let bytes = docx_parts(&[
            ("word/document.xml", &document),
            ("word/styles.xml", &styles),
            ("word/numbering.xml", &numbering),
        ]);
        let doc = parse(&bytes).unwrap();
        let headings: Vec<String> = doc
            .blocks
            .iter()
            .filter_map(|b| match b {
                Block::Heading { content, .. } => {
                    Some(crate::model::inlines_to_plain_text(content))
                }
                _ => None,
            })
            .collect();
        assert_eq!(headings, vec!["1. Intro", "2. Details"]);
    }

    const MATH_NS: &str = concat!(
        r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" "#,
        r#"xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" "#,
        r#"xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" "#,
        r#"xmlns:v="urn:schemas-microsoft-com:vml" "#,
        r#"xmlns:o="urn:schemas-microsoft-com:office:office""#
    );

    fn mtef_char(typeface: i32, code: u16) -> Vec<u8> {
        let mut v = vec![2, 0, (typeface + 128) as u8];
        v.extend_from_slice(&code.to_le_bytes());
        v
    }

    fn mtef_line(items: &[Vec<u8>]) -> Vec<u8> {
        let mut v = vec![1, 0];
        for item in items {
            v.extend_from_slice(item);
        }
        v.push(0);
        v
    }

    fn mtef_tmpl(selector: u8, variation: u8, slots: &[Vec<u8>]) -> Vec<u8> {
        let mut v = vec![3, 0, selector, variation, 0];
        for slot in slots {
            v.extend_from_slice(slot);
        }
        v.push(0);
        v
    }

    fn mtef5(display: bool, body: &[u8]) -> Vec<u8> {
        let mut v = vec![5, 1, 0, 6, 8];
        v.extend_from_slice(b"DSMT6\0");
        v.push(if display { 0 } else { 1 });
        v.extend_from_slice(body);
        v.push(0);
        v
    }

    fn mtef5_emc2(display: bool) -> Vec<u8> {
        let sup_two = mtef_tmpl(28, 0, &[vec![1, 1], mtef_line(&[mtef_char(8, b'2' as u16)])]);
        let line = mtef_line(&[
            mtef_char(3, b'E' as u16),
            mtef_char(6, b'=' as u16),
            mtef_char(3, b'm' as u16),
            mtef_char(3, b'c' as u16),
            sup_two,
        ]);
        mtef5(display, &line)
    }

    fn mtef5_frac_ab(display: bool) -> Vec<u8> {
        let frac = mtef_tmpl(
            11,
            0,
            &[mtef_line(&[mtef_char(3, b'a' as u16)]), mtef_line(&[mtef_char(3, b'b' as u16)])],
        );
        mtef5(display, &mtef_line(&[frac]))
    }

    fn ole_equation(payload: &[u8]) -> Vec<u8> {
        let mut cur = Cursor::new(Vec::new());
        {
            let mut ole = cfb::CompoundFile::create(&mut cur).unwrap();
            let mut stream = ole.create_stream("Equation Native").unwrap();
            let mut hdr = [0u8; 28];
            hdr[0..2].copy_from_slice(&28u16.to_le_bytes());
            hdr[2..6].copy_from_slice(&0x0002_0000u32.to_le_bytes());
            hdr[8..12].copy_from_slice(&(payload.len() as u32).to_le_bytes());
            stream.write_all(&hdr).unwrap();
            stream.write_all(payload).unwrap();
        }
        cur.into_inner()
    }

    fn apps_mfcc(payload: &[u8]) -> Vec<u8> {
        let mut c = Vec::new();
        c.extend_from_slice(b"AppsMFCC");
        c.extend_from_slice(&1u16.to_le_bytes());
        c.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        c.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        c.extend_from_slice(b"Design Science, Inc.\0");
        c.extend_from_slice(payload);
        c
    }

    fn legacy_mtef_comment(payload: &[u8]) -> Vec<u8> {
        let mut c = Vec::new();
        c.extend_from_slice(b"MathType");
        c.extend_from_slice(&0x5555u16.to_le_bytes());
        c.extend_from_slice(&(payload.len() as u16).to_le_bytes());
        c.extend_from_slice(payload);
        c
    }

    fn build_wmf(comment: Option<&[u8]>) -> Vec<u8> {
        let mut out = vec![0u8; 22];
        out[0..4].copy_from_slice(&0x9AC6_CDD7u32.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&9u16.to_le_bytes());
        out.extend_from_slice(&0x0300u16.to_le_bytes());
        out.extend_from_slice(&[0u8; 12]);
        if let Some(comment) = comment {
            let pad = comment.len() % 2;
            let words = ((10 + comment.len() + pad) / 2) as u32;
            out.extend_from_slice(&words.to_le_bytes());
            out.extend_from_slice(&0x0626u16.to_le_bytes());
            out.extend_from_slice(&0x000Fu16.to_le_bytes());
            out.extend_from_slice(&(comment.len() as u16).to_le_bytes());
            out.extend_from_slice(comment);
            if pad == 1 {
                out.push(0);
            }
        }
        out.extend_from_slice(&3u32.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out
    }

    fn build_emf(comment: Option<&[u8]>) -> Vec<u8> {
        let mut out = vec![0u8; 88];
        out[0..4].copy_from_slice(&1u32.to_le_bytes());
        out[4..8].copy_from_slice(&88u32.to_le_bytes());
        out[40..44].copy_from_slice(&0x464D_4520u32.to_le_bytes());
        if let Some(comment) = comment {
            let pad = (4 - (comment.len() % 4)) % 4;
            let rsize = (12 + comment.len() + pad) as u32;
            out.extend_from_slice(&0x0000_0046u32.to_le_bytes());
            out.extend_from_slice(&rsize.to_le_bytes());
            out.extend_from_slice(&(comment.len() as u32).to_le_bytes());
            out.extend_from_slice(comment);
            out.resize(out.len() + pad, 0);
        }
        out.extend_from_slice(&0x0000_000Eu32.to_le_bytes());
        out.extend_from_slice(&20u32.to_le_bytes());
        out.extend_from_slice(&[0u8; 12]);
        out
    }

    fn rels_xml(entries: &[(&str, &str, &str)]) -> String {
        let mut body = String::from(
            r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">"#,
        );
        for (id, ty, target) in entries {
            body.push_str(&format!(r#"<Relationship Id="{id}" Type="{ty}" Target="{target}"/>"#));
        }
        body.push_str("</Relationships>");
        body
    }

    const REL_OLE: &str =
        "http://schemas.openxmlformats.org/officeDocument/2006/relationships/oleObject";
    const REL_IMG: &str =
        "http://schemas.openxmlformats.org/officeDocument/2006/relationships/image";

    #[test]
    fn mathtype_inline_and_display_ole_equations_convert_without_retaining_assets() {
        let inline_ole = ole_equation(&mtef5_emc2(false));
        let display_ole = ole_equation(&mtef5_frac_ab(true));
        let plain_wmf = build_wmf(None);

        let document = format!(
            r#"<w:document {MATH_NS}><w:body>
            <w:p>
                <w:r><w:t xml:space="preserve">Einstein wrote </w:t></w:r>
                <w:r><w:object>
                    <v:shape id="s1"><v:imagedata r:id="rId10"/></v:shape>
                    <o:OLEObject Type="Embed" ProgID="Equation.DSMT4" ShapeID="s1" r:id="rId1"/>
                </w:object></w:r>
                <w:r><w:t xml:space="preserve"> inline.</w:t></w:r>
            </w:p>
            <w:p>
                <w:r><w:object>
                    <v:shape id="s2"><v:imagedata r:id="rId10"/></v:shape>
                    <o:OLEObject Type="Embed" ProgID="Equation.DSMT4" ShapeID="s2" r:id="rId2"/>
                </w:object></w:r>
            </w:p>
            <w:p>
                <w:r><w:t xml:space="preserve">Mid-sentence </w:t></w:r>
                <w:r><w:object>
                    <v:shape id="s3"><v:imagedata r:id="rId10"/></v:shape>
                    <o:OLEObject Type="Embed" ProgID="Equation.DSMT4" ShapeID="s3" r:id="rId2"/>
                </w:object></w:r>
                <w:r><w:t xml:space="preserve"> stays inline.</w:t></w:r>
            </w:p>
            </w:body></w:document>"#
        );
        let rels = rels_xml(&[
            ("rId1", REL_OLE, "embeddings/oleObject1.bin"),
            ("rId2", REL_OLE, "embeddings/oleObject2.bin"),
            ("rId10", REL_IMG, "media/preview.wmf"),
        ]);
        let bytes = docx_bin_parts(&[
            ("word/document.xml", document.as_bytes()),
            ("word/_rels/document.xml.rels", rels.as_bytes()),
            ("word/embeddings/oleObject1.bin", &inline_ole),
            ("word/embeddings/oleObject2.bin", &display_ole),
            ("word/media/preview.wmf", &plain_wmf),
        ]);

        let doc = parse(&bytes).unwrap();
        assert!(doc.assets.is_empty(), "decoded equations must not retain OLE or preview assets");
        assert!(matches!(&doc.blocks[0], Block::Paragraph(_)));
        assert!(matches!(&doc.blocks[1], Block::Math(tex) if tex == "\\frac{a}{b}"));
        assert!(matches!(&doc.blocks[2], Block::Paragraph(_)));

        let md = crate::to_markdown_bytes(&bytes, crate::Format::Docx).unwrap();
        assert_eq!(
            md,
            "Einstein wrote $E=mc^{2}$ inline.\n\n$$\n\\frac{a}{b}\n$$\n\nMid-sentence $\\frac{a}{b}$ stays inline.\n"
        );
    }

    #[test]
    fn mathtype_corrupt_or_missing_ole_falls_back_to_vml_wmf_preview() {
        let preview_wmf = build_wmf(Some(&apps_mfcc(&mtef5_emc2(true))));
        let document = format!(
            r#"<w:document {MATH_NS}><w:body>
            <w:p><w:r><w:object>
                <v:shape id="s1"><v:imagedata r:id="rId2"/></v:shape>
                <o:OLEObject Type="Embed" ProgID="Equation.DSMT4" ShapeID="s1" r:id="rId1"/>
            </w:object></w:r></w:p>
            <w:p><w:r><w:object>
                <v:shape id="s2"><v:imagedata r:id="rId2"/></v:shape>
                <o:OLEObject Type="Embed" ProgID="Equation.DSMT4" ShapeID="s2" r:id="rId99"/>
            </w:object></w:r></w:p>
            </w:body></w:document>"#
        );
        let rels = rels_xml(&[
            ("rId1", REL_OLE, "embeddings/broken.bin"),
            ("rId2", REL_IMG, "media/preview.wmf"),
        ]);
        let bytes = docx_bin_parts(&[
            ("word/document.xml", document.as_bytes()),
            ("word/_rels/document.xml.rels", rels.as_bytes()),
            ("word/embeddings/broken.bin", b"not-a-valid-cfb-stream"),
            ("word/media/preview.wmf", &preview_wmf),
        ]);

        let doc = parse(&bytes).unwrap();
        assert!(doc.assets.is_empty(), "recovered preview equations retain no assets");
        let math_blocks: Vec<&str> = doc
            .blocks
            .iter()
            .map(|b| match b {
                Block::Math(tex) => tex.as_str(),
                other => panic!("expected Block::Math, got {other:?}"),
            })
            .collect();
        assert_eq!(math_blocks, vec!["E=mc^{2}", "E=mc^{2}"]);
    }

    #[test]
    fn standalone_equation_metafiles_recover_latex_while_plain_metafiles_stay_images() {
        let legacy_wmf = build_wmf(Some(&legacy_mtef_comment(&mtef5_emc2(false))));
        let mathml = br#"<?xml version="1.0"?><math xmlns="http://www.w3.org/1998/Math/MathML" display="block"><mfrac><mi>x</mi><mi>y</mi></mfrac></math>"#;
        let mathml_emf = build_emf(Some(&apps_mfcc(mathml)));
        let plain_wmf = build_wmf(None);
        let plain_emf = build_emf(None);

        let document = format!(
            r#"<w:document {MATH_NS}><w:body>
            <w:p>
                <w:r><w:t xml:space="preserve">Legacy </w:t></w:r>
                <w:r><w:pict><v:shape><v:imagedata r:id="rId1"/></v:shape></w:pict></w:r>
                <w:r><w:t xml:space="preserve"> end.</w:t></w:r>
            </w:p>
            <w:p><w:r><w:drawing><a:blip r:embed="rId2"/></w:drawing></w:r></w:p>
            <w:p><w:r><w:pict><v:shape><v:imagedata r:id="rId3"/></v:shape></w:pict></w:r></w:p>
            <w:p><w:r><w:drawing><a:blip r:embed="rId4"/></w:drawing></w:r></w:p>
            </w:body></w:document>"#
        );
        let rels = rels_xml(&[
            ("rId1", REL_IMG, "media/legacy.wmf"),
            ("rId2", REL_IMG, "media/mathml.emf"),
            ("rId3", REL_IMG, "media/plain.wmf"),
            ("rId4", REL_IMG, "media/plain.emf"),
        ]);
        let bytes = docx_bin_parts(&[
            ("word/document.xml", document.as_bytes()),
            ("word/_rels/document.xml.rels", rels.as_bytes()),
            ("word/media/legacy.wmf", &legacy_wmf),
            ("word/media/mathml.emf", &mathml_emf),
            ("word/media/plain.wmf", &plain_wmf),
            ("word/media/plain.emf", &plain_emf),
        ]);

        let doc = parse(&bytes).unwrap();
        assert!(matches!(&doc.blocks[1], Block::Math(tex) if tex == "\\frac{x}{y}"));
        let md = crate::to_markdown_bytes(&bytes, crate::Format::Docx).unwrap();
        assert_eq!(md, "Legacy $E=mc^{2}$ end.\n\n$$\n\\frac{x}{y}\n$$\n");

        let media_types: Vec<&str> = doc.assets.iter().map(|a| a.media_type.as_str()).collect();
        assert_eq!(media_types, vec!["image/wmf", "image/emf"]);
        assert!(matches!(
            &doc.blocks[2],
            Block::Paragraph(inlines) if matches!(&inlines[..], [Inline::Image { source: ImageSource::Asset(_), .. }])
        ));
        assert!(matches!(
            &doc.blocks[3],
            Block::Paragraph(inlines) if matches!(&inlines[..], [Inline::Image { source: ImageSource::Asset(_), .. }])
        ));
    }

    #[test]
    fn unsupported_mtef3_and_non_equation_ole_degrade_and_retain_ole_asset() {
        let mtef3_ole = ole_equation(&[3, 1, 1, 3, 0, 1, 0, 0]);
        let plain_wmf = build_wmf(None);
        let disguised_wmf = build_wmf(Some(&apps_mfcc(&mtef5_emc2(false))));

        let document = format!(
            r#"<w:document {MATH_NS}><w:body>
            <w:p><w:r><w:object>
                <v:shape id="s1"><v:imagedata r:id="rId2"/></v:shape>
                <o:OLEObject Type="Embed" ProgID="Equation.3" ShapeID="s1" r:id="rId1"/>
            </w:object></w:r></w:p>
            <w:p><w:r><w:object>
                <v:shape id="s2"><v:imagedata r:id="rId4"/></v:shape>
                <o:OLEObject Type="Embed" ProgID="Excel.Sheet.8" ShapeID="s2" r:id="rId3"/>
            </w:object></w:r></w:p>
            <w:p><w:r><w:object>
                <v:shape id="s3"><v:imagedata r:id="rId6"/></v:shape>
                <o:OLEObject Type="Embed" ProgID="Excel.Sheet.12" ShapeID="s3" r:id="rId5"/>
            </w:object></w:r></w:p>
            </w:body></w:document>"#
        );
        let emf_formula = build_emf(Some(&apps_mfcc(&mtef5_emc2(false))));
        let rels = rels_xml(&[
            ("rId1", REL_OLE, "embeddings/eq3.bin"),
            ("rId2", REL_IMG, "media/plain.wmf"),
            ("rId3", REL_OLE, "embeddings/sheet8.bin"),
            ("rId4", REL_IMG, "media/preview.wmf"),
            ("rId5", REL_OLE, "embeddings/sheet12.bin"),
            ("rId6", REL_IMG, "media/preview.emf"),
        ]);
        let bytes = docx_bin_parts(&[
            ("word/document.xml", document.as_bytes()),
            ("word/_rels/document.xml.rels", rels.as_bytes()),
            ("word/embeddings/eq3.bin", &mtef3_ole),
            ("word/media/plain.wmf", &plain_wmf),
            ("word/embeddings/sheet8.bin", b"EXCEL-OLE-8"),
            ("word/media/preview.wmf", &disguised_wmf),
            ("word/embeddings/sheet12.bin", b"EXCEL-OLE-12"),
            ("word/media/preview.emf", &emf_formula),
        ]);

        let doc = parse(&bytes).unwrap();
        let md = crate::to_markdown_bytes(&bytes, crate::Format::Docx).unwrap();
        assert_eq!(
            md,
            "Embedded object: Equation.3\n\nEmbedded object: Excel.Sheet.8\n\nEmbedded object: Excel.Sheet.12\n"
        );
        let retained: Vec<(&str, &str)> =
            doc.assets.iter().map(|a| (a.origin_part.as_str(), a.media_type.as_str())).collect();
        assert_eq!(
            retained,
            vec![
                ("word/embeddings/eq3.bin", "application/vnd.ms-ole-object"),
                ("word/embeddings/sheet8.bin", "application/vnd.ms-ole-object"),
                ("word/embeddings/sheet12.bin", "application/vnd.ms-ole-object"),
            ]
        );
    }

    #[test]
    fn mathtype_ole_inside_footnote_resolves_through_footnote_rels() {
        let fn_ole = ole_equation(&mtef5_frac_ab(false));
        let document = format!(
            r#"<w:document {MATH_NS}><w:body>
            <w:p><w:r><w:t>Claim</w:t><w:footnoteReference w:id="1"/></w:r></w:p>
            </w:body></w:document>"#
        );
        let footnotes = format!(
            r#"<w:footnotes {MATH_NS}>
            <w:footnote w:id="1"><w:p>
                <w:r><w:t xml:space="preserve">Ratio </w:t></w:r>
                <w:r><w:object>
                    <o:OLEObject Type="Embed" ProgID="Equation.DSMT4" r:id="rId1"/>
                </w:object></w:r>
            </w:p></w:footnote>
            </w:footnotes>"#
        );
        let fn_rels = rels_xml(&[("rId1", REL_OLE, "embeddings/fnEq.bin")]);
        let bytes = docx_bin_parts(&[
            ("word/document.xml", document.as_bytes()),
            ("word/footnotes.xml", footnotes.as_bytes()),
            ("word/_rels/footnotes.xml.rels", fn_rels.as_bytes()),
            ("word/embeddings/fnEq.bin", &fn_ole),
        ]);

        let doc = parse(&bytes).unwrap();
        assert!(doc.assets.is_empty());
        assert_eq!(doc.notes.len(), 1);
        let [Block::Paragraph(inlines)] = &doc.notes[0].blocks[..] else {
            panic!("expected one paragraph in footnote, got {:?}", doc.notes[0].blocks);
        };
        assert!(matches!(
            &inlines[..],
            [Inline::Text { text, .. }, Inline::Math(tex)]
                if text == "Ratio " && tex == "\\frac{a}{b}"
        ));
    }

    #[test]
    fn display_mathtype_stays_inline_inside_headings_and_list_items() {
        let display_ole = ole_equation(&mtef5_emc2(true));
        let document = format!(
            r#"<w:document {MATH_NS}><w:body>
            <w:p><w:pPr><w:outlineLvl w:val="0"/></w:pPr>
                <w:r><w:object><o:OLEObject Type="Embed" ProgID="Equation.DSMT4" r:id="rId1"/></w:object></w:r>
            </w:p>
            <w:p><w:pPr><w:numPr><w:ilvl w:val="0"/><w:numId w:val="1"/></w:numPr></w:pPr>
                <w:r><w:object><o:OLEObject Type="Embed" ProgID="Equation.DSMT4" r:id="rId1"/></w:object></w:r>
            </w:p>
            </w:body></w:document>"#
        );
        let numbering = numbering_with_start("1");
        let rels = rels_xml(&[("rId1", REL_OLE, "embeddings/eq.bin")]);
        let bytes = docx_bin_parts(&[
            ("word/document.xml", document.as_bytes()),
            ("word/_rels/document.xml.rels", rels.as_bytes()),
            ("word/numbering.xml", numbering.as_bytes()),
            ("word/embeddings/eq.bin", &display_ole),
        ]);

        let doc = parse(&bytes).unwrap();
        assert!(matches!(
            &doc.blocks[0],
            Block::Heading { level: 1, content, .. }
                if matches!(&content[..], [Inline::Math(tex)] if tex == "E=mc^{2}")
        ));
        assert!(matches!(
            &doc.blocks[1],
            Block::List(list)
                if matches!(
                    &list.items[0].blocks[..],
                    [Block::Paragraph(inlines)]
                        if matches!(&inlines[..], [Inline::Math(tex)] if tex == "E=mc^{2}")
                )
        ));
    }

    #[test]
    fn display_mathtype_does_not_promote_inline_omml_or_inline_mathtype_siblings() {
        let display_wmf = build_wmf(Some(&apps_mfcc(&mtef5_frac_ab(true))));
        let inline_ole = ole_equation(&mtef5_emc2(false));
        let document = format!(
            r#"<w:document {MATH_NS} xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math"><w:body>
            <w:p>
                <w:r><w:drawing><a:blip r:embed="rId1"/></w:drawing></w:r>
                <m:oMathPara><m:oMath><m:r><m:t>z</m:t></m:r></m:oMath></m:oMathPara>
                <m:oMath><m:r><m:t>y</m:t></m:r></m:oMath>
            </w:p>
            <w:p>
                <w:r><w:drawing><a:blip r:embed="rId1"/></w:drawing></w:r>
                <w:r><w:br/></w:r>
                <w:r><w:object><o:OLEObject Type="Embed" ProgID="Equation.DSMT4" r:id="rId2"/></w:object></w:r>
            </w:p>
            </w:body></w:document>"#
        );
        let rels = rels_xml(&[
            ("rId1", REL_IMG, "media/display.wmf"),
            ("rId2", REL_OLE, "embeddings/inline.bin"),
        ]);
        let bytes = docx_bin_parts(&[
            ("word/document.xml", document.as_bytes()),
            ("word/_rels/document.xml.rels", rels.as_bytes()),
            ("word/media/display.wmf", &display_wmf),
            ("word/embeddings/inline.bin", &inline_ole),
        ]);

        let doc = parse(&bytes).unwrap();
        assert_eq!(doc.blocks.len(), 5);
        assert!(matches!(&doc.blocks[0], Block::Math(t) if t == "\\frac{a}{b}"));
        assert!(matches!(&doc.blocks[1], Block::Math(t) if t == "z"));
        assert!(matches!(
            &doc.blocks[2],
            Block::Paragraph(inlines) if matches!(&inlines[..], [Inline::Math(t)] if t == "y")
        ));
        assert!(matches!(&doc.blocks[3], Block::Math(t) if t == "\\frac{a}{b}"));
        assert!(matches!(
            &doc.blocks[4],
            Block::Paragraph(inlines) if matches!(&inlines[..], [Inline::Math(t)] if t == "E=mc^{2}")
        ));
    }

    #[test]
    fn repeated_plain_emf_across_body_and_footnote_dedupes_assets() {
        let plain_emf = build_emf(None);
        let document = format!(
            r#"<w:document {MATH_NS}><w:body>
            <w:p><w:r><w:drawing><a:blip r:embed="rId1"/></w:drawing></w:r></w:p>
            <w:p><w:r><w:drawing><a:blip r:embed="rId1"/></w:drawing><w:footnoteReference w:id="1"/></w:r></w:p>
            </w:body></w:document>"#
        );
        let footnotes = format!(
            r#"<w:footnotes {MATH_NS}>
            <w:footnote w:id="1"><w:p><w:r><w:drawing><a:blip r:embed="rId2"/></w:drawing></w:r></w:p></w:footnote>
            </w:footnotes>"#
        );
        let doc_rels = rels_xml(&[("rId1", REL_IMG, "media/shared.emf")]);
        let fn_rels = rels_xml(&[("rId2", REL_IMG, "media/shared.emf")]);
        let bytes = docx_bin_parts(&[
            ("word/document.xml", document.as_bytes()),
            ("word/_rels/document.xml.rels", doc_rels.as_bytes()),
            ("word/footnotes.xml", footnotes.as_bytes()),
            ("word/_rels/footnotes.xml.rels", fn_rels.as_bytes()),
            ("word/media/shared.emf", &plain_emf),
        ]);

        let doc = parse(&bytes).unwrap();
        assert_eq!(doc.assets.len(), 1);
        assert_eq!(doc.assets[0].origin_part, "word/media/shared.emf");
    }

    #[test]
    fn quote_styled_display_mathtype_stays_block_math_inside_blockquote() {
        let display_ole = ole_equation(&mtef5_emc2(true));
        let styles = r#"<w:styles xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
            <w:style w:type="paragraph" w:styleId="Quote">
                <w:name w:val="Quote"/>
            </w:style>
            <w:style w:type="paragraph" w:styleId="Code">
                <w:name w:val="Source Code"/>
            </w:style>
        </w:styles>"#;
        let document = format!(
            r#"<w:document {MATH_NS}><w:body>
            <w:p><w:pPr><w:pStyle w:val="Quote"/></w:pPr>
                <w:r><w:t>Intro</w:t></w:r>
            </w:p>
            <w:p><w:pPr><w:pStyle w:val="Quote"/></w:pPr>
                <w:r><w:object><o:OLEObject Type="Embed" ProgID="Equation.DSMT4" r:id="rId1"/></w:object></w:r>
            </w:p>
            <w:p><w:pPr><w:pStyle w:val="Quote"/></w:pPr>
                <w:r><w:t>See </w:t></w:r>
                <w:r><w:object><o:OLEObject Type="Embed" ProgID="Equation.DSMT4" r:id="rId1"/></w:object></w:r>
            </w:p>
            <w:p><w:pPr><w:pStyle w:val="Code"/></w:pPr>
                <w:r><w:object><o:OLEObject Type="Embed" ProgID="Equation.DSMT4" r:id="rId1"/></w:object></w:r>
            </w:p>
            </w:body></w:document>"#
        );
        let rels = rels_xml(&[("rId1", REL_OLE, "embeddings/eq.bin")]);
        let bytes = docx_bin_parts(&[
            ("word/document.xml", document.as_bytes()),
            ("word/_rels/document.xml.rels", rels.as_bytes()),
            ("word/styles.xml", styles.as_bytes()),
            ("word/embeddings/eq.bin", &display_ole),
        ]);

        let doc = parse(&bytes).unwrap();
        assert_eq!(doc.blocks.len(), 2, "{:?}", doc.blocks);
        let Block::BlockQuote(inner) = &doc.blocks[0] else {
            panic!("expected BlockQuote, got {:?}", doc.blocks[0]);
        };
        assert_eq!(inner.len(), 3, "{inner:?}");
        assert!(matches!(
            &inner[0],
            Block::Paragraph(inlines) if matches!(&inlines[..], [Inline::Text { text, .. }] if text == "Intro")
        ));
        assert!(matches!(&inner[1], Block::Math(tex) if tex == "E=mc^{2}"));
        assert!(matches!(
            &inner[2],
            Block::Paragraph(inlines)
                if matches!(&inlines[..], [Inline::Text { text, .. }, Inline::Math(tex)] if text == "See " && tex == "E=mc^{2}")
        ));
        assert!(matches!(&doc.blocks[1], Block::CodeBlock { text, .. } if text == "E=mc^{2}"));

        let md = crate::render::markdown::document_to_markdown(&doc);
        assert!(md.contains("> Intro\n>\n> $$\n> E=mc^{2}\n> $$\n>\n> See $E=mc^{2}$"), "{md}");
    }
}
