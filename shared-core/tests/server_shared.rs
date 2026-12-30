use std::sync::Arc;

use loro::{
    Container, ExportMode, LoroDoc, LoroMap, LoroMovableList, LoroText, ValueOrContainer,
    loro_value,
};
use shared_core::{
    AssetHash, ContentDigest, DEFAULT_PART_SIZE, Error, HiddenRef, InkPoint, MediaType, NoteDoc,
    NoteReplica, PageKind, PdfSource, Pen, Points, PurgeMember, Result, Rotation, UploadLayout,
    Uuid, WireVersion, WorkspaceEntryKind, WorkspaceReplica, inspect_asset, inspect_asset_shared,
    inspect_image, inspect_pdf, version_leq,
};

/// Build a syntactically valid PDF with exact byte-accurate `xref` and `startxref` offsets.
fn assemble_pdf(objects: &[String], trailer_extra: &str) -> Vec<u8> {
    let mut pdf = b"%PDF-1.7\n%\xe2\xe3\xcf\xd3\n".to_vec();
    let mut offsets = Vec::with_capacity(objects.len() + 1);
    offsets.push(0usize);
    for (idx, body) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        let obj_num = idx + 1;
        pdf.extend_from_slice(format!("{obj_num} 0 obj\n{body}\nendobj\n").as_bytes());
    }
    let xref_offset = pdf.len();
    pdf.extend_from_slice(format!("xref\n0 {}\n", offsets.len()).as_bytes());
    pdf.extend_from_slice(b"0000000000 65535 f \n");
    for &off in &offsets[1..] {
        pdf.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R {trailer_extra} >>\nstartxref\n{xref_offset}\n%%EOF\n",
            offsets.len()
        )
        .as_bytes(),
    );
    pdf
}

#[test]
fn protocol_hashes_content_digest_version_vectors_and_part_layout() -> Result<()> {
    let payload = b"NaiNote lecture handout";
    let hash = AssetHash::digest(payload);
    assert_eq!(AssetHash::parse(&hash.to_hex())?, hash);
    assert!(AssetHash::parse(&hash.to_hex().to_uppercase()).is_err());
    assert!(AssetHash::parse("abcd").is_err());

    let digest = ContentDigest::of(payload);
    let header = digest.to_header_value();
    assert!(header.starts_with("sha-256=:"));
    assert_eq!(ContentDigest::verify_header(&header, payload)?, hash);
    assert_eq!(
        ContentDigest::verify_header(&format!("sha-512=:AAAA:, {header}"), payload)?,
        hash
    );
    assert!(ContentDigest::verify_header(&header, b"tampered").is_err());
    assert!(ContentDigest::parse_header(&format!("{header}, {header}")).is_err());

    let v1: WireVersion = serde_json::from_str(r#"{"37":"5","21":"10","99":"0"}"#).unwrap();
    let v2: WireVersion = serde_json::from_str(r#"{"21":"10","37":"5"}"#).unwrap();
    assert_eq!(v1, v2);
    assert_eq!(v1.to_json_string()?, r#"{"21":"10","37":"5"}"#);
    assert_eq!(WireVersion::from_json_str(&v1.to_json_string()?)?, v1);
    assert!(serde_json::from_str::<WireVersion>(r#"{"21":"1","21":"2"}"#).is_err());
    assert!(serde_json::from_str::<WireVersion>(r#"{"01":"2"}"#).is_err());
    assert!(serde_json::from_str::<WireVersion>(r#"{"21":"-1"}"#).is_err());
    assert!(serde_json::from_str::<WireVersion>(&format!(r#"{{"{}":"1"}}"#, u64::MAX)).is_err());

    let sub: WireVersion = serde_json::from_str(r#"{"21":"7"}"#).unwrap();
    assert!(version_leq(&sub.to_vv(), &v1.to_vv()));
    assert!(!version_leq(&v1.to_vv(), &sub.to_vv()));

    let layout = UploadLayout::new(MediaType::Pdf, 18 * 1024 * 1024, DEFAULT_PART_SIZE)?;
    assert_eq!(layout.part_count(), 3);
    assert_eq!(layout.part_bounds(1)?, (0, 8 * 1024 * 1024));
    assert_eq!(layout.part_bounds(2)?, (8 * 1024 * 1024, 8 * 1024 * 1024));
    assert_eq!(layout.part_bounds(3)?, (16 * 1024 * 1024, 2 * 1024 * 1024));
    assert!(layout.part_bounds(0).is_err());
    assert!(layout.part_bounds(4).is_err());
    assert!(matches!(
        UploadLayout::new(MediaType::Png, 21 * 1024 * 1024, DEFAULT_PART_SIZE),
        Err(Error::FileTooLarge { .. })
    ));
    Ok(())
}

#[test]
fn media_inspector_handles_large_xref_pdfs_large_webps_and_strict_geometry_guards() -> Result<()> {
    let ref_pdf = std::fs::read("../docs/assets/pdf_reference.pdf").unwrap();
    let ref_hash = AssetHash::digest(&ref_pdf);
    let ref_pages = inspect_pdf(ref_hash, &ref_pdf)?;
    assert_eq!(ref_pages.len(), 2);
    assert_eq!(ref_pages[0].view_box(), [10.0, 20.0, 610.0, 820.0]);
    assert_eq!(ref_pages[0].rotation, Rotation::Deg90);
    assert_eq!(ref_pages[1].view_box(), [0.0, 0.0, 800.0, 600.0]);
    assert_eq!(ref_pages[1].rotation, Rotation::Deg0);

    let reader_pdf = std::fs::read("../tests/fixtures/v2/reader/reader.pdf").unwrap();
    let reader_hash = AssetHash::digest(&reader_pdf);
    assert_eq!(
        reader_hash.to_hex(),
        "d768f0a41f48fc58c0c1b84ef333b99b558cc6d187c7265f7b34f53fd8b7e835"
    );
    let pages = inspect_pdf(reader_hash, &reader_pdf)?;
    assert_eq!(pages.len(), 4);
    assert_eq!(pages[0].rotation, Rotation::Deg0);
    assert_eq!(pages[1].view_box(), [32.0, 44.0, 592.0, 800.0]);
    assert_eq!(pages[1].rotation, Rotation::Deg90);
    assert_eq!(pages[2].view_box(), [54.0, 62.0, 606.0, 782.0]);
    assert_eq!(pages[2].rotation, Rotation::Deg180);
    assert_eq!(pages[3].view_box(), [40.0, 26.0, 570.0, 818.0]);
    assert_eq!(pages[3].rotation, Rotation::Deg270);

    // 1. Regression test: 6,600-page PDF whose classic xref table exceeds 128 KiB.
    let page_count = 6_600usize;
    let mut big_objs = Vec::with_capacity(page_count + 2);
    big_objs.push("<< /Type /Catalog /Pages 2 0 R >>".to_owned());
    let kids: String = (0..page_count)
        .map(|i| format!("{} 0 R", i + 3))
        .collect::<Vec<_>>()
        .join(" ");
    big_objs.push(format!(
        "<< /Type /Pages /Count {page_count} /MediaBox [0 0 595 842] /Kids [ {kids} ] >>"
    ));
    for _ in 0..page_count {
        big_objs.push("<< /Type /Page /Parent 2 0 R >>".to_owned());
    }
    let big_pdf = assemble_pdf(&big_objs, "");
    let big_pages = inspect_pdf(AssetHash::digest(&big_pdf), &big_pdf)?;
    assert_eq!(big_pages.len(), page_count);
    assert_eq!(big_pages[6_599].view_box(), [0.0, 0.0, 595.0, 842.0]);

    // 2. Regression test: syntactically valid encrypted PDF must report `Invalid("encrypted PDF")`.
    let enc_objs = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        "<< /Type /Pages /Count 1 /Kids [ 3 0 R ] >>".to_owned(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] >>".to_owned(),
        format!(
            "<< /Filter /Standard /V 2 /R 3 /Length 128 /P -4 /O <{}> /U <{}> >>",
            "11".repeat(32),
            "22".repeat(32)
        ),
    ];
    let encrypted_pdf = assemble_pdf(
        &enc_objs,
        "/Encrypt 4 0 R /ID [<0123456789abcdef0123456789abcdef> <0123456789abcdef0123456789abcdef>]",
    );
    assert!(matches!(
        inspect_pdf(AssetHash::digest(&encrypted_pdf), &encrypted_pdf),
        Err(Error::Invalid("encrypted PDF"))
    ));

    // 3. Strict NaiNote PDF geometry checks (must not silently fall back to A4 or 0-deg rotation).
    let missing_mediabox = assemble_pdf(
        &[
            "<< /Type /Catalog /Pages 2 0 R >>".into(),
            "<< /Type /Pages /Count 1 /Kids [ 3 0 R ] >>".into(),
            "<< /Type /Page /Parent 2 0 R >>".into(),
        ],
        "",
    );
    assert!(inspect_pdf(ref_hash, &missing_mediabox).is_err());

    let bad_rotation = assemble_pdf(
        &[
            "<< /Type /Catalog /Pages 2 0 R >>".into(),
            "<< /Type /Pages /Count 1 /Kids [ 3 0 R ] >>".into(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 600 800] /Rotate 45 >>".into(),
        ],
        "",
    );
    assert!(inspect_pdf(ref_hash, &bad_rotation).is_err());

    let cyclic_pages = assemble_pdf(
        &[
            "<< /Type /Catalog /Pages 2 0 R >>".into(),
            "<< /Type /Pages /Count 1 /MediaBox [0 0 600 800] /Kids [ 2 0 R ] >>".into(),
        ],
        "",
    );
    assert!(inspect_pdf(ref_hash, &cyclic_pages).is_err());

    // 4. Genuine Pillow-verified PNG, >1.2 MiB WebP, and >350 KiB ICC-metadata JPEG fixtures,
    //    plus zero-copy `inspect_asset_shared` and structural corruption rejection.
    let png = std::fs::read("../tests/fixtures/media/sample_64x48.png").unwrap();
    assert_eq!(inspect_image(&png)?, (MediaType::Png, 64, 48));
    assert!(inspect_asset(MediaType::Pdf, AssetHash::digest(&png), &png).is_err());

    // Keep the IHDR and IEND chunks from the fixture but remove all image data.
    let shell_png = [&png[..33], &png[png.len() - 12..]].concat();
    assert!(inspect_image(&shell_png).is_err());

    let large_webp = std::fs::read("../tests/fixtures/media/large_640x640.webp").unwrap();
    assert!(large_webp.len() > 262_144);
    let webp_hash = AssetHash::digest(&large_webp);
    let webp_meta = inspect_asset_shared(MediaType::Webp, webp_hash, Arc::new(large_webp.clone()))?;
    assert_eq!(webp_meta.dimensions(), Some((640, 640)));

    let mut tampered_webp = large_webp;
    tampered_webp.push(0);
    assert!(inspect_image(&tampered_webp).is_err());

    // JPEG with >330 KiB multi-chunk APP2 ICC_PROFILE preceding SOF0 (>256 KiB header prefix!).
    let large_icc_jpg = std::fs::read("../tests/fixtures/media/large_meta_320x240.jpg").unwrap();
    assert!(large_icc_jpg.len() > 262_144);
    let jpg_meta = inspect_asset_shared(
        MediaType::Jpeg,
        AssetHash::digest(&large_icc_jpg),
        Arc::new(large_icc_jpg),
    )?;
    assert_eq!(jpg_meta.dimensions(), Some((320, 240)));

    let pdf_shared_meta = inspect_asset_shared(MediaType::Pdf, ref_hash, Arc::new(ref_pdf))?;
    assert_eq!(pdf_shared_meta.page_count(), Some(2));
    Ok(())
}

#[test]
fn legacy_eab0230_snapshot_and_blank_templates_remain_readable() -> Result<()> {
    // 1. Open genuine binary snapshot exported by commit `eab0230`.
    let legacy_bytes = std::fs::read("../tests/fixtures/legacy_eab0230_note.loro").unwrap();
    let opened = NoteDoc::from_snapshot(&legacy_bytes)?;
    assert_eq!(opened.view()?.pages.len(), 1);
    assert_eq!(opened.view()?.pages[0].strokes.len(), 1);

    // Newly created notes emit `0xffdddddd` so old `eab0230` clients can open them too,
    // while `0xffe0e0e0` blank templates also remain readable in `NoteDoc`.
    let fresh = NoteDoc::new()?;
    let raw_fresh = LoroDoc::from_snapshot(&fresh.snapshot()?)?;
    assert_eq!(
        raw_fresh.get_map("meta").get_value()["defaultTemplate"]["lineColor"],
        loro_value!(0xffdd_ddddu32)
    );

    let e0_doc = LoroDoc::from_snapshot(&fresh.snapshot()?)?;
    e0_doc.get_map("meta").insert(
        "defaultTemplate",
        loro_value!({
            "pattern": "blank", "paperColor": 0xffff_ffffu32, "lineColor": 0xffe0_e0e0u32,
            "spacing": 0.04, "topMargin": 0.0
        }),
    )?;
    e0_doc.commit();
    let opened_e0 = NoteDoc::from_snapshot(&e0_doc.export(ExportMode::Snapshot)?)?;
    assert_eq!(opened_e0.id(), fresh.id());

    Ok(())
}

#[test]
fn image_headers_without_frame_data_are_rejected() {
    // A VP8X canvas with no image or animation frames.
    let webp = b"RIFF\x16\0\0\0WEBPVP8X\x0a\0\0\0\0\0\0\0\x3f\0\0\x2f\0\0";
    assert!(inspect_image(webp).is_err());

    let jpg = include_bytes!("../../tests/fixtures/media/large_meta_320x240.jpg");
    let start = jpg.windows(2).position(|tag| tag == [0xff, 0xda]).unwrap();
    let header_len = u16::from_be_bytes([jpg[start + 2], jpg[start + 3]]) as usize;
    for end in [start, start + 2 + header_len] {
        let truncated = [&jpg[..end], &[0xff, 0xd9]].concat();
        assert!(inspect_image(&truncated).is_err());
    }
    let missing_eoi = &jpg[..jpg.len() - 2];
    assert!(inspect_image(missing_eoi).is_err());
    assert!(inspect_image(&[missing_eoi, jpg].concat()).is_err());
}

#[test]
fn jpeg_primary_image_can_be_followed_by_another_image_video_or_padding() -> Result<()> {
    let jpg = include_bytes!("../../tests/fixtures/media/large_meta_320x240.jpg");
    // APP2 with the MPF identifier, then the primary and secondary JPEG streams.
    let mpf = [&jpg[..2], b"\xff\xe2\x00\x06MPF\0", &jpg[2..], jpg].concat();
    let expected = (MediaType::Jpeg, 320, 240);
    assert_eq!(inspect_image(&mpf)?, expected);
    let frame = shared_core::media::inspect_image_data(&mpf)?.jpeg.unwrap();
    assert_eq!(frame.primary, &mpf[..mpf.len() - jpg.len()]);
    assert_eq!((frame.precision, frame.components), (8, 3));
    for trailer in [b"\0\0\xff\xff".as_slice(), b"\0\0\0\x10ftypisom\0\0\0\0"] {
        assert_eq!(inspect_image(&[jpg, trailer].concat())?, expected);
    }
    Ok(())
}

#[test]
fn webp_requires_one_keyframe_per_image_and_a_leading_extended_header() -> Result<()> {
    fn chunk(tag: &[u8; 4], data: &[u8]) -> Vec<u8> {
        let mut out = tag.to_vec();
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(data);
        if data.len() % 2 == 1 {
            out.push(0);
        }
        out
    }
    let webp = |chunks: &[&[u8]]| chunk(b"RIFF", &[b"WEBP".as_slice(), &chunks.concat()].concat());
    // libwebp-encoded 1x1 black pixel in each encoding.
    let vp8 = chunk(
        b"VP8 ",
        b"\x30\x01\0\x9d\x01\x2a\x01\0\x01\0\x02\0\x34\x25\xa4\0\x03\x70\0\xfe\xfb\xfd\x50\0",
    );
    let vp8l = chunk(b"VP8L", b"\x2f\0\0\0\0\x07\x10\x11\xfd\x0f\x44\x44\xff\x03");
    let vp8x = chunk(b"VP8X", &[0; 10]);
    let expected = (MediaType::Webp, 1, 1);
    assert_eq!(inspect_image(&webp(&[&vp8]))?, expected);
    assert_eq!(inspect_image(&webp(&[&vp8x, &vp8l]))?, expected);

    let mut interframe = vp8.clone();
    interframe[8] |= 1;
    assert!(inspect_image(&webp(&[&interframe])).is_err());
    assert!(inspect_image(&webp(&[&vp8, &vp8])).is_err());
    assert!(inspect_image(&webp(&[&vp8l, &vp8])).is_err());
    assert!(inspect_image(&webp(&[&vp8, &vp8x])).is_err());
    assert!(inspect_image(&webp(&[&vp8x, &vp8x, &vp8])).is_err());

    let mut canvas = vp8x;
    canvas[8] = 2; // Animation flag.
    let anim = chunk(b"ANIM", &[0; 6]);
    let frame = |data: &[u8]| chunk(b"ANMF", &[&[0; 16][..], data].concat());
    let animation = webp(&[&canvas, &anim, &frame(&vp8), &frame(&vp8l)]);
    assert_eq!(inspect_image(&animation)?, expected);
    let duplicate = frame(&[vp8, vp8l].concat());
    assert!(inspect_image(&webp(&[&canvas, &anim, &duplicate])).is_err());
    Ok(())
}

fn markdown_section(units: &LoroMovableList, id: Uuid) -> Result<(LoroText, LoroMap)> {
    let section = units.push_container(LoroMap::new())?;
    section.insert("unitId", id.to_string())?;
    section.insert("kind", "markdownSection")?;
    section.insert_container("layers", loro::LoroMovableList::new())?;
    section.insert_container("hiddenBy", LoroMap::new())?;
    let flow = section.insert_container("flow", LoroText::new())?;
    let blocks = section.insert_container("blocks", LoroMap::new())?;
    Ok((flow, blocks))
}

fn add_heading(blocks: &LoroMap) -> Result<String> {
    let id = Uuid::now_v7().to_string();
    let heading = blocks.insert_container(&id, LoroMap::new())?;
    heading.insert("kind", "textBlock")?;
    heading.insert_container("hiddenBy", LoroMap::new())?;
    heading.insert("style", loro_value!({"type": "heading", "level": 2}))?;
    Ok(id)
}

#[test]
fn typing_at_note_text_boundaries_extends_only_trailing_formatting() -> Result<()> {
    let mut replica = NoteReplica::new()?;
    let before = replica.version();
    let draft = replica.fork_loro();
    let (flow, blocks) = markdown_section(&draft.get_movable_list("units"), Uuid::now_v7())?;
    let first = add_heading(&blocks)?;
    let second = add_heading(&blocks)?;
    flow.insert(0, "\u{fffc}x\u{fffc}")?;
    flow.mark(0..1, "blockId", first.clone())?;
    flow.mark(2..3, "blockId", second.clone())?;
    for style in ["bold", "italic", "strikethrough", "code", "math"] {
        flow.mark(1..2, style, true)?;
    }
    flow.mark(1..2, "highlight", 0xffffff00u32)?;
    flow.mark(1..2, "link", "https://example.org")?;
    draft.commit();

    // Both insertions border a block marker and the styled character.
    flow.insert(2, "b")?;
    flow.insert(1, "a")?;
    assert_eq!(
        flow.get_richtext_value(),
        loro_value!([
            {"insert": "\u{fffc}", "attributes": {"blockId": first}},
            {"insert": "a"},
            {"insert": "x", "attributes": {
                "bold": true, "italic": true, "strikethrough": true, "highlight": 0xffffff00u32,
                "link": "https://example.org", "code": true, "math": true
            }},
            {"insert": "b", "attributes": {
                "bold": true, "italic": true, "strikethrough": true, "highlight": 0xffffff00u32
            }},
            {"insert": "\u{fffc}", "attributes": {"blockId": second}}
        ])
    );
    assert_eq!(replica.version(), before);
    assert!(replica.merge(&draft.export(ExportMode::updates(&before))?)?);
    Ok(())
}

#[test]
fn appending_pdf_pages_preserves_hidden_references_across_undo_and_redo() -> Result<()> {
    let mut note = NoteDoc::new()?;
    let pdf = |hash: AssetHash, index| {
        PdfSource::new(
            hash.to_hex(),
            index,
            [0.0, 0.0, 600.0, 800.0],
            1.0,
            Rotation::Deg0,
        )
        .map(PageKind::Pdf)
    };
    let first = AssetHash::digest(b"first");
    let second = AssetHash::digest(b"second");
    let hidden = note.add_page(pdf(first, 0)?)?;
    note.delete_page(hidden)?;
    note.add_page(pdf(second, 0)?)?;
    assert!(!note.replica().assets()[&first].required);
    assert!(note.replica().assets()[&second].required);

    note.add_page(pdf(first, 1)?)?;
    let after = note.replica().assets().clone();
    assert!(after[&first].required);
    assert_eq!(
        after[&first].hidden_refs,
        [HiddenRef {
            unit_id: hidden,
            block_id: None
        }]
        .into()
    );
    assert_eq!(
        &after,
        NoteReplica::from_snapshot(&note.snapshot()?)?.assets()
    );
    assert!(note.undo()?);
    assert!(!note.replica().assets()[&first].required);
    assert_eq!(
        note.replica().assets(),
        NoteReplica::from_snapshot(&note.snapshot()?)?.assets()
    );
    assert!(note.redo()?);
    assert_eq!(note.replica().assets(), &after);
    Ok(())
}

#[test]
fn note_doc_composes_replica_and_enforces_shape_topology_and_asset_extraction() -> Result<()> {
    let pdf_hash = AssetHash::parse(&"11".repeat(32))?;
    let img_visible_hash = AssetHash::parse(&"22".repeat(32))?;
    let img_hidden_hash = AssetHash::parse(&"33".repeat(32))?;

    let mut note = NoteDoc::new()?;
    let p_visible = note.add_page(PageKind::Pdf(PdfSource::new(
        pdf_hash.to_hex(),
        0,
        [0.0, 0.0, 600.0, 800.0],
        1.0,
        Rotation::Deg0,
    )?))?;
    let p_hidden = note.add_page(PageKind::Pdf(PdfSource::new(
        pdf_hash.to_hex(),
        1,
        [0.0, 0.0, 600.0, 800.0],
        1.0,
        Rotation::Deg0,
    )?))?;
    note.delete_page(p_hidden)?;
    note.add_stroke(
        p_visible,
        Points::new(&[
            InkPoint {
                u: 0.2,
                v: 0.3,
                pressure: 0.5,
            },
            InkPoint {
                u: 0.6,
                v: 0.7,
                pressure: 0.8,
            },
        ])?,
        Pen::default(),
    )?;

    // `NoteDoc` directly exposes its underlying `NoteReplica` and extracted asset references.
    assert!(note.replica().assets()[&pdf_hash].required);
    assert_eq!(
        note.replica().assets()[&pdf_hash].hidden_refs,
        [HiddenRef {
            unit_id: p_hidden,
            block_id: None
        }]
        .into()
    );

    let mut replica = NoteReplica::from_snapshot(&note.snapshot()?)?;
    let base_checkpoint = replica.snapshot()?;
    let base_vv = replica.version();

    // Build an update containing a lasso transform, a valid 4-vertex polygon shape,
    // and a Markdown section with visible + hidden images.
    let remote = replica.fork_loro();

    let units = remote.get_movable_list("units");
    let Some(ValueOrContainer::Container(Container::Map(first_page))) = units.get(0) else {
        panic!("missing page");
    };
    let Some(ValueOrContainer::Container(Container::MovableList(ink))) = first_page.get("ink")
    else {
        panic!("missing ink");
    };
    let Some(ValueOrContainer::Container(Container::Map(stroke))) = ink.get(0) else {
        panic!("missing stroke");
    };
    stroke.insert(
        "transform",
        loro_value!({"scale": 1.25, "angle": 0.5, "tx": 0.1, "ty": -0.05}),
    )?;

    // Insert a valid polygon shape with uniform brush tip.
    let shape_id = Uuid::now_v7();
    let poly_map: LoroMap = (&ink as &LoroMovableList).push_container(LoroMap::new())?;
    poly_map.insert("objectId", shape_id.to_string())?;
    poly_map.insert_container("erasedSpans", LoroMap::new())?;
    poly_map.insert(
        "geometry",
        loro_value!({
            "kind": "polygon",
            "vertices": [[0.1, 0.1], [0.5, 0.1], [0.5, 0.4], [0.1, 0.4]]
        }),
    )?;
    poly_map.insert(
        "brush",
        loro_value!({
            "tip": "uniform", "blend": "normal", "streamline": 0.0,
            "thinning": 0.0, "easing": "linear",
            "taperStart": 0.0, "taperEnd": 0.0, "capStart": "round", "capEnd": "round",
            "chiselAngle": 0.0, "chiselAspect": 1.0, "dashPattern": []
        }),
    )?;
    poly_map.insert("width", 0.004)?;
    poly_map.insert("color", 0xff11_2233u32)?;
    poly_map.insert("fill", 0x3311_2233u32)?;
    poly_map.insert(
        "transform",
        loro_value!({"scale": 1.0, "angle": 0.0, "tx": 0.0, "ty": 0.0}),
    )?;

    let section_id = Uuid::now_v7();
    let img_vis_id = Uuid::now_v7();
    let img_hid_id = Uuid::now_v7();

    let (flow, blocks) = markdown_section(&units, section_id)?;
    flow.insert(0, "\u{fffc}Sampling Theorem\u{fffc}\u{fffc}")?;
    flow.mark(0..1, "blockId", add_heading(&blocks)?)?;
    flow.mark(17..18, "blockId", img_vis_id.to_string())?;
    flow.mark(18..19, "blockId", img_hid_id.to_string())?;

    let v_block = blocks.insert_container(&img_vis_id.to_string(), LoroMap::new())?;
    v_block.insert("kind", "imageBlock")?;
    v_block.insert_container("hiddenBy", LoroMap::new())?;
    v_block.insert(
        "source",
        loro_value!({"hash": img_visible_hash.to_hex(), "width": 800, "height": 600}),
    )?;
    v_block.insert("widthRatio", 0.8)?;
    let alt1 = v_block.insert_container("alt", LoroText::new())?;
    alt1.insert(0, "Spectrum")?;

    let hid_block = blocks.insert_container(&img_hid_id.to_string(), LoroMap::new())?;
    hid_block.insert("kind", "imageBlock")?;
    let hid_map = hid_block.insert_container("hiddenBy", LoroMap::new())?;
    hid_map.insert(&Uuid::now_v7().to_string(), true)?;
    hid_block.insert(
        "source",
        loro_value!({"hash": img_hidden_hash.to_hex(), "width": 400, "height": 300}),
    )?;
    hid_block.insert("widthRatio", 0.5)?;
    hid_block.insert_container("alt", LoroText::new())?;
    remote.commit();

    let tail_update = remote.export(ExportMode::updates(&base_vv))?;
    assert!(replica.merge(&tail_update)?);

    // Dragging a polygon control point (preserving `kind = "polygon"` and vertex count 4) succeeds!
    let vv_after_poly = remote.oplog_vv();
    poly_map.insert(
        "geometry",
        loro_value!({
            "kind": "polygon",
            "vertices": [[0.15, 0.12], [0.55, 0.1], [0.5, 0.45], [0.1, 0.4]]
        }),
    )?;
    remote.commit();
    let drag_update = remote.export(ExportMode::updates(&vv_after_poly))?;
    assert!(replica.merge(&drag_update)?);

    // Changing vertex count (4 -> 3) or shape kind ("polygon" -> "ellipse") is rejected as Immutable("geometry")!
    let bad_topo_doc = LoroDoc::from_snapshot(&replica.snapshot()?)?;
    let before_bad = replica.version();
    let Some(ValueOrContainer::Container(Container::Map(p0))) =
        bad_topo_doc.get_movable_list("units").get(0)
    else {
        panic!("missing page");
    };
    let Some(ValueOrContainer::Container(Container::MovableList(ink_bad))) = p0.get("ink") else {
        panic!("missing ink");
    };
    let Some(ValueOrContainer::Container(Container::Map(poly_bad))) = ink_bad.get(1) else {
        panic!("missing polygon");
    };
    poly_bad.insert(
        "geometry",
        loro_value!({
            "kind": "polygon",
            "vertices": [[0.1, 0.1], [0.5, 0.1], [0.3, 0.4]]
        }),
    )?;
    bad_topo_doc.commit();
    let bad_topo_delta = bad_topo_doc.export(ExportMode::updates(&before_bad))?;
    assert!(matches!(
        replica.merge(&bad_topo_delta),
        Err(Error::Immutable("geometry"))
    ));

    // Incomplete shape (`{"kind":"ellipse"}`) is rejected as `Invalid` by `NoteReplica`,
    // while `NoteDoc` rejects unprojected features with `UnsupportedFeature`.
    assert!(matches!(
        note.merge(&tail_update),
        Err(Error::UnsupportedFeature(_))
    ));

    let assets = replica.assets();
    assert!(assets[&pdf_hash].required);
    assert!(assets[&img_visible_hash].required);
    assert!(!assets[&img_hidden_hash].required);
    assert_eq!(
        assets[&img_hidden_hash].hidden_refs,
        [HiddenRef {
            unit_id: section_id,
            block_id: Some(img_hid_id)
        }]
        .into()
    );

    // Trusted cold recovery replays only tail updates and produces identical state.
    let cold = NoteReplica::recover_trusted(
        &base_checkpoint,
        &base_vv,
        [tail_update.as_slice(), drag_update.as_slice()],
        None,
    )?;
    assert_eq!(cold.version(), replica.version());
    assert_eq!(cold.assets(), replica.assets());
    Ok(())
}

#[test]
fn workspace_replica_enforces_purge_permissions_and_promotes_orphaned_offline_children()
-> Result<()> {
    let mut server_ws = WorkspaceReplica::new_cloud()?;
    let mut laptop = WorkspaceReplica::from_snapshot(&server_ws.snapshot()?)?;
    let mut tablet = WorkspaceReplica::from_snapshot(&server_ws.snapshot()?)?;

    let semester = laptop.create_folder(None, "Last Semester")?;
    let old_note = Uuid::now_v7();
    laptop.create_note(Some(semester), old_note, "Old Exam")?;
    let other_folder = laptop.create_folder(None, "Current Semester")?;
    laptop.trash_entry(semester)?;

    let delta_laptop = laptop.updates_since(&server_ws.version())?;
    server_ws.merge_client(&delta_laptop)?;
    tablet.merge_remote(&server_ws.updates_since(&tablet.version())?)?;

    // Offline tablet creates a review note inside "Last Semester" before learning it was purged!
    let review_note = Uuid::now_v7();
    tablet.create_note(Some(semester), review_note, "Review Outline")?;
    let tablet_offline_delta = tablet.updates_since(&server_ws.version())?;

    // Meanwhile laptop renames an unrelated folder, and still purges "Last Semester".
    laptop.rename(other_folder, "Spring Semester")?;
    server_ws.merge_client(&laptop.updates_since(&server_ws.version())?)?;

    let confirm = vec![
        PurgeMember {
            id: semester,
            kind: WorkspaceEntryKind::Folder,
            parent_id: None,
            version: None,
        },
        PurgeMember {
            id: old_note,
            kind: WorkspaceEntryKind::Note,
            parent_id: Some(semester),
            version: Some(WireVersion::new()),
        },
    ];
    let plan = server_ws.plan_purge(semester, &confirm)?;
    server_ws = plan.updated_workspace;
    assert!(server_ws.view().get(semester).is_none());
    assert!(server_ws.view().get(old_note).is_none());

    // Tablet comes online: its offline note inside the purged folder is promoted to active Root!
    server_ws.merge_client(&tablet_offline_delta)?;
    let promoted = server_ws
        .view()
        .get(review_note)
        .expect("review note survives");
    assert_eq!(promoted.parent_id, None);
    assert!(!promoted.in_trash);

    // Malicious client trying to write or clear `purged` is rejected!
    let forged = LoroDoc::from_snapshot(&server_ws.snapshot()?)?;
    let before = server_ws.version();
    let tree = forged.get_tree("entries");
    for node in tree.nodes() {
        let meta = tree.get_meta(node)?;
        if meta.get_value()["docId"].as_string().map(|s| s.as_str())
            == Some(&review_note.to_string())
        {
            meta.insert("purged", true)?;
            break;
        }
    }
    forged.commit();
    let bad_delta = forged.export(ExportMode::updates(&before))?;
    assert!(matches!(
        server_ws.merge_client(&bad_delta),
        Err(Error::PermissionDenied("purged"))
    ));
    Ok(())
}

#[test]
fn export_outline_preserves_visible_order_and_groups_only_surviving_descendants() -> Result<()> {
    use shared_core::BookmarkTarget;
    let mut doc = NoteDoc::new()?;
    let page = doc.add_page(PageKind::default())?;
    let raw = doc.replica().fork_loro();
    raw.get_map("meta").insert("defaultPageHeight", 1.25)?;
    let tree = raw.get_tree("outline");
    tree.enable_fractional_index(0);
    let add = |parent, unit: Uuid, hidden: bool| -> Result<_> {
        let node = tree.create(parent)?;
        let map = tree.get_meta(node)?;
        let id = Uuid::now_v7();
        map.insert("bookmarkId", id.to_string())?;
        map.insert("title", "page")?;
        let masks = map.insert_container("hiddenBy", LoroMap::new())?;
        if hidden {
            masks.insert(&Uuid::now_v7().to_string(), true)?;
        }
        map.insert(
            "target",
            loro_value!({"unitId":unit.to_string(),"point":[0.1,0.2]}),
        )?;
        Ok((node, id))
    };
    let (root, id) = add(None, Uuid::now_v7(), false)?;
    let (_, child) = add(Some(root), page, false)?;
    add(None, Uuid::now_v7(), false)?;
    let (hidden, _) = add(None, page, true)?;
    add(Some(hidden), page, false)?;
    let view = NoteReplica::from_snapshot(&raw.export(ExportMode::Snapshot)?)?.export_view()?;
    assert_eq!(view.default_canvas.height(), 1.25);
    assert_eq!(view.bookmarks.len(), 2);
    assert_eq!(view.bookmarks[0].id, id);
    assert_eq!(view.bookmarks[0].target, BookmarkTarget::Group);
    assert_eq!(view.bookmarks[1].parent, Some(id));
    assert_eq!(view.bookmarks[1].id, child);
    assert_eq!(
        view.bookmarks[1].target,
        BookmarkTarget::Unit(page, Some((0.1, 0.2)))
    );
    Ok(())
}

#[test]
fn export_appearances_select_states_and_place_sheared_forms() -> Result<()> {
    use shared_core::appearance::{ObjectIdentifier, Placement, page_appearances};
    let sample = include_bytes!("../../docs/assets/pdf_reference.pdf");
    let pages = page_appearances(sample.to_vec(), [0, 1])?.pages;
    assert!(pages[&0].paints.is_empty() && !pages[&0].missing);
    assert_eq!(
        pages[&1].paints.iter().map(|p| p.id).collect::<Vec<_>>(),
        [ObjectIdentifier::new(10, 0), ObjectIdentifier::new(12, 0)]
    );
    assert!(pages[&1].missing);
    let fixture = |state: &str| {
        assemble_pdf(&[
        "<< /Type /Catalog /Pages 2 0 R >>".into(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 240 240] /Annots 4 0 R >>".into(),
        format!("[<< /Subtype /Widget /AS /{state} /Rect [200 180 80 60] /AP << /N 5 0 R >> >>
            << /Subtype /Widget /Rect [0 0 0 10] /AP << /N 6 0 R >> >>
            << /Subtype /Link >> << /Subtype /Popup >> << /F 1 >> << /F 2 >> << /F 32 >>]"),
        "<< /Yes 6 0 R /Off 7 0 R >>".into(),
        "<< /Type /XObject /Subtype /Form /BBox [10 20 90 60] /Matrix [0 1 -1 -1 70 55] /Length 3 >>\nstream\nq Q\nendstream".into(),
        "<< /Type /XObject /Subtype /Form /BBox [0 0 0 0] /Length 0 >>\nstream\n\nendstream".into(),
    ], "")
    };
    let checked = page_appearances(fixture("Yes"), [0])?.pages;
    assert_eq!(
        checked[&0].paints,
        [Placement {
            id: ObjectIdentifier::new(6, 0),
            transform: [3., 0., 0., 1., 50., 55.]
        }]
    );
    assert!(!checked[&0].missing);
    let off = page_appearances(fixture("Off"), [0])?.pages;
    assert!(off[&0].paints.is_empty() && !off[&0].missing);
    let unknown = page_appearances(fixture("Unknown"), [0])?.pages;
    assert!(unknown[&0].paints.is_empty() && unknown[&0].missing);
    Ok(())
}

#[test]
fn export_appearances_skip_null_entries_but_reject_malformed_geometry() -> Result<()> {
    use shared_core::appearance::page_appearances;
    let inspect = |entries: &str, matrix: &str| {
        let data = assemble_pdf(
            &[
                "<< /Type /Catalog /Pages 2 0 R >>".into(),
                "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
                format!(
                    "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] /Annots [{entries} 4 0 R] >>"
                ),
                "<< /Subtype /Stamp /Rect [0 0 10 10] /AP << /N 5 0 R >> >>".into(),
                format!(
                    "<< /Type /XObject /Subtype /Form /BBox [0 0 10 10] {matrix} /Length 3 >>\nstream\nq Q\nendstream"
                ),
                "null".into(),
            ],
            "",
        );
        page_appearances(data, [0]).map(|pdf| pdf.pages)
    };
    for (entries, missing) in [
        ("99 0 R null", false),
        ("/BadEntry", true),
        (
            "<< /Subtype /Stamp /Rect [0 0 10 10 /Extra] /AP << /N 5 0 R >> >>",
            true,
        ),
    ] {
        let pages = inspect(entries, "")?;
        assert_eq!(pages[&0].paints.len(), 1, "{entries}");
        assert_eq!(pages[&0].missing, missing, "{entries}");
    }
    for (value, missing) in [
        ("null", false),
        ("6 0 R", false),
        ("99 0 R", true),
        ("/Bad", true),
    ] {
        let pages = inspect("", &format!("/Matrix {value}"))?;
        assert_eq!(pages[&0].missing, missing, "{value}");
        assert_eq!(pages[&0].paints.is_empty(), missing, "{value}");
    }
    Ok(())
}
