use loro::{Container, ExportMode, LoroDoc, ValueOrContainer};
use shared_core::{
    Canvas, Error, InkPoint, NoteDoc, PageKind, PdfSource, Pen, Points, Result, Rotation, Uuid,
};

#[test]
fn points_match_android_little_endian_fixture_and_allow_outside_coordinates() -> Result<()> {
    let sample = InkPoint {
        u: 0.25,
        v: 0.75,
        pressure: 0.5,
    };
    let bytes = [0, 0, 0x80, 0x3e, 0, 0, 0x40, 0x3f, 0, 0, 0, 0x3f];
    assert_eq!(Points::new(&[sample])?.as_bytes(), bytes);
    assert_eq!(
        Points::from_bytes(bytes)?.iter().collect::<Vec<_>>(),
        [sample]
    );
    let outside = InkPoint {
        u: -0.1,
        v: 1.35,
        pressure: 0.7,
    };
    let encoded = Points::new(&[outside, sample])?;
    assert_eq!(
        Points::from_bytes(encoded.as_bytes())?
            .iter()
            .collect::<Vec<_>>(),
        [outside, sample]
    );
    Ok(())
}

#[test]
fn invalid_samples_and_truncated_records_are_rejected() {
    for size in [0, 11, 13] {
        assert!(Points::from_bytes(vec![0; size]).is_err());
    }
    for [u, v, pressure] in [
        [f32::NAN, 0.0, 0.2],
        [0.0, f32::INFINITY, 0.2],
        [0.0, 1.0, f32::NAN],
        [0.0, 1.0, -0.01],
        [0.0, 1.0, 1.01],
    ] {
        assert!(Points::new(&[InkPoint { u, v, pressure }]).is_err());
    }
    assert!(Points::from_bytes([0xff; 12]).is_err());
}

#[test]
fn invalid_paper_and_pen_parameters_are_rejected_at_construction() {
    let bounds = [0.0, 0.0, 600.0, 800.0];
    let hash = "ff".repeat(32);
    let source = |hash, bounds, unit| PdfSource::new(hash, 0, bounds, unit, Rotation::Deg0);
    assert!(source("FF".repeat(32), bounds, 1.0).is_err());
    assert!(source(hash.clone(), [1.0, 0.0, 1.0, 10.0], 1.0).is_err());
    assert!(source(hash, bounds, f64::NAN).is_err());
    assert!(Rotation::try_from(45).is_err());
    assert!(Canvas::new(-1.0).is_err());
    assert!(Pen::new(0xff000000, 0.0, 0.5).is_err());
    assert!(Pen::new(0xff000000, 0.005, f32::NAN).is_err());
}

#[test]
fn invalid_edits_do_not_change_content_or_version() -> Result<()> {
    let mut note = NoteDoc::new()?;
    let page = note.add_page(PageKind::default())?;
    let samples = Points::from_bytes([0; 12])?;
    let stroke = note.add_stroke(page, samples.clone(), Pen::default())?;
    let before = note.version();
    let view = note.view()?;
    assert!(note.move_page(page, 1).is_err());
    assert!(note.erase_strokes(page, &[stroke, Uuid::now_v7()]).is_err());
    assert_eq!(note.view()?, view);
    assert_eq!(note.version(), before);
    note.delete_page(page)?;
    let deleted = note.version();
    assert!(matches!(
        note.add_stroke(page, samples, Pen::default()),
        Err(Error::HiddenPage(_))
    ));
    assert_eq!(note.version(), deleted);
    Ok(())
}

#[test]
fn corrupt_and_foreign_payloads_leave_the_session_usable() -> Result<()> {
    let mut note = NoteDoc::new()?;
    let mut other = NoteDoc::new()?;
    other.add_page(PageKind::default())?;
    let before = note.version();
    let mut corrupt = note.snapshot()?;
    let end = corrupt.len() - 1;
    corrupt[end] ^= 1;
    assert!(note.merge(&corrupt).is_err());
    assert!(NoteDoc::from_snapshot(&corrupt).is_err());
    assert!(matches!(
        note.merge(&other.snapshot()?),
        Err(Error::WrongDocument)
    ));
    assert_eq!(note.version(), before);
    assert!(note.view()?.pages.is_empty());
    note.add_page(PageKind::default())?;
    assert_eq!(note.view()?.pages.len(), 1);
    Ok(())
}

#[test]
fn unsupported_schema_fails_on_open_and_on_merge() -> Result<()> {
    let mut note = NoteDoc::new()?;
    let before = note.version();
    let future = LoroDoc::from_snapshot(&note.snapshot()?)?;
    future.get_map("meta").insert("schemaVersion", 1000)?;
    let snapshot = future.export(ExportMode::Snapshot)?;
    assert!(matches!(
        NoteDoc::from_snapshot(&snapshot),
        Err(Error::UnsupportedSchema(1000))
    ));
    let delta = future.export(ExportMode::updates(&before))?;
    assert!(matches!(
        note.merge(&delta),
        Err(Error::UnsupportedSchema(1000))
    ));
    assert_eq!(note.version(), before);
    Ok(())
}

#[test]
fn updates_cannot_replace_or_physically_remove_an_existing_page() -> Result<()> {
    let mut note = NoteDoc::new()?;
    note.add_page(PageKind::default())?;
    let before = note.version();
    let view = note.view()?;
    let remote = LoroDoc::from_snapshot(&note.snapshot()?)?;
    let units = remote.get_movable_list("units");
    let Some(ValueOrContainer::Container(Container::Map(page))) = units.get(0) else {
        panic!("expected a page in the exported Loro document");
    };
    page.insert("unitId", Uuid::now_v7().to_string())?;
    let replacement = remote.export(ExportMode::updates(&before))?;
    assert!(matches!(note.merge(&replacement), Err(Error::Immutable(_))));
    units.delete(0, 1)?;
    let removal = remote.export(ExportMode::updates(&before))?;
    assert!(matches!(note.merge(&removal), Err(Error::Immutable(_))));
    assert_eq!(note.view()?, view);
    assert_eq!(note.version(), before);
    Ok(())
}
