#![cfg(feature = "test-fixtures")]

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{
    Arc, RwLock,
    atomic::{AtomicUsize, Ordering},
};
use std::time::{Duration, Instant};

use media_core::{DownloadError, Engine};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

#[derive(Clone)]
enum Body {
    Bytes(Vec<u8>),
    Slow(Vec<u8>),
    UnknownLengthSlow(Vec<u8>),
    Disconnect(Vec<u8>),
    DisconnectOnce(Vec<u8>, Arc<AtomicUsize>),
    Redirect(String),
    Status(u16),
}

struct Fixture {
    origin: String,
    requests: Arc<AtomicUsize>,
    routes: Arc<RwLock<HashMap<String, Body>>>,
    task: JoinHandle<()>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Fixture {
    async fn new(routes: HashMap<String, Body>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let requests = Arc::new(AtomicUsize::new(0));
        let counted = requests.clone();
        let routes = Arc::new(RwLock::new(routes));
        let served = routes.clone();
        let task = tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let routes = served.clone();
                let counted = counted.clone();
                tokio::spawn(async move {
                    let mut request = Vec::new();
                    let mut buffer = [0; 4096];
                    while !request.windows(4).any(|part| part == b"\r\n\r\n") {
                        let Ok(read) = stream.read(&mut buffer).await else {
                            return;
                        };
                        if read == 0 || request.len() > 16_384 {
                            return;
                        }
                        request.extend_from_slice(&buffer[..read]);
                    }
                    counted.fetch_add(1, Ordering::SeqCst);
                    let request = String::from_utf8_lossy(&request);
                    let first = request.lines().next().unwrap_or_default();
                    let mut words = first.split_whitespace();
                    let head = words.next() == Some("HEAD");
                    let target = words.next().unwrap_or("/");
                    let path = target.split('?').next().unwrap_or(target);
                    let body = routes.read().unwrap().get(path).cloned();
                    let Some(body) = body else {
                        let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await;
                        return;
                    };
                    if let Body::Redirect(location) = &body {
                        let header = format!(
                            "HTTP/1.1 302 Found\r\nLocation: {location}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                        );
                        let _ = stream.write_all(header.as_bytes()).await;
                        return;
                    }
                    if let Body::Status(status) = &body {
                        let header = format!(
                            "HTTP/1.1 {status} Fixture Status\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                        );
                        let _ = stream.write_all(header.as_bytes()).await;
                        return;
                    }
                    let disconnect = match &body {
                        Body::Disconnect(_) => true,
                        Body::DisconnectOnce(_, attempts) => {
                            attempts.fetch_add(1, Ordering::SeqCst) == 0
                        }
                        _ => false,
                    };
                    let (Body::Bytes(bytes)
                    | Body::Slow(bytes)
                    | Body::UnknownLengthSlow(bytes)
                    | Body::Disconnect(bytes)
                    | Body::DisconnectOnce(bytes, _)) = &body
                    else {
                        return;
                    };
                    let range = request.lines().find_map(|line| {
                        let (key, value) = line.split_once(':')?;
                        if !key.eq_ignore_ascii_case("range") {
                            return None;
                        }
                        let value = value.trim().strip_prefix("bytes=")?;
                        let (start, end) = value.split_once('-')?;
                        let start = start.parse::<usize>().ok()?;
                        let end = end
                            .parse::<usize>()
                            .unwrap_or(bytes.len().saturating_sub(1));
                        (start <= end && start < bytes.len())
                            .then_some((start, end.min(bytes.len() - 1)))
                    });
                    let (status, payload, extra) = if let Some((start, end)) = range {
                        (
                            "206 Partial Content",
                            &bytes[start..=end],
                            format!("Content-Range: bytes {start}-{end}/{}\r\n", bytes.len()),
                        )
                    } else {
                        ("200 OK", bytes.as_slice(), String::new())
                    };
                    let kind = if path.ends_with(".m3u8") {
                        "application/vnd.apple.mpegurl"
                    } else if path.ends_with(".mp4") {
                        "video/mp4"
                    } else {
                        "video/mp2t"
                    };
                    let length = if matches!(body, Body::UnknownLengthSlow(_)) {
                        String::new()
                    } else {
                        format!("Content-Length: {}\r\n", payload.len())
                    };
                    let header = format!(
                        "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\n{length}Accept-Ranges: bytes\r\n{extra}Connection: close\r\n\r\n"
                    );
                    if stream.write_all(header.as_bytes()).await.is_err() || head {
                        return;
                    }
                    if disconnect {
                        // 保留真实 Content-Length，仅发送部分响应后断开连接。
                        let _ = stream.write_all(&payload[..payload.len() / 2]).await;
                        let _ = stream.shutdown().await;
                        return;
                    }
                    if matches!(body, Body::Slow(_)) {
                        for chunk in payload.chunks(128) {
                            if stream.write_all(chunk).await.is_err() {
                                return;
                            }
                            tokio::time::sleep(Duration::from_millis(40)).await;
                        }
                    } else if matches!(body, Body::UnknownLengthSlow(_)) {
                        for chunk in payload.chunks(4096) {
                            if stream.write_all(chunk).await.is_err() {
                                return;
                            }
                            tokio::time::sleep(Duration::from_millis(5)).await;
                        }
                    } else {
                        let _ = stream.write_all(payload).await;
                    }
                });
            }
        });
        Self {
            origin,
            requests,
            routes,
            task,
        }
    }

    fn set_route(&self, path: &str, body: Body) {
        self.routes.write().unwrap().insert(path.to_owned(), body);
    }
}

fn media_tool(name: &str) -> PathBuf {
    let key = if name == "ffmpeg" {
        "MEDIA_DOWNLOADER_FFMPEG_PATH"
    } else {
        "MEDIA_DOWNLOADER_FFPROBE_PATH"
    };
    std::env::var_os(key)
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(name))
}

fn ffmpeg(args: &[&str], folder: &Path) {
    let output = Command::new(media_tool("ffmpeg"))
        .args(["-nostdin", "-hide_banner", "-loglevel", "error", "-y"])
        .args(args)
        .current_dir(folder)
        .output()
        .expect("真实媒体验收需要可执行的 FFmpeg");
    assert!(
        output.status.success(),
        "合成验收媒体失败：{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn sample(folder: &Path) -> Vec<u8> {
    ffmpeg(
        &[
            "-f",
            "lavfi",
            "-i",
            "color=c=gray:s=160x90:r=12",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=600:sample_rate=22050",
            "-t",
            "2",
            "-c:v",
            "mpeg4",
            "-g",
            "12",
            "-q:v",
            "8",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
            "-movflags",
            "+faststart",
            "sample.mp4",
        ],
        folder,
    );
    std::fs::read(folder.join("sample.mp4")).unwrap()
}

fn assert_media(path: &Path) {
    let output = Command::new(media_tool("ffprobe"))
        .args([
            "-v",
            "error",
            "-show_streams",
            "-show_format",
            "-of",
            "json",
        ])
        .arg(path)
        .output()
        .expect("真实媒体验收需要可执行的 ffprobe");
    assert!(output.status.success(), "成品媒体检查失败");
    let data: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let streams = data["streams"].as_array().unwrap();
    assert!(
        streams.iter().any(|stream| stream["codec_type"] == "video"),
        "成品必须包含视频流"
    );
    assert!(
        streams.iter().any(|stream| stream["codec_type"] == "audio"),
        "成品必须包含音频流"
    );
    let duration: f64 = data["format"]["duration"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    assert!(
        (1.8..2.5).contains(&duration),
        "成品时长应与两秒样本一致，实际 {duration}"
    );
}

fn phase(engine: &Engine, id: &str) -> String {
    let snapshot = serde_json::to_value(engine.snapshot()).unwrap();
    snapshot["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|task| task["id"] == id)
        .expect("任务必须可查询")["phase"]
        .as_str()
        .unwrap()
        .to_owned()
}

async fn settled(engine: &Engine, id: &str) -> String {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let current = phase(engine, id);
        if matches!(
            current.as_str(),
            "completed" | "failed" | "cancelled" | "interrupted"
        ) {
            return current;
        }
        assert!(
            Instant::now() < deadline,
            "任务未在时限内结束：{:?}",
            engine.snapshot()
        );
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
}

async fn start(engine: &Engine, source: &str) -> String {
    let preview = engine.preview(source).await.unwrap();
    engine
        .start(&preview.id, &preview.variants[0].id)
        .await
        .unwrap()
}

// 仅用于原 owner 已 shutdown 并 drop 后的恢复；并行 fork 的子进程可能在 exec 前
// 短暂继承 flock 文件描述符。真实持锁者不会被绕过，超时仍原样返回 Busy。
async fn reopen_fixture_after_drop(
    data: &Path,
    folder: &Path,
    origin: &str,
) -> media_core::Result<Engine> {
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        match Engine::open_fixture(data.to_path_buf(), folder.to_path_buf(), origin).await {
            Err(DownloadError::Busy) if Instant::now() < deadline => {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            result => return result,
        }
    }
}

fn failed_task(engine: &Engine, id: &str, error: DownloadError) -> media_core::Task {
    let task = engine
        .snapshot()
        .tasks
        .into_iter()
        .find(|task| task.id == id)
        .unwrap();
    assert_eq!(task.phase, media_core::Phase::Failed);
    assert_eq!(task.error.as_deref(), Some(error.to_string().as_str()));
    assert!(task.progress.is_none(), "失败不能继续显示完成百分比");
    assert!(task.file_name.is_none(), "失败不能登记成品文件名");
    assert!(task.file_size.is_none(), "失败不能登记成品大小");
    assert!(engine.completed_path(id).is_err(), "失败不能提供假成品");
    task
}

fn completed_task(engine: &Engine, id: &str) -> media_core::Task {
    let path = engine.completed_path(id).unwrap();
    let actual_size = std::fs::metadata(path).unwrap().len();
    let task = engine
        .snapshot()
        .tasks
        .into_iter()
        .find(|task| task.id == id)
        .unwrap();
    assert_eq!(task.phase, media_core::Phase::Completed);
    assert!(actual_size > 0);
    assert_eq!(
        task.file_size,
        Some(actual_size),
        "成品大小必须来自实际发布文件，不能使用网络接收量代替"
    );
    task
}

#[tokio::test]
async fn real_mp4_round_trip_preserves_existing_file_and_safe_history() {
    let temporary = TempDir::new().unwrap();
    let bytes = sample(temporary.path());
    let fixture = Fixture::new(HashMap::from([(
        "/sample.mp4".to_owned(),
        Body::Bytes(bytes),
    )]))
    .await;
    let data = temporary.path().join("data");
    let folder = temporary.path().join("downloads");
    let engine = Engine::open_fixture(data.clone(), folder.clone(), &fixture.origin)
        .await
        .unwrap();
    let source = format!(
        "{}/sample.mp4?signature=never-persist-this-value",
        fixture.origin
    );
    let first = start(&engine, &source).await;
    assert_eq!(
        settled(&engine, &first).await,
        "completed",
        "{:?}",
        engine.snapshot()
    );
    let first_path = engine.completed_path(&first).unwrap();
    completed_task(&engine, &first);
    let first_bytes = std::fs::read(&first_path).unwrap();
    assert_media(&first_path);
    let second = start(&engine, &source).await;
    assert_eq!(
        settled(&engine, &second).await,
        "completed",
        "{:?}",
        engine.snapshot()
    );
    let second_path = engine.completed_path(&second).unwrap();
    completed_task(&engine, &second);
    assert_ne!(first_path, second_path, "同名任务应生成不同的成品路径");
    assert_eq!(
        std::fs::read(&first_path).unwrap(),
        first_bytes,
        "第二次下载不能覆盖第一份成品"
    );
    assert_media(&second_path);
    engine.shutdown().await;
    // Windows 的历史锁是强制文件锁；先释放实例，再检查目录内所有文件。
    drop(engine);
    for entry in std::fs::read_dir(&data).unwrap() {
        let path = entry.unwrap().path();
        if path.is_file() {
            let content = std::fs::read(path).unwrap();
            assert!(
                !String::from_utf8_lossy(&content).contains("never-persist-this-value"),
                "历史不能落来源签名"
            );
        }
    }
    let restored = reopen_fixture_after_drop(&data, &folder, &fixture.origin)
        .await
        .unwrap();
    assert_eq!(phase(&restored, &first), "completed");
    assert_eq!(restored.completed_path(&first).unwrap(), first_path);
    completed_task(&restored, &first);
    restored.shutdown().await;
}

fn separate_hls_routes(folder: &Path) -> HashMap<String, Body> {
    ffmpeg(
        &[
            "-f",
            "lavfi",
            "-i",
            "color=c=gray:s=160x90:r=12",
            "-t",
            "2",
            "-an",
            "-c:v",
            "mpeg4",
            "-g",
            "12",
            "-q:v",
            "8",
            "-pix_fmt",
            "yuv420p",
            "-hls_time",
            "1",
            "-hls_list_size",
            "0",
            "-hls_segment_type",
            "fmp4",
            "-hls_fmp4_init_filename",
            "video-init.mp4",
            "-hls_segment_filename",
            "video-%03d.m4s",
            "video.m3u8",
        ],
        folder,
    );
    ffmpeg(
        &[
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=600:sample_rate=22050",
            "-t",
            "2",
            "-vn",
            "-c:a",
            "aac",
            "-hls_time",
            "1",
            "-hls_list_size",
            "0",
            "-hls_segment_type",
            "fmp4",
            "-hls_fmp4_init_filename",
            "audio-init.mp4",
            "-hls_segment_filename",
            "audio-%03d.m4s",
            "audio.m3u8",
        ],
        folder,
    );
    let master = b"#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"audio\",NAME=\"Audio\",DEFAULT=YES,AUTOSELECT=YES,URI=\"audio.m3u8\"\n#EXT-X-STREAM-INF:BANDWIDTH=200000,RESOLUTION=160x90,AUDIO=\"audio\"\nvideo.m3u8\n";
    let mut routes = HashMap::from([("/master.m3u8".to_owned(), Body::Bytes(master.to_vec()))]);
    for entry in std::fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        if path.is_file() {
            routes.insert(
                format!("/{}", path.file_name().unwrap().to_str().unwrap()),
                Body::Bytes(std::fs::read(path).unwrap()),
            );
        }
    }
    routes
}

#[tokio::test]
async fn real_hls_master_merges_separate_audio_and_video() {
    let temporary = TempDir::new().unwrap();
    let fixture = Fixture::new(separate_hls_routes(temporary.path())).await;
    let engine = Engine::open_fixture(
        temporary.path().join("data"),
        temporary.path().join("downloads"),
        &fixture.origin,
    )
    .await
    .unwrap();
    let id = start(&engine, &format!("{}/master.m3u8", fixture.origin)).await;
    assert_eq!(
        settled(&engine, &id).await,
        "completed",
        "{:?}",
        engine.snapshot()
    );
    completed_task(&engine, &id);
    assert_media(&engine.completed_path(&id).unwrap());
    engine.shutdown().await;
}

#[tokio::test]
async fn disconnected_mp4_cleans_partial_file_and_reparse_recovers() {
    let temporary = TempDir::new().unwrap();
    let bytes = sample(temporary.path());
    let fixture = Fixture::new(HashMap::from([(
        "/network.mp4".to_owned(),
        Body::Bytes(bytes.clone()),
    )]))
    .await;
    let folder = temporary.path().join("downloads");
    let engine = Engine::open_fixture(
        temporary.path().join("data"),
        folder.clone(),
        &fixture.origin,
    )
    .await
    .unwrap();
    let source = format!("{}/network.mp4", fixture.origin);
    let preview = engine.preview(&source).await.unwrap();
    fixture.set_route("/network.mp4", Body::Disconnect(bytes.clone()));
    let failed = engine
        .start(&preview.id, &preview.variants[0].id)
        .await
        .unwrap();
    assert_eq!(settled(&engine, &failed).await, "failed");
    let task = failed_task(&engine, &failed, DownloadError::Network);
    assert!(task.bytes_received > 0, "必须实际收到部分媒体后再断网");
    assert!(task.total_bytes.unwrap() > task.bytes_received);
    assert!(
        std::fs::read_dir(&folder).unwrap().next().is_none(),
        "断网失败应移除半成品和任务暂存目录"
    );

    fixture.set_route("/network.mp4", Body::UnknownLengthSlow(bytes));
    let recovered = start(&engine, &source).await;
    assert_ne!(failed, recovered, "重新解析应创建新任务");
    assert_eq!(settled(&engine, &recovered).await, "completed");
    assert_eq!(phase(&engine, &failed), "failed");
    assert!(
        completed_task(&engine, &recovered).total_bytes.is_none(),
        "未知长度来源恢复后仍不能编造总量"
    );
    assert_media(&engine.completed_path(&recovered).unwrap());
    engine.shutdown().await;
    assert_eq!(std::fs::read_dir(folder).unwrap().count(), 1);
}

#[tokio::test]
async fn expired_link_preserves_existing_file_and_fresh_source_recovers() {
    let temporary = TempDir::new().unwrap();
    let bytes = sample(temporary.path());
    let fixture = Fixture::new(HashMap::from([(
        "/signed.mp4".to_owned(),
        Body::Bytes(bytes.clone()),
    )]))
    .await;
    let data = temporary.path().join("data");
    let folder = temporary.path().join("downloads");
    let engine = Engine::open_fixture(data.clone(), folder.clone(), &fixture.origin)
        .await
        .unwrap();
    let existing = folder.join("signed.mp4");
    let original = b"already present user file";
    std::fs::write(&existing, original).unwrap();
    let expired_source = format!(
        "{}/signed.mp4?token=expired-private-signature",
        fixture.origin
    );
    let preview = engine.preview(&expired_source).await.unwrap();
    fixture.set_route("/signed.mp4", Body::Status(410));
    let failed = engine
        .start(&preview.id, &preview.variants[0].id)
        .await
        .unwrap();
    assert_eq!(settled(&engine, &failed).await, "failed");
    failed_task(&engine, &failed, DownloadError::SourceUnavailable);
    assert_eq!(std::fs::read(&existing).unwrap(), original);
    assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 1);
    assert_eq!(
        engine.preview(&expired_source).await.unwrap_err(),
        DownloadError::SourceUnavailable,
        "仍然过期的来源不能产生新的解析结果"
    );
    assert_eq!(engine.snapshot().tasks.len(), 1);

    fixture.set_route("/signed.mp4", Body::Bytes(bytes));
    let recovered = start(
        &engine,
        &format!(
            "{}/signed.mp4?token=renewed-private-signature",
            fixture.origin
        ),
    )
    .await;
    assert_ne!(recovered, failed);
    assert_eq!(settled(&engine, &recovered).await, "completed");
    let completed = engine.completed_path(&recovered).unwrap();
    completed_task(&engine, &recovered);
    assert_ne!(completed, existing, "恢复下载不能覆盖已有同名文件");
    assert_media(&completed);
    assert_eq!(std::fs::read(&existing).unwrap(), original);
    engine.shutdown().await;
    assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 2);
    let history = std::fs::read_to_string(data.join("history.json")).unwrap();
    assert!(!history.contains("private-signature"));
    assert!(!history.contains(&fixture.origin));
}

#[tokio::test]
async fn interrupted_hls_segment_retries_without_double_counting_bytes() {
    let temporary = TempDir::new().unwrap();
    let mut routes = separate_hls_routes(temporary.path());
    let expected_bytes: u64 = routes
        .iter()
        .filter(|(path, _)| !path.ends_with(".m3u8"))
        .map(|(_, body)| match body {
            Body::Bytes(bytes) => bytes.len() as u64,
            _ => unreachable!(),
        })
        .sum();
    let Body::Bytes(segment) = routes.remove("/video-000.m4s").unwrap() else {
        unreachable!()
    };
    let attempts = Arc::new(AtomicUsize::new(0));
    routes.insert(
        "/video-000.m4s".to_owned(),
        Body::DisconnectOnce(segment, attempts.clone()),
    );
    let fixture = Fixture::new(routes).await;
    let folder = temporary.path().join("downloads");
    let engine = Engine::open_fixture(
        temporary.path().join("data"),
        folder.clone(),
        &fixture.origin,
    )
    .await
    .unwrap();
    let id = start(&engine, &format!("{}/master.m3u8", fixture.origin)).await;
    assert_eq!(settled(&engine, &id).await, "completed");
    assert_eq!(attempts.load(Ordering::SeqCst), 2, "断流分片必须真实重试");
    let task = completed_task(&engine, &id);
    assert_eq!(
        task.bytes_received, expected_bytes,
        "失败分片的部分字节不能重复累计为有效下载量"
    );
    assert_media(&engine.completed_path(&id).unwrap());
    engine.shutdown().await;
    assert_eq!(std::fs::read_dir(folder).unwrap().count(), 1);
}

#[tokio::test]
async fn persistently_disconnected_hls_leaves_no_output_and_reparse_recovers() {
    let temporary = TempDir::new().unwrap();
    let mut routes = separate_hls_routes(temporary.path());
    let Body::Bytes(segment) = routes.remove("/video-000.m4s").unwrap() else {
        unreachable!()
    };
    routes.insert(
        "/video-000.m4s".to_owned(),
        Body::Disconnect(segment.clone()),
    );
    let fixture = Fixture::new(routes).await;
    let folder = temporary.path().join("downloads");
    let engine = Engine::open_fixture(
        temporary.path().join("data"),
        folder.clone(),
        &fixture.origin,
    )
    .await
    .unwrap();
    let source = format!("{}/master.m3u8", fixture.origin);
    let failed = start(&engine, &source).await;
    assert_eq!(settled(&engine, &failed).await, "failed");
    failed_task(&engine, &failed, DownloadError::Network);
    assert!(
        std::fs::read_dir(&folder).unwrap().next().is_none(),
        "HLS 分片失败后必须清理整批暂存资源，不能发布半成品"
    );

    fixture.set_route("/video-000.m4s", Body::Bytes(segment));
    let recovered = start(&engine, &source).await;
    assert_ne!(recovered, failed);
    assert_eq!(settled(&engine, &recovered).await, "completed");
    assert_eq!(phase(&engine, &failed), "failed");
    completed_task(&engine, &recovered);
    assert_media(&engine.completed_path(&recovered).unwrap());
    engine.shutdown().await;
    assert_eq!(std::fs::read_dir(folder).unwrap().count(), 1);
}

// 只能由创建独立小型磁盘映像的验收脚本启动，绝不在系统卷上填充。
#[cfg(target_os = "macos")]
#[tokio::test]
#[ignore = "需要验收脚本提供带 sentinel 的独立小容量挂载卷"]
async fn real_low_space_preflight_streaming_and_recovery() {
    use std::io::Write;
    use std::os::unix::fs::MetadataExt;

    const MIB: u64 = 1024 * 1024;
    const RESERVE: u64 = 200 * MIB;
    const MAX_FILL: u64 = 256 * MIB;

    fn fill_to(volume: &Path, path: &Path, target_free: u64) -> u64 {
        let mut filler = std::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(path)
            .unwrap();
        let block = vec![0xa5; MIB as usize];
        let mut written = 0_u64;
        loop {
            let free = fs4::available_space(volume).unwrap();
            if free <= target_free {
                break;
            }
            assert!(written < MAX_FILL, "独立卷填充不能超过 256 MiB");
            let length = (free - target_free).min(MIB).min(MAX_FILL - written);
            filler.write_all(&block[..length as usize]).unwrap();
            filler.sync_all().unwrap();
            written += length;
        }
        println!(
            "low-space fixture: filler={written}, available={}",
            fs4::available_space(volume).unwrap()
        );
        written
    }

    async fn released(volume: &Path) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while fs4::available_space(volume).unwrap() < RESERVE + 8 * MIB {
            assert!(Instant::now() < deadline, "释放填充文件后卷空间未恢复");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    let supplied = std::env::var_os("MEDIA_ACCEPTANCE_LOW_SPACE_DIR")
        .expect("仅通过独立磁盘映像验收脚本运行本测试");
    let volume = std::fs::canonicalize(supplied).unwrap();
    assert_eq!(
        std::fs::read(volume.join(".media-acceptance-volume")).unwrap(),
        b"media-low-space-v1\n",
        "必须有本测试专属的卷根 sentinel"
    );
    let volume_device = volume.metadata().unwrap().dev();
    assert_ne!(
        volume_device,
        volume.parent().unwrap().metadata().unwrap().dev(),
        "环境变量必须指向独立挂载卷根目录"
    );
    for system_path in [
        PathBuf::from("/"),
        std::env::temp_dir(),
        std::env::current_dir().unwrap(),
    ] {
        assert_ne!(
            volume_device,
            system_path.metadata().unwrap().dev(),
            "禁止填充系统盘、临时目录所在盘或代码库所在盘"
        );
    }
    assert!(fs4::total_space(&volume).unwrap() <= 512 * MIB);
    let initial_free = fs4::available_space(&volume).unwrap();
    assert!(
        (RESERVE + 8 * MIB..=512 * MIB).contains(&initial_free),
        "验收卷初始余量必须在 208–512 MiB，实际 {initial_free}"
    );
    println!("low-space fixture: initial available={initial_free}");
    let owned = tempfile::Builder::new()
        .prefix("media-low-space-")
        .tempdir_in(&volume)
        .unwrap();
    let temporary = TempDir::new().unwrap();
    let bytes = sample(temporary.path());
    let fixture = Fixture::new(HashMap::from([(
        "/disk.mp4".to_owned(),
        Body::Bytes(bytes.clone()),
    )]))
    .await;
    let folder = owned.path().join("downloads");
    let filler = owned.path().join("space-fill.bin");
    let engine = Engine::open_fixture(
        temporary.path().join("data"),
        folder.clone(),
        &fixture.origin,
    )
    .await
    .unwrap();
    let existing = folder.join("disk.mp4");
    let original = b"existing file must survive low-space failure";
    std::fs::write(&existing, original).unwrap();
    let source = format!("{}/disk.mp4", fixture.origin);
    let prepared = engine.preview(&source).await.unwrap();

    assert!(fill_to(&volume, &filler, RESERVE - MIB) <= MAX_FILL);
    assert!(fs4::available_space(&volume).unwrap() < RESERVE);
    assert_eq!(
        engine
            .start(&prepared.id, &prepared.variants[0].id)
            .await
            .unwrap_err(),
        DownloadError::NoSpace
    );
    assert!(engine.snapshot().tasks.is_empty(), "预检失败不能登记任务");
    assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 1);
    assert_eq!(std::fs::read(&existing).unwrap(), original);
    std::fs::remove_file(&filler).unwrap();
    released(&volume).await;

    // 合法 ISO-BMFF free box 增大响应，不改变两秒音视频内容。
    let mut padded = bytes;
    let padding = 256 * 1024_u32;
    padded.extend_from_slice(&(padding + 8).to_be_bytes());
    padded.extend_from_slice(b"free");
    padded.resize(padded.len() + padding as usize, 0);
    let full_size = padded.len() as u64;
    fixture.set_route("/disk.mp4", Body::UnknownLengthSlow(padded));
    let prepared = engine.preview(&source).await.unwrap();
    assert!(fill_to(&volume, &filler, RESERVE + 64 * 1024) <= MAX_FILL);
    let streaming_free = fs4::available_space(&volume).unwrap();
    assert!(
        (RESERVE + 16 * 1024..=RESERVE + 64 * 1024).contains(&streaming_free),
        "流式写入前必须仍有少量高于保留线的可用空间，实际 {streaming_free}"
    );
    let failed = engine
        .start(&prepared.id, &prepared.variants[0].id)
        .await
        .unwrap();
    assert_eq!(settled(&engine, &failed).await, "failed");
    let task = failed_task(&engine, &failed, DownloadError::NoSpace);
    assert!(task.total_bytes.is_none(), "必须覆盖未知 Content-Length");
    assert!(
        task.bytes_received > 0 && task.bytes_received < full_size,
        "必须实际写入部分媒体后因余量不足停止"
    );
    println!(
        "low-space fixture: streaming received={}, source={full_size}",
        task.bytes_received
    );
    assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 1);
    assert_eq!(std::fs::read(&existing).unwrap(), original);
    assert!(fs4::available_space(&volume).unwrap() >= RESERVE);

    std::fs::remove_file(&filler).unwrap();
    released(&volume).await;
    let recovered = start(&engine, &source).await;
    assert_ne!(recovered, failed);
    assert_eq!(settled(&engine, &recovered).await, "completed");
    let completed = engine.completed_path(&recovered).unwrap();
    let task = completed_task(&engine, &recovered);
    assert!(
        task.bytes_received > task.file_size.unwrap(),
        "256 KiB free box 只计入来源接收量，不能被改写成成品尺寸"
    );
    assert_ne!(completed, existing);
    assert_media(&completed);
    assert_eq!(std::fs::read(&existing).unwrap(), original);
    engine.shutdown().await;
    assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 2);
    println!("low-space fixture: preflight, streaming guard and recovery passed");
}

#[tokio::test]
async fn fixture_exception_cannot_escape_origin_and_live_is_rejected() {
    let temporary = TempDir::new().unwrap();
    let outside = Fixture::new(HashMap::from([(
        "/private.mp4".to_owned(),
        Body::Bytes(vec![0; 32]),
    )]))
    .await;
    let live =
        b"#EXTM3U\n#EXT-X-TARGETDURATION:5\n#EXT-X-MEDIA-SEQUENCE:10\n#EXTINF:5,\nsegment.ts\n";
    let fixture = Fixture::new(HashMap::from([
        (
            "/redirect.mp4".to_owned(),
            Body::Redirect(format!("{}/private.mp4", outside.origin)),
        ),
        ("/live.m3u8".to_owned(), Body::Bytes(live.to_vec())),
    ]))
    .await;
    let engine = Engine::open_fixture(
        temporary.path().join("data"),
        temporary.path().join("downloads"),
        &fixture.origin,
    )
    .await
    .unwrap();
    assert!(
        engine
            .preview(&format!("{}/redirect.mp4", fixture.origin))
            .await
            .is_err()
    );
    assert_eq!(
        outside.requests.load(Ordering::SeqCst),
        0,
        "重定向必须在请求另一个私网来源之前拒绝"
    );
    assert!(
        engine
            .preview(&format!("{}/live.m3u8", fixture.origin))
            .await
            .is_err(),
        "没有结束标记的直播清单必须拒绝"
    );
    engine.shutdown().await;
    let production = Engine::open(
        temporary.path().join("production-data"),
        temporary.path().join("production-downloads"),
    )
    .await
    .unwrap();
    assert!(
        production
            .preview(&format!("{}/live.m3u8", fixture.origin))
            .await
            .is_err(),
        "生产默认不能因测试功能被编译就允许回环"
    );
    production.shutdown().await;
}

#[tokio::test]
async fn live_engine_is_not_bypassed_by_bounded_reopen() {
    let temporary = TempDir::new().unwrap();
    let fixture = Fixture::new(HashMap::new()).await;
    let data = temporary.path().join("data");
    let folder = temporary.path().join("downloads");
    let owner = Engine::open_fixture(data.clone(), folder.clone(), &fixture.origin)
        .await
        .unwrap();
    let history = std::fs::read(data.join("history.json")).unwrap();
    assert!(matches!(
        Engine::open_fixture(data.clone(), folder.clone(), &fixture.origin).await,
        Err(DownloadError::Busy)
    ));
    assert!(matches!(
        reopen_fixture_after_drop(&data, &folder, &fixture.origin).await,
        Err(DownloadError::Busy)
    ));
    assert_eq!(
        std::fs::read(data.join("history.json")).unwrap(),
        history,
        "另一真实实例持锁时，等待恢复也不能修改历史"
    );
    owner.shutdown().await;
    drop(owner);
    let restored = reopen_fixture_after_drop(&data, &folder, &fixture.origin)
        .await
        .unwrap();
    restored.shutdown().await;
}

#[tokio::test]
async fn cancellation_waits_for_task_to_stop_and_persists() {
    let temporary = TempDir::new().unwrap();
    let bytes = sample(temporary.path());
    let fixture = Fixture::new(HashMap::from([("/slow.mp4".to_owned(), Body::Slow(bytes))])).await;
    let data = temporary.path().join("data");
    let folder = temporary.path().join("downloads");
    let engine = Engine::open_fixture(data.clone(), folder.clone(), &fixture.origin)
        .await
        .unwrap();
    let id = start(&engine, &format!("{}/slow.mp4", fixture.origin)).await;
    engine.cancel(&id).await.unwrap();
    assert_eq!(phase(&engine, &id), "cancelled");
    assert!(engine.completed_path(&id).is_err());
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        phase(&engine, &id),
        "cancelled",
        "取消回执后迟到任务不能变成成功"
    );
    engine.shutdown().await;
    drop(engine);
    let restored = reopen_fixture_after_drop(&data, &folder, &fixture.origin)
        .await
        .unwrap();
    assert_eq!(phase(&restored, &id), "cancelled");
    restored.shutdown().await;
}

// 子进程必须被强制结束，才能覆盖正常 shutdown 无法代表的崩溃恢复。
#[tokio::test]
async fn killed_process_recovers_active_task_as_interrupted() {
    let temporary = TempDir::new().unwrap();
    let bytes = sample(temporary.path());
    let fixture = Fixture::new(HashMap::from([("/slow.mp4".to_owned(), Body::Slow(bytes))])).await;
    let data = temporary.path().join("data");
    let folder = temporary.path().join("downloads");
    let marker = temporary.path().join("worker-started");
    let mut worker = Command::new(std::env::current_exe().unwrap())
        .args(["--ignored", "--exact", "crash_worker"])
        .env("MEDIA_ACCEPTANCE_CRASH_DATA", &data)
        .env("MEDIA_ACCEPTANCE_CRASH_OUTPUT", &folder)
        .env("MEDIA_ACCEPTANCE_CRASH_MARKER", &marker)
        .env("MEDIA_ACCEPTANCE_CRASH_ORIGIN", &fixture.origin)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !marker.is_file() {
        assert!(worker.try_wait().unwrap().is_none(), "验收子进程意外退出");
        if Instant::now() >= deadline {
            let _ = worker.kill();
            let _ = worker.wait();
            panic!("验收子进程未进入活动下载阶段");
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let id = std::fs::read_to_string(marker).unwrap();
    worker.kill().unwrap();
    worker.wait().unwrap();
    let restored = Engine::open_fixture(data, folder.clone(), &fixture.origin)
        .await
        .unwrap();
    assert_eq!(phase(&restored, &id), "interrupted");
    assert!(restored.completed_path(&id).is_err());
    assert!(
        std::fs::read_dir(folder).unwrap().next().is_none(),
        "崩溃留下的任务暂存应清理，且不产生未校验的成品"
    );
    restored.shutdown().await;
}

#[test]
#[ignore = "仅由崩溃恢复验收父进程启动"]
fn crash_worker() {
    let Some(data) = std::env::var_os("MEDIA_ACCEPTANCE_CRASH_DATA") else {
        return;
    };
    let folder = std::env::var_os("MEDIA_ACCEPTANCE_CRASH_OUTPUT").unwrap();
    let marker = std::env::var_os("MEDIA_ACCEPTANCE_CRASH_MARKER").unwrap();
    let origin = std::env::var("MEDIA_ACCEPTANCE_CRASH_ORIGIN").unwrap();
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            let engine = Engine::open_fixture(data.into(), folder.into(), &origin)
                .await
                .unwrap();
            let id = start(&engine, &format!("{origin}/slow.mp4")).await;
            while phase(&engine, &id) == "queued" {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            assert_eq!(phase(&engine, &id), "downloading");
            // 父进程看到标记就会结束子进程；先写完整内容再原子发布，避免读到空 ID。
            let marker = PathBuf::from(marker);
            let pending = marker.with_extension("pending");
            std::fs::write(&pending, id).unwrap();
            std::fs::rename(pending, marker).unwrap();
            std::future::pending::<()>().await;
        });
}
