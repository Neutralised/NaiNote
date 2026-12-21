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
