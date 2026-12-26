#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
mod store;
use std::sync::Mutex;
use store::Store;
use tauri::{
    Manager, State,
    ipc::{InvokeBody, Request, Response},
};

type Host<'a> = State<'a, Mutex<Store>>;
#[tauri::command]
fn notes(host: Host<'_>, op: String, arg: String, now: f64) -> Result<String, String> {
    host.lock()
        .unwrap()
        .execute(&op, &arg, now)
        .map_err(|e| e.to_string())
}
#[tauri::command]
fn store_layout(host: Host<'_>, request: Request<'_>) -> Result<String, String> {
    let InvokeBody::Raw(data) = request.body() else {
        return Err("expected PDF bytes".into());
    };
    host.lock()
        .unwrap()
        .store_layout(data)
        .map_err(|e| e.to_string())
}
#[tauri::command]
fn layout_asset(host: Host<'_>, key: String) -> Result<Response, String> {
    host.lock()
        .unwrap()
        .layout_asset(&key)
        .map(Response::new)
        .map_err(|e| e.to_string())
}
#[tauri::command]
fn import_image(host: Host<'_>, request: Request<'_>) -> Result<String, String> {
    let InvokeBody::Raw(data) = request.body() else {
        return Err("expected image bytes".into());
    };
    host.lock()
        .unwrap()
        .import_image(data)
        .map_err(|e| e.to_string())
}
#[tauri::command]
fn image(host: Host<'_>, key: String) -> Result<Response, String> {
    host.lock()
        .unwrap()
        .image(&key)
        .map(Response::new)
        .map_err(|e| e.to_string())
}
#[tauri::command]
fn import_pdf(host: Host<'_>, request: Request<'_>) -> Result<String, String> {
    let InvokeBody::Raw(data) = request.body() else {
        return Err("expected PDF bytes".into());
    };
    let now = std::time::UNIX_EPOCH.elapsed().map_err(|e| e.to_string())?;
    host.lock()
        .unwrap()
        .import_pdf(data, now.as_secs_f64() * 1000.)
        .map_err(|e| e.to_string())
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
    host.lock()
        .unwrap()
        .restore_asset(key, data)
        .map_err(|e| e.to_string())
}
#[tauri::command]
fn asset(host: Host<'_>, verify: bool, check_only: bool) -> Result<Response, String> {
    host.lock()
        .unwrap()
        .asset(verify)
        .map(|bytes| Response::new(if check_only { Vec::new() } else { bytes }))
        .map_err(|e| e.to_string())
}
fn main() {
    tauri::Builder::default()
        .setup(|app| {
            app.manage(Mutex::new(Store::open(
                app.path().app_local_data_dir()?.join("local"),
            )?));
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            notes,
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
