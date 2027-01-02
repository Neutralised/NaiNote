use loro::{
    Container, ExportMode, JsonMapOp, JsonOpContent, LoroDoc, LoroMap, LoroText, LoroValue,
    ValueOrContainer, loro_value,
};
use shared_core::{
    Error, NoteDoc, PageKind, PdfSource, Pen, Points, Result, Rotation, Uuid, VersionVector,
    WriterState,
};

fn map(value: Option<ValueOrContainer>) -> LoroMap {
    let Some(ValueOrContainer::Container(Container::Map(map))) = value else {
        panic!("expected a map in the exported note");
    };
    map
}

fn first_stroke(remote: &LoroDoc) -> LoroMap {
    let page = map(remote.get_movable_list("units").get(0));
    let Some(ValueOrContainer::Container(Container::MovableList(ink))) = page.get("ink") else {
        panic!("expected an ink layer");
    };
    map(ink.get(0))
}

fn ink_fixture() -> Result<(NoteDoc, LoroDoc, LoroMap, LoroMap)> {
    let mut note = NoteDoc::new()?;
    let page_id = note.add_page(PageKind::default())?;
    note.add_stroke(page_id, Points::from_bytes([0; 12])?, Pen::default())?;
    let remote = LoroDoc::from_snapshot(&note.snapshot()?)?;
    let page = map(remote.get_movable_list("units").get(0));
    let stroke = first_stroke(&remote);
    Ok((note, remote, page, stroke))
}

#[test]
fn new_strokes_identify_their_geometry() -> Result<()> {
    let (_, _, _, stroke) = ink_fixture()?;
    assert_eq!(stroke.get_value()["geometry"]["kind"], "stroke".into());
    Ok(())
}

// Vary the original write so the geometry parser sees the input without
// first triggering the immutable-field check.
fn with_geometry(geometry: LoroValue) -> Result<NoteDoc> {
    let (_, remote, _, _) = ink_fixture()?;
    let mut history = remote
        .export_json_updates_without_peer_compression(&VersionVector::new(), &remote.oplog_vv())?;
    for change in &mut history.changes {
        for op in &mut change.ops {
            if let JsonOpContent::Map(JsonMapOp::Insert { key, value }) = &mut op.content
                && key == "geometry"
            {
                *value = geometry.clone();
            }
        }
    }
    let source = LoroDoc::new();
    source.import_json_updates(history)?;
    NoteDoc::from_snapshot(&source.export(ExportMode::Snapshot)?)
}

#[test]
fn geometry_requires_an_explicit_known_kind() {
    assert!(matches!(
        with_geometry(loro_value!({"pointsBin": vec![0u8; 12]})),
        Err(Error::Invalid(_))
    ));
    assert!(matches!(
        with_geometry(loro_value!({"kind":"ellipse"})),
        Err(Error::UnsupportedFeature(_))
    ));
    assert!(matches!(
        with_geometry(loro_value!({"kind":"bogus", "pointsBin": vec![0u8; 12]})),
        Err(Error::Invalid(_))
    ));
}

#[test]
fn double_precision_pressure_response_survives_import_and_recovery() -> Result<()> {
    let (mut note, remote, _, stroke) = ink_fixture()?;
    for thinning in [0.1_f64, 5.0 / 9.0] {
        let mut brush = stroke.get_value()["brush"].clone().into_map().unwrap();
        brush.make_mut().insert("thinning".into(), thinning.into());
        stroke.insert("brush", LoroValue::Map(brush))?;
        note.merge(&remote.export(ExportMode::updates(&note.version()))?)?;
        let reopened = NoteDoc::from_snapshot(&note.snapshot()?)?;
        assert_eq!(reopened.view()?, note.view()?);
        assert_eq!(
            note.view()?.pages[0].strokes[0].pen.thinning(),
            thinning as f32
        );
    }
    let mut brush = stroke.get_value()["brush"].clone().into_map().unwrap();
    // Narrowing this value first would silently round it down to 1.0.
    brush
        .make_mut()
        .insert("thinning".into(), (1.0 + f64::EPSILON).into());
    stroke.insert("brush", LoroValue::Map(brush))?;
    assert!(matches!(
        note.merge(&remote.export(ExportMode::updates(&note.version()))?),
        Err(Error::Invalid(_))
    ));
    Ok(())
}

#[test]
fn custom_default_height_applies_only_to_new_default_canvases() -> Result<()> {
    let (mut note, remote, _, _) = ink_fixture()?;
    remote.get_map("meta").insert("defaultPageHeight", 0.75)?;
    note.merge(&remote.export(ExportMode::updates(&note.version()))?)?;
    let canvas = note.view()?.default_canvas;
    assert_eq!(canvas.height(), 0.75);
    note.add_page(PageKind::Canvas(canvas))?;
    let reopened = NoteDoc::from_snapshot(&note.snapshot()?)?;
    let view = reopened.view()?;
    assert_eq!(view.pages[0].kind, PageKind::default());
    assert_eq!(view.pages[1].kind, PageKind::Canvas(canvas));
    Ok(())
}

#[test]
fn creation_masks_hide_objects_and_revealing_them_keeps_other_masks() -> Result<()> {
    let (mut note, remote, page, stroke) = ink_fixture()?;
    let hidden = map(page.get("hiddenBy"));
    let erased = map(stroke.get("erasedSpans"));
    let deletion = Uuid::now_v7();
    let mask = loro_value!([{"start": 0.0, "end": 1.0}]);
    hidden.insert("init", true)?;
    erased.insert("init", mask.clone())?;
    erased.insert(&deletion.to_string(), mask)?;
    note.merge(&remote.export(ExportMode::updates(&note.version()))?)?;
    let view = note.view()?;
    assert!(view.pages[0].creation_undone);
    assert!(view.pages[0].strokes[0].creation_undone);
    assert_eq!(view.visible_pages().count(), 0);
    assert_eq!(view.pages[0].visible_strokes().count(), 0);
    assert_eq!(NoteDoc::from_snapshot(&note.snapshot()?)?.view()?, view);
    hidden.delete("init")?;
    erased.delete("init")?;
    note.merge(&remote.export(ExportMode::updates(&note.version()))?)?;
    let visible = note.view()?;
    assert!(!visible.pages[0].creation_undone);
    assert!(!visible.pages[0].strokes[0].creation_undone);
    assert_eq!(visible.visible_pages().count(), 1);
    assert_eq!(visible.pages[0].strokes[0].erased_by, [deletion].into());
    assert_eq!(visible.pages[0].visible_strokes().count(), 0);
    Ok(())
}

#[test]
fn missing_or_repeated_undo_does_not_advance_the_writer() -> Result<()> {
    let mut note = NoteDoc::new()?;
    let page = note.add_page(PageKind::default())?;
    let deletion = note.delete_page(page)?;
    note.undo_delete(page, deletion)?;
    let writer = note.writer_state();
    let version = note.version();
    note.undo_delete(page, deletion)?;
    note.undo_delete(page, Uuid::now_v7())?;
    note.undo_erase(page, Uuid::now_v7())?;
    note.restore_page(page)?;
    assert_eq!(note.version(), version);
    assert_eq!(note.writer_state(), writer);
    Ok(())
}

#[test]
fn invalid_history_is_rejected_regardless_of_sync_boundaries() -> Result<()> {
    for remove in [false, true] {
        let mut fresh = NoteDoc::new()?;
        let mut seen = NoteDoc::from_snapshot(&fresh.snapshot()?)?;
        seen.add_page(PageKind::default())?;
        let checkpoint = seen.snapshot()?;
        let remote = LoroDoc::from_snapshot(&checkpoint)?;
        let units = remote.get_movable_list("units");
        if remove {
            units.delete(0, 1)?;
        } else {
            map(units.get(0)).insert("unitId", Uuid::now_v7().to_string())?;
        }
        let before = fresh.version();
        let together = remote.export(ExportMode::updates(&before))?;
        let later = remote.export(ExportMode::updates(&seen.version()))?;
        assert!(matches!(fresh.merge(&together), Err(Error::Immutable(_))));
        assert_eq!(fresh.version(), before);
        assert!(matches!(seen.merge(&later), Err(Error::Immutable(_))));
        assert!(matches!(
            NoteDoc::recover(Some(&checkpoint), [later.as_slice()], None),
            Err(Error::Immutable(_))
        ));
        assert!(matches!(
            NoteDoc::from_snapshot(&remote.export(ExportMode::Snapshot)?),
            Err(Error::Immutable(_))
        ));
    }
    Ok(())
}

#[test]
fn reverting_an_illegal_write_does_not_hide_it_from_validation() -> Result<()> {
    let (mut note, remote, page, _) = ink_fixture()?;
    let original = page.get_value()["unitId"].clone();
    page.insert("unitId", Uuid::now_v7().to_string())?;
    remote.commit();
    page.insert("unitId", original)?;
    let delta = remote.export(ExportMode::updates(&note.version()))?;
    assert!(matches!(note.merge(&delta), Err(Error::Immutable(_))));
    Ok(())
}

#[test]
fn a_writer_record_from_another_document_is_an_error() -> Result<()> {
    let checkpoint = NoteDoc::new()?.snapshot()?;
    let writer = NoteDoc::new()?.writer_state();
    assert!(matches!(
        NoteDoc::recover(Some(&checkpoint), [], Some(writer)),
        Err(Error::WrongDocument)
    ));
    Ok(())
}

#[test]
fn parse_writer_records_before_reusing_an_identity() -> Result<()> {
    let note = NoteDoc::new()?;
    let writer = note.writer_state();
    let parsed = WriterState::new(writer.doc_id(), writer.peer_id(), writer.next_counter())?;
    assert_eq!(parsed, writer);
    assert!(WriterState::new(note.id(), writer.peer_id(), -1).is_err());
    assert!(WriterState::new(note.id(), u64::MAX, 0).is_err());
    assert!(WriterState::new(Uuid::nil(), 1, 0).is_err());
    Ok(())
}

#[test]
fn failed_save_and_retried_merge_publish_exactly_once() -> Result<()> {
    let mut local = NoteDoc::new()?;
    let mut other = NoteDoc::from_snapshot(&local.snapshot()?)?;
    let before = local.version();
    let writer = local.writer_state();
    let page = other.add_page(PageKind::default())?;
    let delta = other.updates_since(&before)?;
    let failed = local.merge_with(&delta, |_, _, _| Err(Error::Invalid("failed save")));
    assert!(matches!(failed, Err(Error::Invalid("failed save"))));
    assert_eq!(local.version(), before);
    assert!(local.view()?.pages.is_empty());
    let mut saved = None;
    for _ in 0..2 {
        local.merge_with(&delta, |view, version, next| -> Result<()> {
            assert!(saved.is_none());
            saved = Some((view.clone(), version.clone(), next));
            Ok(())
        })?;
    }
    assert_eq!(saved, Some((local.view()?, other.version(), writer)));
    local.add_stroke(page, Points::from_bytes([0; 12])?, Pen::default())?;
    assert_eq!(local.view()?.pages[0].strokes.len(), 1);
    Ok(())
}

#[test]
fn partial_dot_and_malformed_masks_leave_the_replica_untouched() -> Result<()> {
    let (mut note, remote, _, stroke) = ink_fixture()?;
    let before = note.version();
    let masks = map(stroke.get("erasedSpans"));
    let key = Uuid::now_v7().to_string();
    masks.insert(&key, loro_value!([{"start":0.0, "end":0.5}]))?;
    assert!(matches!(
        note.merge(&remote.export(ExportMode::updates(&before))?),
        Err(Error::Invalid(_))
    ));
    masks.insert(&key, loro_value!([{"start":0.0, "end":2.0}]))?;
    assert!(matches!(
        note.merge(&remote.export(ExportMode::updates(&before))?),
        Err(Error::Invalid(_))
    ));
    assert_eq!(note.version(), before);
    Ok(())
}

fn assert_invalid(note: &mut NoteDoc, remote: &LoroDoc) -> Result<()> {
    let before = note.version();
    let snapshot = remote.export(ExportMode::Snapshot)?;
    let delta = remote.export(ExportMode::updates(&before))?;
    let opened = NoteDoc::from_snapshot(&snapshot).map(|_| ());
    assert!(matches!(opened, Err(Error::Invalid(_))), "{opened:?}");
    let merged = note.merge(&delta);
    assert!(matches!(merged, Err(Error::Invalid(_))), "{merged:?}");
    assert_eq!(note.version(), before);
    Ok(())
}

fn change_field(map: &LoroMap, key: &str, field: &str, value: LoroValue) -> Result<()> {
    let mut record = map.get_value()[key].clone().into_map().unwrap();
    record.make_mut().insert(field.into(), value);
    map.insert(key, LoroValue::Map(record))?;
    Ok(())
}

#[test]
fn bad_brush_parameters_are_invalid_even_for_an_unsupported_pen() -> Result<()> {
    for (key, value) in [
        ("streamline", f64::NAN.into()),
        ("streamline", f64::INFINITY.into()),
        ("streamline", (-5.0).into()),
        ("streamline", 1.0.into()),
        ("taperStart", (-0.1).into()),
        ("taperEnd", f64::NAN.into()),
        ("chiselAspect", 0.0.into()),
        ("chiselAspect", 1.01.into()),
        ("chiselAngle", f64::NEG_INFINITY.into()),
        ("tip", "bogus".into()),
        ("capStart", "bogus".into()),
        ("capEnd", "bogus".into()),
        ("blend", "bogus".into()),
        ("easing", "bogus".into()),
        ("dashPattern", loro_value!(["nan", 1.0])),
        ("dashPattern", loro_value!([1.0])),
        ("dashPattern", loro_value!([1.0, 0.0])),
        ("dashPattern", loro_value!([f64::INFINITY, 1.0])),
        ("extra", true.into()),
    ] {
        let (mut note, remote, _, stroke) = ink_fixture()?;
        change_field(&stroke, "brush", "tip", "uniform".into())?;
        change_field(&stroke, "brush", key, value)?;
        assert_invalid(&mut note, &remote)?;
    }
    Ok(())
}

#[test]
fn valid_alternative_brush_and_paper_are_recognized() -> Result<()> {
    let (mut note, remote, _, stroke) = ink_fixture()?;
    for (key, value) in [
        ("tip", "uniform".into()),
        ("dashPattern", loro_value!([1.0, 2.0])),
        ("capStart", "butt".into()),
        ("capEnd", "square".into()),
        ("blend", "multiply".into()),
        ("easing", "sine".into()),
    ] {
        change_field(&stroke, "brush", key, value)?;
    }
    assert!(matches!(
        note.merge(&remote.export(ExportMode::Snapshot)?),
        Err(Error::UnsupportedFeature(_))
    ));
    let (mut note, remote, page, _) = ink_fixture()?;
    for pattern in ["lined", "grid", "dotted", "cornell"] {
        change_field(&page, "template", "pattern", pattern.into())?;
        assert!(matches!(
            note.merge(&remote.export(ExportMode::Snapshot)?),
            Err(Error::UnsupportedFeature(_))
        ));
    }
    change_field(&page, "template", "pattern", "bogus".into())?;
    assert_invalid(&mut note, &remote)?;
    change_field(
        &remote.get_map("meta"),
        "defaultTemplate",
        "pattern",
        "bogus".into(),
    )?;
    change_field(&page, "template", "pattern", "blank".into())?;
    assert_invalid(&mut note, &remote)
}

#[test]
fn replacement_requires_a_valid_id_and_a_full_domain_mask() -> Result<()> {
    for (key, end) in [
        ("replaced:bad-id".to_owned(), 0.5),
        (format!("replaced:{}", Uuid::now_v7()), 0.5),
        ("init".to_owned(), 0.5),
    ] {
        let (mut note, remote, _, stroke) = ink_fixture()?;
        map(stroke.get("erasedSpans")).insert(&key, loro_value!([{"start":0.0, "end":end}]))?;
        assert_invalid(&mut note, &remote)?;
    }
    let (mut note, remote, _, stroke) = ink_fixture()?;
    map(stroke.get("erasedSpans")).insert(
        &format!("replaced:{}", Uuid::now_v7()),
        loro_value!([{"start":0.0, "end":1.0}]),
    )?;
    assert!(matches!(
        note.merge(&remote.export(ExportMode::Snapshot)?),
        Err(Error::UnsupportedFeature(_))
    ));
    Ok(())
}

#[test]
fn sections_require_valid_markers_common_fields_and_unique_ids() -> Result<()> {
    let (mut note, remote, page, _) = ink_fixture()?;
    let section = remote
        .get_movable_list("units")
        .insert_container(0, LoroMap::new())?;
    section.insert("kind", "markdownSection")?;
    section.insert_container("layers", loro::LoroMovableList::new())?;
    section.insert_container("flow", LoroText::new())?;
    section.insert_container("blocks", LoroMap::new())?;
    section.insert_container("hiddenBy", LoroMap::new())?;
    assert_invalid(&mut note, &remote)?;
    section.insert("unitId", page.get_value()["unitId"].clone())?;
    assert_invalid(&mut note, &remote)?;

    let (mut note, remote, _, _) = ink_fixture()?;
    let section = remote
        .get_movable_list("units")
        .push_container(LoroMap::new())?;
    section.insert("kind", "markdownSection")?;
    section.insert_container("layers", loro::LoroMovableList::new())?;
    section.insert("unitId", Uuid::now_v7().to_string())?;
    section.insert_container("flow", LoroText::new())?;
    section.insert_container("blocks", LoroMap::new())?;
    assert_invalid(&mut note, &remote)?;
    let hidden = section.insert_container("hiddenBy", LoroMap::new())?;
    note.merge(&remote.export(ExportMode::Snapshot)?)?;
    hidden.insert("bad-id", true)?;
    assert_invalid(&mut note, &remote)
}

#[test]
fn page_fields_are_exclusive_on_initial_load_and_cannot_be_added_later() -> Result<()> {
    let pdf = PdfSource::new(
        "ff".repeat(32),
        0,
        [0.0, 0.0, 100.0, 100.0],
        1.0,
        Rotation::Deg0,
    )?;
    for (kind, key, value) in [
        (PageKind::Pdf(pdf), "height", 1.0.into()),
        (
            PageKind::default(),
            "source",
            loro_value!({"hash":"ff".repeat(32),"pageIndex":0,"viewBox":[0.0,0.0,100.0,100.0],"userUnit":1.0,"rotation":0}),
        ),
    ] {
        let mut fresh = NoteDoc::new()?;
        let mut seen = NoteDoc::from_snapshot(&fresh.snapshot()?)?;
        seen.add_page(kind)?;
        let checkpoint = seen.snapshot()?;
        let remote = LoroDoc::from_snapshot(&checkpoint)?;
        map(remote.get_movable_list("units").get(0)).insert(key, value)?;
        assert_invalid(&mut fresh, &remote)?;
        let before = seen.version();
        let delta = remote.export(ExportMode::updates(&before))?;
        assert!(matches!(seen.merge(&delta), Err(Error::Immutable(_))));
        assert_eq!(seen.version(), before);
        assert!(matches!(
            NoteDoc::recover(Some(&checkpoint), [delta.as_slice()], None),
            Err(Error::Invalid(_))
        ));
    }
    Ok(())
}

#[test]
fn transformed_highlighter_uses_page_coordinates_and_keeps_local_samples() -> Result<()> {
    use shared_core::{Eraser, InkPoint};
    let mut doc = NoteDoc::new()?;
    let page = doc.add_page(PageKind::default())?;
    let at = |u, v| InkPoint {
        u,
        v,
        pressure: 0.5,
    };
    let local = Points::new(&[at(0.1, 0.1), at(0.3, 0.1)])?;
    let mut pen = Pen::new(0x80ffeb3b, 0.025, 0.)?;
    pen.multiply = true;
    let id = doc.add_stroke(page, local, pen)?;
    doc.add_stroke(
        page,
        Points::new(&[at(0.6, 0.3), at(0.6, 0.7)])?,
        Pen::default(),
    )?;
    let remote = LoroDoc::from_snapshot(&doc.snapshot()?)?;
    let stroke = first_stroke(&remote);
    assert_eq!(stroke.get_value()["brush"]["blend"], "multiply".into());
    let angle = std::f64::consts::FRAC_PI_2;
    stroke.insert(
        "transform",
        loro_value!({"scale":2.0,"angle":angle,"tx":0.8,"ty":0.1}),
    )?;
    doc.merge(&remote.export(ExportMode::Snapshot)?)?;
    let view = doc.view()?;
    let ink = &view.pages[0].strokes[0];
    assert!(ink.pen.multiply);
    let android = Points::from_bytes(ink.page_points_bin())?;
    assert_eq!(android.iter().next().unwrap(), at(0.6, 0.3));
    let path = ink.visible_paths().next().unwrap();
    assert_eq!(path.len(), 2);
    for ([x, y, r], expected_y) in path.into_iter().zip([0.3, 0.7]) {
        assert!(
            (x - 0.6).abs() < 1e-6 && (y - expected_y).abs() < 1e-6 && (r - 0.025).abs() < 1e-6
        );
    }
    let mode = Eraser {
        filter: shared_core::EraseFilter::MultiplyOnly,
        ..Eraser::PARTIAL
    };
    let tap = |x, y| Points::new(&[at(x, y)]);
    assert_eq!(
        doc.erase_batch(page, mode, 0.015, None, &tap(0.2, 0.1)?, true)?
            .1,
        0
    );
    let (hits, count) = doc.erase_batch(page, mode, 0.015, None, &tap(0.6, 0.5)?, true)?;
    assert_eq!(count, 1);
    assert_eq!(hits[0].object_id, id);
    assert_eq!(doc.view()?.pages[0].strokes[1], view.pages[0].strokes[1]);
    assert!((hits[0].visible[0].end - 0.4).abs() < 1e-6);
    let snapshot = doc.snapshot()?;
    let saved = LoroDoc::from_snapshot(&snapshot)?;
    assert_eq!(
        first_stroke(&saved).get_value()["geometry"],
        stroke.get_value()["geometry"]
    );
    assert_eq!(NoteDoc::from_snapshot(&snapshot)?.view()?, doc.view()?);
    Ok(())
}

#[test]
fn finite_transform_outside_client_range_remains_valid_on_server() -> Result<()> {
    let (_, remote, _, stroke) = ink_fixture()?;
    change_field(&stroke, "transform", "tx", f64::MAX.into())?;
    let snapshot = remote.export(ExportMode::Snapshot)?;
    shared_core::NoteReplica::from_snapshot(&snapshot)?;
    assert!(matches!(
        NoteDoc::from_snapshot(&snapshot),
        Err(Error::UnsupportedFeature(_))
    ));
    Ok(())
}

#[test]
fn parallel_eraser_just_outside_translated_line_does_not_cut_it() -> Result<()> {
    use shared_core::{Eraser, InkPoint};
    let mut doc = NoteDoc::new()?;
    let page = doc.add_page(PageKind::default())?;
    let line = |y| {
        Points::new(&[0.1, 0.9].map(|u| InkPoint {
            u,
            v: y,
            pressure: 0.5,
        }))
    };
    let mut pen = Pen::new(0x80ffeb3b, 0.025, 0.)?;
    pen.multiply = true;
    doc.add_stroke(page, line(0.3)?, pen)?;
    let remote = doc.replica().fork_loro();
    change_field(&first_stroke(&remote), "transform", "ty", 0.2.into())?;
    doc.merge(&remote.export(ExportMode::Snapshot)?)?;
    // f64::from(0.3f32) + 0.2 is just above 0.5. Rounding to f32 would erase the whole line.
    let mode = Eraser {
        filter: shared_core::EraseFilter::MultiplyOnly,
        ..Eraser::PARTIAL
    };
    assert_eq!(
        doc.erase_batch(page, mode, 0.015625, None, &line(0.484375)?, true)?
            .1,
        0
    );
    assert_eq!(
        doc.erase_batch(page, mode, 0.015625, None, &line(0.484376)?, true)?
            .1,
        1
    );
    Ok(())
}

fn embedded_ink_fixture(multiply: bool) -> Result<(NoteDoc, LoroDoc, LoroMap)> {
    use shared_core::{
        WireVersion,
        markdown::{Edit, EmbedContent},
    };
    let mut doc = NoteDoc::from_markdown("A".into())?;
    let id = doc.replica().markdown()?[0].id;
    for edit in [
        Edit::Embed {
            id,
            block: 0,
            offset: 1,
            content: EmbedContent::InkBlock,
        },
        Edit::Draw {
            id,
            block: 1,
            samples: vec![[0.125, 0.15, 0.5], [0.25, 0.05, 0.5], [0.4, 0.35, 0.5]],
            color: 0x80ffeb3b,
            width: 0.025,
            thinning: 0.,
            multiply,
        },
    ] {
        doc.edit_markdown(&WireVersion::from_vv(&doc.version())?, edit)?;
    }
    let original = doc.replica().markdown()?.remove(0);
    let raw = doc.replica().fork_loro();
    let unit = map(raw.get_movable_list("units").get(0));
    let blocks = map(unit.get("blocks"));
    let block = map(blocks.get(&original.blocks[1].id.unwrap().to_string()));
    let Some(ValueOrContainer::Container(Container::MovableList(ink))) = block.get("ink") else {
        panic!()
    };
    let stroke = map(ink.get(0));
    Ok((doc, raw, stroke))
}

#[test]
fn changing_only_embedded_ink_blend_invalidates_the_published_layout_input() -> Result<()> {
    let (mut doc, raw, stroke) = embedded_ink_fixture(false)?;
    let original = doc.replica().markdown()?.remove(0);
    for (blend, multiply) in [("multiply", true), ("normal", false)] {
        change_field(&stroke, "brush", "blend", blend.into())?;
        doc.merge(&raw.export(ExportMode::Snapshot)?)?;
        let current = doc.replica().markdown()?.remove(0);
        assert_eq!(current.blocks[1].ink[0].multiply, multiply);
        assert_eq!(current.source_hash != original.source_hash, multiply);
    }
    Ok(())
}

#[test]
fn split_mask_validates_uuid_v7_dot_rule_and_transformed_split() -> Result<()> {
    // 1. Invalid UUID after "split:" is rejected.
    let (mut note, remote, _, stroke) = ink_fixture()?;
    let masks = map(stroke.get("erasedSpans"));
    masks.insert(
        "split:not-a-uuid",
        loro_value!([{"start": 0.0, "end": 1.0}]),
    )?;
    assert_invalid(&mut note, &remote)?;

    // 2. Partial "split:<v7>" on a 1-point dot stroke is rejected.
    let (mut note, remote, _, stroke) = ink_fixture()?;
    let masks = map(stroke.get("erasedSpans"));
    masks.insert(
        &format!("split:{}", Uuid::now_v7()),
        loro_value!([{"start": 0.0, "end": 0.5}]),
    )?;
    assert_invalid(&mut note, &remote)?;

    // 3. Non-identity transform (scale=2, angle=pi/2) split preserves local pointsBin & scaled width.
    let mut doc = NoteDoc::new()?;
    let page = doc.add_page(PageKind::default())?;
    let stroke_id = doc.add_stroke(
        page,
        Points::new(&[
            shared_core::InkPoint {
                u: 0.0,
                v: 0.0,
                pressure: 0.5,
            },
            shared_core::InkPoint {
                u: 0.1,
                v: 0.0,
                pressure: 0.5,
            },
            shared_core::InkPoint {
                u: 0.2,
                v: 0.0,
                pressure: 0.5,
            },
        ])?,
        Pen::new(0xff3553cd, 0.01, 0.0)?,
    )?;
    let raw = doc.replica().fork_loro();
    let st = first_stroke(&raw);
    change_field(&st, "transform", "scale", 2.0.into())?;
    change_field(
        &st,
        "transform",
        "angle",
        std::f64::consts::FRAC_PI_2.into(),
    )?;
    change_field(&st, "transform", "tx", 0.5.into())?;
    change_field(&st, "transform", "ty", 0.2.into())?;
    doc.merge(&raw.export(ExportMode::Snapshot)?)?;
    // Projected line now goes vertically from (0.5, 0.2) to (0.5, 0.6) with scaled width 0.02.
    // Erase middle [0.75, 1.25] -> top [0, 0.75] (y=0.2..0.35) and bottom [1.25, 2.0] (y=0.45..0.6).
    doc.erase_ranges(
        page,
        [(
            stroke_id,
            vec![shared_core::InkRange {
                start: 0.75,
                end: 1.25,
            }],
        )]
        .into(),
    )?;
    let sel = doc.lasso_select(page, &[[0.4, 0.15], [0.6, 0.15], [0.6, 0.40], [0.4, 0.40]])?;
    assert_eq!(sel.items.len(), 1);
    assert!(!sel.items[0].whole);
    let moved = doc.translate_strokes(page, &sel.items, 0.2, 0.1)?;
    let new_stroke = &moved
        .strokes
        .iter()
        .find(|s| s.after_id == Some(stroke_id))
        .unwrap()
        .stroke;
    // Scaled width must remain 0.02 (0.01 * 2.0), and start point must be at (0.7, 0.3).
    assert!((new_stroke.pen.width() - 0.02).abs() < 1e-6);
    let pts = new_stroke.visible_paths().next().unwrap();
    assert!((pts[0][0] - 0.7).abs() < 1e-5 && (pts[0][1] - 0.3).abs() < 1e-5);
    assert!(
        (pts.last().unwrap()[0] - 0.7).abs() < 1e-5 && (pts.last().unwrap()[1] - 0.45).abs() < 1e-5
    );
    // Validate via NoteReplica::from_snapshot (v5 validator).
    shared_core::NoteReplica::from_snapshot(&doc.snapshot()?)?;
    Ok(())
}

#[test]
fn rotated_ink_block_matches_wasm_layout_hash() -> Result<()> {
    let (mut doc, raw, stroke) = embedded_ink_fixture(true)?;
    // WebAssembly sourceHash for the same snapshots. Native sin_cos rounded
    // differently on Windows (45 degrees) and Linux (46 degrees).
    for (degrees, expected) in [
        (
            45_f64,
            "e98e7c3821d283082bff7ae2d1cbb296423dedcec6681c29a3ccbda696ee0d03",
        ),
        (
            46_f64,
            "d8de1ac953f5c125d0269ba5e437865657dcf3eb9a122ced863d3aea094c80e4",
        ),
    ] {
        let angle = degrees.to_radians();
        stroke.insert(
            "transform",
            loro_value!({"scale":1.0,"angle":angle,"tx":0.25,"ty":0.1}),
        )?;
        doc.merge(&raw.export(ExportMode::Snapshot)?)?;
        assert_eq!(
            doc.replica().markdown()?[0].source_hash.to_string(),
            expected
        );
    }
    Ok(())
}
