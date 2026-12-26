use shared_core::{Error, NoteDoc, NoteReplica, PageKind, Result, WireVersion, markdown::Edit::*};
fn apply(n: &mut NoteDoc, e: shared_core::markdown::Edit) -> Result<()> {
    n.edit_markdown(&WireVersion::from_vv(&n.version())?, e)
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
    assert_eq!(s.after, Some(a));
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
    n.move_page(b, 0)?;
    assert_eq!(n.view()?.pages[0].unit_id, b);
    apply(&mut n, Move { id, after: Some(a) })?;
    assert_eq!(n.replica().markdown()?[0].after, Some(a));
    assert!(n.set_rotation(id, shared_core::Rotation::Deg90).is_err());
    apply(&mut n, Delete { id })?;
    assert!(n.replica().markdown()?[0].deleted);
    apply(&mut n, Restore { id })?;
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
    apply(
        &mut n,
        Write {
            id,
            block: 0,
            text: "甲\n乙丙".into(),
        },
    )?;
    apply(
        &mut other,
        Write {
            id,
            block: 0,
            text: "甲乙X丙".into(),
        },
    )?;
    let update = n.updates_since(&base)?;
    n.merge(&other.updates_since(&base)?)?;
    other.merge(&update)?;
    let s = n.replica().markdown()?;
    assert_eq!(s, other.replica().markdown()?);
    assert_eq!(s[0].blocks[1].text, "乙X丙");
    assert!(n.undo()?);
    assert_eq!(n.replica().markdown()?[0].blocks[0].text, "甲乙X丙");
    assert!(n.redo()?);
    apply(&mut n, Join { id, block: 1 })?;
    apply(
        &mut n,
        Write {
            id,
            block: 0,
            text: "丙".into(),
        },
    )?;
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
    for end in [1, 3] {
        assert!(
            apply(
                &mut n,
                Mark {
                    id,
                    block: 0,
                    start: 0,
                    end,
                    mark: "bold".into(),
                    value: Some("on".into())
                }
            )
            .is_err()
        );
    }
    apply(
        &mut n,
        Mark {
            id,
            block: 0,
            start: 0,
            end: 4,
            mark: "bold".into(),
            value: Some("on".into()),
        },
    )?;
    assert!(matches!(
        n.edit_markdown(&v, Delete { id }),
        Err(Error::VersionChanged)
    ));
    let s = NoteDoc::from_snapshot(&n.snapshot()?)?
        .replica()
        .markdown()?;
    assert_eq!(s[0].blocks[0].spans[0].end, 4);
    apply(
        &mut n,
        Write {
            id,
            block: 0,
            text: "A\nB\nC".into(),
        },
    )?;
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
        Write {
            id,
            block: 0,
            text: "甲\n中*间*\n乙".into(),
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
                hash: hash.to_hex(),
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
    let image = blocks[3].id.unwrap();
    assert!(n.replica().assets()[&hash].required);
    apply(&mut n, RemoveBlock { id, block: 3 })?;
    assert!(!n.replica().assets()[&hash].required);
    assert_eq!(n.replica().markdown()?[0].removed[0].id, image);
    apply(&mut n, RestoreBlock { id, target: image })?;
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
    assert_eq!(section.blocks[0].spans[0].preview.as_deref(), Some("E=mc²"));
    let id = section.id;
    let before = left.version();
    for (width, height) in [(32769, 1), (20000, 20000)] {
        let source = ImageSource {
            hash: "0".repeat(64),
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
    apply(&mut left, RemoveBlock { id, block: 1 })?;
    apply(
        &mut right,
        Draw {
            id,
            block: 1,
            samples: vec![[0.1, 0.2, 0.5]],
            width: 0.003,
            color: 0xff000000,
        },
    )?;
    left.merge(&right.updates_since(&base)?)?;
    let target = left.replica().markdown()?[0].removed[0].id;
    apply(&mut left, RestoreBlock { id, target })?;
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
    let blocks = &n.replica().markdown()?[0].blocks;
    assert_eq!(blocks[0].text, "$10 to $20, $a and $b");
    assert!(blocks[0].spans.is_empty());
    assert_eq!(blocks[1].text, "x^2 and y");
    assert_eq!(blocks[1].spans.len(), 2);
    assert_eq!(blocks[2].text, "$$a*b*c$$");
    assert_eq!(blocks[3].text, r"\[a*b*c\]");
    assert_eq!(blocks[4].text, r"\(a*b*c\)");
    Ok(())
}
