use shared_core::{NoteDoc, WorkspaceDoc};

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
