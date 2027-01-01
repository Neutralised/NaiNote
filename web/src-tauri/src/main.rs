#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
#![recursion_limit = "256"]
mod account;
mod credentials;
mod store;
use account::{Accounts, Choice, Renewal, Workspace};
use tauri::{
    Manager, State,
    ipc::{InvokeBody, Request, Response},
};
use uuid::Uuid;

type Host<'a> = State<'a, Accounts>;
#[tauri::command]
async fn enter(
    host: Host<'_>,
    previous: Option<Uuid>,
    choice: Choice,
) -> Result<Workspace, String> {
    host.enter(previous, choice).await
}
#[tauri::command]
async fn renew(host: Host<'_>, instance: Uuid) -> Result<Renewal, String> {
    host.renew(instance).await
}
fn instance(request: &Request<'_>) -> Result<Uuid, String> {
    request
        .headers()
        .get("x-nainote-instance")
        .and_then(|h| h.to_str().ok())
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| "缺少工作区标识".into())
}
#[tauri::command]
async fn listen_changes(
    host: Host<'_>,
    request: Request<'_>,
    reconnecting: bool,
    changed: tauri::ipc::Channel<Option<String>>,
) -> Result<(), String> {
    host.listen(instance(&request)?, reconnecting, changed)
        .await
}
#[tauri::command]
fn required_by(
    host: Host<'_>,
    request: Request<'_>,
    hash: String,
    active: Option<String>,
) -> Result<Option<String>, String> {
    host.with_store(instance(&request)?, |s| {
        s.required_by(&hash, active.as_deref())
    })
}
#[tauri::command]
async fn cloud_export(
    app: tauri::AppHandle,
    host: Host<'_>,
    request: Request<'_>,
    action: String,
    id: Uuid,
    body: Option<serde_json::Value>,
) -> Result<serde_json::Value, String> {
    let destination = if action == "download" {
        Some(app.path().download_dir().map_err(|e| e.to_string())?)
    } else {
        None
    };
    host.cloud_export(instance(&request)?, &action, id, body, destination)
        .await
}
#[tauri::command]
async fn asset_management(
    host: Host<'_>,
    request: Request<'_>,
    action: String,
    id: Option<Uuid>,
    body: Option<serde_json::Value>,
) -> Result<serde_json::Value, String> {
    host.asset_management(instance(&request)?, &action, id, body)
        .await
}
#[tauri::command]
async fn sync_assets(
    host: Host<'_>,
    request: Request<'_>,
    id: Uuid,
    mode: account::AssetMode,
    restored: tauri::ipc::Channel<String>,
) -> Result<bool, String> {
    host.sync_assets(instance(&request)?, id, mode, |key| {
        let _ = restored.send(key);
    })
    .await
}
#[tauri::command]
async fn sync_note(
    host: Host<'_>,
    request: Request<'_>,
    id: Uuid,
    now: f64,
) -> Result<account::NoteSync, String> {
    host.sync_note(instance(&request)?, id, now).await
}
#[tauri::command]
fn merge_note(
    host: Host<'_>,
    request: Request<'_>,
    id: Uuid,
    now: f64,
) -> Result<Option<String>, String> {
    host.merge_note(instance(&request)?, id, now)
}
#[tauri::command]
async fn prepare_purge(
    host: Host<'_>,
    request: Request<'_>,
    id: Uuid,
) -> Result<Option<note_client::PurgePreview>, String> {
    host.prepare_purge(instance(&request)?, id).await
}
#[tauri::command]
async fn purge_workspace(
    host: Host<'_>,
    request: Request<'_>,
    body: serde_json::Value,
) -> Result<(), String> {
    host.purge(instance(&request)?, body).await
}
#[tauri::command]
async fn sync_workspace(host: Host<'_>, request: Request<'_>) -> Result<Vec<String>, String> {
    host.synchronize(instance(&request)?).await
}
#[tauri::command]
async fn open_note(
    host: Host<'_>,
    request: Request<'_>,
    id: Uuid,
    now: f64,
) -> Result<String, String> {
    host.open_note(instance(&request)?, id, now).await
}
#[tauri::command]
fn local_notes(host: Host<'_>, request: Request<'_>) -> Result<String, String> {
    host.local_notes(instance(&request)?)
}
#[tauri::command]
async fn copy_local(
    host: Host<'_>,
    request: Request<'_>,
    ids: Vec<Uuid>,
    now: f64,
) -> Result<store::CopyResult, String> {
    host.copy_local(instance(&request)?, &ids, now)
}
#[tauri::command]
fn notes(
    host: Host<'_>,
    request: Request<'_>,
    op: String,
    arg: String,
    now: f64,
) -> Result<String, String> {
    host.with_store(instance(&request)?, |store| store.execute(&op, &arg, now))
}
#[tauri::command]
fn store_layout(host: Host<'_>, request: Request<'_>) -> Result<String, String> {
    let InvokeBody::Raw(data) = request.body() else {
        return Err("expected PDF bytes".into());
    };
    host.with_store(instance(&request)?, |store| store.store_layout(data))
}
#[tauri::command]
fn layout_asset(host: Host<'_>, request: Request<'_>, key: String) -> Result<Response, String> {
    host.with_store(instance(&request)?, |store| {
        store.layout_asset(&key).map(Response::new)
    })
}
#[tauri::command]
fn import_image(host: Host<'_>, request: Request<'_>) -> Result<String, String> {
    let InvokeBody::Raw(data) = request.body() else {
        return Err("expected image bytes".into());
    };
    host.with_store(instance(&request)?, |store| {
        store.import_image(
            data,
            request
                .headers()
                .get("x-nainote-asset")
                .map(|value| value.to_str().unwrap_or_default()),
        )
    })
}
#[tauri::command]
fn image(
    host: Host<'_>,
    request: Request<'_>,
    key: String,
    size: Option<[u32; 2]>,
) -> Result<Response, String> {
    host.with_store(instance(&request)?, |store| {
        store.image(&key, size).map(Response::new)
    })
}
#[tauri::command]
fn import_pdf(host: Host<'_>, request: Request<'_>) -> Result<String, String> {
    let InvokeBody::Raw(data) = request.body() else {
        return Err("expected PDF bytes".into());
    };
    let now = std::time::UNIX_EPOCH.elapsed().map_err(|e| e.to_string())?;
    host.with_store(instance(&request)?, |store| {
        store.import_pdf(data, now.as_secs_f64() * 1000.)
    })
}
#[tauri::command]
fn restore_asset(host: Host<'_>, request: Request<'_>) -> Result<(), String> {
    let InvokeBody::Raw(data) = request.body() else {
        return Err("expected PDF bytes".into());
    };
    let key = request
        .headers()
        .get("x-nainote-asset")
        .and_then(|value| value.to_str().ok())
        .ok_or("expected PDF digest")?;
    host.with_store(instance(&request)?, |store| store.restore_asset(key, data))
}
#[tauri::command]
fn asset(
    host: Host<'_>,
    request: Request<'_>,
    verify: bool,
    check_only: bool,
) -> Result<Response, String> {
    host.with_store(instance(&request)?, |store| {
        store
            .asset(verify)
            .map(|bytes| Response::new(if check_only { Vec::new() } else { bytes }))
    })
}
#[test]
fn external_links_require_valid_web_or_mail_targets() {
    for invalid in [
        "file:///note",
        "javascript:void(0)",
        "https://user:pass@example.org",
        "mailto:a@b.test%0D%0Abcc:foo",
    ] {
        assert!(external_url(invalid).is_err());
    }
    for c in [' ', '\t', '"', '\\', '<', '>', '`'] {
        assert!(external_url(&format!("mailto:a{c}b@example.org")).is_err());
    }
    let mail = "mailto:a@example.org?subject=hello%20world";
    assert_eq!(external_url(mail).unwrap().as_str(), mail);
}

fn external_url(url: &str) -> Result<tauri::Url, String> {
    let parsed = tauri::Url::parse(url).map_err(|_| "链接无效")?;
    let allowed = match parsed.scheme() {
        "http" | "https" => {
            parsed.has_host() && parsed.username().is_empty() && parsed.password().is_none()
        }
        "mailto" => !parsed.path().is_empty(),
        _ => false,
    };
    let lower = url.to_ascii_lowercase();
    if !allowed
        || url.contains(|c: char| {
            c.is_control() || c.is_whitespace() || matches!(c, '"' | '\\' | '<' | '>' | '`')
        })
        || lower.contains("%0a")
        || lower.contains("%0d")
    {
        return Err("链接无效".into());
    }
    Ok(parsed)
}

#[tauri::command]
fn open_external(url: String) -> Result<(), String> {
    let parsed = external_url(&url)?;
    #[cfg(windows)]
    {
        use std::ptr::{null, null_mut};
        use windows_sys::Win32::UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL};
        let wide: Vec<_> = parsed.as_str().encode_utf16().chain([0]).collect();
        // SAFETY: the validated URL is NUL-terminated and remains alive for the call.
        let result = unsafe {
            ShellExecuteW(
                null_mut(),
                windows_sys::core::w!("open"),
                wide.as_ptr(),
                null(),
                null(),
                SW_SHOWNORMAL,
            )
        };
        if (result as isize) <= 32 {
            return Err("无法打开链接".into());
        }
    }
    #[cfg(not(windows))]
    {
        let command = if cfg!(target_os = "macos") {
            "open"
        } else {
            "xdg-open"
        };
        std::thread::spawn(move || {
            let _ = std::process::Command::new(command)
                .arg(parsed.as_str())
                .status();
        });
    }
    Ok(())
}

fn main() {
    tauri::Builder::default()
        .setup(|app| {
            app.manage(Accounts::new(
                app.path().app_local_data_dir()?,
                option_env!("NAINOTE_API_ORIGIN").unwrap_or("http://127.0.0.1:3000"),
            )?);
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            enter,
            renew,
            notes,
            sync_workspace,
            prepare_purge,
            purge_workspace,
            listen_changes,
            sync_note,
            cloud_export,
            asset_management,
            sync_assets,
            required_by,
            merge_note,
            open_note,
            local_notes,
            copy_local,
            open_external,
            store_layout,
            layout_asset,
            import_image,
            image,
            import_pdf,
            restore_asset,
            asset
        ])
        .run(tauri::generate_context!())
        .expect("NaiNote desktop failed");
}
