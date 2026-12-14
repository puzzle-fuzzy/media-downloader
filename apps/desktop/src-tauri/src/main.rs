#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use media_core::{Engine, Preview, Snapshot};
use tauri::Manager;
use tauri_plugin_dialog::DialogExt;
use tauri_plugin_opener::OpenerExt;

mod update;
use update::{MediaGate, UpdateSnapshot, Updates};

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
    gate: tauri::State<'_, MediaGate>,
) -> Result<String, String> {
    let _gate = gate.ready().await?;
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
    gate: tauri::State<'_, MediaGate>,
) -> Result<Snapshot, String> {
    let selected =
        tauri::async_runtime::spawn_blocking(move || app.dialog().file().blocking_pick_folder())
            .await
            .map_err(|_| "无法打开文件夹选择器".to_owned())?;
    if let Some(selected) = selected {
        let folder = selected
            .into_path()
            .map_err(|_| "所选文件夹不可用".to_owned())?;
        let _gate = gate.ready().await?;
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

#[tauri::command]
fn update_snapshot(updates: tauri::State<'_, Updates>) -> UpdateSnapshot {
    updates.snapshot()
}

#[tauri::command]
async fn check_update(
    app: tauri::AppHandle,
    engine: tauri::State<'_, Engine>,
    updates: tauri::State<'_, Updates>,
) -> Result<UpdateSnapshot, String> {
    updates.check(&app, &engine).await
}

#[tauri::command]
async fn install_update(
    app: tauri::AppHandle,
    engine: tauri::State<'_, Engine>,
    updates: tauri::State<'_, Updates>,
    gate: tauri::State<'_, MediaGate>,
) -> Result<UpdateSnapshot, String> {
    updates.install(&app, &engine, &gate).await
}

// 原生重启先拉起新进程，再退出旧进程；给旧实例释放历史锁的短窗口。
async fn open_engine(
    data: std::path::PathBuf,
    output: std::path::PathBuf,
) -> media_core::Result<Engine> {
    for attempt in 0..40 {
        #[cfg(feature = "media-fixtures")]
        let opened = match std::env::var("MEDIA_DOWNLOADER_MEDIA_FIXTURE_ORIGIN") {
            Ok(origin) => Engine::open_fixture(data.clone(), output.clone(), &origin).await,
            Err(_) => Engine::open(data.clone(), output.clone()).await,
        };
        #[cfg(not(feature = "media-fixtures"))]
        let opened = Engine::open(data.clone(), output.clone()).await;
        match opened {
            Err(media_core::DownloadError::Busy) if attempt < 39 => {
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
            result => return result,
        }
    }
    Err(media_core::DownloadError::Busy)
}

fn main() {
    let mut builder = tauri::Builder::default();
    if let Some(public_key) = update::configured_key() {
        builder = builder.plugin(
            tauri_plugin_updater::Builder::new()
                .pubkey(public_key)
                .build(),
        );
    }
    let application = builder
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .invoke_handler(tauri::generate_handler![
            get_snapshot,
            preview_download,
            start_download,
            cancel_download,
            choose_folder,
            open_file,
            reveal_file,
            update_snapshot,
            check_update,
            install_update
        ])
        .setup(|app| {
            #[cfg(feature = "media-fixtures")]
            if std::env::var_os("MEDIA_DOWNLOADER_MEDIA_FIXTURE_ORIGIN").is_some()
                && let Some(window) = app.get_webview_window("main")
            {
                window.set_title("媒体下载 · 隔离验收")?;
            }
            let data = std::env::var_os("MEDIA_DOWNLOADER_DATA_DIR")
                .map(std::path::PathBuf::from)
                .map_or_else(|| app.path().app_data_dir(), Ok)?;
            let output = std::env::var_os("MEDIA_DOWNLOADER_OUTPUT_DIR")
                .map(std::path::PathBuf::from)
                .or_else(|| dirs::download_dir().map(|path| path.join("Media Downloader")))
                .ok_or("无法确定下载文件夹")?;
            let engine = tauri::async_runtime::block_on(open_engine(data, output))?;
            app.manage(engine);
            app.manage(MediaGate::default());
            app.manage(Updates::new(app.package_info().version.to_string()));
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("媒体下载应用启动失败");

    // 退出前等待网络与媒体进程结束，避免只关闭窗口而留下后台任务。
    let closing = Arc::new(AtomicBool::new(false));
    application.run(move |app, event| {
        if let tauri::RunEvent::WindowEvent {
            event: tauri::WindowEvent::CloseRequested { api, .. },
            ..
        } = &event
            && app.state::<Updates>().installing()
        {
            api.prevent_close();
            return;
        }
        if let tauri::RunEvent::ExitRequested { api, .. } = event {
            // 替换应用期间不允许窗口退出打断安装；完成后的 restart 仍经过正常清理。
            if app.state::<Updates>().installing() {
                api.prevent_exit();
                return;
            }
            if !closing.swap(true, Ordering::SeqCst) {
                api.prevent_exit();
                let engine = app.state::<Engine>().inner().clone();
                let app = app.clone();
                let gate = app.state::<MediaGate>().inner().clone();
                tauri::async_runtime::spawn(async move {
                    gate.closing().await;
                    engine.shutdown().await;
                    app.exit(0);
                });
            }
        }
    });
}
