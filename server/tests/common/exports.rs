use crate::common::TestApp;
use reqwest::{Response, StatusCode};
use serde_json::{Value, json};
use server::service::exports::{Exporter, run_export_once};
use shared_core::{AssetHash, NoteDoc, Uuid, WorkspaceReplica};
pub async fn account(app: &TestApp, email: &str) -> (Uuid, String) {
    app.create_user(email, "password", 64 * 1024 * 1024).await;
    let (id, token, _) = app.login_native(email, "password").await;
    (id, token)
}

pub async fn register_note(app: &TestApp, token: &str, doc_id: Uuid) -> WorkspaceReplica {
    let snapshot = app
        .client
        .get(format!("{}/workspace/snapshot", app.base_url))
        .bearer_auth(token)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .bytes()
        .await
        .unwrap();
    let mut workspace = WorkspaceReplica::from_snapshot(&snapshot).unwrap();
    let before = workspace.version();
    workspace.create_note(None, doc_id, "采样定理").unwrap();
    app.push_bytes(
        token,
        "/workspace/push",
        &workspace.updates_since(&before).unwrap(),
    )
    .await;
    workspace
}

pub async fn status(app: &TestApp, token: &str, job_id: Uuid) -> Response {
    app.client
        .get(format!("{}/exports/{job_id}", app.base_url))
        .bearer_auth(token)
        .send()
        .await
        .unwrap()
}

pub async fn push_note(app: &TestApp, token: &str, note: &NoteDoc) -> shared_core::WireVersion {
    push_replica(app, token, note.replica()).await
}
pub async fn push_replica(
    app: &TestApp,
    token: &str,
    note: &shared_core::NoteReplica,
) -> shared_core::WireVersion {
    app.push_bytes(
        token,
        &format!("/docs/{}/push", note.id()),
        &note
            .updates_since(&shared_core::VersionVector::new())
            .unwrap(),
    )
    .await
}

pub async fn submit(app: &TestApp, token: &str, doc_id: Uuid, body: &Value) -> Response {
    app.client
        .post(format!("{}/docs/{doc_id}/exports", app.base_url))
        .bearer_auth(token)
        .json(body)
        .send()
        .await
        .unwrap()
}

pub async fn accepted(response: Response) -> Uuid {
    let http_status = response.status();
    let body = response.json::<Value>().await.unwrap();
    assert_eq!(http_status, StatusCode::ACCEPTED, "{body}");
    let id: Uuid = serde_json::from_value(body["jobId"].clone()).unwrap();
    shared_core::require_v7(id).unwrap()
}

pub async fn assert_error(response: Response, expected: StatusCode, code: &str) -> Value {
    let http_status = response.status();
    let body = response.json::<Value>().await.unwrap();
    assert_eq!(http_status, expected, "{body}");
    assert_eq!(body["code"], code, "{body}");
    body
}

pub async fn file(app: &TestApp, token: &str, job: Uuid) -> Response {
    app.client
        .get(format!("{}/exports/{job}/file", app.base_url))
        .bearer_auth(token)
        .send()
        .await
        .unwrap()
}

pub async fn download_export(
    app: &TestApp,
    token: &str,
    id: Uuid,
    version: &shared_core::WireVersion,
    renderer: &impl Exporter,
) -> bytes::Bytes {
    let body = json!({"requestId":Uuid::now_v7(),"version":version,"format":renderer.format()});
    let job = accepted(submit(app, token, id, &body).await).await;
    assert!(run_export_once(&app.state, renderer).await.unwrap());
    let status = status(app, token, job).await.json::<Value>().await.unwrap();
    assert_eq!(status["status"], "completed", "{status}");
    let result = file(app, token, job)
        .await
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    let bytes = app
        .client
        .get(result["url"].as_str().unwrap())
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .bytes()
        .await
        .unwrap();
    assert_eq!(result["hash"], json!(AssetHash::digest(&bytes)));
    bytes
}

pub async fn markdown_package(
    app: &TestApp,
    token: &str,
    note: &shared_core::NoteReplica,
) -> (
    zip::ZipArchive<std::io::Cursor<bytes::Bytes>>,
    String,
    Value,
    shared_core::WireVersion,
) {
    use std::io::Read;
    register_note(app, token, note.id()).await;
    let version = push_replica(app, token, note).await;
    let bytes = download_export(
        app,
        token,
        note.id(),
        &version,
        &server::service::exports::MarkdownZip,
    )
    .await;
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
    let mut index = String::new();
    archive
        .by_name("index.md")
        .unwrap()
        .read_to_string(&mut index)
        .unwrap();
    let manifest: Value =
        serde_json::from_reader(archive.by_name("manifest.json").unwrap()).unwrap();
    use pulldown_cmark::{Event, Options, Parser, Tag};
    for event in Parser::new_ext(&index, Options::ENABLE_TABLES) {
        let Event::Start(Tag::Link { dest_url, .. } | Tag::Image { dest_url, .. }) = event else {
            continue;
        };
        let path = dest_url.as_ref();
        if path.starts_with("assets/") {
            assert!(archive.by_name(path).is_ok(), "missing {path}");
        }
    }
    assert_eq!(manifest["docId"], json!(note.id()));
    assert_eq!(manifest["version"], json!(version));
    assert_eq!(manifest["title"], "采样定理");
    assert_eq!(manifest["unsyncedLocalEdits"], false);
    (archive, index, manifest, version)
}

/// Only alternating stamps should be visible, including when a legacy policy disagrees.
pub async fn membership_note(app: &TestApp, token: &str) -> (NoteDoc, Uuid) {
    use lopdf::{Document, Object, Stream, dictionary};
    let mut doc = Document::with_version("1.7");
    let pages = doc.new_object_id();
    let off = doc.add_object(dictionary! {
        "Type" => "OCG", "Name" => Object::string_literal("answers"),
        "Usage" => dictionary! { "View" => dictionary! { "ViewState" => "ON" } }
    });
    let on = doc.add_object(dictionary! {
        "Type" => "OCG", "Name" => Object::string_literal("questions"),
        "Usage" => dictionary! { "View" => dictionary! { "ViewState" => "OFF" } }
    });
    let teacher = doc.add_object(dictionary! {
        "Type" => "OCG", "Name" => Object::string_literal("teacher"),
        "Usage" => dictionary! { "View" => dictionary! { "ViewState" => "ON" } }
    });
    // An untargeted View rule must not turn the answers back on.
    let event = dictionary! { "Event" => "View", "Category" => vec![Object::from("View")] };
    let mut targeted = event.clone();
    targeted.set("OCGs", vec![teacher.into()]);
    let props = dictionary! {
        "OCGs" => vec![off.into(), on.into(), teacher.into()],
        "D" => dictionary! { "OFF" => vec![off.into(),teacher.into()], "AS" => vec![event.into(),targeted.into()] }
    };
    let root = doc.add_object(dictionary! {
        "Type" => "Catalog", "Pages" => pages, "OCProperties" => props,
        "URI" => dictionary! { "Base" => Object::string_literal("https://example.org/course/") }
    });
    doc.trailer.set("Root", root);
    let rect = |x: i32| vec![Object::from(x), 0.into(), (x + 20).into(), 30.into()];
    let form = dictionary! { "Type" => "XObject", "Subtype" => "Form", "BBox" => rect(0) };
    let ap = doc.add_object(Stream::new(form, b"1 0 0 rg 0 0 20 30 re f".to_vec()));
    let both = Object::Array(vec![off.into(), on.into()]);
    let mut annots = vec![];
    let membership = |policy: &str, members: Object| dictionary! { "Type" => "OCMD", "OCGs" => members, "P" => policy };
    // The legacy policy sees only the teacher. Projection changes the expression result.
    let answer = |projection: lopdf::ObjectId| {
        let mut oc = membership("AnyOn", Object::Array(vec![teacher.into()]));
        let not = Object::Array(vec!["Not".into(), projection.into()]);
        oc.set("VE", vec!["And".into(), teacher.into(), not]);
        oc
    };
    let either = |group: lopdf::ObjectId| {
        dictionary! {
            "Type" => "OCMD", "VE" => vec![Object::from("Or"),off.into(),group.into()]
        }
    };
    let broken = dictionary! {
        "Type" => "OCMD", "VE" => vec![Object::from("And"), teacher.into(), Object::Reference((999,0)), off.into()]
    };
    let indirect = doc.add_object(Object::Array(vec!["Not".into(), off.into()]));
    let nested = dictionary! { "Type" => "OCMD", "VE" => vec![Object::from("And"), teacher.into(), indirect.into()] };
    let and = doc.add_object(Object::from("And"));
    let unlisted =
        doc.add_object(dictionary! { "Type" => "OCG", "Name" => Object::string_literal("extra") });
    let null = doc.add_object(Object::Null);
    let not = |value: Object| Object::Array(vec!["Not".into(), value]);
    let with_ve = |group: lopdf::ObjectId, ve: Object| {
        let mut oc = membership("AnyOn", group.into());
        oc.set("VE", ve);
        oc
    };
    for (x, oc) in [
        (0, membership("AnyOn", Object::Array(vec![off.into()]))),
        (20, membership("AnyOff", both.clone())),
        (40, membership("AllOn", both)),
        (60, membership("AllOff", off.into())),
        (80, answer(on)),
        (100, answer(off)),
        (120, either(off)),
        (140, either(on)),
        (160, broken),
        (180, nested),
        (200, with_ve(on, Object::Reference((999, 0)))),
        (220, with_ve(on, Object::Null)),
        (240, with_ve(on, Object::from("invalid"))),
        (260, with_ve(on, Object::Array(vec![and.into(), on.into()]))),
        // A missing layer state must propagate through both negations.
        (280, with_ve(on, not(not(unlisted.into())))),
        (300, with_ve(on, null.into())),
        (320, with_ve(off, Object::Null)),
        (
            340,
            with_ve(on, Object::Array(vec!["And".into(), on.into()])),
        ),
    ] {
        let oc = doc.add_object(oc);
        annots.push(doc.add_object(dictionary! {
            "Subtype" => "Stamp", "OC" => oc, "Rect" => rect(x), "AP" => dictionary! { "N" => ap }
        }).into());
        let quad = |y: i32| [x, y + 10, x + 20, y + 10, x, y, x + 20, y];
        let quads = quad(20)
            .into_iter()
            .chain(quad(0))
            .map(Object::from)
            .collect();
        annots.push(
            doc.add_object(dictionary! {
                "Subtype" => "Link", "OC" => oc, "Rect" => rect(x),
                "QuadPoints" => Object::Array(quads),
                "Dest" => if x == 20 { Object::Null } else { Object::Reference(null) },
                "A" => dictionary! { "S" => "URI", "URI" => Object::string_literal("notes.html") }
            })
            .into(),
        );
    }
    let content = doc.add_object(Stream::new(
        dictionary! {},
        b"1 0 0 rg /OC /Answer BDC 0 30 20 20 re f EMC /OC /Question BDC 20 30 20 20 re f EMC /OC /Teacher BDC 40 30 20 20 re f EMC"
            .to_vec(),
    ));
    let page = doc.add_object(dictionary! {
        "Type" => "Page", "Parent" => pages, "MediaBox" => vec![0.into(),0.into(),360.into(),50.into()],
        "Contents" => content,
        "Annots" => annots, "Resources" => Object::Null
    });
    doc.objects.insert(
        pages,
        dictionary! {
            "Type" => "Pages", "Kids" => vec![page.into()], "Count" => 1,
            "Resources" => dictionary! {
                "XObject" => null, "Properties" => dictionary! { "Answer" => off, "Question" => on, "Teacher" => teacher }
            }
        }
        .into(),
    );
    let mut bytes = vec![];
    doc.save_to(&mut bytes).unwrap();
    let (hash, _) = app
        .upload_complete_asset(token, shared_core::MediaType::Pdf, &bytes)
        .await;
    let mut note = NoteDoc::new().unwrap();
    let source = shared_core::inspect_pdf(hash, &bytes).unwrap().remove(0);
    let id = note.add_page(shared_core::PageKind::Pdf(source)).unwrap();
    (note, id)
}
