#![cfg(not(target_arch = "wasm32"))]
use nainote_core::NoteSession;
#[test]
fn markdown_ffi_roundtrip_and_stale_draft() {
    let session = NoteSession::new().unwrap();
    let version = session.version().unwrap();
    let command = r##"{"op":"insert","text":"# 中文\n- [ ] 任务"}"##.to_owned();
    session
        .edit_markdown(version.clone(), command.clone())
        .unwrap();
    assert!(session.edit_markdown(version, command).is_err());
    let snapshot = session.snapshot().unwrap();
    let restored = NoteSession::from_snapshot(snapshot).unwrap();
    assert_eq!(restored.markdown().unwrap(), session.markdown().unwrap());
    assert!(restored.page_layout().unwrap().is_empty());
    let sections: serde_json::Value = serde_json::from_str(&restored.markdown().unwrap()).unwrap();
    assert_eq!(sections[0]["blocks"][1]["style"]["listKind"], "task");
}
