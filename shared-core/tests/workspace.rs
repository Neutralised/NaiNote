use loro::{ExportMode, LoroDoc};
use shared_core::{NoteDoc, Result, Uuid, WorkspaceDoc, WorkspaceReplica};

#[test]
fn workspace_round_trip_retains_identity_and_independent_titles() {
    let a = NoteDoc::new().unwrap().id();
    let b = NoteDoc::new().unwrap().id();
    let mut workspace = WorkspaceDoc::new().unwrap();
    let first = workspace.add_note(a, " lesson ").unwrap();
    assert_eq!(first.doc_id, a);
    assert_eq!(first.name, "lesson");
    assert!(!first.trashed);
    workspace.add_note(b, "lesson").unwrap();
    let before = workspace.version();
    assert!(workspace.add_note(a, "duplicate").is_err());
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
            .any(|e| e.doc_id == a && e.name == "math" && !e.trashed)
    );
    assert!(
        entries
            .iter()
            .any(|e| e.doc_id == b && e.name == "lesson" && e.trashed)
    );
    assert_eq!(restored.entry(a).unwrap().name, "math");
    restored.set_trashed(b, false).unwrap();
    assert!(restored.entries().iter().all(|e| !e.trashed));
    assert_eq!(restored.writer().0, peer);
    assert!(restored.writer().1 > next);
}

#[test]
fn invalid_titles_do_not_advance_the_workspace() {
    let mut workspace = WorkspaceDoc::new().unwrap();
    let id = NoteDoc::new().unwrap().id();
    let other = NoteDoc::new().unwrap().id();
    let title = "📝".repeat(255);
    workspace.add_note(id, &title).unwrap();
    let before = workspace.version();
    for bad in ["a\nb", "a\0b", "a\t", "a\u{2028}b", &"字".repeat(256)] {
        assert!(workspace.add_note(other, bad).is_err());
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
    assert!(!entries[0].trashed);
    assert_eq!(entries[1].name, "线性代数");
    assert!(entries[1].trashed);
    let id = entries[1].doc_id;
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
fn flat_list_inherits_trash_and_restores_a_child_without_restoring_its_folder() -> Result<()> {
    let mut tree = WorkspaceReplica::new_cloud()?;
    let folder = tree.create_folder(None, "课程")?;
    let note = Uuid::now_v7();
    tree.create_note(Some(folder), note, "数学")?;
    tree.trash_entry(folder)?;
    let writer = tree.writer_state();
    let mut local =
        WorkspaceDoc::recover(&tree.snapshot()?, writer.peer_id(), writer.next_counter())?;
    assert_eq!(local.entries().len(), 1);
    assert!(local.entry(note).unwrap().trashed);
    assert!(local.entry(folder).is_none());
    assert!(local.rename(folder, "folder").is_err());
    assert!(local.set_trashed(folder, false).is_err());
    assert_eq!(local.version(), tree.version());
    local.set_trashed(note, false)?;
    assert!(!local.entry(note).unwrap().trashed);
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
