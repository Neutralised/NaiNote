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
    let before = session.version().unwrap();
    assert!(matches!(
        session.edit_markdown(version, command),
        Err(nainote_core::CoreError::VersionChanged)
    ));
    assert_eq!(session.version().unwrap(), before);
    let snapshot = session.snapshot().unwrap();
    let restored = NoteSession::from_snapshot(snapshot).unwrap();
    assert_eq!(restored.markdown().unwrap(), session.markdown().unwrap());
    assert!(restored.page_layout().unwrap().is_empty());
    let sections: serde_json::Value = serde_json::from_str(&restored.markdown().unwrap()).unwrap();
    assert_eq!(sections[0]["blocks"][1]["style"]["listKind"], "task");
}

#[test]
fn markdown_patch_only_transfers_changed_blocks() {
    let session = NoteSession::new().unwrap();
    session
        .edit_markdown(
            session.version().unwrap(),
            r#"{"op":"insert","text":"第一段\n第二段\n第三段"}"#.into(),
        )
        .unwrap();
    let before: serde_json::Value = serde_json::from_str(&session.markdown().unwrap()).unwrap();
    let command = serde_json::json!({"op":"replace","id":before[0]["id"],"from":{"block":1,"offset":0},"to":{"block":1,"offset":3},"text":r"\( x \)"});
    let response = session
        .edit_markdown(session.version().unwrap(), command.to_string())
        .unwrap()
        .unwrap();
    let patch: serde_json::Value = serde_json::from_str(&response).unwrap();
    let restored = NoteSession::from_snapshot(session.snapshot().unwrap()).unwrap();
    let after: serde_json::Value = serde_json::from_str(&restored.markdown().unwrap()).unwrap();
    assert_eq!(patch["start"], 1);
    assert_eq!(patch["deleteCount"], 1);
    assert_eq!(patch["blocks"].as_array().unwrap().len(), 1);
    assert_eq!(patch["blocks"][0], after[0]["blocks"][1]);
    assert_eq!(patch["blocks"][0]["id"], before[0]["blocks"][1]["id"]);
    assert_eq!(patch["sourceHash"], after[0]["sourceHash"]);
    assert_eq!(
        patch["blocks"][0]["delimiters"],
        serde_json::json!([[0, r"\("], [3, r"\)"]])
    );
}
