use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};
use shared_core::{NoteDoc, WireVersion};
use shared_export::{Archive, Projection};
use std::io::Read;

const IMAGE: &[u8] = include_bytes!("../../tests/fixtures/media/sample_64x48.png");

fn archive(note: &NoteDoc, plan: Projection) -> zip::ZipArchive<std::fs::File> {
    let mut zip = Archive::new(tempfile::tempfile().unwrap());
    for hash in &plan.images {
        assert_eq!(*hash, shared_core::AssetHash::digest(IMAGE));
        zip.image(*hash, IMAGE).unwrap();
    }
    let (zip, pdfs) = zip.compose(plan, || false).unwrap();
    assert!(pdfs.is_empty());
    let file = zip
        .finish(
            note.replica().id(),
            "本地笔记",
            &WireVersion::from_vv(&note.version()).unwrap(),
            true,
        )
        .unwrap();
    zip::ZipArchive::new(file).unwrap()
}

fn offline(note: &NoteDoc) -> (String, serde_json::Value) {
    let plan = Projection::new(note.replica().export_view().unwrap()).unwrap();
    let mut zip = archive(note, plan);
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
    assert!(md.contains(&format!("  |<a id=\"block:{id}\"></a>c|d|")));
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
fn zip_body_matches_editor_source() {
    let src = r#"- a
  - b
    - <script>bad</script>

正文
    Result<T> 和 Result&lt;T&gt;
<a href="x">字</a> `</a>` 和 $<x>$ 与 \(f<T>(x)\)

|a|b|
|---|---|
|$|x|$|`a|b`|
|$\|x\|$|`a\|b`|
|**甲|乙**|
|[x\|y](https://example.org/a|b)|\||
表后普通段落

[链接][d]

[d]: #unit:alpha
<!-- 未闭合"#;
    let note = NoteDoc::from_markdown(src.into()).unwrap();
    let editor = note.replica().markdown().unwrap()[0]
        .blocks
        .iter()
        .map(|b| b.markdown_source().unwrap())
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(offline(&note).0, format!("{editor}\n\n"));
}

#[test]
fn internal_references_keep_missing_targets_and_anchor_definitions() {
    use shared_core::markdown::Edit;
    let mut note = NoteDoc::from_markdown("# target".into()).unwrap();
    let target = note.replica().markdown().unwrap()[0].id;
    let missing = shared_core::Uuid::now_v7();
    let label = "[正文][a] [失效][b] 😀==重点==";
    let defs = format!("[a]: #unit:{target}\n[b]: #unit:{missing}");
    let text = format!("{label}\n\n{defs}");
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
    assert!(md.contains(&format!("<a id=\"unit:{target}\"></a>")));
    assert!(!md.contains(&format!("<a id=\"unit:{missing}\"></a>")));
    assert!(
        md.contains(&format!("{label}\n\n<a id=\"block:{def}\"></a>\n\n{defs}")),
        "{md}"
    );
    assert!(md.contains(&format!("[definition](#block:{def})")));
    let row = &manifest["units"][1]["blocks"][0];
    assert_eq!(row["style"]["marks"], section.blocks[0].style["marks"]);
    let highlight = row["spans"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["attrs"]["highlight"].is_number())
        .unwrap();
    let start = "[正文][a] [失效][b] 😀".encode_utf16().count();
    assert_eq!(highlight["start"], start);
    assert_eq!(highlight["end"], start + 2);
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
            md.starts_with(&format!("<a id=\"block:{id}\"></a>{src}")),
            "{md}"
        );
    }
}

#[test]
fn generated_anchors_match_titled_and_angle_destinations() {
    use shared_core::markdown::Edit;
    let mut note = NoteDoc::from_markdown("# target".into()).unwrap();
    let section = note.replica().markdown().unwrap().remove(0);
    let unit = section.id;
    let block = section.blocks[0].id.unwrap();
    let text = format!(r#"[标题](#unit:{unit} "title") [尖括号](<#block:{block}>)"#);
    note.edit_markdown(
        &WireVersion::from_vv(&note.version()).unwrap(),
        Edit::Insert {
            after: Some(unit),
            text: text.clone(),
        },
    )
    .unwrap();
    let (md, _) = offline(&note);
    assert!(md.contains(&text), "{md}");
    for target in [format!("unit:{unit}"), format!("block:{block}")] {
        assert!(md.contains(&format!(r#"<a id="{target}"></a>"#)), "{md}");
    }
}

#[test]
fn unused_definition_is_preserved_without_creating_an_anchor() {
    use shared_core::markdown::Edit;
    let mut note = NoteDoc::from_markdown("# target".into()).unwrap();
    let unit = note.replica().markdown().unwrap()[0].id;
    let text = format!(r#"[草稿]: #unit:{unit} "现存的页面""#);
    note.edit_markdown(
        &WireVersion::from_vv(&note.version()).unwrap(),
        Edit::Insert {
            after: Some(unit),
            text: text.clone(),
        },
    )
    .unwrap();
    let (md, _) = offline(&note);
    assert!(md.contains(&text));
    assert!(!md.contains(&format!(r#"<a id="unit:{unit}">"#)));
}

#[test]
fn table_anchor_accounts_for_delimiters_before_the_first_cell() {
    use shared_core::markdown::Edit;
    let mut note =
        NoteDoc::from_markdown("|a|b|\n|---|---|\n**|　甲|乙**\n==|a|b==".into()).unwrap();
    let section = note.replica().markdown().unwrap().remove(0);
    let bold = section.blocks[2].id.unwrap();
    let highlight = section.blocks[3].id.unwrap();
    note.edit_markdown(
        &WireVersion::from_vv(&note.version()).unwrap(),
        Edit::Insert {
            after: Some(section.id),
            text: format!("[甲](#block:{bold}) [a](#block:{highlight})"),
        },
    )
    .unwrap();
    let (md, _) = offline(&note);
    assert!(
        md.contains(&format!(
            "**|　<a id=\"block:{bold}\"></a>甲|乙**\n==|<a id=\"block:{highlight}\"></a>a|b=="
        )),
        "{md}"
    );
}

fn anchored(src: &str, line: usize) -> String {
    let (md, tag) = exported(src, line);
    md.replace(&tag, "@")
}

fn exported(src: &str, line: usize) -> (String, String) {
    use shared_core::markdown::Edit;
    let mut note = NoteDoc::from_markdown(src.into()).unwrap();
    let section = note.replica().markdown().unwrap().remove(0);
    let id = section.blocks[line].id.unwrap();
    note.edit_markdown(
        &WireVersion::from_vv(&note.version()).unwrap(),
        Edit::Insert {
            after: Some(section.id),
            text: format!("[go](#block:{id})"),
        },
    )
    .unwrap();
    let md = offline(&note).0;
    let (body, _) = md.split_once("[go](").unwrap();
    let tag = format!(r#"<a id="block:{id}"></a>"#);
    assert!(body.contains(&tag), "{md}");
    (body.to_owned(), tag)
}

#[test]
fn anchors_follow_structural_prefixes_without_splitting_escapes() {
    for (src, expected) in [
        ("> 事项", "> @事项"),
        ("- [x] **事项**", "- [x] @**事项**"),
        ("2. ", "2. @"),
        ("# 标题", "# @标题"),
        ("[^fn]: 说明 文字", "@\n\n[^fn]: 说明 文字"),
        (r"\# 标题", r"@\# 标题"),
    ] {
        assert_eq!(anchored(src, 0).trim_end(), expected, "{src}");
    }
    assert!(anchored("|a|b|\n|---|---|\n|\u{301}x|y|", 2).contains("|@\u{301}x|y|"));
}

#[test]
fn anchored_alert_keeps_its_title() {
    let (md, _) = exported("> [!NOTE]\n> 正文", 0);
    assert!(
        Parser::new_ext(&md, Options::ENABLE_GFM)
            .any(|e| matches!(e, Event::Start(Tag::BlockQuote(Some(_))))),
        "{md}"
    );
}

#[test]
fn anchored_blank_quote_keeps_paragraphs_separate() {
    let (md, _) = exported("> 第一段\n> \n> 第二段", 1);
    let mut events = Parser::new(&md);
    assert!(events.any(|e| matches!(e, Event::Start(Tag::BlockQuote(_)))));
    let paragraphs = events
        .take_while(|e| !matches!(e, Event::End(TagEnd::BlockQuote(_))))
        .filter(|e| matches!(e, Event::Start(Tag::Paragraph)))
        .count();
    assert_eq!(paragraphs, 2, "{md}");
}

#[test]
fn anchored_blank_quote_does_not_pull_in_following_text() {
    let (md, _) = exported("> 第一段\n> \n普通正文", 1);
    let mut events = Parser::new(&md);
    assert!(
        events.any(|e| matches!(e, Event::End(TagEnd::BlockQuote(_)))),
        "{md}"
    );
    assert!(
        events.any(|e| matches!(e, Event::Text(t) if &*t == "普通正文")),
        "{md}"
    );
}

#[test]
fn table_anchor_stays_outside_leading_inline_markup() {
    for cell in [
        "` x `",
        "$ x $",
        "` `",
        "[ ](https://a.example)[ x](https://b.example)",
    ] {
        let src = format!("|a|b|\n|---|---|\n|{cell}|y|");
        assert!(anchored(&src, 2).contains(&format!("|@{cell}|y|")), "{src}");
    }
}

#[test]
fn definition_like_cells_stay_in_the_table() {
    for row in ["[^1]: 备注 | y", "[d]: https://example.org|y"] {
        let src = format!("a | b\n--- | ---\n{row}\n下一行 | z");
        let (md, _) = exported(&src, 2);
        let rows = Parser::new_ext(&md, Options::ENABLE_TABLES)
            .filter(|e| matches!(e, Event::Start(Tag::TableRow)))
            .count();
        assert_eq!(rows, 2, "{md}");
    }
}

#[test]
fn targeted_empty_paragraph_preserves_table_separator() {
    let (md, _) = exported("|a|b|\n|---|---|\n\n正文", 2);
    let mut events = Parser::new_ext(&md, Options::ENABLE_TABLES);
    assert!(events.any(|e| matches!(e, Event::Start(Tag::Table(_)))));
    for e in events.by_ref() {
        assert!(!matches!(e, Event::Start(Tag::TableRow)), "{md}");
        if e == Event::End(TagEnd::Table) {
            break;
        }
    }
    assert!(events.any(|e| matches!(e, Event::Text(t) if t.as_ref() == "正文")));
}

#[test]
fn paper_fill_includes_first_stroke() {
    use shared_core::{
        ExportUnit, Paper, Pattern,
        drawing::{DOT_RADIUS, RULE_WIDTH},
    };
    let mut note = NoteDoc::new().unwrap();
    let id = note.add_page(Default::default()).unwrap();
    for (pattern, radius) in [
        (Pattern::Dotted, DOT_RADIUS),
        (Pattern::Grid, RULE_WIDTH / 2.),
    ] {
        let mut view = note.replica().export_view().unwrap();
        let ExportUnit::Page(_, paper) = &mut view.units[0] else {
            panic!()
        };
        *paper = Some(Paper {
            pattern,
            paper_color: 0xffffffff,
            line_color: 0xff000000,
            spacing: 0.05,
            top_margin: 0.1,
        });
        let mut zip = archive(&note, Projection::new(view).unwrap());
        let mut svg = String::new();
        zip.by_name(&format!("assets/pages/{id}.svg"))
            .unwrap()
            .read_to_string(&mut svg)
            .unwrap();
        let rect = svg
            .split("<rect ")
            .filter_map(|s| s.split_once('>'))
            .map(|(attrs, _)| attrs)
            .find(|s| s.contains("url(#paper)"))
            .unwrap();
        let top: f64 = rect
            .split_whitespace()
            .find_map(|s| s.strip_prefix("y=\""))
            .unwrap()
            .split('"')
            .next()
            .unwrap()
            .parse()
            .unwrap();
        assert!(top <= 0.1 - radius && top > 0.05 + radius);
    }
}

#[test]
fn core_table_delimiter_uses_header_even_with_a_literal_pipe() {
    let src = "|`a|b`|c|\n|---|---|\n|1|2|";
    assert_eq!(anchored(src, 1).trim_end(), "|@`a|b`|c|\n|---|---|\n|1|2|");
}

#[test]
fn zip_keeps_one_svg_path_per_stroke_and_blends_only_highlights() {
    use shared_core::{Eraser, InkPoint, Pen, Points};

    let mut note = NoteDoc::new().unwrap();
    let id = note.add_page(Default::default()).unwrap();
    let point = |u| InkPoint {
        u,
        v: 0.2,
        pressure: 0.5,
    };
    let points = Points::new(&[0.1, 0.8].map(point)).unwrap();
    let mut pen = Pen::new(0x80ffff00, 0.03, 0.).unwrap();
    for multiply in [true, true, false] {
        pen.multiply = multiply;
        note.add_stroke(id, points.clone(), pen).unwrap();
    }
    let only = Eraser {
        filter: shared_core::EraseFilter::MultiplyOnly,
        ..Eraser::PARTIAL
    };
    let gap = Points::new(&[point(0.2)]).unwrap();
    note.erase_batch(id, only, 0.02, None, &gap, true).unwrap();
    let note = NoteDoc::from_snapshot(&note.snapshot().unwrap()).unwrap();
    let plan = Projection::new(note.replica().export_view().unwrap()).unwrap();
    let mut zip = archive(&note, plan);
    let mut svg = String::new();
    zip.by_name(&format!("assets/pages/{id}.svg"))
        .unwrap()
        .read_to_string(&mut svg)
        .unwrap();
    let paths: Vec<_> = svg
        .split("<path ")
        .skip(1)
        .map(|s| s.split_once("/>").unwrap().0)
        .collect();
    assert_eq!(paths.len(), 3);
    for (path, multiply) in paths.into_iter().zip([true, true, false]) {
        assert!(path.contains(r##"fill="#ffff00""##));
        assert!(path.contains(&format!(r#"opacity="{}""#, 128. / 255.)));
        assert_eq!(path.matches('M').count(), if multiply { 2 } else { 1 });
        assert_eq!(path.contains("mix-blend-mode: multiply"), multiply);
    }
}
