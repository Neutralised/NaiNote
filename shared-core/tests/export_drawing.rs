use shared_core::drawing::{Command, Frame, draw, draw_block, quadratic};
use shared_core::{
    ExportUnit, InkPoint, NoteDoc, PageKind, Pattern, PdfSource, Pen, Points, Rotation,
};

#[test]
fn rotated_paper_and_pdf_share_the_same_clip_and_ink() {
    let mut doc = NoteDoc::new().unwrap();
    let page = doc
        .add_page(PageKind::Canvas(shared_core::Canvas::new(0.75).unwrap()))
        .unwrap();
    doc.set_rotation(page, Rotation::Deg90).unwrap();
    let path = Points::new(&[
        InkPoint {
            u: 0.25,
            v: 0.15,
            pressure: 0.5,
        },
        InkPoint {
            u: 1.1,
            v: 0.15,
            pressure: 0.9,
        },
    ])
    .unwrap();
    for color in [0x80ff0000, 0xff0000ff] {
        doc.add_stroke(page, path.clone(), Pen::new(color, 0.01, 0.5).unwrap())
            .unwrap();
    }
    let deleted = doc.add_page(Default::default()).unwrap();
    doc.delete_page(deleted).unwrap();
    // A server snapshot may contain a template the local editor cannot create.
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
                "pattern":"grid","paperColor":0xfffefefe_u32,"lineColor":0xff556677_u32,
                "spacing":0.04,"topMargin":0.08
            }),
        )
        .unwrap();
    let frozen =
        shared_core::NoteReplica::from_snapshot(&raw.export(loro::ExportMode::Snapshot).unwrap())
            .unwrap();
    let mut units = frozen.export_view().unwrap().units;
    assert_eq!(units.len(), 1);
    let ExportUnit::Page(sheet, Some(paper)) = units.remove(0) else {
        panic!()
    };
    let mut canvas = vec![];
    draw(&sheet, Some(paper), |c| canvas.push(c));
    assert_eq!(
        canvas[0],
        Command::Clip {
            width: 1.,
            height: 0.75
        }
    );
    assert_eq!(canvas[1], Command::Background(0xfffefefe));
    assert_eq!(
        canvas[2],
        Command::Tile {
            pattern: Pattern::Grid,
            step: [0.04, 0.04],
            origin: [0., 0.08],
            color: 0xff556677
        }
    );
    assert_eq!(canvas[3], Command::BeginInk(0x80ff0000, false));
    assert!(canvas.iter().any(|c| matches!(c, Command::Cubic(..))));
    assert_eq!(canvas.iter().filter(|c| **c == Command::Fill).count(), 2);
    assert!(canvas.contains(&Command::BeginInk(0xff0000ff, false)));
    assert_eq!(canvas.last(), Some(&Command::Restore));
    assert_eq!(Frame::pdf(&sheet, 600.).size(), [600., 800.]);
    for pattern in [
        Pattern::Blank,
        Pattern::Lined,
        Pattern::Dotted,
        Pattern::Cornell,
    ] {
        let mut cmds = vec![];
        draw(
            &sheet,
            Some(shared_core::Paper {
                pattern,
                top_margin: 0.7,
                ..paper
            }),
            |c| cmds.push(c),
        );
        let tiles: Vec<_> = cmds
            .iter()
            .filter_map(|c| match c {
                Command::Tile { pattern, .. } => Some(*pattern),
                _ => None,
            })
            .collect();
        match pattern {
            Pattern::Blank => assert!(tiles.is_empty()),
            Pattern::Cornell => {
                assert_eq!(tiles, [Pattern::Lined]);
                let bottom = 0.75 * 0.8;
                let summary = Command::Rule {
                    from: [0., bottom],
                    to: [1., bottom],
                    color: paper.line_color,
                };
                assert!(cmds.contains(&summary));
                assert!(
                    !cmds
                        .iter()
                        .any(|c| matches!(c,Command::Rule{from,to,..} if from==to))
                );
                let mut standard = vec![];
                draw(&sheet, Some(shared_core::Paper { pattern, ..paper }), |c| {
                    standard.push(c)
                });
                assert!(standard.contains(&summary));
                assert!(standard.contains(&Command::Rule {
                    from: [0.25, 0.08],
                    to: [0.25, bottom],
                    color: paper.line_color
                }));
            }
            _ => assert_eq!(tiles, [pattern]),
        }
    }
    let source = PdfSource::new(
        "0".repeat(64),
        0,
        [10., 20., 610., 820.],
        1.,
        Rotation::Deg90,
    )
    .unwrap();
    let mut original = sheet.clone();
    original.kind = PageKind::Pdf(source.clone());
    let pdf = Frame::pdf(&original, 600.);
    let svg = Frame::svg(&original);
    assert_eq!(pdf.size(), [600., 800.]);
    assert_eq!(pdf.source_point(&source, [130., 220.]), [480., 600.]);
    assert_eq!(pdf.map([0.25, 0.15]), [480., 600.]);
    assert_eq!(
        svg.map([0.25, 0.15]),
        svg.source_point(&source, [130., 220.])
    );
    for rotation in [Rotation::Deg180, Rotation::Deg270] {
        let src = PdfSource::new("0".repeat(64), 0, [0., 0., 600., 800.], 2., rotation).unwrap();
        let mut rotated = original.clone();
        rotated.extra_rotation = Rotation::Deg0;
        rotated.kind = PageKind::Pdf(src.clone());
        let frame = Frame::pdf(&rotated, 600.);
        let (size, corner) = if rotation == Rotation::Deg180 {
            ([1200., 1600.], [1200., 0.])
        } else {
            ([1600., 1200.], [0., 0.])
        };
        assert_eq!(frame.size(), size);
        assert_eq!(frame.source_point(&src, [0., 800.]), corner);
    }
    let mut output = vec![];
    draw(&original, None, |c| output.push(c));
    assert_eq!(output[1], Command::Original(&source));
    assert_eq!(canvas[3..], output[2..]);
    assert_eq!(
        quadratic([0., 0.], [3., 3.], [6., 0.]),
        Command::Cubic([2., 2.], [4., 2.], [6., 0.])
    );
}

#[test]
fn ink_block_uses_the_page_template_and_path_without_changing_source_style() {
    use shared_core::{
        WireVersion,
        markdown::{Edit, EmbedContent},
    };
    let mut doc = NoteDoc::from_markdown("A".into()).unwrap();
    let id = doc.replica().markdown().unwrap()[0].id;
    for op in [
        Edit::Embed {
            id,
            block: 0,
            offset: 1,
            content: EmbedContent::InkBlock,
        },
        Edit::Draw {
            id,
            block: 1,
            samples: vec![[0.25, 0.15, 0.5], [0.5, 0.2, 0.5]],
            color: 0x80776655,
            width: 0.01,
            thinning: shared_core::Pen::default().thinning(),
            multiply: false,
        },
    ] {
        doc.edit_markdown(&WireVersion::from_vv(&doc.version()).unwrap(), op)
            .unwrap();
    }
    let section = doc.replica().markdown().unwrap().remove(0);
    let block = &section.blocks[1];
    let (height, paper) = block.ink_layout.unwrap();
    let json = serde_json::to_value(block).unwrap();
    assert!(json.get("ink_layout").is_none());
    assert_eq!(json["style"]["height"], height);
    assert_eq!(json["style"]["template"]["paperColor"], paper.paper_color);
    assert_eq!(Frame::block_svg(height).size(), [1000., 500.]);
    assert_eq!(
        Frame::block_pdf(height, 600.).map([0.25, 0.15]),
        [150., 210.]
    );
    let mut cmds = vec![];
    draw_block(block, |c| cmds.push(c));
    assert_eq!(cmds[0], Command::Clip { width: 1., height });
    assert_eq!(cmds[1], Command::Background(paper.paper_color));
    assert_eq!(cmds[2], Command::BeginInk(0x80776655, false));
    assert!(cmds.iter().any(|c| matches!(c, Command::Cubic(..))));
    assert!(cmds.ends_with(&[Command::Fill, Command::Restore]));
}

#[test]
fn straight_ink_collapses_but_pressure_peaks_and_reversals_survive() {
    let page_for = |samples: &[InkPoint]| {
        let mut doc = NoteDoc::new().unwrap();
        let id = doc.add_page(Default::default()).unwrap();
        doc.add_stroke(
            id,
            Points::new(samples).unwrap(),
            Pen::new(0x80ff0000, 0.01, 1.).unwrap(),
        )
        .unwrap();
        let ExportUnit::Page(page, _) = doc.replica().export_view().unwrap().units.remove(0) else {
            panic!()
        };
        page
    };
    fn commands(page: &shared_core::Page) -> Vec<Command<'_>> {
        let mut out = vec![];
        draw(page, None, |c| out.push(c));
        out
    }
    let line: Vec<_> = (0..=10000)
        .map(|i| InkPoint {
            u: i as f32 / 10000.,
            v: 0.4,
            pressure: 0.5,
        })
        .collect();
    let (a, b) = (line[0], line[10000]);
    let simple = page_for(&[a, b]);
    let expected = commands(&simple);
    assert_eq!(commands(&page_for(&line)), expected);
    let peak = InkPoint {
        pressure: 1.,
        ..line[5000]
    };
    let reversal = page_for(&[a, b, a]);
    let reversed = commands(&reversal);
    assert!(
        reversed
            .iter()
            .any(|c| matches!(c, Command::Move([x,_]) if *x>0.99))
    );
    assert!(
        reversed
            .iter()
            .any(|c| matches!(c, Command::Line([x,_]) if *x<0.01))
    );
    let raised = page_for(&[a, peak, b]);
    let at_peak = |c: &Command<'_>| matches!(c, Command::Line([x,y]) | Command::Move([x,y]) if (x-0.5).abs()<0.001 && (y-0.4).abs()>0.009);
    assert!(!expected.iter().any(at_peak));
    assert!(commands(&raised).iter().any(at_peak));
    for samples in [[line[5000], peak], [peak, line[5000]]] {
        assert_eq!(commands(&page_for(&samples)), commands(&page_for(&[peak])));
    }
}
