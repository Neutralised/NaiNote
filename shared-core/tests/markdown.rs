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
