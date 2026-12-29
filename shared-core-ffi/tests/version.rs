#![cfg(not(target_arch = "wasm32"))]
use nainote_core::{decode_version_json, versions_equal};

#[test]
fn stored_versions_compare_by_peer_even_when_replay_changes_the_order() {
    // Two Loro encodings of the same vector, as can occur after a fork and recovery.
    let first = vec![2, 1, 2, 2, 4];
    let second = vec![2, 2, 4, 1, 2];
    let original = decode_version_json(r#"{"1":"1","2":"2"}"#.into()).unwrap();
    let later = decode_version_json(r#"{"1":"1","2":"3"}"#.into()).unwrap();
    assert!(versions_equal(original.clone(), first).unwrap());
    assert!(versions_equal(original.clone(), second).unwrap());
    assert!(!versions_equal(original, later).unwrap());
}
