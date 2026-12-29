use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};
use shared_core::{NoteDoc, WireVersion};
use shared_export::{Archive, Projection};
use std::io::Read;

fn offline(note: &NoteDoc) -> (String, serde_json::Value) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("note.zip");
    let file = std::fs::File::create(&path).unwrap();
    let plan = Projection::new(note.replica().export_view().unwrap()).unwrap();
    let (zip, pdfs) = Archive::new(file).compose(plan, || false).unwrap();
    assert!(pdfs.is_empty());
    zip.finish(
        note.replica().id(),
        "本地笔记",
        &WireVersion::from_vv(&note.version()).unwrap(),
        true,
    )
    .unwrap();
    let mut zip = zip::ZipArchive::new(std::fs::File::open(path).unwrap()).unwrap();
    let mut md = String::new();
    zip.by_name("index.md")
        .unwrap()
        .read_to_string(&mut md)
        .unwrap();
    let meta: serde_json::Value =
        serde_json::from_reader(zip.by_name("manifest.json").unwrap()).unwrap();
    assert_eq!(meta["unsyncedLocalEdits"], true);
    for unit in meta["units"].as_array().unwrap() {
        if let Some(path) = unit["path"].as_str() {
            assert!(zip.by_name(path).unwrap().size() > 0);
        }
    }
    (md, meta)
}

#[test]
fn source_survives_snapshot_and_local_zip() {
    let source = r#"
*before **after***

- parent
  - first

  - second
  3. third
\---
\-
\(f(x)\)2
``` rust
fn f() {}
```
  ~~~~cpp
  x
  ~~~~~
\[a+b\]
[site](https://user:password@example.org) [plain](https://example.org)
[custom](app:open) [script](javascript:alert) [ref][id]
[id]: https://example.org/a%0Ab"#;
    let note = NoteDoc::from_markdown(source.into()).unwrap();
    let mut note = NoteDoc::from_snapshot(&note.snapshot().unwrap()).unwrap();
    let (md, meta) = offline(&note);
    assert_eq!(md, format!("{source}\n\n"));
    assert!(
        meta["units"][0]["blocks"]
            .as_array()
            .unwrap()
            .iter()
            .any(|b| b["spans"]
                .as_array()
                .unwrap()
                .iter()
                .any(|s| s["attrs"]["link"] == "https://user:password@example.org"))
    );
    let mut strong = false;
    let mut emphasis = false;
    let mut found = false;
    let mut links = vec![];
    for event in Parser::new(&md) {
        match event {
            Event::Start(Tag::Emphasis) => emphasis = true,
            Event::End(TagEnd::Emphasis) => emphasis = false,
            Event::Start(Tag::Strong) => strong = true,
            Event::End(TagEnd::Strong) => strong = false,
            Event::Text(s) if &*s == "after" => found = strong && emphasis,
            Event::Start(Tag::Link { dest_url, .. }) => links.push(dest_url.to_string()),
            _ => {}
        }
    }
    assert!(found);
    assert!(
        links
            .iter()
            .any(|s| s == "https://user:password@example.org")
    );
    note.add_page(Default::default()).unwrap();
    assert_eq!(offline(&note).1["units"].as_array().unwrap().len(), 2);
}

#[test]
fn anchored_indented_row_keeps_all_cells() {
    use shared_core::markdown::Edit;
    let mut note = NoteDoc::from_markdown("|a|b|\n|---|---|\n  |c|d|".into()).unwrap();
    let section = note.replica().markdown().unwrap().remove(0);
    let id = section.blocks[2].id.unwrap();
    note.edit_markdown(
        &WireVersion::from_vv(&note.version()).unwrap(),
        Edit::Insert {
            after: Some(section.id),
            text: format!("[row](#block:{id})"),
        },
    )
    .unwrap();
    let (md, _) = offline(&note);
    let mut cells = vec![];
    let mut inside = false;
    for ev in Parser::new_ext(&md, Options::ENABLE_TABLES) {
        match ev {
            Event::Start(Tag::TableCell) => inside = true,
            Event::End(TagEnd::TableCell) => inside = false,
            Event::Text(t) if inside => cells.push(t.to_string()),
            _ => {}
        }
    }
    assert_eq!(cells, ["a", "b", "c", "d"], "{md}");
    assert!(md.contains(&format!("  |<a id=\"block-{id}\"></a>c|d|")));
}

#[test]
fn cancellation_stops_between_canvases() {
    let mut note = NoteDoc::new().unwrap();
    for _ in 0..5 {
        note.add_page(Default::default()).unwrap();
    }
    let checks = std::cell::Cell::new(0);
    let plan = Projection::new(note.replica().export_view().unwrap()).unwrap();
    let result = Archive::new(std::io::Cursor::new(Vec::new())).compose(plan, || {
        checks.set(checks.get() + 1);
        checks.get() > 1
    });
    assert!(matches!(result, Err(shared_export::Error::Cancelled)));
    assert_eq!(checks.get(), 2);
}
#[test]
fn inline_math_is_not_html() {
    let note = NoteDoc::from_markdown(r"$<x>$ 和 \(f<T>(x)\) <script>bad</script>".into()).unwrap();
    assert_eq!(
        offline(&note).0,
        "$<x>$ 和 \\(f<T>(x)\\) &lt;script&gt;bad&lt;/script&gt;\n\n"
    );
}
#[test]
fn styles_starting_together_close_inside_out() {
    let source = "***a** b*\n*[a](https://example.org) b*\n***a* b**";
    let note = NoteDoc::from_markdown(source.into()).unwrap();
    assert_eq!(offline(&note).0, format!("{source}\n\n"));
}
