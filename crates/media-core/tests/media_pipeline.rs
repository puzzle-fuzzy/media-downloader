#![cfg(feature = "test-fixtures")]

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use std::time::{Duration, Instant};

use media_core::Engine;
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

#[derive(Clone)]
enum Body {
    Bytes(Vec<u8>),
    Slow(Vec<u8>),
    Redirect(String),
}

struct Fixture {
    origin: String,
    requests: Arc<AtomicUsize>,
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
        let routes = Arc::new(routes);
        let task = tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let routes = routes.clone();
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
                    let Some(body) = routes.get(path) else {
                        let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await;
                        return;
                    };
                    if let Body::Redirect(location) = body {
                        let header = format!(
                            "HTTP/1.1 302 Found\r\nLocation: {location}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                        );
                        let _ = stream.write_all(header.as_bytes()).await;
                        return;
                    }
                    let (Body::Bytes(bytes) | Body::Slow(bytes)) = body else {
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
                    let header = format!(
                        "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nAccept-Ranges: bytes\r\n{extra}Connection: close\r\n\r\n",
                        payload.len()
                    );
                    if stream.write_all(header.as_bytes()).await.is_err() || head {
                        return;
                    }
                    if matches!(body, Body::Slow(_)) {
                        for chunk in payload.chunks(128) {
                            if stream.write_all(chunk).await.is_err() {
                                return;
                            }
                            tokio::time::sleep(Duration::from_millis(40)).await;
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
            task,
        }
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
    let restored = Engine::open_fixture(data, folder, &fixture.origin)
        .await
        .unwrap();
    assert_eq!(phase(&restored, &first), "completed");
    assert_eq!(restored.completed_path(&first).unwrap(), first_path);
    restored.shutdown().await;
}

#[tokio::test]
async fn real_hls_master_merges_separate_audio_and_video() {
    let temporary = TempDir::new().unwrap();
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
        temporary.path(),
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
        temporary.path(),
    );
    let master = b"#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"audio\",NAME=\"Audio\",DEFAULT=YES,AUTOSELECT=YES,URI=\"audio.m3u8\"\n#EXT-X-STREAM-INF:BANDWIDTH=200000,RESOLUTION=160x90,AUDIO=\"audio\"\nvideo.m3u8\n";
    let mut routes = HashMap::from([("/master.m3u8".to_owned(), Body::Bytes(master.to_vec()))]);
    for entry in std::fs::read_dir(temporary.path()).unwrap() {
        let path = entry.unwrap().path();
        if path.is_file() {
            routes.insert(
                format!("/{}", path.file_name().unwrap().to_str().unwrap()),
                Body::Bytes(std::fs::read(path).unwrap()),
            );
        }
    }
    let fixture = Fixture::new(routes).await;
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
    assert_media(&engine.completed_path(&id).unwrap());
    engine.shutdown().await;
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
    let restored = Engine::open_fixture(data, folder, &fixture.origin)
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
            std::fs::write(marker, id).unwrap();
            std::future::pending::<()>().await;
        });
}
