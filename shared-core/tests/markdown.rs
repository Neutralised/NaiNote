use shared_core::markdown::{Edit, SourcePoint};
use shared_core::{Error, NoteDoc, NoteReplica, PageKind, Result, WireVersion, markdown::Edit::*};
fn splice(id: shared_core::Uuid, from: (usize, usize), to: (usize, usize), text: &str) -> Edit {
    let point = |(block, offset)| SourcePoint { block, offset };
    Replace {
        id,
        from: point(from),
        to: point(to),
        text: text.into(),
    }
}
fn apply(n: &mut NoteDoc, e: Edit) -> Result<()> {
    n.edit_markdown(&WireVersion::from_vv(&n.version())?, e)
}
#[test]
fn mixed_order_moves_whole_chapters_and_skips_hidden_units() -> Result<()> {
    let mut doc = NoteDoc::new()?;
    let p = doc.add_page(PageKind::default())?;
    for title in ["A", "B"] {
        apply(
            &mut doc,
            Insert {
                after: Some(p),
                text: title.into(),
            },
        )?;
    }
    let q = doc.add_page(PageKind::default())?;
    let units = doc.reading_order()?;
    let (a, b) = (units[1].id, units[2].id);
    assert_eq!(units[1].sheets, Some(vec![]));
    assert_eq!(units[0].sheets, None);
    let visible = |doc: &NoteDoc| -> Result<Vec<_>> {
        Ok(doc
            .reading_order()?
            .into_iter()
            .filter(|u| !u.deleted)
            .map(|u| u.id)
            .collect())
    };
    doc.move_unit(b, 1)?;
    assert_eq!(visible(&doc)?, [p, b, a, q]);
    apply(&mut doc, Delete { id: b })?;
    doc.move_unit(q, 1)?;
    assert_eq!(visible(&doc)?, [p, q, a]);
    assert!(doc.move_unit(b, 0).is_err());
    assert!(doc.undo()?);
    assert_eq!(visible(&doc)?, [p, a, q]);
    assert!(doc.undo()?);
    assert_eq!(visible(&doc)?, [p, b, a, q]);
    assert!(doc.redo()?);
    assert_eq!(visible(&doc)?, [p, a, q]);
    Ok(())
}
#[test]
fn chapter_history_order_and_roundtrip() -> Result<()> {
    let mut n = NoteDoc::new()?;
    let a = n.add_page(PageKind::default())?;
    let b = n.add_page(PageKind::default())?;
    apply(
        &mut n,
        Insert {
            after: Some(a),
            text: "## 频率\n- [ ] 复习".into(),
        },
    )?;
    let s = n.replica().markdown()?.remove(0);
    let id = s.id;
    assert_eq!(
        n.reading_order()?.iter().map(|u| u.id).collect::<Vec<_>>(),
        [a, id, b]
    );
    assert_eq!(s.blocks[0].style["level"], 2);
    assert!(n.undo()?);
    assert!(n.replica().markdown()?.is_empty());
    assert!(n.redo()?);
    apply(
        &mut n,
        Check {
            id,
            block: 1,
            checked: true,
        },
    )?;
    n.move_unit(b, 0)?;
    assert_eq!(n.view()?.pages[0].unit_id, b);
    n.move_unit(id, 2)?;
    assert_eq!(
        n.reading_order()?.iter().map(|u| u.id).collect::<Vec<_>>(),
        [b, a, id]
    );
    assert!(n.set_rotation(id, shared_core::Rotation::Deg90).is_err());
    apply(&mut n, Delete { id })?;
    assert!(n.replica().markdown()?[0].deleted);
    assert!(matches!(
        apply(&mut n, Delete { id }),
        Err(Error::HiddenPage(_))
    ));
    apply(&mut n, Restore { id })?;
    let restored = n.version();
    apply(&mut n, Restore { id })?;
    assert_eq!(restored, n.version());
    let snapshot = n.snapshot()?;
    let chapters = NoteReplica::from_snapshot(&snapshot)?.markdown()?;
    assert_eq!(
        chapters,
        NoteDoc::from_snapshot(&snapshot)?.replica().markdown()?
    );
    assert!(chapters[0].blocks[1].checked);
    Ok(())
}
#[test]
fn split_preserves_concurrent_characters_and_undo_retains_markers() -> Result<()> {
    let mut n = NoteDoc::new()?;
    apply(
        &mut n,
        Insert {
            after: None,
            text: "甲乙丙".into(),
        },
    )?;
    let id = n.replica().markdown()?[0].id;
    let mut other = NoteDoc::from_snapshot(&n.snapshot()?)?;
    let base = n.version();
    apply(&mut n, splice(id, (0, 1), (0, 1), "\n"))?;
    apply(&mut other, splice(id, (0, 2), (0, 2), "X"))?;
    let update = n.updates_since(&base)?;
    n.merge(&other.updates_since(&base)?)?;
    other.merge(&update)?;
    let s = n.replica().markdown()?;
    assert_eq!(s, other.replica().markdown()?);
    assert_eq!(s[0].blocks[1].text, "乙X丙");
    assert!(n.undo()?);
    assert_eq!(n.replica().markdown()?[0].blocks[0].text, "甲乙X丙");
    assert!(n.redo()?);
    apply(&mut n, splice(id, (0, 1), (1, 0), ""))?;
    apply(&mut n, splice(id, (0, 0), (0, 3), ""))?;
    assert_eq!(
        NoteDoc::from_snapshot(&n.snapshot()?)?
            .replica()
            .markdown()?[0]
            .blocks[0]
            .text,
        "丙"
    );
    Ok(())
}
#[test]
fn unicode_marks_and_stale_edits() -> Result<()> {
    let mut n = NoteDoc::new()?;
    apply(
        &mut n,
        Insert {
            after: None,
            text: "😀e\u{301}\u{fffc}\n第二段".into(),
        },
    )?;
    let id = n.replica().markdown()?[0].id;
    let v = WireVersion::from_vv(&n.version())?;
    let bold = |end| splice(id, (0, 0), (0, end), "**😀e\u{301}**");
    for end in [1, 3] {
        assert!(apply(&mut n, bold(end)).is_err());
    }
    apply(&mut n, bold(4))?;
    assert!(matches!(
        n.edit_markdown(&v, Delete { id }),
        Err(Error::VersionChanged)
    ));
    let s = NoteDoc::from_snapshot(&n.snapshot()?)?
        .replica()
        .markdown()?;
    assert_eq!(s[0].blocks[0].spans[0].end, 4);
    apply(&mut n, splice(id, (0, 0), (0, 9), "A\nB\nC"))?;
    assert_eq!(n.replica().markdown()?[0].blocks.len(), 4);
    n.undo()?;
    assert_eq!(n.replica().markdown()?, s);
    n.redo()?;
    NoteReplica::from_snapshot(&n.snapshot()?)?;
    Ok(())
}
#[test]
fn pasted_shortcuts_are_structured_and_plain_markers_survive() -> Result<()> {
    let mut n = NoteDoc::new()?;
    apply(
        &mut n,
        Insert {
            after: None,
            text: "# **标题**\n> *甲* ==乙== `丙` ~~丁~~".into(),
        },
    )?;
    let view = NoteReplica::from_snapshot(&n.snapshot()?)?.markdown()?;
    assert_eq!(view[0].blocks[0].text, "标题");
    assert_eq!(view[0].blocks[0].spans[0].attrs["bold"], true);
    assert_eq!(view[0].blocks[1].text, "甲 乙 丙 丁");
    assert_eq!(view[0].blocks[1].spans.len(), 4, "{:?}", view[0].blocks[1]);
    Ok(())
}
#[test]
fn pasted_lines_do_not_inherit_bold_from_split() -> Result<()> {
    let mut n = NoteDoc::new()?;
    apply(
        &mut n,
        Insert {
            after: None,
            text: "**甲乙**".into(),
        },
    )?;
    let id = n.replica().markdown()?[0].id;
    apply(
        &mut n,
        Replace {
            id,
            from: SourcePoint {
                block: 0,
                offset: 3,
            },
            to: SourcePoint {
                block: 0,
                offset: 3,
            },
            text: "**\n中*间*\n**".into(),
        },
    )?;
    let view = NoteReplica::from_snapshot(&n.snapshot()?)?.markdown()?;
    let b = &view[0].blocks;
    assert_eq!(b[1].text, "中间");
    assert!(b[1].spans.iter().all(|s| s.attrs.get("bold").is_none()));
    assert_eq!(b[1].spans.last().unwrap().attrs["italic"], true);
    assert_eq!(b[2].spans[0].attrs["bold"], true);
    assert!(n.undo()?);
    assert_eq!(n.replica().markdown()?[0].blocks[0].text, "甲乙");
    Ok(())
}
#[test]
fn embedded_blocks_keep_assets_and_ink_through_history() -> Result<()> {
    use shared_core::markdown::{EmbedContent::*, ImageSource};
    let mut n = NoteDoc::new()?;
    apply(
        &mut n,
        Insert {
            after: None,
            text: "甲乙".into(),
        },
    )?;
    let id = n.replica().markdown()?[0].id;
    let hash = shared_core::AssetHash::digest(b"original");
    for content in [
        CodeBlock {
            language: "rust".into(),
            text: "one\ntwo".into(),
        },
        MathBlock {
            text: "e=mc^2".into(),
        },
        ImageBlock {
            source: ImageSource {
                hash,
                width: 12,
                height: 13,
            },
            text: "图".into(),
        },
        InkBlock,
    ] {
        apply(
            &mut n,
            Embed {
                id,
                block: 0,
                offset: 1,
                content,
            },
        )?;
        NoteDoc::from_snapshot(&n.snapshot()?)?;
    }
    apply(
        &mut n,
        Draw {
            id,
            block: 1,
            samples: vec![[0.2, 0.1, 0.5], [0.5, 0.2, 0.6]],
            color: 0x82335577,
            width: 0.0045,
            thinning: shared_core::Pen::default().thinning(),
            multiply: false,
        },
    )?;
    assert!(n.stroke_history(false)?.is_empty());
    assert!(n.replica().markdown()?[0].blocks[1].ink.is_empty());
    assert!(n.redo()?);
    apply(
        &mut n,
        Resize {
            id,
            block: 1,
            size: 0.2,
        },
    )?;
    let view = n.replica().markdown()?;
    let blocks = &view[0].blocks;
    assert_eq!(blocks[1].ink[0].paths[0].len(), 2);
    assert_eq!(blocks[8].text, "乙");
    assert_eq!(blocks[7].text, "one\ntwo");
    assert!(
        apply(
            &mut n,
            Caption {
                id,
                block: 0,
                text: "wrong".into()
            }
        )
        .is_err()
    );
    apply(
        &mut n,
        Caption {
            id,
            block: 3,
            text: "caption".into(),
        },
    )?;
    let view = n.replica().markdown()?;
    assert_eq!(view[0].blocks[3].text, "caption");
    assert!(n.replica().assets()[&hash].required);
    apply(&mut n, RemoveBlock { id, block: 3 })?;
    assert!(!n.replica().assets()[&hash].required);
    assert!(n.undo()?);
    assert!(n.replica().assets()[&hash].required);
    assert_eq!(
        NoteDoc::from_snapshot(&n.snapshot()?)?
            .replica()
            .markdown()?,
        view
    );
    Ok(())
}
#[test]
fn hidden_ink_merges_and_image_limits_apply_before_mutation() -> Result<()> {
    use shared_core::markdown::{EmbedContent, ImageSource};
    let mut left = NoteDoc::new()?;
    apply(
        &mut left,
        Insert {
            after: None,
            text: "$E=mc^2$".into(),
        },
    )?;
    let section = left.replica().markdown()?.remove(0);
    assert_eq!(section.blocks[0].spans[0].attrs["math"], true);
    let id = section.id;
    let before = left.version();
    for (width, height) in [(32769, 1), (20000, 20000)] {
        let source = ImageSource {
            hash: shared_core::AssetHash::digest(b"image"),
            width,
            height,
        };
        assert!(
            apply(
                &mut left,
                Embed {
                    id,
                    block: 0,
                    offset: 0,
                    content: EmbedContent::ImageBlock {
                        source,
                        text: String::new()
                    }
                }
            )
            .is_err()
        );
        assert_eq!(left.version(), before);
    }
    apply(
        &mut left,
        Embed {
            id,
            block: 0,
            offset: 0,
            content: EmbedContent::InkBlock,
        },
    )?;
    let mut right = NoteDoc::from_snapshot(&left.snapshot()?)?;
    let base = left.version();
    let target = left.replica().markdown()?[0].blocks[1].id.unwrap();
    apply(&mut left, RemoveBlock { id, block: 1 })?;
    apply(
        &mut right,
        Draw {
            id,
            block: 1,
            samples: vec![[0.1, 0.2, 0.5]],
            width: 0.003,
            color: 0xff000000,
            thinning: shared_core::Pen::default().thinning(),
            multiply: false,
        },
    )?;
    apply(&mut right, RemoveBlock { id, block: 1 })?;
    left.merge(&right.updates_since(&base)?)?;
    assert!(left.undo()?);
    assert!(
        left.replica().markdown()?[0]
            .blocks
            .iter()
            .all(|b| b.id != Some(target))
    );
    assert!(right.undo()?);
    left.merge(&right.updates_since(&left.version())?)?;
    assert_eq!(left.replica().markdown()?[0].blocks[1].id, Some(target));
    assert_eq!(left.replica().markdown()?[0].blocks[1].ink.len(), 1);
    Ok(())
}

#[test]
fn typesetting_preserves_math_delimiters_and_currency() -> Result<()> {
    let mut n = NoteDoc::new()?;
    apply(
        &mut n,
        Insert {
            after: None,
            text: r"$10 to $20, \$a and \$b
$ x^2 $ and $y$
$$a*b*c$$
\[a*b*c\]
\(a*b*c\)"
                .into(),
        },
    )?;
    let blocks = &NoteReplica::from_snapshot(&n.snapshot()?)?.markdown()?[0].blocks;
    assert_eq!(blocks[0].text, "$10 to $20, $a and $b");
    assert!(blocks[0].spans.iter().all(|s| s.attrs["math"] != true));
    assert_eq!(blocks[1].text, " x^2  and y");
    assert_eq!(blocks[1].spans.len(), 2);
    assert_eq!(blocks[2].kind, "mathBlock");
    assert_eq!(blocks[3].kind, "mathBlock");
    assert_eq!(blocks[4].spans[0].attrs["math"], true);
    assert_eq!(
        blocks
            .iter()
            .map(|b| b.markdown_source().unwrap())
            .collect::<Vec<_>>(),
        [
            r"$10 to $20, \$a and \$b",
            "$ x^2 $ and $y$",
            "$$a*b*c$$",
            r"\[a*b*c\]",
            r"\(a*b*c\)"
        ]
    );
    Ok(())
}

#[test]
fn offline_chapter_layers_converge_and_survive_reflow() -> Result<()> {
    use shared_core::{AssetHash, InkPoint, Pen, Points};
    let mut a = NoteDoc::new()?;
    let original = a.add_page(PageKind::default())?;
    for title in ["first", "second"] {
        apply(
            &mut a,
            Insert {
                after: Some(original),
                text: title.into(),
            },
        )?;
    }
    let section = a.replica().markdown()?.remove(0);
    assert_eq!(section.blocks[0].text, "first");
    let id = section.id;
    let base = a.version();
    let mut b = NoteDoc::from_snapshot(&a.snapshot()?)?;
    let points = Points::new(&[InkPoint {
        u: 0.2,
        v: 0.3,
        pressure: 0.5,
    }])?;
    for (n, tag) in [(&mut a, "A"), (&mut b, "B")] {
        apply(
            n,
            Publish {
                id,
                source_hash: section.source_hash,
                hash: AssetHash::digest(tag.as_bytes()),
                count: 2,
            },
        )?;
        let sheets = n.chapter_pages(id, false)?;
        for sheet in sheets {
            n.add_stroke(sheet.unit_id, points.clone(), Pen::default())?;
        }
    }
    let update = a.updates_since(&base)?;
    a.merge(&b.updates_since(&base)?)?;
    b.merge(&update)?;
    let pages = a.chapter_pages(id, true)?;
    assert_eq!(pages, b.chapter_pages(id, true)?);
    assert_eq!(a.reading_order()?, b.reading_order()?);
    assert_eq!(a.reading_order()?[1].sheets.as_ref().unwrap().len(), 2);
    assert_eq!(pages[0].visible_strokes().count(), 2);
    assert!(a.deleted_cover(id).is_err());
    let mut hidden = NoteDoc::from_snapshot(&a.snapshot()?)?;
    apply(&mut hidden, Delete { id })?;
    assert_eq!(hidden.deleted_cover(id)?, pages[0]);
    let ids: Vec<_> = pages[0].strokes.iter().map(|s| s.object_id).collect();
    a.erase_strokes(pages[0].unit_id, &ids)?;
    assert_eq!(a.page_view(pages[0].unit_id)?.visible_strokes().count(), 0);
    let undo = a.stroke_history(false)?;
    assert_eq!(undo.len(), 2);
    assert!(undo.iter().all(|u| u.0 == pages[0].unit_id));
    apply(
        &mut a,
        Replace {
            id,
            from: SourcePoint {
                block: 0,
                offset: 0,
            },
            to: SourcePoint {
                block: 0,
                offset: 5,
            },
            text: "short".into(),
        },
    )?;
    let hash = AssetHash::digest(b"short");
    assert!(matches!(
        apply(
            &mut a,
            Publish {
                id,
                source_hash: section.source_hash,
                hash,
                count: 1
            }
        ),
        Err(Error::VersionChanged)
    ));
    let source_hash = a.replica().markdown()?[0].source_hash;
    apply(
        &mut a,
        Publish {
            id,
            source_hash,
            hash,
            count: 1,
        },
    )?;
    let reopened = NoteDoc::from_snapshot(&a.snapshot()?)?;
    assert_eq!(reopened.view()?.visible_pages().count(), 1);
    let sheets = reopened.chapter_pages(id, true)?;
    assert_eq!(sheets[0].unit_id, pages[0].unit_id);
    assert_eq!(sheets[0].visible_strokes().count(), 2);
    assert!(matches!(sheets[1].kind, PageKind::Canvas(_)));
    assert_eq!(sheets[1].visible_strokes().count(), 2);
    let view = reopened.replica().export_view()?;
    let shared_core::ExportUnit::Markdown {
        section: frozen_section,
        sheets: exported,
    } = &view.units[1]
    else {
        panic!()
    };
    assert_eq!(frozen_section.id, id);
    assert_eq!(exported, &sheets);
    assert_eq!(reopened.replica().assets().len(), 1);
    assert!(reopened.replica().assets()[&hash].required);
    assert!(a.undo()?);
    assert!(a.replica().assets().contains_key(&hash));
    assert_eq!(a.replica().markdown()?[0].source_hash, section.source_hash);
    apply(
        &mut a,
        Publish {
            id,
            source_hash: section.source_hash,
            hash: AssetHash::digest(b"regenerated"),
            count: 1,
        },
    )?;
    assert!(a.can_redo());
    assert!(a.redo()?);
    assert!(a.clear_overflow(original).is_err());
    assert!(a.clear_overflow(sheets[0].unit_id).is_err());
    let overflow = sheets[1].unit_id;
    assert_eq!(a.clear_overflow(overflow)?.len(), 2);
    assert_eq!(a.page_view(overflow)?.visible_strokes().count(), 0);
    let cleared = a.replica().export_view()?;
    assert!(
        matches!(&cleared.units[1], shared_core::ExportUnit::Markdown { sheets, .. }
        if sheets.len() == 1 && sheets[0].unit_id != overflow)
    );
    assert_eq!(a.ink_history(false)?.len(), 2);
    assert_eq!(a.page_view(overflow)?.visible_strokes().count(), 2);
    assert_eq!(a.ink_history(true)?.len(), 2);
    apply(
        &mut a,
        Publish {
            id,
            source_hash,
            hash,
            count: 2,
        },
    )?;
    assert_eq!(a.page_view(overflow)?.visible_strokes().count(), 0);
    apply(&mut a, Delete { id })?;
    assert!(!a.replica().assets()[&hash].required);
    assert!(
        a.add_stroke(sheets[0].unit_id, points, Pen::default())
            .is_err()
    );
    Ok(())
}

#[test]
fn layout_digest_tracks_content_across_reopen_and_undo() -> Result<()> {
    let mut note = NoteDoc::new()?;
    for _ in 0..2 {
        apply(
            &mut note,
            Insert {
                after: None,
                text: "# 数学\n$ x^2 $".into(),
            },
        )?;
    }
    let sections = note.replica().markdown()?;
    assert_ne!(sections[0].blocks[0].id, sections[1].blocks[0].id);
    let digest = sections[0].source_hash;
    assert_eq!(sections[1].source_hash, digest);
    apply(&mut note, splice(sections[0].id, (0, 0), (0, 2), ""))?;
    assert_ne!(note.replica().markdown()?[0].source_hash, digest);
    assert!(note.undo()?);
    assert_eq!(
        NoteReplica::from_snapshot(&note.snapshot()?)?.markdown()?[0].source_hash,
        digest
    );
    Ok(())
}

#[test]
fn concurrent_embed_moves_converge_without_copying_ink() -> Result<()> {
    use shared_core::markdown::EmbedContent;
    let mut note = NoteDoc::new()?;
    apply(
        &mut note,
        Insert {
            after: None,
            text: "甲乙".into(),
        },
    )?;
    let id = note.replica().markdown()?[0].id;
    apply(
        &mut note,
        Embed {
            id,
            block: 0,
            offset: 1,
            content: EmbedContent::InkBlock,
        },
    )?;
    let initial = note.replica().markdown()?;
    let block = initial[0].blocks[1].id;
    let mut peer = NoteDoc::from_snapshot(&note.snapshot()?)?;
    let base = note.version();
    apply(
        &mut note,
        MoveBlock {
            id,
            block: 1,
            before: 0,
        },
    )?;
    assert_eq!(note.replica().markdown()?[0].blocks[0].id, block);
    assert!(note.undo()?);
    assert_eq!(note.replica().markdown()?, initial);
    assert!(note.redo()?);
    apply(
        &mut peer,
        MoveBlock {
            id,
            block: 1,
            before: 3,
        },
    )?;
    apply(
        &mut peer,
        Draw {
            id,
            block: 2,
            samples: vec![[0.2, 0.2, 0.1], [0.5, 0.2, 0.9]],
            color: 0xff112233,
            width: 0.01,
            thinning: 0.0,
            multiply: true,
        },
    )?;
    let delta = note.updates_since(&base)?;
    note.merge(&peer.updates_since(&base)?)?;
    peer.merge(&delta)?;
    let view = NoteReplica::from_snapshot(&note.snapshot()?)?.markdown()?;
    assert_eq!(view, peer.replica().markdown()?);
    let blocks = &view[0].blocks;
    assert_eq!(blocks.len(), 3);
    assert_eq!(blocks.iter().filter(|b| b.id == block).count(), 1);
    let ink = &blocks.iter().find(|b| b.id == block).unwrap().ink;
    assert_eq!(ink.len(), 1);
    assert!(ink[0].multiply);
    assert_eq!(ink[0].paths[0].len(), 2);
    assert_eq!(ink[0].paths[0][0][2], ink[0].paths[0][1][2]);
    assert!(blocks[0].id == block || blocks[2].id == block);
    Ok(())
}

#[test]
fn source_splice_roundtrips_and_keeps_the_other_writers_suffix() -> Result<()> {
    let mut note = NoteDoc::new()?;
    apply(
        &mut note,
        Insert {
            after: None,
            text: "😀甲乙丙\n末段".into(),
        },
    )?;
    let initial = note.replica().markdown()?;
    let id = initial[0].id;
    let mut peer = NoteDoc::from_snapshot(&note.snapshot()?)?;
    let base = note.version();
    let point = |block, offset| SourcePoint { block, offset };
    let insert = |offset, text: &str| Replace {
        id,
        from: point(0, offset),
        to: point(0, offset),
        text: text.into(),
    };
    assert!(apply(&mut note, insert(1, "坏")).is_err());
    apply(
        &mut note,
        insert(3, "\n\\[\nx^2\n\\]\n```rs\nlet x = \"$x$\";\n```\n"),
    )?;
    let saved = note.replica().markdown()?;
    let blocks = &saved[0].blocks;
    assert_eq!(blocks.len(), 5);
    assert_eq!(blocks[0].id, initial[0].blocks[0].id);
    assert_eq!(blocks[4].id, initial[0].blocks[1].id);
    assert_eq!(blocks[1].markdown_source().unwrap(), "\\[\nx^2\n\\]");
    assert_eq!(
        blocks[2].markdown_source().unwrap(),
        "```rs\nlet x = \"$x$\";\n```"
    );
    assert_eq!(blocks[3].text, "乙丙");
    assert!(note.undo()?);
    assert_eq!(initial, note.replica().markdown()?);
    assert!(note.redo()?);
    apply(&mut peer, insert(4, "X"))?;
    let delta = note.updates_since(&base)?;
    note.merge(&peer.updates_since(&base)?)?;
    peer.merge(&delta)?;
    let joined = NoteReplica::from_snapshot(&note.snapshot()?)?.markdown()?;
    assert_eq!(joined, peer.replica().markdown()?);
    assert_eq!(joined[0].blocks[3].text, "乙X丙");
    apply(
        &mut note,
        Replace {
            id,
            from: point(0, 2),
            to: point(3, 2),
            text: r"[链接](https://example.org) \( y \) ".into(),
        },
    )?;
    let opened = NoteReplica::from_snapshot(&note.snapshot()?)?.markdown()?;
    assert_eq!(opened[0].blocks.len(), 2);
    assert_eq!(
        opened[0].blocks[0].markdown_source().unwrap(),
        r"😀[链接](https://example.org) \( y \) 丙"
    );
    assert!(note.undo()?);
    assert_eq!(joined, note.replica().markdown()?);
    Ok(())
}

#[test]
fn syntax_only_changes_keep_layout_and_reopen_exactly() -> Result<()> {
    let mut note = NoteDoc::new()?;
    let original = r"$a$$b$$c$ 和 \(d\)\(e\) `\$x$` \$ \*文字\*
$$
x^2
$$
$$unfinished
\(not *closed*
[](/relative)
~~~unknown";
    apply(
        &mut note,
        Insert {
            after: None,
            text: original.into(),
        },
    )?;
    let initial = NoteReplica::from_snapshot(&note.snapshot()?)?
        .markdown()?
        .remove(0);
    let source = |s: &shared_core::markdown::Section| {
        s.blocks
            .iter()
            .map(|b| b.markdown_source().unwrap())
            .collect::<Vec<_>>()
            .join("\n")
    };
    assert_eq!(source(&initial), original);
    let id = initial.id;
    let edit = Replace {
        id,
        from: SourcePoint {
            block: 1,
            offset: 0,
        },
        to: SourcePoint {
            block: 1,
            offset: 9,
        },
        text: "\\[\nx^2\n\\]".into(),
    };
    apply(&mut note, edit)?;
    let saved = NoteReplica::from_snapshot(&note.snapshot()?)?
        .markdown()?
        .remove(0);
    assert_eq!(saved.source_hash, initial.source_hash);
    assert_eq!(saved.blocks[1].id, initial.blocks[1].id);
    assert_eq!(saved.blocks[1].markdown_source().unwrap(), "\\[\nx^2\n\\]");
    assert!(note.undo()?);
    assert_eq!(note.replica().markdown()?[0], initial);
    Ok(())
}

#[test]
fn reject_unknown_syntax_and_dangling_move_targets() -> Result<()> {
    use loro::{Container, ExportMode, LoroDoc, ValueOrContainer};
    use shared_core::markdown::EmbedContent;
    let mut n = NoteDoc::new()?;
    apply(
        &mut n,
        Insert {
            after: None,
            text: "$$x$$\n甲".into(),
        },
    )?;
    let id = n.replica().markdown()?[0].id;
    apply(
        &mut n,
        Embed {
            id,
            block: 1,
            offset: 1,
            content: EmbedContent::InkBlock,
        },
    )?;
    let saved = n.replica().markdown()?;
    let snapshot = n.snapshot()?;
    let base = n.version();
    for (index, key, value) in [
        (0, "delimiter", "unknown".into()),
        (2, "position", shared_core::Uuid::now_v7().to_string()),
    ] {
        let raw = LoroDoc::from_snapshot(&snapshot)?;
        let Some(ValueOrContainer::Container(Container::Map(unit))) =
            raw.get_movable_list("units").get(0)
        else {
            panic!()
        };
        let Some(ValueOrContainer::Container(Container::Map(blocks))) = unit.get("blocks") else {
            panic!()
        };
        let Some(ValueOrContainer::Container(Container::Map(record))) =
            blocks.get(&saved[0].blocks[index].id.unwrap().to_string())
        else {
            panic!()
        };
        record.insert(key, value)?;
        assert!(matches!(
            NoteReplica::from_snapshot(&raw.export(ExportMode::Snapshot)?),
            Err(Error::Invalid(_))
        ));
        assert!(matches!(
            n.merge(&raw.export(ExportMode::updates(&base))?),
            Err(Error::Invalid(_))
        ));
        assert_eq!(n.replica().markdown()?, saved);
    }
    Ok(())
}
#[test]
fn closing_a_multiline_block_after_reopening_preserves_its_neighbours() -> Result<()> {
    for (open, close, kind) in [
        ("```rs", "```", "codeBlock"),
        ("$$", "$$", "mathBlock"),
        (r"\[", r"\]", "mathBlock"),
    ] {
        let mut n = NoteDoc::new()?;
        apply(
            &mut n,
            Insert {
                after: None,
                text: format!("首\n{open}\nx\n\n末"),
            },
        )?;
        let initial = n.replica().markdown()?;
        let mut n = NoteDoc::from_snapshot(&n.snapshot()?)?;
        let point = || SourcePoint {
            block: 3,
            offset: 0,
        };
        apply(
            &mut n,
            Replace {
                id: initial[0].id,
                from: point(),
                to: point(),
                text: close.into(),
            },
        )?;
        let current = n.replica().markdown()?;
        let blocks = &current[0].blocks;
        assert_eq!(blocks.len(), 3);
        assert_eq!(blocks[0], initial[0].blocks[0]);
        assert_eq!(blocks[2], initial[0].blocks[4]);
        assert_eq!(blocks[1].kind, kind);
        assert_eq!(
            blocks[1].markdown_source(),
            Some(format!("{open}\nx\n{close}"))
        );
        assert!(n.undo()?);
        assert_eq!(n.replica().markdown()?, initial);
    }
    Ok(())
}

#[test]
fn offline_append_preserves_concurrent_formatting() -> Result<()> {
    let mut a = NoteDoc::new()?;
    apply(
        &mut a,
        Insert {
            after: None,
            text: "**重点** 普通文字\n3. ``a`b``".into(),
        },
    )?;
    let id = a.replica().markdown()?[0].id;
    let mut b = NoteDoc::from_snapshot(&a.snapshot()?)?;
    let base = a.version();
    let replace = |block, start, end, text: &str| Replace {
        id,
        from: SourcePoint {
            block,
            offset: start,
        },
        to: SourcePoint { block, offset: end },
        text: text.into(),
    };
    apply(&mut a, replace(0, 7, 9, "**普通**"))?;
    apply(&mut b, replace(0, 11, 11, "。"))?;
    let delta = a.updates_since(&base)?;
    a.merge(&b.updates_since(&base)?)?;
    b.merge(&delta)?;
    assert_eq!(a.replica().markdown()?, b.replica().markdown()?);
    apply(&mut a, replace(1, 10, 10, "!"))?;
    let sections = NoteReplica::from_snapshot(&a.snapshot()?)?.markdown()?;
    let blocks = &sections[0].blocks;
    assert_eq!(
        blocks[0].markdown_source().unwrap(),
        "**重点** **普通**文字。"
    );
    assert_eq!(blocks[1].style["start"], 3);
    assert_eq!(blocks[1].markdown_source().unwrap(), "3. ``a`b``!");
    Ok(())
}
#[test]
fn insert_before_leading_ink_preserves_identity_and_undo() -> Result<()> {
    use shared_core::markdown::EmbedContent;
    let mut n = NoteDoc::new()?;
    apply(
        &mut n,
        Insert {
            after: None,
            text: "正文".into(),
        },
    )?;
    let id = n.replica().markdown()?[0].id;
    apply(
        &mut n,
        Embed {
            id,
            block: 0,
            offset: 0,
            content: EmbedContent::InkBlock,
        },
    )?;
    apply(
        &mut n,
        MoveBlock {
            id,
            block: 1,
            before: 0,
        },
    )?;
    let initial = n.replica().markdown()?;
    let point = || SourcePoint {
        block: 0,
        offset: 0,
    };
    apply(
        &mut n,
        Replace {
            id,
            from: point(),
            to: point(),
            text: "标题\n".into(),
        },
    )?;
    let sections = n.replica().markdown()?;
    assert_eq!(sections[0].blocks[0].text, "标题");
    assert_eq!(sections[0].blocks[1..], initial[0].blocks);
    assert!(n.undo()?);
    assert_eq!(initial, n.replica().markdown()?);
    Ok(())
}

#[test]
fn display_math_survives_autosave_before_typing() -> Result<()> {
    for (open, close) in [("$$", "$$"), (r"\[", r"\]")] {
        let mut note = NoteDoc::new()?;
        apply(
            &mut note,
            Insert {
                after: None,
                text: format!("{open}\n\n{close}"),
            },
        )?;
        let section = note.replica().markdown()?.remove(0);
        assert_eq!(section.blocks.len(), 1);
        let point = || SourcePoint {
            block: 0,
            offset: 3,
        };
        apply(
            &mut note,
            Replace {
                id: section.id,
                from: point(),
                to: point(),
                text: r"\sum_i i".into(),
            },
        )?;
        let blocks = NoteReplica::from_snapshot(&note.snapshot()?)?
            .markdown()?
            .remove(0)
            .blocks;
        assert_eq!(blocks[0].kind, "mathBlock");
        assert_eq!(blocks[0].id, section.blocks[0].id);
        assert_eq!(blocks[0].text, "\n\\sum_i i\n");
    }
    Ok(())
}

#[test]
fn markdown_note_starts_without_a_canvas_and_recovers() -> Result<()> {
    let mut n = NoteDoc::from_markdown("# Title\r\n$$x$$\n![image](file.png)".into())?;
    assert!(!n.can_undo());
    assert!(n.page_layout()?.pages.is_empty());
    let section = n.replica().markdown()?.remove(0);
    assert_eq!(section.blocks[1].kind, "mathBlock");
    assert_eq!(section.blocks[2].text, "![image](file.png)");
    n.add_page(PageKind::default())?;
    let restored = NoteDoc::from_snapshot(&n.snapshot()?)?;
    assert_eq!(restored.reading_order()?[0].id, section.id);
    assert_eq!(restored.replica().markdown()?, [section]);
    Ok(())
}

#[test]
fn independent_page_order_identity_and_offline_insertions() -> Result<()> {
    let mut a = NoteDoc::from_markdown("甲".into())?;
    let first = a.replica().markdown()?[0].id;
    let last = a.insert_markdown_page(None)?.id;
    let middle = a.insert_page(PageKind::default(), Some(first))?;
    let ids = |doc: &NoteDoc| -> Result<Vec<_>> {
        Ok(doc
            .reading_order()?
            .into_iter()
            .filter(|u| !u.deleted)
            .map(|u| u.id)
            .collect())
    };
    assert_eq!(ids(&a)?, [first, middle, last]);
    assert!(a.undo()?);
    assert_eq!(ids(&a)?, [first, last]);
    assert!(a.redo()?);
    let m = a.insert_markdown_page(Some(first))?.id;
    assert_eq!(ids(&a)?, [first, m, middle, last]);
    assert!(a.undo()?);
    assert_eq!(ids(&a)?, [first, middle, last]);
    assert!(a.redo()?);
    apply(
        &mut a,
        Insert {
            after: Some(middle),
            text: "批注".into(),
        },
    )?;
    let annotation = ids(&a)?[3];
    a.move_unit(annotation, 0)?;
    apply(&mut a, Delete { id: m })?;
    assert!(a.insert_markdown_page(Some(m)).is_err());
    apply(&mut a, Restore { id: m })?;
    let mut b = NoteDoc::from_snapshot(&a.snapshot()?)?;
    let v = a.version();
    a.insert_markdown_page(Some(first))?;
    b.insert_page(PageKind::default(), Some(first))?;
    let delta = a.updates_since(&v)?;
    a.merge(&b.updates_since(&v)?)?;
    b.merge(&delta)?;
    assert_eq!(ids(&a)?, ids(&b)?);
    let sections = NoteReplica::from_snapshot(&a.snapshot()?)?.markdown()?;
    assert_eq!(sections, b.replica().markdown()?);
    assert_eq!(sections.len(), 5);
    assert!(
        sections
            .iter()
            .all(|s| s.standalone == (s.id != annotation))
    );
    Ok(())
}

#[test]
fn indented_code_and_rules_survive_import_source_edits_and_reopen() -> Result<()> {
    let sample = "- 列表\n    中文`a.b()`和`` x ` y ``与\\`\n    ````kotlin\n    val x = \"***\"\n    ```\n    ````\n***\n\n---\n标题\n---\n**强调**\n- - -";
    let mut n = NoteDoc::from_markdown(sample.into())?;
    let check = |n: &NoteDoc| -> Result<()> {
        let b = &n.replica().markdown()?[0].blocks;
        assert_eq!(
            b.iter()
                .map(|b| b.markdown_source().unwrap())
                .collect::<Vec<_>>()
                .join("\n"),
            sample
        );
        assert_eq!(
            b[1].spans
                .iter()
                .filter(|s| s.attrs["code"] == true)
                .count(),
            2
        );
        assert_eq!(b[2].kind, "codeBlock");
        assert_eq!(b[2].style["language"], "kotlin");
        assert_eq!(b[2].text, "    val x = \"***\"\n    ```");
        for i in [3, 5, 9] {
            assert_eq!(b[i].style["type"], "rule");
        }
        assert_eq!(b[6].style["level"], 2);
        assert_eq!(b[7].style["type"], "setext");
        assert_eq!(b[8].spans[0].attrs["bold"], true);
        Ok(())
    };
    check(&n)?;
    check(&NoteDoc::from_snapshot(&n.snapshot()?)?)?;
    n = NoteDoc::from_markdown(String::new())?;
    let id = n.replica().markdown()?[0].id;
    let pos = |block, offset| SourcePoint { block, offset };
    apply(
        &mut n,
        Replace {
            id,
            from: pos(0, 0),
            to: pos(0, 0),
            text: sample.into(),
        },
    )?;
    check(&n)?;
    let patch = n
        .edit_markdown_with_patch(
            &WireVersion::from_vv(&n.version())?,
            Replace {
                id,
                from: pos(7, 0),
                to: pos(7, 3),
                text: "***".into(),
            },
        )?
        .unwrap();
    assert_eq!(patch.start, 6);
    assert_eq!(patch.blocks[0].style["type"], "paragraph");
    Ok(())
}

#[test]
fn flag_only_and_keycap_blocks_request_the_emoji_font() -> Result<()> {
    let doc = NoteDoc::from_markdown("🇨🇳\n1️⃣\n123 # * ① → ★".into())?;
    let sections = doc.replica().markdown()?;
    let blocks = &sections[0].blocks;
    assert!(blocks[0].emoji && blocks[1].emoji);
    assert!(!blocks[2].emoji);
    Ok(())
}

#[test]
fn table_projection_preserves_source_and_updates_the_whole_affected_range() -> Result<()> {
    let sample = "用途 | 文件 | 阅读提示\n:--|:-:|--:\n🚀 | [开发](./a.md) | `x|y`\n|a\\|b||$x|y$|\n正文\nA|B\n---|---|---\n```\nA|B\n---|---\n```";
    let mut n = NoteDoc::from_markdown(sample.into())?;
    let check = |doc: &NoteDoc| -> Result<()> {
        let sections = doc.replica().markdown()?;
        let b = &sections[0].blocks;
        assert_eq!(
            b.iter()
                .map(|b| b.markdown_source().unwrap())
                .collect::<Vec<_>>()
                .join("\n"),
            sample
        );
        assert_eq!(
            b[0].style["align"],
            serde_json::json!(["left", "center", "right"])
        );
        assert_eq!(b[2].style["cells"][0], serde_json::json!([0, 2]));
        assert_eq!(b[2].style["marks"][1][3], "./a.md");
        assert_eq!(
            b[3].style["cells"],
            serde_json::json!([[1, 4], [5, 5], [6, 9]])
        );
        assert_eq!(b[4].style["type"], "paragraph");
        assert_eq!(b[5].style["type"], "paragraph");
        assert_eq!(b[7].kind, "codeBlock");
        Ok(())
    };
    check(&n)?;
    check(&NoteDoc::from_snapshot(&n.snapshot()?)?)?;
    let id = n.replica().markdown()?[0].id;
    let from = SourcePoint {
        block: 1,
        offset: 0,
    };
    let patch = n
        .edit_markdown_with_patch(
            &WireVersion::from_vv(&n.version())?,
            Replace {
                id,
                from,
                to: from,
                text: "x".into(),
            },
        )?
        .unwrap();
    assert_eq!(
        (patch.start, patch.delete_count, patch.blocks.len()),
        (0, 4, 4)
    );
    assert!(patch.blocks.iter().all(|b| b.style["type"] == "paragraph"));
    Ok(())
}

#[test]
fn derived_inline_styles_are_lossless_and_respect_literal_ranges() -> Result<()> {
    let sample = "H~2~O X^2^ <u>中文</u><br>下一行\n[文档][id] 和 [^fn]\n[id]: https://example.org\n[^fn]: 注释\n<https://example.org>\n`<u>literal</u>` 和 $x^2^$ 和 \\~a\\~\n> [!TIP]\n[拒绝](javascript:alert)";
    let n = NoteDoc::from_markdown(sample.into())?;
    let sections = n.replica().markdown()?;
    let b = &sections[0].blocks;
    assert_eq!(
        b.iter()
            .map(|b| b.markdown_source().unwrap())
            .collect::<Vec<_>>()
            .join("\n"),
        sample
    );
    for (i, key) in [
        (0, "sub"),
        (0, "sup"),
        (0, "underline"),
        (0, "lineBreak"),
        (1, "link"),
        (1, "sup"),
        (3, "sup"),
        (4, "link"),
        (6, "bold"),
    ] {
        assert!(
            b[i].style["marks"]
                .as_array()
                .is_some_and(|m| m.iter().any(|s| s[2] == key)),
            "{} {key}",
            b[i].style
        );
    }
    for i in [5, 7] {
        assert!(b[i].style["marks"].is_null());
    }
    Ok(())
}

#[test]
fn tilde_fences_do_not_close_on_backticks_or_parse_tables() -> Result<()> {
    let sample = "~~~rust\n```\nA|B\n---|---\n~~~\n链接 https://example.org。";
    let n = NoteDoc::from_markdown(sample.into())?;
    let restored = NoteDoc::from_snapshot(&n.snapshot()?)?;
    let sections = restored.replica().markdown()?;
    let b = &sections[0].blocks;
    assert_eq!(b.len(), 2);
    assert_eq!(b[0].kind, "codeBlock");
    assert_eq!(
        b[0].markdown_source().unwrap(),
        sample.split_once("\n链接").unwrap().0
    );
    assert_eq!(b[1].style["marks"][0][3], "https://example.org");
    Ok(())
}

#[test]
fn email_and_compact_table_auto_links_are_distinct_from_relative_files() -> Result<()> {
    let n = NoteDoc::from_markdown(
        "a|b\n---|---\n|<user@example.org>|https://example.org|\n|https://|`https://example.org`|"
            .into(),
    )?;
    let sections = n.replica().markdown()?;
    let b = &sections[0].blocks;
    assert_eq!(b[2].style["marks"][1][3], "mailto:user@example.org");
    assert_eq!(b[2].style["marks"][3][3], "https://example.org");
    assert!(b[3].style["marks"].is_null());
    Ok(())
}

#[test]
fn list_prefixes_survive_source_edits_undo_and_snapshot() -> Result<()> {
    let source = "  9. 题目\n    - [x] 完成\n  - 一级\n正文";
    let mut n = NoteDoc::from_markdown(source.into())?;
    let section = n.replica().markdown()?.remove(0);
    let id = section.id;
    let b = &section.blocks;
    assert_eq!(b[0].continuation.as_deref(), Some("  10. "));
    assert_eq!(b[1].continuation.as_deref(), Some("    - [ ] "));
    assert_eq!(b[2].continuation.as_deref(), Some("  - "));
    assert_eq!(b[3].continuation, None);
    apply(&mut n, splice(id, (0, 7), (0, 7), "\n  10. 下题"))?;
    let reopened = NoteDoc::from_snapshot(&n.snapshot()?)?;
    let model = reopened.replica().markdown()?.remove(0);
    assert_eq!(model.blocks[1].style["depth"], 1);
    assert_eq!(model.blocks[1].style["start"], 10);
    assert!(n.undo()?);
    assert_eq!(n.replica().markdown()?[0].blocks, *b);
    assert!(n.redo()?);
    apply(&mut n, splice(id, (2, 0), (2, 2), ""))?;
    assert_eq!(
        n.replica().markdown()?[0].blocks[2]
            .markdown_source()
            .unwrap(),
        "  - [x] 完成"
    );
    Ok(())
}

#[test]
fn a_merged_closing_fence_in_the_body_survives_the_next_edit() -> Result<()> {
    for (open, close, marker) in [("```", "```", "`"), ("  ~~~", " ~~~  ", "~")] {
        let source = format!("{open}rs\nabc\n  {marker}\t\nnext\n{close}");
        let mut a = NoteDoc::from_markdown(source)?;
        let mut b = NoteDoc::from_snapshot(&a.snapshot()?)?;
        let base = a.version();
        let original = a.replica().markdown()?.remove(0);
        let insert = |offset, text: &str| splice(original.id, (0, offset), (0, offset), text);
        // Neither replica has a matching closer inside the body until the merge.
        for note in [&mut a, &mut b] {
            apply(note, insert(open.len() + 9, marker))?;
        }
        a.merge(&b.updates_since(&base)?)?;
        let merged = a.replica().markdown()?.remove(0);
        let source = merged.blocks[0].markdown_source().unwrap();
        apply(&mut a, insert(source.find("abc").unwrap() + 3, "!"))?;
        let blocks = &a.replica().markdown()?[0].blocks;
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0].id, original.blocks[0].id);
        assert_eq!(
            blocks[0].text,
            format!("abc!\n  {}\t\nnext", marker.repeat(3))
        );
    }
    Ok(())
}

#[test]
fn adjacent_edits_preserve_the_code_or_math_block_and_its_concurrent_text() -> Result<()> {
    // Source splices can include part of a shared delimiter, or edit the body in the same save.
    for (source, start, end, text, index, expected) in [
        ("```rs\nabc\n```", 0, 0, "before\n", 1, "abc-peer"),
        ("```rs\nabc\n```", 13, 13, "\n", 0, "abc-peer"),
        ("```rs\nabc\n```", 13, 13, "\n`x`", 0, "abc-peer"),
        ("$$abc$$", 0, 0, "before\n", 1, "abc-peer"),
        ("$$abc$$", 7, 7, "\n", 0, "abc-peer"),
        ("$$abc$$", 7, 7, "\n$x$", 0, "abc-peer"),
        ("```\nabc\n```", 4, 11, "zbc\n```\nplain", 0, "zbc-peer"),
        ("$$abc$$", 2, 6, "zbc$$\n$x", 0, "zbc-peer"),
        ("$$abc$$", 2, 5, "zbc$$\n$$x", 0, "zbc-peer"),
        ("abc", 0, 0, "\\[x\\]\n", 1, "abc-peer"),
        ("$$abc$$", 1, 1, "x$\n$", 1, "abc-peer"),
        ("\\[abc\\]", 2, 2, "x\\]\n\\[", 1, "abc-peer"),
        ("~~~\nabc\n~~~", 2, 2, "x~~\n~~", 1, "abc-peer"),
        ("```\nabc\n```", 1, 1, "x`\n`", 1, "abc-peer"),
    ] {
        let mut a = NoteDoc::from_markdown(source.into())?;
        let mut b = NoteDoc::from_snapshot(&a.snapshot()?)?;
        let base = a.version();
        let original = a.replica().markdown()?.remove(0);
        apply(&mut a, splice(original.id, (0, start), (0, end), text))?;
        let peer = (0, source.find("abc").unwrap() + 3);
        apply(&mut b, splice(original.id, peer, peer, "-peer"))?;
        let changes = a.updates_since(&base)?;
        a.merge(&b.updates_since(&base)?)?;
        b.merge(&changes)?;
        let s = a.replica().markdown()?.remove(0);
        assert_eq!(s, b.replica().markdown()?[0]);
        assert_eq!(s.blocks.len(), 2, "{source}");
        assert_eq!(s.blocks[index].text, expected, "{source}");
        assert_eq!(s.blocks[index].id, original.blocks[0].id);
        assert!(a.undo()?);
        let undone = a.replica().markdown()?.remove(0);
        assert_eq!(undone.blocks.len(), 1);
        assert_eq!(undone.blocks[0].text, "abc-peer");
    }
    Ok(())
}

#[test]
fn concurrent_text_stays_on_the_unchanged_formula_when_its_neighbours_change() -> Result<()> {
    for (text, peer, expected) in [
        ("z$$\n$$b$$\n$$c", 1, ["z", "b-peer", "c"]),
        ("x$$\n$$a$$\n$$z", 0, ["x", "a-peer", "z"]),
        ("x$$\n$$a$$\n$$a", 0, ["x", "a-peer", "a"]),
    ] {
        let mut a = NoteDoc::from_markdown("$$a$$\n$$b$$".into())?;
        let mut b = NoteDoc::from_snapshot(&a.snapshot()?)?;
        let section = a.replica().markdown()?.remove(0);
        let id = section.id;
        apply(&mut a, splice(id, (0, 2), (1, 3), text))?;
        apply(&mut b, splice(id, (peer, 3), (peer, 3), "-peer"))?;
        a.merge(&b.updates_since(&a.version())?)?;
        let blocks = &a.replica().markdown()?[0].blocks;
        assert_eq!(
            blocks.iter().map(|b| b.text.as_str()).collect::<Vec<_>>(),
            expected
        );
        assert_eq!(blocks[1].id, section.blocks[peer].id);
    }
    Ok(())
}

#[test]
fn replacing_paragraphs_across_blocks_keeps_peer_edits_through_undo() -> Result<()> {
    for (source, replacement, peer, target) in [
        ("A\n$$E$$\nB", "A!\n$$E$$\nB\nC", 1, 1),
        ("A**b**\n```js\nE\n```\nB", "A!\nX\n~~~ts\nE\n~~~", 1, 2),
        ("A\n$$E$$\n```\ndrop\n```\nB\nC", "A!\n$$E$$\nC!", 1, 1),
        (
            "A\n$$x$$\nB\n```\nE\n```\nC",
            "A!\nX\n$$x$$\n```\nE\n```",
            3,
            3,
        ),
    ] {
        let mut a = NoteDoc::from_markdown(source.into())?;
        let mut b = NoteDoc::from_snapshot(&a.snapshot()?)?;
        let base = a.version();
        let original = a.replica().markdown()?.remove(0);
        let id = original.id;
        let end = (original.blocks.len() - 1, 1);
        apply(&mut a, splice(id, (0, 1), end, &replacement[1..]))?;
        let block = &original.blocks[peer];
        let at = (
            peer,
            block.markdown_source().unwrap().find('E').unwrap() + 1,
        );
        apply(&mut b, splice(id, at, at, "+1"))?;
        let peer_only = b.replica().markdown()?;
        let changes = a.updates_since(&base)?;
        a.merge(&b.updates_since(&base)?)?;
        b.merge(&changes)?;
        let merged = a.replica().markdown()?.remove(0);
        assert_eq!(merged, b.replica().markdown()?[0]);
        assert_eq!(merged.blocks[target].id, block.id, "{replacement}");
        let text = merged
            .blocks
            .iter()
            .map(|b| b.markdown_source().unwrap())
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(text, replacement.replace('E', "E+1"));
        assert!(a.undo()?);
        assert_eq!(a.replica().markdown()?, peer_only);
    }
    Ok(())
}

#[test]
fn an_insert_between_adjacent_ink_blocks_is_one_undoable_patch() -> Result<()> {
    let mut n = NoteDoc::from_markdown("end".into())?;
    let id = n.replica().markdown()?[0].id;
    for block in [0, 2] {
        apply(
            &mut n,
            Embed {
                id,
                block,
                offset: 0,
                content: shared_core::markdown::EmbedContent::InkBlock,
            },
        )?;
    }
    apply(
        &mut n,
        MoveBlock {
            id,
            block: 3,
            before: 2,
        },
    )?;
    let original = n.replica().markdown()?.remove(0);
    for (block, offset, text) in [(1, 1, "\n中间"), (2, 0, "中间\n")] {
        let point = (block, offset);
        let patch = n
            .edit_markdown_with_patch(
                &WireVersion::from_vv(&n.version())?,
                splice(id, point, point, text),
            )?
            .unwrap();
        let mut expected = original.blocks.clone();
        expected.splice(patch.start..patch.start + patch.delete_count, patch.blocks);
        let updated = n.replica().markdown()?.remove(0);
        assert_eq!(expected, updated.blocks);
        assert_eq!(updated.blocks[2].text, "中间");
        assert_eq!(updated.blocks[1], original.blocks[1]);
        assert_eq!(updated.blocks[3], original.blocks[2]);
        assert!(n.undo()?);
        assert_eq!(n.replica().markdown()?[0], original);
    }
    Ok(())
}

#[test]
fn export_keeps_the_original_index_of_ink_after_an_empty_overflow_sheet() -> Result<()> {
    let mut doc = NoteDoc::new()?;
    apply(
        &mut doc,
        Insert {
            after: None,
            text: "chapter".into(),
        },
    )?;
    let section = doc.replica().markdown()?.remove(0);
    let publish = |count| Publish {
        id: section.id,
        source_hash: section.source_hash,
        hash: shared_core::AssetHash::digest(&[count as u8]),
        count,
    };
    apply(&mut doc, publish(4))?;
    let third = doc.chapter_pages(section.id, false)?[2].unit_id;
    doc.add_stroke(
        third,
        shared_core::Points::new(&[shared_core::InkPoint {
            u: 0.1,
            v: 0.2,
            pressure: 0.5,
        }])?,
        Default::default(),
    )?;
    apply(&mut doc, publish(1))?;
    // Ink only on a surplus canvas has no dependency on the publication.
    assert!(
        doc.replica()
            .export_assets(shared_core::ExportFormat::MarkdownZip)?
            .is_empty()
    );
    let view = doc.replica().export_view()?;
    let shared_core::ExportUnit::Markdown { sheets, .. } = &view.units[0] else {
        panic!()
    };
    assert_eq!(sheets.len(), 3);
    assert_eq!(sheets[2].unit_id, third);
    assert_eq!(sheets[2].visible_strokes().count(), 1);
    Ok(())
}

#[test]
fn export_pins_a_course_page_even_when_its_hash_is_also_a_stale_layout() -> Result<()> {
    use shared_core::{AssetHash, PdfSource, Rotation};
    let mut doc = NoteDoc::from_markdown("before".into())?;
    let section = doc.replica().markdown()?.remove(0);
    let hash = AssetHash::digest(b"same PDF");
    apply(
        &mut doc,
        Publish {
            id: section.id,
            source_hash: section.source_hash,
            hash,
            count: 1,
        },
    )?;
    apply(&mut doc, splice(section.id, (0, 0), (0, 6), "after"))?;
    let page = doc.add_page(PageKind::Pdf(PdfSource::new(
        hash.to_hex(),
        0,
        [0., 0., 595., 842.],
        1.,
        Rotation::Deg0,
    )?))?;
    for format in [
        shared_core::ExportFormat::Pdf,
        shared_core::ExportFormat::MarkdownZip,
    ] {
        assert_eq!(doc.replica().export_assets(format)?, [hash]);
    }
    doc.delete_page(page)?;
    assert!(doc.replica().assets()[&hash].required);
    for format in [
        shared_core::ExportFormat::Pdf,
        shared_core::ExportFormat::MarkdownZip,
    ] {
        assert!(doc.replica().export_assets(format)?.is_empty());
    }
    Ok(())
}
