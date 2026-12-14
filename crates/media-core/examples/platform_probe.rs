//! 手动公网兼容性检查；不属于自动化测试，所有历史与成品随临时目录清理。
use std::time::Duration;

use media_core::{Engine, Phase};

#[tokio::main]
async fn main() {
    let Ok(source) = std::env::var("MEDIA_DOWNLOADER_PROBE_SOURCE") else {
        eprintln!("请通过 MEDIA_DOWNLOADER_PROBE_SOURCE 指定要检查的公开视频页面链接");
        std::process::exit(2);
    };
    let temporary = tempfile::TempDir::new().expect("创建隔离目录失败");
    let engine = Engine::open(
        temporary.path().join("data"),
        temporary.path().join("output"),
    )
    .await
    .expect("初始化引擎失败");
    let result = tokio::time::timeout(Duration::from_secs(180), async {
        let preview = engine.preview(&source).await?;
        println!(
            "解析成功：{} 个可用版本，时长 {:?} 秒",
            preview.variants.len(),
            preview.duration_seconds
        );
        if std::env::var("MEDIA_DOWNLOADER_PROBE_DOWNLOAD").as_deref() != Ok("1") {
            return Ok(());
        }
        let id = engine
            .start(&preview.id, &preview.variants.last().expect("可用版本").id)
            .await?;
        loop {
            let task = engine
                .snapshot()
                .tasks
                .into_iter()
                .find(|t| t.id == id)
                .expect("任务");
            if !task.phase.active() {
                if task.phase == Phase::Completed {
                    println!("下载、合并及成品校验通过：{} 字节", task.bytes_received);
                    return Ok(());
                }
                eprintln!("下载未完成：{}", task.error.unwrap_or_default());
                return Err(media_core::DownloadError::Processing);
            }
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
    })
    .await
    .unwrap_or(Err(media_core::DownloadError::Network));
    engine.shutdown().await;
    drop(engine);
    drop(temporary);
    if let Err(error) = result {
        eprintln!("检查失败：{error}");
        std::process::exit(1);
    }
}
