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
    let plan = Projection::new(note.replica().export_view().unwrap()).unwrap();
    let file = tempfile::tempfile().unwrap();
    let monitor = file.try_clone().unwrap();
    let result = Archive::new(file).compose(plan, || monitor.metadata().unwrap().len() > 0);
    assert!(matches!(result, Err(shared_export::Error::Cancelled)));
    let archive = zip::ZipArchive::new(monitor).unwrap();
    assert_eq!(
        archive
            .file_names()
            .filter(|name| name.starts_with("assets/pages/"))
            .count(),
        1
    );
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

#[test]
fn embedded_ink_is_a_separate_paragraph() {
    use shared_core::markdown::{Edit, EmbedContent};
    let mut note = NoteDoc::from_markdown("前段后段\n---".into()).unwrap();
    let id = note.replica().markdown().unwrap()[0].id;
    note.edit_markdown(
        &WireVersion::from_vv(&note.version()).unwrap(),
        Edit::Embed {
            id,
            block: 0,
            offset: 2,
            content: EmbedContent::InkBlock,
        },
    )
    .unwrap();
    let (md, _) = offline(&note);
    assert!(
        md.contains("前段\n\n![手写推导]") && md.contains(".svg)\n\n后段"),
        "{md}"
    );
}

#[test]
fn anchored_fence_ends_table_and_link_pipe_stays_escaped() {
    use shared_core::markdown::Edit;
    let src = "|a|b|\n|---|---|\n|[x\\|y](https://example.org)|d|\n```rs\nx\n```";
    let mut note = NoteDoc::from_markdown(src.into()).unwrap();
    let section = note.replica().markdown().unwrap().remove(0);
    let id = section.blocks.last().unwrap().id.unwrap();
    note.edit_markdown(
        &WireVersion::from_vv(&note.version()).unwrap(),
        Edit::Insert {
            after: Some(section.id),
            text: format!("[code](#block:{id})"),
        },
    )
    .unwrap();
    let (md, _) = offline(&note);
    assert!(
        md.contains("|[x\\|y](https://example.org)|d|\n\n<a id="),
        "{md}"
    );
    assert_eq!(
        Parser::new_ext(&md, Options::ENABLE_TABLES)
            .filter(|e| matches!(e, Event::Start(Tag::TableRow)))
            .count(),
        1,
        "{md}"
    );
}

#[test]
fn indented_html_and_literal_anchor_tags_are_text() {
    let src = "- a\n  - b\n    - <script>bad</script>\n\n正文\n    Result<T>\n<a href=\"x\">字</a> `</a>`";
    let note = NoteDoc::from_markdown(src.into()).unwrap();
    let (md, _) = offline(&note);
    assert!(
        md.contains("&lt;script&gt;bad&lt;/script&gt;")
            && md.contains("Result&lt;T&gt;")
            && md.contains("字&lt;/a&gt; `</a>`"),
        "{md}"
    );
}

#[test]
fn internal_references_preserve_visible_links_and_drop_missing_targets() {
    use shared_core::markdown::Edit;
    let mut note = NoteDoc::from_markdown("# target".into()).unwrap();
    let target = note.replica().markdown().unwrap()[0].id;
    let missing = shared_core::Uuid::now_v7();
    let text = format!("[正文][a] [失效][b]\n\n[a]: #unit:{target}\n[b]: #unit:{missing}");
    note.edit_markdown(
        &WireVersion::from_vv(&note.version()).unwrap(),
        Edit::Insert {
            after: Some(target),
            text,
        },
    )
    .unwrap();
    let section = note.replica().markdown().unwrap().remove(1);
    let def = section.blocks[2].id.unwrap();
    note.edit_markdown(
        &WireVersion::from_vv(&note.version()).unwrap(),
        Edit::Insert {
            after: Some(section.id),
            text: format!("[definition](#block:{def})"),
        },
    )
    .unwrap();
    let (md, manifest) = offline(&note);
    assert!(!manifest.to_string().contains(&missing.to_string()));
    assert!(
        !md.contains(&missing.to_string()) && md.contains("[正文][a] 失效"),
        "{md}"
    );
    assert!(
        md.contains(&format!(
            "<a id=\"block-{def}\"></a>\n\n[a]: #unit-{target}"
        )),
        "{md}"
    );
    assert!(Parser::new(&md).any(|ev|matches!(ev,Event::Start(Tag::Link{dest_url,..}) if *dest_url==format!("#unit-{target}"))),"{md}");
}

#[test]
fn anchored_setext_keeps_inline_delimiters() {
    use shared_core::markdown::Edit;
    for src in ["中文**标题**\n===", "`code`\n==="] {
        let mut note = NoteDoc::from_markdown(src.into()).unwrap();
        let section = note.replica().markdown().unwrap().remove(0);
        let id = section.blocks[0].id.unwrap();
        note.edit_markdown(
            &WireVersion::from_vv(&note.version()).unwrap(),
            Edit::Insert {
                after: Some(section.id),
                text: format!("[标题](#block:{id})"),
            },
        )
        .unwrap();
        let (md, _) = offline(&note);
        assert!(
            md.starts_with(&format!("<a id=\"block-{id}\"></a>{src}")),
            "{md}"
        );
    }
}
