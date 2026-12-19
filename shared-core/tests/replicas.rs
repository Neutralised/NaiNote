use shared_core::{
    Error, InkPoint, NoteDoc, PageKind, PdfSource, Pen, Points, Result, Rotation, Uuid,
    VersionVector,
};

fn dot(u: f32) -> Points {
    Points::new(&[InkPoint {
        u,
        v: 0.75,
        pressure: 0.5,
    }])
    .unwrap()
}

fn pair() -> Result<(NoteDoc, NoteDoc, Uuid)> {
    let mut a = NoteDoc::new()?;
    let page = a.add_page(PageKind::default())?;
    let b = NoteDoc::from_snapshot(&a.snapshot()?)?;
    assert_ne!(a.writer_state().peer_id(), b.writer_state().peer_id());
    Ok((a, b, page))
}

fn sync(a: &mut NoteDoc, b: &mut NoteDoc) -> Result<()> {
    let from_a = a.updates_since(&b.version())?;
    let from_b = b.updates_since(&a.version())?;
    a.merge(&from_b)?;
    b.merge(&from_a)?;
    assert_eq!(a.version(), b.version());
    assert_eq!(a.view()?, b.view()?);
    Ok(())
}

#[test]
fn concurrent_strokes_converge_to_the_same_order_and_retries_are_idempotent() -> Result<()> {
    let (mut a, mut b, page) = pair()?;
    let before = a.version();
    let a_id = a.add_stroke(page, dot(0.1), Pen::default())?;
    let b_id = b.add_stroke(page, dot(0.2), Pen::default())?;
    let retry = b.updates_since(&before)?;
    sync(&mut a, &mut b)?;
    let version = a.version();
    let writer = a.writer_state();
    a.merge(&retry)?;
    a.merge(&b.snapshot()?)?;
    assert_eq!(a.version(), version);
    assert_eq!(a.writer_state(), writer);
    assert_eq!(a.view()?, b.view()?);
    let view = a.view()?;
    let ids: Vec<_> = view.pages[0]
        .visible_strokes()
        .map(|s| s.object_id)
        .collect();
    assert_eq!(ids.len(), 2);
    assert!(ids.contains(&a_id) && ids.contains(&b_id));
    Ok(())
}

#[test]
fn deleted_page_keeps_late_ink_in_place() -> Result<()> {
    let (mut a, mut b, page) = pair()?;
    let second = a.add_page(PageKind::default())?;
    a.delete_page(page)?;
    let stroke = b.add_stroke(page, dot(0.3), Pen::default())?;
    sync(&mut a, &mut b)?;
    let view = a.view()?;
    assert_eq!(
        view.visible_pages().map(|p| p.unit_id).collect::<Vec<_>>(),
        [second]
    );
    assert_eq!(view.pages[0].strokes[0].object_id, stroke);
    a.restore_page(page)?;
    sync(&mut a, &mut b)?;
    let view = b.view()?;
    let restored = view.visible_pages().next().unwrap();
    assert_eq!(restored.unit_id, page);
    assert_eq!(restored.visible_strokes().next().unwrap().points, dot(0.3));
    Ok(())
}

#[test]
fn undo_only_removes_its_own_deletion_and_restore_clears_observed_causes() -> Result<()> {
    let (mut a, mut b, page) = pair()?;
    let first = a.delete_page(page)?;
    let second = b.delete_page(page)?;
    sync(&mut a, &mut b)?;
    a.undo_delete(page, first)?;
    sync(&mut a, &mut b)?;
    assert_eq!(b.view()?.pages[0].hidden_by, [second].into());
    assert_eq!(b.view()?.visible_pages().count(), 0);
    b.undo_delete(page, second)?;
    sync(&mut a, &mut b)?;
    assert_eq!(a.view()?.visible_pages().count(), 1);
    a.delete_page(page)?;
    b.delete_page(page)?;
    sync(&mut a, &mut b)?;
    a.restore_page(page)?;
    sync(&mut a, &mut b)?;
    assert_eq!(b.view()?.visible_pages().count(), 1);
    Ok(())
}

#[test]
fn moving_by_visible_position_preserves_ink_and_hidden_pages() -> Result<()> {
    let mut a = NoteDoc::new()?;
    let first = a.add_page(PageKind::default())?;
    let hidden = a.add_page(PageKind::default())?;
    let last = a.add_page(PageKind::default())?;
    a.delete_page(hidden)?;
    let mut b = NoteDoc::from_snapshot(&a.snapshot()?)?;
    a.move_page(first, 1)?;
    b.add_stroke(first, dot(0.1), Pen::default())?;
    sync(&mut a, &mut b)?;
    let view = a.view()?;
    assert_eq!(
        view.visible_pages().map(|p| p.unit_id).collect::<Vec<_>>(),
        [last, first]
    );
    assert_eq!(view.pages.len(), 3);
    assert_eq!(view.pages[2].strokes[0].points, dot(0.1));
    b.move_page(first, 0)?;
    b.restore_page(hidden)?;
    sync(&mut a, &mut b)?;
    assert_eq!(a.view()?.visible_pages().count(), 3);
    Ok(())
}

#[test]
fn concurrent_moves_of_the_same_page_keep_one_copy() -> Result<()> {
    let mut a = NoteDoc::new()?;
    a.add_page(PageKind::default())?;
    let middle = a.add_page(PageKind::default())?;
    a.add_page(PageKind::default())?;
    let mut b = NoteDoc::from_snapshot(&a.snapshot()?)?;
    a.move_page(middle, 0)?;
    b.move_page(middle, 2)?;
    sync(&mut a, &mut b)?;
    let view = a.view()?;
    assert_eq!(view.pages.len(), 3);
    assert_eq!(view.pages.iter().filter(|p| p.unit_id == middle).count(), 1);
    Ok(())
}

#[test]
fn overlapping_eraser_gestures_can_be_undone_independently() -> Result<()> {
    let mut a = NoteDoc::new()?;
    let page = a.add_page(PageKind::default())?;
    let first = a.add_stroke(page, dot(0.1), Pen::default())?;
    let line = Points::new(&[
        InkPoint {
            u: -0.1,
            v: 0.2,
            pressure: 0.1,
        },
        InkPoint {
            u: 0.3,
            v: 0.4,
            pressure: 0.5,
        },
        InkPoint {
            u: 0.5,
            v: 1.3,
            pressure: 0.9,
        },
    ])?;
    let second = a.add_stroke(page, line.clone(), Pen::default())?;
    let mut b = NoteDoc::from_snapshot(&a.snapshot()?)?;
    let both = a.erase_strokes(page, &[first, second])?;
    let one = b.erase_strokes(page, &[second])?;
    sync(&mut a, &mut b)?;
    assert_eq!(a.view()?.pages[0].visible_strokes().count(), 0);
    a.undo_erase(page, both)?;
    sync(&mut a, &mut b)?;
    let view = b.view()?;
    assert_eq!(view.pages[0].visible_strokes().count(), 1);
    assert_eq!(view.pages[0].strokes[1].erased_by, [one].into());
    b.undo_erase(page, one)?;
    sync(&mut a, &mut b)?;
    let view = a.view()?;
    assert_eq!(view.pages[0].visible_strokes().count(), 2);
    assert_eq!(view.pages[0].strokes[1].points, line);
    Ok(())
}

#[test]
fn three_independent_updates_converge_in_different_orders() -> Result<()> {
    let (mut a, mut b, page) = pair()?;
    let snapshot = a.snapshot()?;
    let base = a.version();
    let mut c = NoteDoc::from_snapshot(&snapshot)?;
    a.add_stroke(page, dot(0.1), Pen::default())?;
    b.add_stroke(page, dot(0.2), Pen::default())?;
    c.set_rotation(page, Rotation::Deg270)?;
    let updates = [
        a.updates_since(&base)?,
        b.updates_since(&base)?,
        c.updates_since(&base)?,
    ];
    for (doc, order) in [(&mut a, [1, 2]), (&mut b, [2, 0]), (&mut c, [0, 1])] {
        for index in order {
            doc.merge(&updates[index])?;
        }
    }
    assert_eq!(a.version(), b.version());
    assert_eq!(a.version(), c.version());
    assert_eq!(a.view()?, b.view()?);
    assert_eq!(a.view()?, c.view()?);
    assert_eq!(c.view()?.pages[0].strokes.len(), 2);
    assert_eq!(a.view()?.pages[0].extra_rotation, Rotation::Deg270);
    Ok(())
}

#[test]
fn restart_from_checkpoint_and_log_continues_the_same_writer() -> Result<()> {
    let mut a = NoteDoc::new()?;
    let pdf = PageKind::Pdf(PdfSource::new(
        "a2".repeat(32),
        3,
        [10.0, 20.0, 610.0, 820.0],
        2.0,
        Rotation::Deg90,
    )?);
    let page = a.add_page(pdf.clone())?;
    let snapshot = a.snapshot()?;
    let stale = a.writer_state();
    let mut b = NoteDoc::from_snapshot(&snapshot)?;
    let before = a.version();
    let pen = Pen::new(0xffcc00aa, 0.01, -0.25)?;
    a.add_stroke(page, dot(0.5), pen)?;
    let first = a.updates_since(&before)?;
    let middle = a.version();
    b.set_rotation(page, Rotation::Deg180)?;
    a.merge(&b.updates_since(&before)?)?;
    let second = a.updates_since(&middle)?;
    let log = [first.as_slice(), second.as_slice()];
    let writer = a.writer_state();
    let mut resumed = NoteDoc::recover(Some(&snapshot), log, Some(writer))?;
    assert_eq!(resumed.writer_state(), writer);
    assert_eq!(resumed.version(), a.version());
    assert_eq!(resumed.view()?, a.view()?);
    assert_eq!(resumed.view()?.pages[0].kind, pdf);
    assert_eq!(resumed.view()?.pages[0].strokes[0].pen, pen);
    let reset = NoteDoc::recover(Some(&snapshot), log, Some(stale))?;
    assert_ne!(reset.writer_state().peer_id(), stale.peer_id());
    assert_eq!(reset.version(), a.version());
    drop(a);
    resumed.add_stroke(page, dot(0.6), pen)?;
    assert_eq!(resumed.writer_state().peer_id(), writer.peer_id());
    assert!(resumed.writer_state().next_counter() > writer.next_counter());
    sync(&mut resumed, &mut b)?;
    assert_eq!(b.view()?.pages[0].strokes.len(), 2);
    Ok(())
}

#[test]
fn initial_upload_can_bootstrap_a_replica_without_a_checkpoint() -> Result<()> {
    let mut a = NoteDoc::new()?;
    a.add_page(PageKind::default())?;
    let initial = a.updates_since(&VersionVector::new())?;
    let b = NoteDoc::recover(None, [initial.as_slice()], None)?;
    assert_eq!(b.id(), a.id());
    assert_eq!(b.version(), a.version());
    assert_eq!(b.view()?, a.view()?);
    Ok(())
}

#[test]
fn missing_predecessor_is_discarded_until_explicitly_retried() -> Result<()> {
    let (mut a, mut b, page) = pair()?;
    let before = b.version();
    a.add_stroke(page, dot(0.1), Pen::default())?;
    let middle = a.version();
    let first = a.updates_since(&before)?;
    a.add_stroke(page, dot(0.2), Pen::default())?;
    let second = a.updates_since(&middle)?;
    assert!(matches!(b.merge(&second), Err(Error::MissingDependencies)));
    assert_eq!(b.version(), before);
    assert!(b.view()?.pages[0].strokes.is_empty());
    b.merge(&first)?;
    assert_eq!(b.version(), middle);
    assert_eq!(b.view()?.pages[0].strokes.len(), 1);
    b.merge(&second)?;
    assert_eq!(b.view()?, a.view()?);
    Ok(())
}
