//! Inspect downloaded PDFs in a separate process from the ZIP renderer.
//! PDFium bindings hold a process-wide lock for their entire lifetime.
mod common;
#[path = "common/exports.rs"]
mod exports;
use common::{TestApp, run_test};
use exports::*;
use reqwest::StatusCode;
use serde_json::{Value, json};
use shared_core::{AssetHash, NoteDoc, Uuid};
#[tokio::test]
async fn missing_visible_original_is_retryable_and_hidden_only_pages_need_no_upload() {
    run_test(|app| async move {
        let (_, token) = account(&app, "assets@example.com").await;
        let mut note = NoteDoc::new().unwrap();
        let id = note.id();
        register_note(&app, &token, id).await;
        let pdf = common::reference_pdf_bytes();
        let hash = AssetHash::digest(&pdf);
        let mut pages = shared_core::inspect_pdf(hash, &pdf).unwrap();
        let first = note
            .add_page(shared_core::PageKind::Pdf(pages.remove(0)))
            .unwrap();
        let second = note
            .add_page(shared_core::PageKind::Pdf(pages.remove(0)))
            .unwrap();
        let version = push_note(&app, &token, &note).await;
        let mut body =
            json!({"requestId":"upload-later", "version":version, "format":"markdown_zip"});
        let error = assert_error(
            submit(&app, &token, id, &body).await,
            StatusCode::CONFLICT,
            "MISSING_ASSETS",
        )
        .await;
        assert_eq!(error["missing"], json!([hash]));
        note.delete_page(first).unwrap();
        note.delete_page(second).unwrap();
        let hidden_version = push_note(&app, &token, &note).await;
        let bytes = download_export(
            &app,
            &token,
            id,
            &hidden_version,
            &server::service::exports::PdfExport,
        )
        .await;
        assert_blank(&hayro_syntax::Pdf::new(bytes.to_vec()).unwrap());
        note.restore_page(first).unwrap();
        note.restore_page(second).unwrap();
        body["version"] = json!(push_note(&app, &token, &note).await);
        let error = assert_error(
            submit(&app, &token, id, &body).await,
            StatusCode::CONFLICT,
            "MISSING_ASSETS",
        )
        .await;
        assert_eq!(error["missing"], json!([hash]));
        app.upload_complete_asset(&token, shared_core::MediaType::Pdf, &pdf)
            .await;
        let job = accepted(submit(&app, &token, id, &body).await).await;
        assert_eq!(
            status(&app, &token, job)
                .await
                .json::<Value>()
                .await
                .unwrap(),
            json!({"jobId":job, "status":"queued", "format":"markdown_zip"})
        );
    })
    .await;
}

#[tokio::test]
async fn stale_chapter_uses_frozen_text_and_retains_only_inked_overflow() {
    use hayro_syntax::object::{Array, Dict};
    use shared_core::{
        InkPoint, Points,
        markdown::{Edit, SourcePoint},
    };
    run_test(|app| async move {
        let (_, token) = account(&app, "reflow@example.org").await;
        let mut note = NoteDoc::from_markdown("old".into()).unwrap();
        let section = note.replica().markdown().unwrap().remove(0);
        let id = section.id;
        let original = common::reference_pdf_bytes();
        let hash = AssetHash::digest(&original);

        let edit = |note: &mut NoteDoc, op| {
            note.edit_markdown(
                &shared_core::WireVersion::from_vv(&note.version()).unwrap(),
                op,
            )
            .unwrap()
        };
        edit(
            &mut note,
            Edit::Publish {
                id,
                source_hash: section.source_hash,
                hash,
                count: 2,
            },
        );
        assert!(
            note.replica()
                .export_assets(shared_core::ExportFormat::MarkdownZip)
                .unwrap()
                .is_empty()
        );
        let overflow = note.chapter_pages(id, false).unwrap()[1].unit_id;
        note.add_stroke(
            overflow,
            Points::new(&[InkPoint {
                u: 0.3,
                v: 0.5,
                pressure: 0.7,
            }])
            .unwrap(),
            Default::default(),
        )
        .unwrap();
        assert_eq!(
            note.replica()
                .export_assets(shared_core::ExportFormat::MarkdownZip)
                .unwrap(),
            [hash]
        );
        assert!(
            note.replica()
                .export_assets(shared_core::ExportFormat::Pdf)
                .unwrap()
                .is_empty()
        );
        let updated = concat!(
            "更新后的标题😀<br><u>下篇</u>\n===\n正文 [网站](https://example.org) ",
            "[保留文字](https://user@example.org) [相对](file.md) ",
            "[缺失](#unit:018f3120-2c78-7a21-befe-a30219ba0001)"
        );
        edit(
            &mut note,
            Edit::Replace {
                id,
                from: SourcePoint {
                    block: 0,
                    offset: 0,
                },
                to: SourcePoint {
                    block: 0,
                    offset: 3,
                },
                text: updated.into(),
            },
        );
        let raw = note.replica().fork_loro();
        let tree = raw.get_tree("outline");
        tree.enable_fractional_index(0);
        let node = tree.create(None).unwrap();
        let meta = tree.get_meta(node).unwrap();
        meta.insert("bookmarkId", Uuid::now_v7().to_string())
            .unwrap();
        meta.insert("title", "自定义书签").unwrap();
        meta.insert_container("hiddenBy", loro::LoroMap::new())
            .unwrap();
        meta.insert("target", loro::loro_value!({"unitId":id.to_string()}))
            .unwrap();
        let note = shared_core::NoteReplica::from_snapshot(
            &raw.export(loro::ExportMode::Snapshot).unwrap(),
        )
        .unwrap();
        // The stale publication is still referenced for sync but was never uploaded.
        assert!(note.assets()[&hash].required);
        use std::io::Read;
        let (mut archive, index, manifest, version) = markdown_package(&app, &token, &note).await;
        let outline = &manifest["outline"][0];
        assert_eq!(outline["title"], "自定义书签");
        assert_eq!(outline["parentId"], Value::Null);
        assert_eq!(outline["target"]["unitId"], json!(id));
        assert!(index.contains(updated), "{index}");
        assert!(
            manifest["units"][0]["blocks"][2]["spans"]
                .as_array()
                .unwrap()
                .iter()
                .any(|s| s["attrs"]["link"] == "https://user@example.org")
        );
        let mut svg = String::new();
        archive
            .by_name(&format!("assets/pages/{overflow}.svg"))
            .unwrap()
            .read_to_string(&mut svg)
            .unwrap();
        assert!(svg.contains("<path ") && !svg.contains("<image "));
        let bytes = download_export(
            &app,
            &token,
            note.id(),
            &version,
            &server::service::exports::PdfExport,
        )
        .await;
        let pdf = hayro_syntax::Pdf::new(bytes.to_vec()).unwrap();
        let uris: Vec<_> = pdf.pages()[0]
            .raw()
            .get::<Array>(b"Annots")
            .unwrap()
            .iter::<Dict>()
            .map(|a| {
                a.get::<Dict>(b"A")
                    .unwrap()
                    .get::<hayro_syntax::object::String>(b"URI")
                    .unwrap()
                    .as_bytes()
                    .to_vec()
            })
            .collect();
        assert_eq!(
            uris,
            [
                b"https://example.org".to_vec(),
                b"https://user@example.org".to_vec()
            ]
        );
        let pages = pdf.pages();
        assert_eq!(pages.len(), 2);
        let (ink, _) = render_page(&pdf, 1);
        let x = (ink.width() as f64 * 0.3).round() as u32;
        // Both coordinates are measured in page widths.
        let y = ink.width() / 2;
        assert!(
            (y - 3..=y + 3).any(|row| (x - 3..=x + 3).any(|col| ink.get_pixel(col, row)[0] < 160)),
            "missing overflow ink at {x},{y}"
        );
        let catalog = pdf.xref().get::<Dict>(pdf.xref().root_id()).unwrap();
        let outline = catalog.get::<Dict>(b"Outlines").unwrap();
        assert_eq!(outline.get::<i32>(b"Count"), Some(2));
        let heading = outline.get::<Dict>(b"Last").unwrap();
        let title = heading
            .get::<hayro_syntax::object::String>(b"Title")
            .unwrap();
        assert_eq!(
            &title.as_bytes()[2..],
            "更新后的标题😀 下篇"
                .encode_utf16()
                .flat_map(u16::to_be_bytes)
                .collect::<Vec<_>>()
        );
        assert_eq!(
            heading
                .get::<Array>(b"Dest")
                .unwrap()
                .iter::<Dict>()
                .next()
                .unwrap()
                .obj_id(),
            pages[0].raw().obj_id()
        );
    })
    .await;
}

fn render_page(pdf: &hayro_syntax::Pdf, index: u16) -> (image::RgbaImage, String) {
    use pdfium_render::prelude::*;
    static LOCK: parking_lot::Mutex<()> = parking_lot::Mutex::new(());
    let _guard = LOCK.lock();
    static PDFIUM: std::sync::OnceLock<Pdfium> = std::sync::OnceLock::new();
    let pdfium = PDFIUM.get_or_init(|| {
        Pdfium::new(
            match std::env::var_os("PDFIUM_LIBRARY_PATH") {
                Some(path) => Pdfium::bind_to_library(path),
                None => Pdfium::bind_to_system_library(),
            }
            .unwrap(),
        )
    });
    let doc = pdfium
        .load_pdf_from_byte_slice(pdf.data().as_ref(), None)
        .unwrap();
    let page = doc.pages().get(index).unwrap();
    let bitmap = page
        .render_with_config(&PdfRenderConfig::new().scale_page_by_factor(2.))
        .unwrap();
    let pixels = image::RgbaImage::from_raw(
        bitmap.width() as u32,
        bitmap.height() as u32,
        bitmap.as_rgba_bytes(),
    )
    .unwrap();
    (pixels, page.text().unwrap().all())
}
fn assert_blank(pdf: &hayro_syntax::Pdf) {
    assert_eq!(pdf.pages().len(), 1);
    let (w, h) = pdf.pages()[0].base_dimensions();
    assert!((w - 210. * 72. / 25.4).abs() < 0.01 && (h - 297. * 72. / 25.4).abs() < 0.01);
    let (pixels, text) = render_page(pdf, 0);
    assert!(text.is_empty() && pixels.pixels().all(|p| p.0[..3] == [255; 3]));
}
#[tokio::test]
async fn empty_pdf_downloads_as_one_blank_canvas() {
    run_test(|app| async move {
        let (_, token) = account(&app, "blank@example.org").await;
        let note = NoteDoc::new().unwrap();
        assert_blank(&download_pdf(&app, &token, note.replica()).await);
    })
    .await;
}
async fn download_pdf(
    app: &TestApp,
    token: &str,
    note: &shared_core::NoteReplica,
) -> hayro_syntax::Pdf {
    register_note(app, token, note.id()).await;
    let version = push_replica(app, token, note).await;
    let bytes = download_export(
        app,
        token,
        note.id(),
        &version,
        &server::service::exports::PdfExport,
    )
    .await;
    hayro_syntax::Pdf::new(bytes.to_vec()).unwrap()
}

#[tokio::test]
async fn mixed_pdf_preserves_order_links_and_static_appearances() {
    use hayro_syntax::object::{Array, Dict};
    use shared_core::{
        InkPoint, MediaType, PageKind, Pen, Points, Rotation,
        markdown::{Edit, EmbedContent, ImageSource},
    };
    run_test(|app| async move {
        let (_, token) = account(&app, "pdf@example.org").await;
        let mut note = NoteDoc::new().unwrap();
        let bytes = common::reference_pdf_bytes();
        let hash = AssetHash::digest(&bytes);
        app.upload_complete_asset(&token, MediaType::Pdf, &bytes)
            .await;
        let pages = shared_core::inspect_pdf(hash, &bytes).unwrap();
        note.add_page(PageKind::Pdf(pages[1].clone())).unwrap();
        let target = note.add_page(PageKind::Pdf(pages[0].clone())).unwrap();
        note.set_rotation(target, Rotation::Deg90).unwrap();
        note.add_stroke(
            target,
            Points::new(&[
                InkPoint {
                    u: 0.25,
                    v: 0.15,
                    pressure: 0.5,
                },
                InkPoint {
                    u: 0.28,
                    v: 0.15,
                    pressure: 0.5,
                },
            ])
            .unwrap(),
            Pen::new(0xff0000ff, 0.01, 0.5).unwrap(),
        )
        .unwrap();
        let canvas = note.add_page(Default::default()).unwrap();
        let hidden = note.add_page(Default::default()).unwrap();
        note.delete_page(hidden).unwrap();
        note.add_page(PageKind::Pdf(pages[0].clone())).unwrap();
        let edit = |note: &mut NoteDoc, op| {
            note.edit_markdown(
                &shared_core::WireVersion::from_vv(&note.version()).unwrap(),
                op,
            )
            .unwrap()
        };
        edit(
            &mut note,
            Edit::Insert {
                after: Some(canvas),
                text: format!(
                    concat!(
                        "A\n# 课后总结\n中文😀 [首页](#unit:{}) [网站](https://example.org)\n",
                        "```cpp\nint main() {{}}\n```\n$$\\frac{{\\sqrt{{x_2}}}}{{y}}$$\n",
                        "$$\\frac{{x}}$$\n|A|B|\n|---|---|\n|1|2|"
                    ),
                    target
                ),
            },
        );
        let id = note.replica().markdown().unwrap()[0].id;
        let png = common::fixture_png_bytes();
        app.upload_complete_asset(&token, MediaType::Png, &png)
            .await;
        for content in [
            EmbedContent::ImageBlock {
                source: ImageSource::inspect(&png).unwrap(),
                text: "图示".into(),
            },
            EmbedContent::InkBlock,
        ] {
            edit(
                &mut note,
                Edit::Embed {
                    id,
                    block: 0,
                    offset: 1,
                    content,
                },
            );
        }
        edit(
            &mut note,
            Edit::Draw {
                id,
                block: 1,
                samples: vec![[0.2, 0.1, 0.5], [0.3, 0.2, 0.8]],
                color: 0x80335577,
                width: 0.01,
                thinning: shared_core::Pen::default().thinning(),
                multiply: false,
            },
        );
        let pdf = download_pdf(&app, &token, note.replica()).await;
        let pages = pdf.pages();
        assert_eq!(pages.len(), 6);
        let (form, text) = render_page(&pdf, 0);
        assert_eq!(text.matches("42").count(), 1, "{text}");
        // Count both edges of the blue square through its centre.
        let blue = |y| {
            let p = form.get_pixel(1240, y);
            p[0] < 60 && p[2] > 180
        };
        let edges: Vec<_> = (390..565).filter(|&y| blue(y) && !blue(y - 1)).collect();
        assert_eq!(edges.len(), 2, "{edges:?}");
        assert!(edges[0].abs_diff(418) < 3 && edges[1].abs_diff(532) < 3);
        let (rotated, _) = render_page(&pdf, 1);
        let mark = rotated.get_pixel(960, 400);
        assert!(mark[0] < 40 && mark[2] > 200, "{mark:?}");
        assert_eq!(pages[1].base_dimensions(), (600., 800.));
        assert_eq!(pages.last().unwrap().base_dimensions(), (800., 600.));
        let links = pages[0].raw().get::<Array>(b"Annots").unwrap();
        let link = links.iter::<Dict>().next().unwrap();
        assert_eq!(
            link.get::<Array>(b"Dest")
                .unwrap()
                .iter::<Dict>()
                .next()
                .unwrap()
                .obj_id(),
            pages[1].raw().obj_id()
        );
        let chapter_links = pages[4].raw().get::<Array>(b"Annots").unwrap();
        let targets: Vec<_> = chapter_links.iter::<Dict>().collect();
        assert_eq!(targets.len(), 2);
        assert_eq!(
            targets[0]
                .get::<Array>(b"Dest")
                .unwrap()
                .iter::<Dict>()
                .next()
                .unwrap()
                .obj_id(),
            pages[1].raw().obj_id()
        );
        let external = targets[1].get::<Dict>(b"A").unwrap();
        assert_eq!(
            external
                .get::<hayro_syntax::object::String>(b"URI")
                .unwrap()
                .as_bytes(),
            b"https://example.org"
        );
        let catalog = pdf.xref().get::<Dict>(pdf.xref().root_id()).unwrap();
        assert!(!catalog.contains_key(b"AcroForm"));
        assert_eq!(
            catalog
                .get::<Dict>(b"Outlines")
                .unwrap()
                .get::<i32>(b"Count"),
            Some(2)
        );
    })
    .await;
}

#[tokio::test]
async fn pdf_preserves_short_filter_keys_on_a_single_content_stream() {
    use lopdf::{Document, Object, Stream, dictionary};
    use shared_core::{MediaType, PageKind};

    let mut doc = Document::load_mem(&common::build_many_pages_pdf(1)).unwrap();
    let page = doc.get_pages()[&1];
    // ASCII85 of the compressed PNG Sub row "1 0 0 rg 0 0 20 20 re f".
    let contents = doc.add_object(Stream::new(
        dictionary! {
            "F" => vec![Object::from("ASCII85Decode"), Object::from("FlateDecode")],
            "DecodeParms" => Object::Null,
            "DP" => vec![Object::Null, dictionary! { "Predictor" => 11, "Columns" => 23 }.into()]
        },
        br#"Gar8#HnXtTi'YlCSKLPg*s`$uhX(LIR2ZTK~>"#.to_vec(),
    ));
    doc.get_dictionary_mut(page)
        .unwrap()
        .set("Contents", contents);
    let mut bytes = vec![];
    doc.save_to(&mut bytes).unwrap();

    run_test(|app| async move {
        let (_, token) = account(&app, "filters@example.org").await;
        let (hash, _) = app
            .upload_complete_asset(&token, MediaType::Pdf, &bytes)
            .await;
        let src = shared_core::inspect_pdf(hash, &bytes).unwrap().remove(0);
        let mut note = NoteDoc::new().unwrap();
        note.add_page(PageKind::Pdf(src)).unwrap();
        let pdf = download_pdf(&app, &token, note.replica()).await;
        let (pixels, _) = render_page(&pdf, 0);
        assert_eq!(
            pixels.get_pixel(20, pixels.height() - 20).0,
            [255, 0, 0, 255]
        );
    })
    .await;
}

/// Adjacent streams share text state across complete operators.
#[tokio::test]
async fn pdf_combines_streams_and_resolves_named_links_without_a_layout_runtime() {
    use hayro_syntax::object::{Array, Dict};
    use pdf_writer::{Name, Ref, Str};
    let mut source = pdf_writer::Pdf::new();
    let [root, pages, page, a, b, link] = [1, 2, 3, 4, 5, 6].map(Ref::new);
    {
        let mut catalog = source.catalog(root);
        catalog.pages(pages);
        catalog
            .insert(Name(b"Dests"))
            .dict()
            .insert(Name(b"top"))
            .array()
            .item(page)
            .item(Name(b"FitH"))
            .item(125);
        let mut tree = catalog.insert(Name(b"Names")).dict();
        let mut dests = tree.insert(Name(b"Dests")).dict();
        let mut names = dests.insert(Name(b"Names")).array();
        names.item(Str(b"missing")).item(Ref::new(99));
        names.item(Str(b"top"));
        names
            .push()
            .array()
            .item(page)
            .item(Name(b"XYZ"))
            .item(pdf_writer::Null)
            .items([50, 0]);
    }
    source.pages(pages).kids([page]).count(1);
    {
        let mut p = source.page(page);
        p.parent(pages)
            .media_box(pdf_writer::Rect::new(0., 0., 200., 300.))
            .contents_array([a, b])
            .annotations([link, Ref::new(8), Ref::new(9), Ref::new(10)]);
        p.resources().fonts().pair(Name(b"F"), Ref::new(7));
    }
    source.type1_font(Ref::new(7)).base_font(Name(b"Helvetica"));
    // ASCII85 of the compressed PNG Sub row "q BT /F 12 Tf 10 40 Td".
    // Legal whitespace makes the encoded length exceed the former ratio estimate.
    let mut encoded = vec![b' '; 37502];
    encoded.extend_from_slice(br#"Gar7p>d#DpL0skE+QGNsTj<9M5D]75?m5RNA0_In~>"#);
    {
        let mut stream = source.stream(a, &encoded);
        stream
            .insert(Name(b"Filter"))
            .array()
            .items([Name(b"ASCII85Decode"), Name(b"FlateDecode")]);
        let mut params = stream.insert(Name(b"DecodeParms")).array();
        params.item(pdf_writer::Null);
        params
            .push()
            .dict()
            .pair(Name(b"Predictor"), 11)
            .pair(Name(b"Columns"), 22);
    }
    {
        let mut d = source.indirect(Ref::new(10)).dict();
        d.pair(Name(b"Subtype"), Name(b"Link"))
            .pair(Name(b"Dest"), Name(b"top"));
        d.insert(Name(b"Rect")).array().items([10, 50, 30, 70]);
    }
    source.stream(b, b"(NaiNote) Tj ET Q");
    {
        let mut d = source.indirect(link).dict();
        d.pair(Name(b"Subtype"), Name(b"Link"))
            .pair(Name(b"Dest"), Str(b"top"));
        d.insert(Name(b"Rect")).array().items([-20, 10, 50, 45]);
    }
    for (id, kind, coords) in [
        (8, b"FitH", vec![200]),
        (9, b"FitR", vec![10, 40, 130, 160]),
    ] {
        let mut d = source.indirect(Ref::new(id)).dict();
        d.pair(Name(b"Subtype"), Name(b"Link"));
        d.insert(Name(b"Rect")).array().items([10, 20, 30, 40]);
        if id == 8 {
            d.insert(Name(b"Dest"))
                .array()
                .item(page)
                .item(Name(kind))
                .items(coords);
        } else {
            d.pair(Name(b"Dest"), pdf_writer::Null);
            let mut action = d.insert(Name(b"A")).dict();
            action.pair(Name(b"S"), Name(b"GoTo"));
            action
                .insert(Name(b"D"))
                .array()
                .item(page)
                .item(Name(kind))
                .items(coords);
        }
    }
    let bytes = source.finish();
    run_test(|app| async move {
        let (_, token) = account(&app, "named@example.org").await;
        let hash = AssetHash::digest(&bytes);
        app.upload_complete_asset(&token, shared_core::MediaType::Pdf, &bytes)
            .await;
        let mut note = NoteDoc::new().unwrap();
        let src = shared_core::inspect_pdf(hash, &bytes).unwrap().remove(0);
        note.add_page(shared_core::PageKind::Pdf(src)).unwrap();
        let pdf = download_pdf(&app, &token, note.replica()).await;
        let page = pdf.pages()[0].raw();
        let (_, text) = render_page(&pdf, 0);
        assert!(text.contains("NaiNote"), "{text}");
        let link = page
            .get::<Array>(b"Annots")
            .unwrap()
            .iter::<Dict>()
            .next()
            .unwrap();
        assert_eq!(
            link.get::<Array>(b"Rect")
                .unwrap()
                .iter::<f64>()
                .collect::<Vec<_>>(),
            [0., 10., 50., 45.]
        );
        let links = page.get::<Array>(b"Annots").unwrap();
        let destinations: Vec<_> = links
            .iter::<Dict>()
            .map(|d| d.get::<Array>(b"Dest").unwrap())
            .collect();
        assert_eq!(destinations.len(), 4);
        for (dest, (kind, coords)) in destinations.iter().zip([
            ("XYZ", vec![0., 50.]),
            ("XYZ", vec![0., 200.]),
            ("FitR", vec![10., 40., 130., 160.]),
            ("XYZ", vec![0., 125.]),
        ]) {
            use hayro_syntax::object::{MaybeRef, Object, ObjectIdentifier};
            let mut fields = dest.raw_iter();
            let Some(MaybeRef::Ref(id)) = fields.next() else {
                panic!("missing page reference")
            };
            assert_eq!(Some(ObjectIdentifier::from(id)), page.obj_id());
            let Some(MaybeRef::NotRef(Object::Name(mode))) = fields.next() else {
                panic!("missing destination mode")
            };
            assert_eq!(mode.as_str(), kind);
            assert_eq!(dest.filter_iter::<f64>().collect::<Vec<_>>(), coords);
        }
        // The same predictor via the supported short key, with the long key explicitly null.
        let mut alternate = lopdf::Document::load_mem(&bytes).unwrap();
        let dict = &mut alternate
            .get_object_mut((4, 0))
            .unwrap()
            .as_stream_mut()
            .unwrap()
            .dict;
        let params = dict.remove(b"DecodeParms").unwrap();
        dict.set("DecodeParms", lopdf::Object::Null);
        dict.set("DP", params);
        let mut bytes = vec![];
        alternate.save_to(&mut bytes).unwrap();
        let (hash, _) = app
            .upload_complete_asset(&token, shared_core::MediaType::Pdf, &bytes)
            .await;
        let src = shared_core::inspect_pdf(hash, &bytes).unwrap().remove(0);
        let mut rotated = NoteDoc::new().unwrap();
        let id = rotated.add_page(shared_core::PageKind::Pdf(src)).unwrap();
        rotated
            .set_rotation(id, shared_core::Rotation::Deg90)
            .unwrap();
        let pdf = download_pdf(&app, &token, rotated.replica()).await;
        assert!(render_page(&pdf, 0).1.contains("NaiNote"));
        let annotations = pdf.pages()[0].raw().get::<Array>(b"Annots").unwrap();
        let points: Vec<_> = annotations
            .iter::<Dict>()
            .map(|d| {
                d.get::<Array>(b"Dest")
                    .unwrap()
                    .filter_iter::<f64>()
                    .collect::<Vec<_>>()
            })
            .collect();
        assert_eq!(
            points,
            [
                vec![50., 200.],
                vec![200., 200.],
                vec![40., 70., 160., 190.],
                vec![125., 200.]
            ]
        );
    })
    .await;
}

#[tokio::test]
async fn pdf_preserves_layer_defaults_resource_names_and_inherited_stamp_resources() {
    use lopdf::{Document, Object, Stream, dictionary};
    use shared_core::{MediaType, PageKind, PdfSource, Rotation};
    fn layered_pdf(visible: bool, indirect: Option<bool>) -> Vec<u8> {
        let mut doc = Document::with_version("1.7");
        let pages = doc.new_object_id();
        let layer = doc.add_object(
            dictionary! { "Type" => "OCG", "Name" => Object::string_literal("answers") },
        );
        let hidden = doc.add_object(dictionary! {
            "Type" => "OCG", "Name" => Object::string_literal("teacher"),
            "Usage" => dictionary! { "View" => dictionary! { "ViewState" => "OFF" } }
        });
        let event = dictionary! { "Event" => "View", "Category" => vec![Object::from("View")], "OCGs" => vec![hidden.into()] };
        let mut defaults = dictionary! { "BaseState" => if visible {"OFF"} else {"ON"}, "AS" => vec![event.into()] };
        defaults.set(if visible { "ON" } else { "OFF" }, vec![layer.into()]);
        let root = doc.add_object(dictionary! {
            "Type" => "Catalog", "Pages" => pages,
            "OCProperties" => dictionary! { "OCGs" => vec![layer.into(), hidden.into()], "D" => defaults }
        });
        doc.trailer.set("Root", root);
        let rect = |left: i32| vec![Object::from(left), 0.into(), (left + 20).into(), 20.into()];
        let form = dictionary! { "Type" => "XObject", "Subtype" => "Form", "BBox" => rect(0) };
        let mark = doc.add_object(Stream::new(
            form.clone(),
            b"1 0 0 rg 0 0 20 20 re f".to_vec(),
        ));
        let mut form = form;
        let null = indirect.map(|indirect| {
            if indirect {
                Object::Reference(doc.add_object(Object::Null))
            } else {
                Object::Null
            }
        });
        if let Some(value) = &null {
            form.set("Resources", value.clone());
            form.set("Matrix", value.clone());
        }
        let ap = doc.add_object(Stream::new(form, b"/AF Do".to_vec()));
        let stamp = doc.add_object(dictionary! {
            "Type" => "Annot", "Subtype" => "Stamp", "Rect" => rect(60), "AP" => dictionary! { "N" => ap }
        });
        let secret = doc.add_object(dictionary! {
            "Subtype" => "Stamp", "OC" => hidden, "Rect" => rect(90), "AP" => dictionary! { "N" => ap }
        });
        let link = doc.add_object(dictionary! {
            "Subtype" => "Link", "OC" => hidden, "Rect" => rect(90),
            "A" => dictionary! { "S" => "URI", "URI" => Object::string_literal("https://example.org") }
        });
        let content = doc.add_object(Stream::new(dictionary! {}, b"/AF Do /OC /Answer BDC 0 0 1 rg 30 0 20 20 re f EMC /OC /Teacher BDC 90 0 20 20 re f EMC".to_vec()));
        let page = doc.add_object(dictionary! {
            "Type" => "Page", "Parent" => pages, "MediaBox" => vec![0.into(), 0.into(), 110.into(), 20.into()],
            "Contents" => content, "Annots" => vec![stamp.into(), secret.into(), link.into()]
        });
        if let Some(value) = null {
            doc.get_dictionary_mut(page)
                .unwrap()
                .set("Resources", value);
        }
        let resources = dictionary! { "XObject" => dictionary! { "AF" => mark }, "Properties" => dictionary! { "Answer" => layer, "Teacher" => hidden } };
        doc.objects.insert(pages, dictionary! {
            "Type" => "Pages", "Kids" => vec![page.into()], "Count" => 1, "Resources" => resources
        }.into());
        let mut bytes = vec![];
        doc.save_to(&mut bytes).unwrap();
        bytes
    }
    run_test(|app| async move {
        let (_, token) = account(&app, "layers@example.org").await;
        let mut note = NoteDoc::new().unwrap();
        for (visible, indirect) in [
            (false, None),
            (false, Some(false)),
            (false, Some(true)),
            (true, None),
        ] {
            let bytes = layered_pdf(visible, indirect);
            let (hash, _) = app
                .upload_complete_asset(&token, MediaType::Pdf, &bytes)
                .await;
            let source = shared_core::inspect_pdf(hash, &bytes).unwrap().remove(0);
            note.add_page(PageKind::Pdf(source.clone())).unwrap();
            if visible {
                let crop =
                    PdfSource::new(source.hash(), 0, [60., 0., 80., 20.], 1., Rotation::Deg0)
                        .unwrap();
                note.add_page(PageKind::Pdf(crop)).unwrap();
            }
        }
        let pdf = download_pdf(&app, &token, note.replica()).await;
        for i in 0..4 {
            let (pixels, _) = render_page(&pdf, i);
            assert_eq!(pixels.get_pixel(20, 20).0, [255, 0, 0, 255]);
            assert_eq!(pixels.get_pixel(140, 20).0, [255, 0, 0, 255]);
            assert_eq!(pixels.get_pixel(200, 20).0, [255; 4]);
            assert!(!pdf.pages()[i as usize].raw().contains_key(b"Annots"));
            assert_eq!(
                pixels.get_pixel(80, 20).0,
                if i != 3 { [255; 4] } else { [0, 0, 255, 255] }
            );
        }
        let (crop, _) = render_page(&pdf, 4);
        assert_eq!(crop.dimensions(), (40, 40));
        assert_eq!(crop.get_pixel(20, 20).0, [255, 0, 0, 255]);
    })
    .await;
}

#[tokio::test]
async fn dotted_paper_includes_the_top_half_of_the_first_row() {
    run_test(|app| async move {
        let (_, token) = account(&app, "dots@example.org").await;
        let mut doc = NoteDoc::new().unwrap();
        doc.add_page(Default::default()).unwrap();
        let raw = doc.replica().fork_loro();
        let Some(loro::ValueOrContainer::Container(loro::Container::Map(canvas))) =
            raw.get_movable_list("units").get(0)
        else {
            panic!()
        };
        canvas
            .insert(
                "template",
                loro::loro_value!({
                    "pattern":"dotted","paperColor":0xffffffff_u32,"lineColor":0xff000000_u32,
                    "spacing":0.05,"topMargin":0.1
                }),
            )
            .unwrap();
        let frozen = shared_core::NoteReplica::from_snapshot(
            &raw.export(loro::ExportMode::Snapshot).unwrap(),
        )
        .unwrap();
        let pdf = download_pdf(&app, &token, &frozen).await;
        let (pixels, _) = render_page(&pdf, 0);
        let y = pixels.width() / 10;
        for row in [y - 1, y + 1] {
            assert!(
                (0..pixels.width()).any(|x| pixels.get_pixel(x, row)[0] < 180),
                "row {row}"
            );
        }
    })
    .await;
}

#[tokio::test]
async fn pdf_stretched_math_preserves_text_and_clips_delimiters() {
    run_test(|app| async move {
        let (_, token) = account(&app, "math@example.org").await;
        let note = NoteDoc::from_markdown(
            r"$$\begin{pmatrix}1&2&3&4\\5&6&7&8\\9&1&2&3\\4&5&6&7\end{pmatrix}$$

$$\underbrace{a+b+c+d}$$

$$\overbrace{1+2+3+4}$$

$$\xrightarrow{abcdef}$$"
                .into(),
        )
        .unwrap();
        let pdf = download_pdf(&app, &token, note.replica()).await;
        let (pixels, text) = render_page(&pdf, 0);
        assert!(
            text.contains("5 6 7 8") && text.contains("𝑎𝑏𝑐𝑑𝑒𝑓"),
            "{text}"
        );
        // Both parentheses must span all four rows, without ink in the margin.
        let dark = |x, y| pixels.get_pixel(x, y)[0] < 185;
        assert!((0..90).all(|y| (480..710).all(|x| !dark(x, y))));
        for y in [112, 168, 236] {
            assert!((498..524).any(|x| dark(x, y)) && (666..692).any(|x| dark(x, y)));
        }
        // Each brace spans both halves of the expression.
        for y in [348, 428] {
            for start in [525, 605] {
                assert!(
                    (start..start + 55)
                        .filter(|&x| (y - 3..=y + 3).any(|row| dark(x, row)))
                        .count()
                        > 45
                );
            }
        }
    })
    .await;
}

#[tokio::test]
async fn pdf_converts_cmyk_and_excludes_trailing_jpeg_data() {
    use shared_core::markdown::{Edit, EmbedContent, ImageSource};
    run_test(|app| async move {
        let (_, token) = account(&app, "photo@example.org").await;
        let mut note = NoteDoc::from_markdown("A".into()).unwrap();
        let id = note.replica().markdown().unwrap()[0].id;
        let tail = b"private-motion-photo-payload";
        let original =
            include_bytes!("../../tests/fixtures/media/large_meta_320x240.jpg").as_slice();
        for data in [
            original,
            include_bytes!("../../tests/fixtures/media/cmyk_red_8x8.jpg").as_slice(),
        ] {
            let bytes = [data, tail].concat();
            app.upload_complete_asset(&token, shared_core::MediaType::Jpeg, &bytes)
                .await;
            note.edit_markdown(
                &shared_core::WireVersion::from_vv(&note.version()).unwrap(),
                Edit::Embed {
                    id,
                    block: 0,
                    offset: 1,
                    content: EmbedContent::ImageBlock {
                        source: ImageSource::inspect(&bytes).unwrap(),
                        text: String::new(),
                    },
                },
            )
            .unwrap();
        }
        let pdf = download_pdf(&app, &token, note.replica()).await;
        assert!(
            pdf.data()
                .as_ref()
                .windows(original.len())
                .any(|s| s == original)
        );
        assert!(!pdf.data().as_ref().windows(tail.len()).any(|s| s == tail));
        let (pixels, _) = render_page(&pdf, 0);
        let red = pixels
            .pixels()
            .filter(|p| p[0] > 220 && p[1] < 35 && p[2] < 35)
            .count();
        assert!(red > 5000, "red pixels {red}");
    })
    .await;
}

#[tokio::test]
async fn pdf_respects_membership_and_preserves_disjoint_relative_links() {
    use hayro_syntax::object::{Array, Dict};
    run_test(|app| async move {
        let (_, token) = account(&app, "membership@example.org").await;
        let (note, _) = membership_note(&app, &token).await;
        let pdf = download_pdf(&app, &token, note.replica()).await;
        let (pixels, _) = render_page(&pdf, 0);
        assert_eq!(pixels.get_pixel(20, 20).0, [255; 4]);
        assert_eq!(pixels.get_pixel(60, 20).0, [255, 0, 0, 255]);
        assert_eq!(pixels.get_pixel(100, 20).0, [255, 0, 0, 255]);
        for i in 0..18 {
            assert_eq!(
                pixels.get_pixel(20 + 40 * i, 50).0,
                if i % 2 == 0 {
                    [255; 4]
                } else {
                    [255, 0, 0, 255]
                },
                "stamp {i}"
            );
        }
        let links = pdf.pages()[0].raw().get::<Array>(b"Annots").unwrap();
        let mut areas = vec![];
        for link in links.iter::<Dict>() {
            let action = link.get::<Dict>(b"A").unwrap();
            assert_eq!(
                action
                    .get::<hayro_syntax::object::String>(b"URI")
                    .unwrap()
                    .as_bytes(),
                b"https://example.org/course/notes.html"
            );
            areas.push(
                link.get::<Array>(b"Rect")
                    .unwrap()
                    .iter::<f64>()
                    .collect::<Vec<_>>(),
            );
        }
        areas.sort_by(|a, b| a[0].total_cmp(&b[0]).then(a[1].total_cmp(&b[1])));
        let expected: Vec<_> = (1..18)
            .step_by(2)
            .flat_map(|i| {
                let x = f64::from(i * 20);
                [vec![x, 0., x + 20., 10.], vec![x, 20., x + 20., 30.]]
            })
            .collect();
        assert_eq!(areas, expected);
    })
    .await;
}

#[tokio::test]
async fn pdf_keeps_inline_formula_links() {
    use hayro_syntax::object::{Array, Dict};
    run_test(|app| async move {
        let (_, token) = account(&app, "formula-link@example.org").await;
        let note = NoteDoc::from_markdown("[$x^2$](https://example.org/math)".into()).unwrap();
        let pdf = download_pdf(&app, &token, note.replica()).await;
        let links = pdf.pages()[0].raw().get::<Array>(b"Annots").unwrap();
        let link = links.iter::<Dict>().next().unwrap();
        let action = link.get::<Dict>(b"A").unwrap();
        assert_eq!(
            action
                .get::<hayro_syntax::object::String>(b"URI")
                .unwrap()
                .as_bytes(),
            b"https://example.org/math"
        );
        let rect = link
            .get::<Array>(b"Rect")
            .unwrap()
            .iter::<f64>()
            .collect::<Vec<_>>();
        assert!(rect[2] > rect[0] && rect[3] > rect[1]);
    })
    .await;
}

#[test]
fn highlighter_blends_once_per_stroke_and_restores_normal_alpha() {
    use shared_core::{ExportUnit, InkPoint, Pen, Points};
    use std::sync::Arc;

    let mut note = NoteDoc::new().unwrap();
    let id = note.add_page(Default::default()).unwrap();
    let mut draw = |color, multiply, coords: &[[f32; 2]]| {
        let mut pen = Pen::new(color, 0.04, 0.).unwrap();
        pen.multiply = multiply;
        let samples: Vec<_> = coords
            .iter()
            .map(|&[u, v]| InkPoint {
                u,
                v,
                pressure: 0.5,
            })
            .collect();
        note.add_stroke(id, Points::new(&samples).unwrap(), pen)
            .unwrap();
    };
    draw(0xff4080c0, false, &[[0.1, 0.3], [0.9, 0.3]]);
    // Retrace part of the first highlight, then cross it with a separate stroke.
    draw(0x80ffff00, true, &[[0.1, 0.3], [0.9, 0.3], [0.5, 0.3]]);
    draw(0x80ffff00, true, &[[0.6, 0.2], [0.6, 0.4]]);
    draw(0x80ffff00, false, &[[0.8, 0.2], [0.8, 0.4]]);

    let view = note.replica().export_view().unwrap();
    let alive = Arc::new(());
    let (mut book, _) = shared_export::pdf::Book::new(
        &view,
        Default::default(),
        Vec::new(),
        Arc::downgrade(&alive),
    )
    .unwrap();
    let ExportUnit::Page(page, paper) = &view.units[0] else {
        panic!()
    };
    book.page(page, *paper).unwrap();
    let pdf = hayro_syntax::Pdf::new(book.finish("Ink", vec![]).unwrap()).unwrap();
    let (image, _) = render_page(&pdf, 0);
    let scale = image.width() as f32;
    let check = |x: f32, expected: [u8; 3]| {
        let pixel = image.get_pixel((x * scale) as u32, (0.3 * scale) as u32);
        assert!(
            expected
                .iter()
                .enumerate()
                .all(|(i, c)| pixel[i].abs_diff(*c) <= 3),
            "x={x}: {pixel:?}"
        );
    };
    check(0.2, [64, 128, 96]);
    check(0.7, [64, 128, 96]);
    check(0.6, [64, 128, 48]);
    check(0.8, [160, 192, 48]);
}
