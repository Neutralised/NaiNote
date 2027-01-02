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

fn rect(x0: f64, y0: f64, x1: f64, y1: f64) -> [[f64; 2]; 4] {
    [[x0, y0], [x1, y0], [x1, y1], [x0, y1]]
}

#[test]
fn lasso_select_enforces_half_arc_length_dot_and_erased_exclusion() -> Result<()> {
    let mut doc = NoteDoc::new()?;
    let page = doc.add_page(PageKind::default())?;
    // Horizontal segment from x=0.0 to x=1.0 at y=0.5 (length 1.0).
    let seg = doc.add_stroke(
        page,
        Points::new(&[point(0., 0.5), point(1., 0.5)])?,
        pen(0.01),
    )?;
    // Single-point dot at (0.2, 0.2).
    let dot = doc.add_stroke(page, Points::new(&[point(0.2, 0.2)])?, pen(0.01))?;

    // Slightly below 50% (0.49 inside): NOT selected.
    assert!(
        doc.lasso_select(page, &rect(0.0, 0.4, 0.49, 0.6))?
            .items
            .is_empty()
    );
    // Exactly 50% (0.50 inside): SELECTED.
    assert_eq!(
        doc.lasso_select(page, &rect(0.0, 0.4, 0.50, 0.6))?
            .object_ids(),
        [seg]
    );
    // Slightly above 50% (0.51 inside): SELECTED.
    assert_eq!(
        doc.lasso_select(page, &rect(0.0, 0.4, 0.51, 0.6))?
            .object_ids(),
        [seg]
    );
    // Dot inside vs outside.
    assert_eq!(
        doc.lasso_select(page, &rect(0.15, 0.15, 0.25, 0.25))?
            .object_ids(),
        [dot]
    );
    assert!(
        doc.lasso_select(page, &rect(0.25, 0.15, 0.35, 0.25))?
            .items
            .is_empty()
    );

    // Erase the left half [0.0, 0.5] of seg; remaining visible arc is [0.5, 1.0] (length 0.5).
    doc.erase_ranges(page, [(seg, vec![range(0.0, 0.5)])].into())?;
    // Polygon covering [0.0, 0.74] covers 0.24 / 0.5 = 48% of visible arc -> NOT selected.
    assert!(
        doc.lasso_select(page, &rect(0.0, 0.4, 0.74, 0.6))?
            .items
            .is_empty()
    );
    // Polygon covering [0.0, 0.75] covers 0.25 / 0.5 = 50% of visible arc -> SELECTED.
    assert_eq!(
        doc.lasso_select(page, &rect(0.0, 0.4, 0.75, 0.6))?
            .object_ids(),
        [seg]
    );
    Ok(())
}

#[test]
fn lasso_translate_clamps_erases_at_new_position_and_merges_with_remote_erase() -> Result<()> {
    let mut tablet = NoteDoc::new()?;
    let page = tablet.add_page(PageKind::default())?;
    let mut hl = Pen::new(0x80ffeb3b, 0.025, 0.)?;
    hl.multiply = true;
    let normal = tablet.add_stroke(
        page,
        Points::new(&[point(0.2, 0.2), point(0.4, 0.2)])?,
        pen(0.01),
    )?;
    let marker = tablet.add_stroke(
        page,
        Points::new(&[point(0.2, 0.25), point(0.4, 0.25)])?,
        hl,
    )?;
    let mut pc = NoteDoc::from_snapshot(&tablet.snapshot()?)?;

    // Mixed selection of normal + multiply highlighter.
    let sel = tablet.lasso_select(page, &rect(0.15, 0.15, 0.45, 0.30))?;
    assert_eq!(sel.object_ids(), [normal, marker]);

    // Translate offline on tablet by (+0.3, +0.4) -> now at x=[0.5, 0.7], y=0.6/0.65.
    let moved = tablet.translate_strokes(page, &sel.items, 0.3, 0.4)?;
    assert_eq!(moved.strokes.len(), 2);
    let moved_normal = &moved
        .strokes
        .iter()
        .find(|s| s.stroke.object_id == normal)
        .unwrap()
        .stroke;
    let moved_marker = &moved
        .strokes
        .iter()
        .find(|s| s.stroke.object_id == marker)
        .unwrap()
        .stroke;
    assert!(!moved_normal.pen.multiply && moved_marker.pen.multiply);
    assert!((moved_normal.visible_paths().next().unwrap()[0][0] - 0.5).abs() < 1e-6);
    assert!((moved_normal.visible_paths().next().unwrap()[0][1] - 0.6).abs() < 1e-6);

    // Old position (0.3, 0.2) must NOT be hit by eraser; new position (0.6, 0.6) IS hit.
    let (_, old_hits) = tablet.erase_batch(
        page,
        Eraser::PARTIAL,
        0.02,
        None,
        &Points::new(&[point(0.3, 0.2)])?,
        true,
    )?;
    assert_eq!(old_hits, 0);

    // Meanwhile PC partially erases the original normal stroke at (0.3, 0.2).
    let (_, pc_hits) = pc.erase_batch(
        page,
        Eraser::PARTIAL,
        0.02,
        None,
        &Points::new(&[point(0.3, 0.2)])?,
        true,
    )?;
    assert_eq!(pc_hits, 1);

    // Merge both directions: both translation AND partial erase gap survive!
    let t_snap = tablet.snapshot()?;
    let p_snap = pc.snapshot()?;
    tablet.merge(&p_snap)?;
    pc.merge(&t_snap)?;
    let view = tablet.view()?;
    assert_eq!(view, pc.view()?);
    let merged_normal = view.pages[0]
        .strokes
        .iter()
        .find(|s| s.object_id == normal)
        .unwrap();
    assert_eq!(merged_normal.visible_ranges().len(), 2);
    assert!((merged_normal.visible_paths().next().unwrap()[0][0] - 0.5).abs() < 1e-6);

    // Undoing the translation on tablet reverts position back to 0.2 while keeping PC's erase gap!
    let undone = tablet.stroke_history(false)?;
    assert_eq!(undone.len(), 2);
    let undone_normal = undone.iter().find(|(_, s)| s.object_id == normal).unwrap();
    assert_eq!(undone_normal.1.visible_ranges().len(), 2);
    assert!((undone_normal.1.visible_paths().next().unwrap()[0][0] - 0.2).abs() < 1e-6);

    // Clamping test: requesting dx=+10, dy=+10 clamps inside [0, 1] x [0, page_height].
    let whole_normal = shared_core::SelectedStroke {
        object_id: normal,
        spans: vec![range(0.0, 1.0)],
        indices: vec![0],
        whole: true,
    };
    let clamped = tablet.translate_strokes(page, &[whole_normal], 10.0, 10.0)?;
    let pts: Vec<_> = clamped.strokes[0]
        .stroke
        .visible_paths()
        .flatten()
        .collect();
    let h = view.pages[0].kind.height();
    for [x, y, r] in pts {
        assert!(x + r <= 1.0 + 1e-6 && y + r <= h + 1e-6);
    }
    Ok(())
}

#[test]
fn lasso_partial_component_split_on_move_undo_redo_rebind_and_sync() -> Result<()> {
    let mut doc = NoteDoc::new()?;
    let page = doc.add_page(PageKind::default())?;
    let mut hl = Pen::new(0x80ffaa00, 0.02, 0.)?;
    hl.multiply = true;

    // Draw stroke A from x=0.1..0.9 at y=0.3, then stroke B (top layer) at x=0.1..0.3, y=0.5.
    let stroke_a = doc.add_stroke(
        page,
        Points::new(&[point(0.1, 0.3), point(0.5, 0.3), point(0.9, 0.3)])?,
        hl,
    )?;
    let stroke_b = doc.add_stroke(
        page,
        Points::new(&[point(0.1, 0.5), point(0.3, 0.5)])?,
        pen(0.01),
    )?;
    // Partially erase the middle [0.75, 1.25] of stroke A (x in [0.4, 0.6]), leaving
    // two disconnected surviving components: left [0.0, 0.75] (x=0.1..0.4) and right [1.25, 2.0] (x=0.6..0.9).
    doc.erase_ranges(page, [(stroke_a, vec![range(0.75, 1.25)])].into())?;

    let mut peer = NoteDoc::from_snapshot(&doc.snapshot()?)?;

    // Lasso ONLY the left component of A + whole stroke B.
    let sel = doc.lasso_select(page, &rect(0.05, 0.25, 0.45, 0.55))?;
    assert_eq!(sel.items.len(), 2);
    let sel_a = sel.items.iter().find(|i| i.object_id == stroke_a).unwrap();
    let sel_b = sel.items.iter().find(|i| i.object_id == stroke_b).unwrap();
    assert!(!sel_a.whole);
    assert_eq!(sel_a.spans, [range(0.0, 0.75)]);
    assert!(sel_b.whole);
    // Bounds must NOT include the right component of A (x=0.6..0.9).
    let bounds = sel.bounds.unwrap();
    assert!(
        bounds[2] < 0.45,
        "bounds should exclude unselected component: {bounds:?}"
    );

    // Move by (0.0, +0.3): A splits its left component into a new stroke A_left; B moves in place.
    let moved = doc.translate_strokes(page, &sel.items, 0.0, 0.3)?;
    assert_eq!(moved.strokes.len(), 3);
    let new_entry = moved
        .strokes
        .iter()
        .find(|s| s.after_id == Some(stroke_a))
        .expect("new split stroke must be inserted right after source");
    let new_id = new_entry.stroke.object_id;
    assert_ne!(new_id, stroke_a);
    assert!(new_entry.stroke.pen.multiply);
    assert_eq!(new_entry.stroke.pen.color, hl.color);
    assert!(new_entry.stroke.erased_by.is_empty());
    assert!(new_entry.stroke.partial_erases.is_empty());
    assert!(new_entry.stroke.partial_splits.is_empty());
    // New stroke is at y = 0.6, x in [0.1, 0.4].
    let new_path = new_entry.stroke.visible_paths().next().unwrap();
    assert!((new_path[0][0] - 0.1).abs() < 1e-5);
    assert!((new_path[0][1] - 0.6).abs() < 1e-5);
    assert!((new_path.last().unwrap()[0] - 0.4).abs() < 1e-5);

    // Check z-order in page view: [stroke_a, new_id, stroke_b].
    let view = doc.view()?;
    let ids: Vec<_> = view.pages[0].strokes.iter().map(|s| s.object_id).collect();
    assert_eq!(ids, [stroke_a, new_id, stroke_b]);
    // Source stroke A keeps only its right component [1.25, 2.0] and records partial_splits[new_id].
    let src_a = &view.pages[0].strokes[0];
    assert_eq!(src_a.visible_ranges(), [range(1.25, 2.0)]);
    assert_eq!(
        src_a.partial_splits.get(&new_id),
        Some(&vec![range(0.0, 0.75)])
    );
    assert!(src_a.partial_erases.len() == 1);

    // Rebound selection points to [stroke_b, new_id] as whole strokes; dragging a second time
    // moves in place WITHOUT creating a 4th stroke!
    assert_eq!(moved.selection.items.len(), 2);
    assert!(moved.selection.items.iter().all(|i| i.whole));
    assert!(moved.selection.items.iter().any(|i| i.object_id == new_id));
    let moved2 = doc.translate_strokes(page, &moved.selection.items, 0.05, 0.0)?;
    assert_eq!(moved2.strokes.len(), 2);
    assert!(moved2.strokes.iter().all(|s| s.after_id.is_none()));
    assert_eq!(doc.view()?.pages[0].strokes.len(), 3);

    // Undo drag 2, then undo drag 1 in ONE step:
    // Both B's move AND A's split (source split:<new_id> removed + new_id init restored) revert atomically!
    assert!(!doc.stroke_history(false)?.is_empty()); // undo drag 2
    let undone_split = doc.stroke_history(false)?; // undo drag 1
    assert!(undone_split.iter().any(|(_, s)| s.object_id == stroke_a));
    assert!(undone_split.iter().any(|(_, s)| s.object_id == new_id));
    assert!(undone_split.iter().any(|(_, s)| s.object_id == stroke_b));
    let after_undo = doc.view()?;
    assert_eq!(
        after_undo.pages[0].strokes[0].visible_ranges(),
        [range(0.0, 0.75), range(1.25, 2.0)]
    );
    assert!(after_undo.pages[0].strokes[1].creation_undone);
    assert!(!after_undo.pages[0].strokes[1].is_visible());

    // Redo drag 1 in ONE step:
    let redone_split = doc.stroke_history(true)?;
    assert!(redone_split.iter().any(|(_, s)| s.object_id == stroke_a));
    assert!(redone_split.iter().any(|(_, s)| s.object_id == new_id));
    let after_redo = doc.view()?;
    assert_eq!(
        after_redo.pages[0].strokes[0].visible_ranges(),
        [range(1.25, 2.0)]
    );
    assert!(after_redo.pages[0].strokes[1].is_visible());

    // Concurrent peer erases the untouched right half [1.25, 2.0] of stroke A.
    // Merge both directions: stroke A now has 1 partial erase + 1 partial split covering [0, 2]
    // (plus the original middle erase) -> is_visible() MUST be false!
    peer.erase_ranges(page, [(stroke_a, vec![range(1.25, 2.0)])].into())?;
    let d_snap = doc.snapshot()?;
    let p_snap = peer.snapshot()?;
    doc.merge(&p_snap)?;
    peer.merge(&d_snap)?;
    let merged = doc.view()?;
    assert_eq!(merged, peer.view()?);
    let merged_a = &merged.pages[0].strokes[0];
    assert!(merged_a.visible_ranges().is_empty());
    assert!(!merged_a.is_visible());
    // Meanwhile new_id remains visible at y=0.6!
    assert!(merged.pages[0].strokes[1].is_visible());
    Ok(())
}
