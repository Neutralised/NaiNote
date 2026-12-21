use shared_core::{NoteDoc, WorkspaceDoc};

#[test]
fn workspace_round_trip_retains_identity_and_independent_titles() {
    let a = NoteDoc::new().unwrap().id();
    let b = NoteDoc::new().unwrap().id();
    let mut workspace = WorkspaceDoc::new().unwrap();
    workspace.add_note(a, " lesson ").unwrap();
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
    assert_eq!(restored.entries().unwrap(), workspace.entries().unwrap());
    let entries = restored.entries().unwrap();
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
    restored.set_trashed(b, false).unwrap();
    assert!(restored.entries().unwrap().iter().all(|e| !e.trashed));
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
    assert_eq!(workspace.entries().unwrap()[0].name, title);
}

#[test]
fn older_long_titles_can_be_recovered_and_renamed() {
    let id = NoteDoc::new().unwrap().id();
    let mut workspace = WorkspaceDoc::new().unwrap();
    workspace.add_note(id, "old").unwrap();
    let doc = loro::LoroDoc::new();
    doc.import(&workspace.snapshot().unwrap()).unwrap();
    let tree = doc.get_tree("entries");
    let title = "a".repeat(300);
    tree.get_meta(tree.roots()[0])
        .unwrap()
        .insert("name", title.as_str())
        .unwrap();
    doc.commit();
    let peer = doc.peer_id();
    let next = *doc.oplog_vv().get(&peer).unwrap();
    let snapshot = doc.export(loro::ExportMode::Snapshot).unwrap();
    let mut restored = WorkspaceDoc::recover(&snapshot, peer, next).unwrap();
    assert_eq!(restored.entries().unwrap()[0].name, title);
    restored.rename(id, "short").unwrap();
    assert_eq!(restored.entries().unwrap()[0].name, "short");
}
