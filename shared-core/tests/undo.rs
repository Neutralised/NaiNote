use shared_core::{InkRange, NoteDoc, PageKind, Pen, Points, Result, Uuid};

fn span(start: f64, end: f64) -> InkRange {
    InkRange { start, end }
}
fn line(doc: &mut NoteDoc, page: Uuid) -> Result<Uuid> {
    doc.add_stroke(
        page,
        Points::new(&[0., 0.5, 1.].map(|u| shared_core::InkPoint {
            u,
            v: 0.5,
            pressure: 0.5,
        }))?,
        Pen::default(),
    )
}

#[test]
fn one_gesture_round_trips_multiple_objects_and_wal() -> Result<()> {
    let mut doc = NoteDoc::new()?;
    let page = doc.add_page(PageKind::default())?;
    let id = line(&mut doc, page)?;
    let dot = doc.add_stroke(page, Points::from_bytes([0; 12])?, Pen::default())?;
    let snapshot = doc.snapshot()?;
    let before = doc.version();
    doc.clear_history();
    for end in [0.0, -1.0, 2.1, f64::NAN, f64::INFINITY] {
        assert!(
            doc.erase_ranges(
                page,
                [(dot, vec![span(0., 1.)]), (id, vec![span(0., end)])].into()
            )
            .is_err()
        );
    }
    assert_eq!(doc.version(), before);
    assert!(!doc.can_undo());
    let gesture = doc.erase_ranges(
        page,
        [
            (dot, vec![span(0.2, 0.4)]),
            (
                id,
                vec![span(1.5, 2.), span(0.2, 0.8), span(0.1, 0.2), span(0.3, 1.)],
            ),
        ]
        .into(),
    )?;
    let erased = doc.view()?;
    assert_eq!(erased.pages[0].visible_strokes().count(), 1);
    assert_eq!(
        erased.pages[0].strokes[0].partial_erases[&gesture],
        [span(0.1, 1.), span(1.5, 2.)]
    );
    assert!(erased.pages[0].strokes[1].erased_by.contains(&gesture));
    let delta = doc.updates_since(&before)?;
    let restored = NoteDoc::recover(
        Some(&snapshot),
        [delta.as_slice()],
        Some(doc.writer_state()),
    )?;
    assert_eq!(restored.view()?, erased);
    assert!(!restored.can_undo() && !restored.can_redo());
    assert!(doc.undo()?);
    assert!(!doc.undo()?);
    assert_eq!(doc.view()?, NoteDoc::from_snapshot(&snapshot)?.view()?);
    assert!(doc.redo()?);
    assert_eq!(doc.view()?, erased);
    Ok(())
}

#[test]
fn local_undo_preserves_remote_overlap_and_syncs_compensation() -> Result<()> {
    let mut a = NoteDoc::new()?;
    let page = a.add_page(PageKind::default())?;
    let id = line(&mut a, page)?;
    let mut b = NoteDoc::from_snapshot(&a.snapshot()?)?;
    a.clear_history();
    a.erase_ranges(page, [(id, vec![span(0., 1.2)])].into())?;
    let other = b.erase_ranges(page, [(id, vec![span(1., 2.)])].into())?;
    a.merge(&b.updates_since(&a.version())?)?;
    assert_eq!(a.view()?.pages[0].visible_strokes().count(), 0);
    assert_eq!(a.ink_history(false)?[0].visible, [span(0., 1.)]);
    assert!(!a.can_undo());
    b.merge(&a.updates_since(&b.version())?)?;
    assert_eq!(a.view()?, b.view()?);
    assert_eq!(
        b.view()?.pages[0]
            .visible_strokes()
            .next()
            .unwrap()
            .partial_erases,
        [(other, vec![span(1., 2.)])].into()
    );
    assert!(a.redo()?);
    assert_eq!(a.view()?.pages[0].visible_strokes().count(), 0);
    Ok(())
}

#[test]
fn creation_undo_retains_identity_and_remote_ink() -> Result<()> {
    let mut doc = NoteDoc::new()?;
    assert!(!doc.undo()?);
    let page = doc.add_page(PageKind::default())?;
    let mut remote = NoteDoc::from_snapshot(&doc.snapshot()?)?;
    let id = line(&mut doc, page)?;
    let other = line(&mut remote, page)?;
    doc.merge(&remote.updates_since(&doc.version())?)?;
    assert!(doc.undo()?);
    assert_eq!(
        doc.view()?.pages[0]
            .visible_strokes()
            .next()
            .unwrap()
            .object_id,
        other
    );
    assert!(doc.undo()?);
    assert!(!doc.can_undo());
    assert_eq!(doc.view()?.visible_pages().count(), 0);
    let saved = NoteDoc::from_snapshot(&doc.snapshot()?)?.view()?;
    assert!(saved.pages[0].creation_undone);
    assert!(
        saved.pages[0]
            .strokes
            .iter()
            .any(|s| s.object_id == id && s.creation_undone)
    );
    assert!(doc.redo()? && doc.redo()?);
    assert_eq!(doc.view()?.pages[0].visible_strokes().count(), 2);
    assert!(doc.undo()?);
    line(&mut doc, page)?;
    assert!(!doc.redo()?);
    Ok(())
}
