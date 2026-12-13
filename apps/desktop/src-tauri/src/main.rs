#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use media_core::{Engine, Preview, Snapshot};
use tauri::Manager;
use tauri_plugin_dialog::DialogExt;
use tauri_plugin_opener::OpenerExt;

#[tauri::command]
fn get_snapshot(engine: tauri::State<'_, Engine>) -> Snapshot {
    engine.snapshot()
}

#[tauri::command]
async fn preview_download(
    engine: tauri::State<'_, Engine>,
    source: String,
) -> Result<Preview, String> {
    engine
        .preview(&source)
        .await
        .map_err(|error| error.to_string())
}

#[tauri::command]
async fn start_download(
    engine: tauri::State<'_, Engine>,
    preview_id: String,
    variant_id: String,
) -> Result<String, String> {
    engine
        .start(&preview_id, &variant_id)
        .await
        .map_err(|error| error.to_string())
}

#[tauri::command]
async fn cancel_download(engine: tauri::State<'_, Engine>, task_id: String) -> Result<(), String> {
    engine
        .cancel(&task_id)
        .await
        .map_err(|error| error.to_string())
}

#[tauri::command]
async fn choose_folder(
    app: tauri::AppHandle,
    engine: tauri::State<'_, Engine>,
) -> Result<Snapshot, String> {
    let selected =
        tauri::async_runtime::spawn_blocking(move || app.dialog().file().blocking_pick_folder())
            .await
            .map_err(|_| "无法打开文件夹选择器".to_owned())?;
    if let Some(selected) = selected {
        let folder = selected
            .into_path()
            .map_err(|_| "所选文件夹不可用".to_owned())?;
        engine
            .set_folder(folder)
            .await
            .map_err(|error| error.to_string())?;
    }
    Ok(engine.snapshot())
}

#[tauri::command]
fn open_file(
    app: tauri::AppHandle,
    engine: tauri::State<'_, Engine>,
    task_id: String,
) -> Result<(), String> {
    let path = engine
        .completed_path(&task_id)
        .map_err(|error| error.to_string())?;
    app.opener()
        .open_path(path.to_string_lossy(), None::<&str>)
        .map_err(|_| "无法打开文件，请检查文件是否仍然存在".to_owned())
}

#[tauri::command]
fn reveal_file(
    app: tauri::AppHandle,
    engine: tauri::State<'_, Engine>,
    task_id: String,
) -> Result<(), String> {
    let path = engine
        .completed_path(&task_id)
        .map_err(|error| error.to_string())?;
    app.opener()
        .reveal_item_in_dir(path)
        .map_err(|_| "无法定位文件，请检查文件是否仍然存在".to_owned())
}

fn main() {
    let application = tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .invoke_handler(tauri::generate_handler![
            get_snapshot,
            preview_download,
            start_download,
            cancel_download,
            choose_folder,
            open_file,
            reveal_file
        ])
        .setup(|app| {
            let data = std::env::var_os("MEDIA_DOWNLOADER_DATA_DIR")
                .map(std::path::PathBuf::from)
                .map_or_else(|| app.path().app_data_dir(), Ok)?;
            let output = std::env::var_os("MEDIA_DOWNLOADER_OUTPUT_DIR")
                .map(std::path::PathBuf::from)
                .or_else(|| dirs::download_dir().map(|path| path.join("Media Downloader")))
                .ok_or("无法确定下载文件夹")?;
            let engine = tauri::async_runtime::block_on(Engine::open(data, output))?;
            app.manage(engine);
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("媒体下载应用启动失败");

    // 退出前等待网络与媒体进程结束，避免只关闭窗口而留下后台任务。
    let closing = Arc::new(AtomicBool::new(false));
    application.run(move |app, event| {
        if let tauri::RunEvent::ExitRequested { api, .. } = event
            && !closing.swap(true, Ordering::SeqCst)
        {
            api.prevent_exit();
            let engine = app.state::<Engine>().inner().clone();
            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                engine.shutdown().await;
                app.exit(0);
            });
        }
    });
}
