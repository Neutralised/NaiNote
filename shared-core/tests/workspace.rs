use loro::{ExportMode, LoroDoc};
use shared_core::{NoteDoc, Result, Uuid, WorkspaceDoc, WorkspaceReplica};

#[test]
fn workspace_round_trip_retains_identity_and_independent_titles() {
    let a = NoteDoc::new().unwrap().id();
    let b = NoteDoc::new().unwrap().id();
    let mut workspace = WorkspaceDoc::new().unwrap();
    let first = workspace.add_note(a, " lesson ", None).unwrap();
    assert_eq!(first.id, a);
    assert_eq!(first.name, "lesson");
    assert!(!first.in_trash);
    workspace.add_note(b, "lesson", None).unwrap();
    let before = workspace.version();
    assert!(workspace.add_note(a, "duplicate", None).is_err());
    assert!(workspace.rename(b, "  ").is_err());
    assert_eq!(workspace.version(), before);
    workspace.rename(a, "math").unwrap();
    workspace.set_trashed(b, true).unwrap();
    let bytes = workspace.snapshot().unwrap();
    let (peer, next) = workspace.writer();
    assert!(WorkspaceDoc::recover(&bytes, peer, next - 1).is_err());
    let mut restored = WorkspaceDoc::recover(&bytes, peer, next).unwrap();
    assert_eq!(restored.entries(), workspace.entries());
    let entries = restored.entries();
    assert_eq!(entries.len(), 2);
    assert!(
        entries
            .iter()
            .any(|e| e.id == a && e.name == "math" && !e.in_trash)
    );
    assert!(
        entries
            .iter()
            .any(|e| e.id == b && e.name == "lesson" && e.in_trash)
    );
    assert_eq!(restored.entry(a).unwrap().name, "math");
    restored.set_trashed(b, false).unwrap();
    assert!(restored.entries().iter().all(|e| !e.in_trash));
    assert_eq!(restored.writer().0, peer);
    assert!(restored.writer().1 > next);
}

#[test]
fn invalid_titles_do_not_advance_the_workspace() {
    let mut workspace = WorkspaceDoc::new().unwrap();
    let id = NoteDoc::new().unwrap().id();
    let other = NoteDoc::new().unwrap().id();
    let title = "📝".repeat(255);
    workspace.add_note(id, &title, None).unwrap();
    let before = workspace.version();
    for bad in ["a\nb", "a\0b", "a\t", "a\u{2028}b", &"字".repeat(256)] {
        assert!(workspace.add_note(other, bad, None).is_err());
        assert!(workspace.rename(id, bad).is_err());
        assert_eq!(workspace.version(), before);
    }
    assert_eq!(workspace.entries()[0].name, title);
}

#[test]
fn folder_names_are_trimmed_and_invalid_edits_leave_the_workspace_unchanged() -> Result<()> {
    let mut tree = WorkspaceReplica::new_cloud()?;
    let folder = tree.create_folder(None, "  课程  ")?;
    assert_eq!(tree.view().get(folder).unwrap().name, "课程");
    let name = "字".repeat(255);
    tree.rename(folder, &format!("  {name}  "))?;
    let before = tree.version();
    for bad in [
        "  ",
        "a\nb",
        "a\0b",
        "a\t",
        "a\u{2028}b",
        "a\u{2029}b",
        &"字".repeat(256),
    ] {
        assert!(tree.create_folder(None, bad).is_err());
        assert!(tree.rename(folder, bad).is_err());
        assert_eq!(tree.version(), before);
    }
    assert_eq!(tree.view().get(folder).unwrap().name, name);
    Ok(())
}

#[test]
fn legacy_workspace_resumes_only_its_exact_local_writer() -> Result<()> {
    // Exported by WorkspaceDoc at c837e7d, together with its persisted writer.
    let bytes = include_bytes!("../../tests/fixtures/legacy_c837e7d_workspace.loro");
    let (peer, next) = (7_622_072_593_819_884_145, 12);
    for (wrong_peer, wrong_next) in [
        (peer, next - 1),
        (peer, next + 1),
        (peer + 1, next),
        (peer + 1, 0),
        (u64::MAX, next),
    ] {
        assert!(WorkspaceDoc::recover(bytes, wrong_peer, wrong_next).is_err());
    }
    let mut local = WorkspaceDoc::recover(bytes, peer, next)?;
    assert_eq!(local.writer(), (peer, next));
    let entries = local.entries();
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].name, "高等数学");
    assert!(!entries[0].in_trash);
    assert_eq!(entries[1].name, "线性代数");
    assert!(entries[1].in_trash);
    let id = entries[1].id;
    local.rename(id, "  代数  ")?;
    local.set_trashed(id, false)?;
    assert_eq!(local.writer().0, peer);
    assert!(local.writer().1 > next);
    let reopened = WorkspaceReplica::from_snapshot(&local.snapshot()?)?;
    assert_eq!(reopened.view().note_title(id), Some("代数"));
    assert!(!reopened.view().get(id).unwrap().in_trash);
    Ok(())
}

#[test]
fn tree_inherits_trash_and_restores_a_child_without_restoring_its_folder() -> Result<()> {
    let mut tree = WorkspaceReplica::new_cloud()?;
    let folder = tree.create_folder(None, "课程")?;
    let note = Uuid::now_v7();
    tree.create_note(Some(folder), note, "数学")?;
    tree.trash_entry(folder)?;
    let writer = tree.writer_state();
    let mut local =
        WorkspaceDoc::recover(&tree.snapshot()?, writer.peer_id(), writer.next_counter())?;
    assert_eq!(local.entries().len(), 2);
    assert!(local.entry(note).unwrap().in_trash);
    assert!(!local.entry(note).unwrap().trashed);
    assert!(local.entry(folder).unwrap().trashed);
    assert!(local.create_folder(Some(folder), "hidden").is_err());
    assert_eq!(local.version(), tree.version());
    local.set_trashed(note, false)?;
    assert!(!local.entry(note).unwrap().in_trash);
    let restored = WorkspaceReplica::from_snapshot(&local.snapshot()?)?;
    assert!(restored.view().get(folder).unwrap().in_trash);
    assert_eq!(restored.view().get(note).unwrap().parent_id, None);
    Ok(())
}

#[test]
fn invalid_remote_names_cannot_enter_a_workspace() -> Result<()> {
    let mut replica = WorkspaceReplica::new_cloud()?;
    replica.create_note(None, Uuid::now_v7(), "note")?;
    replica.create_folder(None, "folder")?;
    let version = replica.version();
    let original = replica.view().clone();
    let baseline = LoroDoc::from_snapshot(&replica.snapshot()?)?;
    for node in baseline.get_tree("entries").roots() {
        let remote = baseline.fork();
        remote
            .get_tree("entries")
            .get_meta(node)?
            .insert("name", "bad\ntitle")?;
        let update = remote.export(ExportMode::updates(&version))?;
        assert!(replica.merge_client(&update).is_err());
        assert_eq!(replica.version(), version);
        assert_eq!(replica.view(), &original);
        assert!(WorkspaceReplica::from_snapshot(&remote.export(ExportMode::Snapshot)?).is_err());
    }
    Ok(())
}

#[test]
fn cloud_restart_and_concurrent_renames_keep_the_tree() -> Result<()> {
    let mut cloud = WorkspaceReplica::new_cloud()?;
    let folder = cloud.create_folder(None, "课程")?;
    let id = Uuid::now_v7();
    cloud.create_note(Some(folder), id, "数学")?;
    let base = cloud.version();
    let mut a = WorkspaceDoc::from_snapshot(&cloud.snapshot()?)?;
    let b = WorkspaceDoc::from_snapshot(&a.snapshot()?)?;
    assert_eq!(b.writer().1, 0);
    let mut b = WorkspaceDoc::from_snapshot(&b.snapshot()?)?;
    assert_eq!(b.version(), base);
    a.rename(id, "离线 A")?;
    b.rename(id, "离线 B")?;
    cloud.merge_client(&a.updates_since(&base)?)?;
    b.merge_remote(&cloud.updates_since(&b.version())?)?;
    cloud.merge_client(&b.updates_since(&cloud.version())?)?;
    let delta = cloud.updates_since(&a.version())?;
    assert!(a.merge_remote(&delta)?);
    assert!(!a.merge_remote(&delta)?);
    assert_eq!(a.entries(), b.entries());
    assert_eq!(cloud.view().get(id).unwrap().parent_id, Some(folder));
    assert_eq!(a.version(), cloud.version());
    Ok(())
}

#[test]
fn duplicate_preserves_content_with_a_disjoint_history() -> Result<()> {
    let mut doc = NoteDoc::from_markdown("# 章节\n\n**粗体**和 $x$ 📝".into())?;
    let page = doc.add_page(Default::default())?;
    doc.set_rotation(page, shared_core::Rotation::Deg90)?;
    let dot = doc.add_stroke(
        page,
        shared_core::Points::from_bytes([0; 12])?,
        Default::default(),
    )?;
    doc.erase_strokes(page, &[dot])?;
    let mut copy = doc.duplicate()?;
    assert_ne!(copy.id(), doc.id());
    assert!(
        copy.version()
            .keys()
            .all(|p| !doc.version().contains_key(p))
    );
    assert_eq!(copy.view()?.pages, doc.view()?.pages);
    assert_eq!(
        serde_json::to_value(copy.replica().markdown()?).unwrap(),
        serde_json::to_value(doc.replica().markdown()?).unwrap()
    );
    assert!(!copy.undo()?);
    let writer = copy.writer_state().peer_id();
    copy.add_page(Default::default())?;
    assert_eq!(copy.version().len(), 1);
    assert!(copy.version().contains_key(&writer));
    assert_eq!(doc.view()?.pages.len(), 1);
    assert_eq!(
        shared_core::NoteReplica::from_snapshot(&copy.snapshot()?)?.id(),
        copy.id()
    );
    Ok(())
}

#[test]
fn bootstrap_keeps_local_tree_without_importing_a_second_root() -> Result<()> {
    let mut legacy = WorkspaceReplica::new_cloud()?;
    let parent = legacy.create_folder(None, "课件")?;
    let id = Uuid::now_v7();
    legacy.create_note(Some(parent), id, "函数")?;
    legacy.trash_entry(parent)?;
    let mut server = WorkspaceReplica::new_cloud()?;
    let snapshot = server.snapshot()?;
    let version = server.version().encode();
    let mut account = WorkspaceDoc::recover_checkpoint(&snapshot, &version, None, 0)?;
    assert!(WorkspaceDoc::recover_checkpoint(&snapshot, &version, Some(1), 0).is_err());
    assert!(WorkspaceDoc::recover_checkpoint(&snapshot, &version, None, 1).is_err());
    account.adopt_local(&WorkspaceDoc::from_snapshot(&legacy.snapshot()?)?)?;
    server.merge_client(&account.updates_since(&server.version())?)?;
    let note = server.view().get(id).unwrap();
    assert_eq!(note.parent_id, Some(parent));
    assert!(note.in_trash && !note.trashed);
    assert!(
        !server
            .version()
            .contains_key(&legacy.writer_state().peer_id())
    );
    Ok(())
}

#[test]
fn offline_folder_move_and_rename_converge_without_recreating_children() -> Result<()> {
    let mut a = WorkspaceDoc::new()?;
    let outer = a.create_folder(None, "课程")?;
    let inner = a.create_folder(Some(outer), "习题")?;
    let target = a.create_folder(None, "归档")?;
    let id = Uuid::now_v7();
    a.add_note(id, "数学", None)?;
    a.move_entry(id, Some(inner))?;
    let base = a.version();
    assert!(a.move_entry(outer, Some(inner)).is_err());
    assert!(a.move_entry(inner, Some(inner)).is_err());
    assert_eq!(a.version(), base);
    let mut b = WorkspaceDoc::from_snapshot(&a.snapshot()?)?;
    a.move_entry(outer, Some(target))?;
    b.rename(outer, "高数")?;
    a.merge_remote(&b.updates_since(&base)?)?;
    b.merge_remote(&a.updates_since(&b.version())?)?;
    assert_eq!(a.entries(), b.entries());
    assert_eq!(a.entries().len(), 4);
    assert_eq!(b.entry(outer).unwrap().name, "高数");
    assert_eq!(b.entry(outer).unwrap().parent_id, Some(target));
    assert_eq!(b.entry(inner).unwrap().parent_id, Some(outer));
    assert_eq!(b.entry(id).unwrap().parent_id, Some(inner));
    b.set_trashed(id, true)?;
    b.set_trashed(outer, true)?;
    let sibling = b.create_folder(None, "独立")?;
    let before = b.version();
    assert!(b.move_entry(sibling, Some(inner)).is_err());
    assert!(b.move_entry(inner, None).is_err());
    assert_eq!(b.version(), before);
    b.set_trashed(outer, false)?;
    b.move_entry(sibling, Some(inner))?;
    b.move_entry(inner, None)?;
    assert!(b.entry(id).unwrap().in_trash);
    b.set_trashed(id, false)?;
    b.move_entry(id, None)?;
    assert_eq!(b.entry(id).unwrap().parent_id, None);
    Ok(())
}
