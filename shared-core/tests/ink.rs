use shared_core::{
    Eraser, InkPoint, InkRange, NoteDoc, PageKind, PdfSource, Pen, Points, Result, Rotation,
};

fn point(x: f32, y: f32) -> InkPoint {
    InkPoint {
        u: x,
        v: y,
        pressure: 0.5,
    }
}
fn line() -> Points {
    Points::new(&[point(0., 0.5), point(1., 0.5)]).unwrap()
}
fn sweep(xs: &[f32]) -> Points {
    Points::new(&xs.iter().map(|&x| point(x, 0.5)).collect::<Vec<_>>()).unwrap()
}
fn pen(width: f32) -> Pen {
    Pen::new(0xff000000, width, 5. / 9.).unwrap()
}
fn range(start: f64, end: f64) -> InkRange {
    InkRange { start, end }
}

#[test]
fn history_reports_only_changed_strokes_and_stops_when_loro_is_empty() -> Result<()> {
    let mut doc = NoteDoc::new()?;
    let a = doc.add_page(PageKind::default())?;
    let b = doc.add_page(PageKind::default())?;
    doc.clear_history();
    let mut added = vec![];
    for n in 0..101 {
        let page = if n % 2 == 0 { a } else { b };
        added.push((page, doc.add_stroke(page, line(), pen(0.02))?));
    }
    while doc.can_undo() {
        let updates = doc.ink_history(false)?;
        assert_eq!(updates.len(), 1);
        let u = &updates[0];
        assert_eq!(Some((u.unit_id, u.object_id)), added.pop());
        assert!(u.visible.is_empty());
    }
    assert_eq!(added.len(), 1);
    assert!(doc.ink_history(false)?.is_empty());
    assert_eq!(doc.ink_history(true)?[0].visible, [range(0., 1.)]);
    Ok(())
}

#[test]
fn cap_compensation_is_independent_of_event_batching_and_survives_reload() -> Result<()> {
    let mut doc = NoteDoc::new()?;
    let page = doc.add_page(PageKind::default())?;
    doc.add_stroke(page, line(), pen(0.02))?;
    let (once, count) = doc.erase_batch(
        page,
        Eraser::PARTIAL,
        0.00525,
        None,
        &sweep(&[0.5, 0.53, 0.538]),
        true,
    )?;
    assert_eq!(count, 1);
    let shown = &once[0].visible;
    assert!((shown[0].end - 0.48475).abs() < 1e-6 && (shown[1].start - 0.55325).abs() < 1e-6);
    assert_eq!(doc.ink_history(false)?[0].visible, [range(0., 1.)]);
    let before = doc.version();
    for x in [0.5, 0.53] {
        doc.erase_batch(page, Eraser::PARTIAL, 0.00525, None, &sweep(&[x]), false)?;
    }
    assert_eq!(before, doc.version());
    let (split, _) =
        doc.erase_batch(page, Eraser::PARTIAL, 0.00525, None, &sweep(&[0.538]), true)?;
    assert_eq!(once, split);
    let reopened = NoteDoc::from_snapshot(&doc.snapshot()?)?.view()?;
    assert_eq!(reopened.pages[0].strokes[0].visible_ranges(), *shown);
    let (left, _) = doc.erase_batch(page, Eraser::WHOLE, 0.01, None, &sweep(&[0.25]), true)?;
    assert_eq!(left[0].visible, [shown[1]]);
    assert_eq!(doc.ink_history(false)?, once);
    Ok(())
}

#[test]
fn partial_requires_centreline_and_cancel_or_empty_sweep_preserves_redo() -> Result<()> {
    for steps in [1, 100] {
        let mut doc = NoteDoc::new()?;
        let page = doc.add_page(PageKind::default())?;
        let samples: Vec<_> = (0..=steps)
            .map(|i| point(i as f32 / steps as f32, 0.5))
            .collect();
        let id = doc.add_stroke(page, Points::new(&samples)?, pen(0.03))?;
        doc.erase_ranges(page, [(id, vec![range(0.2, 0.4)])].into())?;
        doc.add_stroke(page, line(), pen(0.02))?;
        assert!(doc.undo()?);
        let before = doc.version();
        assert!(
            doc.erase_ranges(page, [(id, vec![range(0.25, 0.35)])].into())
                .is_err()
        );
        let side = Points::new(&[point(0.7, 0.52), point(0.9, 0.52)])?;
        assert_eq!(
            doc.erase_batch(page, Eraser::PARTIAL, 0.015, None, &side, true)?
                .1,
            0
        );
        let (preview, _) = doc.erase_batch(page, Eraser::WHOLE, 0.015, None, &side, false)?;
        assert_eq!(preview[0].visible, [range(0., 0.2)]);
        assert_eq!(doc.cancel_erase()[0].visible.len(), 2);
        assert_eq!(before, doc.version());
        assert!(doc.can_redo());
    }
    Ok(())
}

#[test]
fn a_stationary_pen_uses_peak_radius_and_always_erases_as_one_dot() -> Result<()> {
    let mut doc = NoteDoc::new()?;
    let page = doc.add_page(PageKind::default())?;
    let dot = Points::new(&[0., 1., 0.].map(|pressure| InkPoint {
        pressure,
        ..point(0.5, 0.5)
    }))?;
    let id = doc.add_stroke(page, dot, pen(0.018))?;
    assert_eq!(
        doc.erase_batch(page, Eraser::PARTIAL, 0.002, None, &sweep(&[0.51]), true)?
            .1,
        0
    );
    assert!(
        doc.erase_batch(page, Eraser::WHOLE, 0.002, None, &sweep(&[0.51]), true)?
            .0[0]
            .visible
            .is_empty()
    );
    doc.undo()?;
    doc.erase_ranges(page, [(id, vec![range(0.1, 0.2)])].into())?;
    assert!(!doc.view()?.pages[0].strokes[0].is_visible());
    Ok(())
}

#[test]
fn fast_sweep_cuts_sparse_pressure_line_and_undo_restores_both_targets() -> Result<()> {
    let mut doc = NoteDoc::new()?;
    let page = doc.add_page(PageKind::default())?;
    let samples = Points::new(&[
        InkPoint {
            pressure: 0.,
            ..point(0., 0.5)
        },
        InkPoint {
            pressure: 1.,
            ..point(1., 0.5)
        },
    ])?;
    doc.add_stroke(page, samples, pen(0.1))?;
    doc.add_stroke(page, sweep(&[0.5]), pen(0.01))?;
    let path = Points::new(&[point(0.5, 0.), point(0.5, 1.)])?;
    let (edits, count) = doc.erase_batch(page, Eraser::PARTIAL, 0.05, None, &path, true)?;
    assert_eq!(count, 2);
    let parts = &edits
        .iter()
        .find(|s| !s.visible.is_empty())
        .unwrap()
        .visible;
    assert!(parts[0].end > 0.4 && parts[1].start > 0.6);
    assert_eq!(doc.ink_history(false)?.len(), 2);
    assert_eq!(doc.ink_history(true)?, edits);
    Ok(())
}

#[test]
fn leaving_and_reentering_a_rotated_pdf_does_not_erase_along_the_edge() -> Result<()> {
    let mut doc = NoteDoc::new()?;
    let pdf = PdfSource::new(
        "ab".repeat(32),
        0,
        [0., 0., 100., 200.],
        1.,
        Rotation::Deg90,
    )?;
    let page = doc.add_page(PageKind::Pdf(pdf))?;
    for p in [point(0.3, 0.2), point(0.5, 0.49), point(0.7, 0.2)] {
        doc.add_stroke(page, Points::new(&[p])?, pen(0.01))?;
    }
    doc.clear_history();
    let exit = Points::new(&[point(0.3, 0.2), point(0.3, 0.51)])?;
    let back = Points::new(&[point(0.7, 0.51), point(0.7, 0.2)])?;
    assert_eq!(
        doc.erase_batch(page, Eraser::WHOLE, 0.03, None, &exit, false)?
            .1,
        1
    );
    let (delta, count) = doc.erase_batch(page, Eraser::WHOLE, 0.03, None, &back, true)?;
    assert_eq!((delta.len(), count), (1, 2));
    let view = doc.view()?;
    let strokes = &view.pages[0].strokes;
    assert!(strokes[1].is_visible());
    assert_eq!(strokes[0].erased_by, strokes[2].erased_by);
    assert_eq!(doc.ink_history(false)?.len(), 2);
    assert!(!doc.can_undo());
    Ok(())
}

#[test]
fn cutting_inside_a_fractional_component_keeps_original_sample_indices() -> Result<()> {
    let mut doc = NoteDoc::new()?;
    let page = doc.add_page(PageKind::default())?;
    let id = doc.add_stroke(page, line(), pen(0.02))?;
    doc.erase_ranges(page, [(id, vec![range(0., 0.25), range(0.75, 1.)])].into())?;
    let (delta, _) = doc.erase_batch(page, Eraser::PARTIAL, 0.04, None, &sweep(&[0.5]), true)?;
    let parts = &delta[0].visible;
    assert_eq!(parts.len(), 2);
    assert_eq!((parts[0].start, parts[1].end), (0.25, 0.75));
    assert!((parts[0].end - 0.45).abs() < 1e-6 && (parts[1].start - 0.55).abs() < 1e-6);
    assert_eq!(doc.ink_history(false)?[0].visible, [range(0.25, 0.75)]);
    let before = doc.version();
    // A single tangent at the endpoint has no interval to remove.
    assert_eq!(
        doc.erase_batch(page, Eraser::PARTIAL, 0.125, None, &sweep(&[0.125]), true)?
            .1,
        0
    );
    assert_eq!(doc.version(), before);
    assert!(doc.can_redo());
    Ok(())
}

#[test]
fn rendering_and_hit_testing_interpolate_the_same_clamped_radii() -> Result<()> {
    let mut doc = NoteDoc::new()?;
    let page = doc.add_page(PageKind::default())?;
    let points = Points::new(&[
        InkPoint {
            pressure: 0.,
            ..point(0., 0.5)
        },
        InkPoint {
            pressure: 1.,
            ..point(1., 0.5)
        },
    ])?;
    let brush = Pen::new(0xff000000, 0.1, 1.)?;
    let id = doc.add_stroke(page, points, brush)?;
    doc.erase_ranges(page, [(id, vec![range(0.5, 1.)])].into())?;
    // Radius at t=0.5 is 0.052, while evaluating the brush at mean pressure gives 0.05.
    for (v, expected) in [(0.553, 0), (0.551, 1)] {
        let tap = Points::new(&[point(0.5, v)])?;
        assert_eq!(
            doc.erase_batch(page, Eraser::WHOLE, 0.0001, None, &tap, true)?
                .1,
            expected
        );
    }
    Ok(())
}

#[test]
fn repeating_a_committed_sweep_preserves_redo_across_all_batch_splits() -> Result<()> {
    let mut doc = NoteDoc::new()?;
    let page = doc.add_page(PageKind::default())?;
    doc.add_stroke(page, line(), pen(0.02))?;
    let path = [0.22, 0.29, 0.25, 0.25, 0.32];
    let baseline = doc.snapshot()?;
    let (expected, _) = doc.erase_batch(page, Eraser::PARTIAL, 0.01, None, &sweep(&path), true)?;
    for split in 1..path.len() {
        let mut copy = NoteDoc::from_snapshot(&baseline)?;
        let (mut actual, _) = copy.erase_batch(
            page,
            Eraser::PARTIAL,
            0.01,
            None,
            &sweep(&path[..split]),
            false,
        )?;
        let (last, count) = copy.erase_batch(
            page,
            Eraser::PARTIAL,
            0.01,
            None,
            &sweep(&path[split..]),
            true,
        )?;
        if !last.is_empty() {
            actual = last;
        }
        assert_eq!(count, 1);
        assert_eq!(actual, expected);
        copy.add_stroke(page, line(), pen(0.01))?;
        assert!(copy.undo()?);
        let before = copy.version();
        let result = copy.erase_batch(page, Eraser::PARTIAL, 0.01, None, &sweep(&path), true)?;
        assert_eq!(result, (vec![], 0));
        assert_eq!(before, copy.version());
        assert!(copy.redo()?);
    }
    Ok(())
}

#[test]
fn visible_paths_interpolate_clamped_radii_and_keep_one_disk_for_a_dot() -> Result<()> {
    let mut doc = NoteDoc::new()?;
    let page = doc.add_page(PageKind::default())?;
    let pen = Pen::new(0x80000000, 0.125, 1.)?;
    let a = InkPoint {
        pressure: 0.,
        ..point(0., 0.5)
    };
    let b = InkPoint {
        pressure: 1.,
        ..point(1., 0.5)
    };
    let line = doc.add_stroke(page, Points::new(&[a, b])?, pen)?;
    doc.add_stroke(
        page,
        Points::new(&[a, InkPoint { pressure: 1., ..a }])?,
        pen,
    )?;
    doc.erase_ranges(
        page,
        [(line, vec![range(0., 0.25), range(0.75, 1.)])].into(),
    )?;
    let view = doc.view()?;
    let strokes = &view.pages[0].strokes;
    let paths: Vec<_> = strokes[0].visible_paths().collect();
    assert_eq!(paths.len(), 1);
    assert_eq!(paths[0].len(), 2);
    for (tip, t) in paths[0].iter().zip([0.25, 0.75]) {
        assert_eq!([tip[0], tip[1]], [t, 0.5]);
        assert!((tip[2] - (0.005 + 0.12 * t)).abs() < 1e-8);
    }
    assert_eq!(
        strokes[1].visible_paths().collect::<Vec<_>>(),
        [vec![[0., 0.5, 0.125]]]
    );
    Ok(())
}

#[test]
fn highlighter_filter_survives_preview_undo_redo_and_concurrent_cuts() -> Result<()> {
    use shared_core::EraseFilter;
    let mut doc = NoteDoc::new()?;
    let page = doc.add_page(PageKind::default())?;
    let mut style = Pen::new(0x80ffeb3b, 0.025, 0.)?;
    let normal_id = doc.add_stroke(page, line(), style)?;
    style.multiply = true;
    let id = doc.add_stroke(page, line(), style)?;
    let mut peer = NoteDoc::from_snapshot(&doc.snapshot()?)?;
    let only = Eraser {
        filter: EraseFilter::MultiplyOnly,
        ..Eraser::PARTIAL
    };
    let (preview, count) = doc.erase_batch(page, only, 0.02, None, &sweep(&[0.25]), false)?;
    assert_eq!(count, 1);
    assert_eq!(preview[0].object_id, id);
    assert_eq!(doc.cancel_erase()[0].visible, [range(0., 1.)]);
    let normal_only = Eraser {
        filter: EraseFilter::NormalOnly,
        ..Eraser::WHOLE
    };
    let (normal_preview, normal_count) =
        doc.erase_batch(page, normal_only, 0.02, None, &sweep(&[0.25]), false)?;
    assert_eq!(normal_count, 1);
    assert_eq!(normal_preview[0].object_id, normal_id);
    assert!(normal_preview[0].visible.is_empty());
    assert_eq!(doc.cancel_erase()[0].visible, [range(0., 1.)]);
    let whole = Eraser {
        filter: EraseFilter::MultiplyOnly,
        ..Eraser::WHOLE
    };
    let (hits, count) = doc.erase_batch(page, whole, 0.02, None, &sweep(&[0.25]), true)?;
    assert_eq!(count, 1);
    assert_eq!(hits[0].object_id, id);
    assert!(hits[0].visible.is_empty());
    assert_eq!(doc.ink_history(false)?[0].visible, [range(0., 1.)]);
    assert_eq!(doc.ink_history(true)?, hits);
    doc.undo()?;
    doc.erase_batch(page, only, 0.02, None, &sweep(&[0.25]), true)?;
    peer.erase_batch(page, only, 0.02, None, &sweep(&[0.75]), true)?;
    let peer_ranges = peer.view()?.pages[0].strokes[1].visible_ranges();
    doc.merge(&peer.snapshot()?)?;
    peer.merge(&doc.snapshot()?)?;
    let merged = doc.view()?;
    assert_eq!(merged, peer.view()?);
    assert_eq!(merged.pages[0].strokes[0].visible_ranges(), [range(0., 1.)]);
    assert_eq!(merged.pages[0].strokes[1].visible_ranges().len(), 3);
    assert_eq!(doc.ink_history(false)?[0].visible, peer_ranges);
    Ok(())
}
