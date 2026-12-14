//! 合成平台 API → Engine → 真实 FFmpeg → 历史的完整回归，不访问公网平台。
use super::*;
use serde_json::json;
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

struct Fixture {
    origin: String,
    requests: Arc<Mutex<Vec<String>>>,
    task: JoinHandle<()>,
}

struct Sample {
    combined: Vec<u8>,
    video: Vec<u8>,
    audio: Vec<u8>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Fixture {
    async fn new(media: Sample, slow: bool) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let requests = Arc::new(Mutex::new(Vec::new()));
        let log = requests.clone();
        let task = tokio::spawn(async move {
            let media = Arc::new(media);
            while let Ok((mut stream, _)) = listener.accept().await {
                let media = media.clone();
                let log = log.clone();
                tokio::spawn(async move {
                    let mut request = Vec::new();
                    let mut buffer = [0; 4096];
                    while !request.windows(4).any(|p| p == b"\r\n\r\n") {
                        let Ok(n) = stream.read(&mut buffer).await else {
                            return;
                        };
                        if n == 0 || request.len() > 16_384 {
                            return;
                        }
                        request.extend_from_slice(&buffer[..n]);
                    }
                    let request = String::from_utf8(request).unwrap();
                    log.lock().unwrap().push(request.clone());
                    let target = request.split_whitespace().nth(1).unwrap();
                    let path = target.split('?').next().unwrap();
                    let mut status = "200 OK";
                    let mut extra = String::new();
                    let body = match path {
                        "/video/BV17x411w7KC" => b"<html>synthetic video page</html>".to_vec(),
                        "/b-short" => { status="302 Found"; extra="Location: https://www.bilibili.com/video/BV17x411w7KC?p=2\r\n".into(); Vec::new() },
                        "/d-short" => { status="302 Found"; extra="Location: https://www.iesdouyin.com/share/video/12345/\r\n".into(); Vec::new() },
                        "/escape" => { status="302 Found"; extra="Location: http://127.0.0.2/private\r\n".into(); Vec::new() },
                        "/x/web-interface/view" => serde_json::to_vec(&json!({"code":0,"data":{"title":"合成B站样本","pages":[{"cid":1,"duration":2,"part":"第一段"},{"cid":2,"duration":2,"part":"第二段"}]}})).unwrap(),
                        "/x/player/playurl" => serde_json::to_vec(&json!({"code":0,"data":crate::platforms::tests::dash()})).unwrap(),
                        "/share/video/12345/" => {
                            if request.to_ascii_lowercase().contains("cookie: ttwid=fixture-guest") {
                                crate::platforms::tests::router("12345", "https://media.example.test/sample.mp4?token=fixture-secret").into_bytes()
                            } else { b"<html>guest initialization required</html>".to_vec() }
                        },
                        "/ttwid/union/register/" => { extra="Set-Cookie: ttwid=fixture-guest; Secure; HttpOnly\r\n".into(); b"{}".to_vec() },
                        "/sample.mp4" | "/partial.mp4" => media.combined.clone(),
                        "/video.mp4" => media.video.clone(),
                        "/audio.mp4" => media.audio.clone(),
                        _ => { status="404 Not Found"; Vec::new() },
                    };
                    let header = format!(
                        "HTTP/1.1 {status}\r\nContent-Length: {}\r\n{extra}Connection: close\r\n\r\n",
                        body.len()
                    );
                    if stream.write_all(header.as_bytes()).await.is_err() {
                        return;
                    }
                    if path == "/partial.mp4" {
                        let _ = stream.write_all(&body[..128]).await;
                        return;
                    }
                    if slow && path.ends_with(".mp4") {
                        for chunk in body.chunks(128) {
                            if stream.write_all(chunk).await.is_err() {
                                return;
                            }
                            tokio::time::sleep(Duration::from_millis(30)).await;
                        }
                    } else {
                        let _ = stream.write_all(&body).await;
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

fn sample(folder: &Path) -> Sample {
    let tools = MediaTools::discover();
    assert!(tools.available());
    let command =
        std::env::var_os("MEDIA_DOWNLOADER_FFMPEG_PATH").unwrap_or_else(|| "ffmpeg".into());
    let status = std::process::Command::new(&command)
        .args([
            "-nostdin",
            "-v",
            "error",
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
            "-c:a",
            "aac",
            "-movflags",
            "+faststart",
            "-y",
        ])
        .arg(folder.join("sample.mp4"))
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .unwrap();
    assert!(status.success(), "生成合成媒体失败");
    for (map, name) in [("0:v:0", "video.mp4"), ("0:a:0", "audio.mp4")] {
        let status = std::process::Command::new(&command)
            .args(["-nostdin", "-v", "error", "-y", "-i"])
            .arg(folder.join("sample.mp4"))
            .args(["-map", map, "-c", "copy"])
            .arg(folder.join(name))
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .unwrap();
        assert!(status.success());
    }
    Sample {
        combined: std::fs::read(folder.join("sample.mp4")).unwrap(),
        video: std::fs::read(folder.join("video.mp4")).unwrap(),
        audio: std::fs::read(folder.join("audio.mp4")).unwrap(),
    }
}

async fn finished(engine: &Engine, id: &str) -> Task {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let task = engine
            .snapshot()
            .tasks
            .into_iter()
            .find(|t| t.id == id)
            .unwrap();
        if !task.phase.active() {
            return task;
        }
        assert!(Instant::now() < deadline, "任务超时");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn assert_saved_sample(engine: &Engine, task: &Task) {
    let path = engine.completed_path(&task.id).unwrap();
    let metadata = std::fs::metadata(&path).unwrap();
    assert!(metadata.is_file());
    assert!(metadata.len() > 0);
    assert_eq!(task.file_size, Some(metadata.len()));

    let program =
        std::env::var_os("MEDIA_DOWNLOADER_FFPROBE_PATH").unwrap_or_else(|| "ffprobe".into());
    let mut command = tokio::process::Command::new(program);
    command
        .args([
            "-v",
            "error",
            "-protocol_whitelist",
            "file",
            "-f",
            "mov",
            "-show_entries",
            "format=duration:stream=codec_type,codec_name,width,height,sample_rate,channels",
            "-of",
            "json",
        ])
        .arg(&path)
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    let output = tokio::time::timeout(Duration::from_secs(30), command.output())
        .await
        .expect("合成成品轨道检查超时")
        .unwrap();
    assert!(output.status.success(), "合成成品轨道检查失败");
    let probe: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let streams = probe["streams"].as_array().unwrap();
    assert_eq!(streams.len(), 2, "合成成品应各有一条视频和音轨");
    assert!(streams.iter().any(|stream| {
        stream["codec_type"] == "video" && stream["width"] == 160 && stream["height"] == 90
    }));
    assert!(streams.iter().any(|stream| {
        stream["codec_type"] == "audio"
            && stream["codec_name"] == "aac"
            && stream["sample_rate"] == "22050"
            && stream["channels"] == 1
    }));
    let duration = probe["format"]["duration"]
        .as_str()
        .unwrap()
        .parse::<f64>()
        .unwrap();
    assert!(duration.is_finite() && (duration - 2.0).abs() < 0.25);
    assert!(
        task.duration_seconds
            .is_some_and(|recorded| (recorded - duration).abs() < 0.001)
    );
}

#[tokio::test]
async fn platform_links_download_merge_and_keep_sources_out_of_history() {
    let temp = TempDir::new().unwrap();
    let fixture = Fixture::new(sample(temp.path()), false).await;
    let data = temp.path().join("data");
    let engine = Engine::open_inner(
        data.clone(),
        temp.path().join("output"),
        Network::platform_test(&fixture.origin),
    )
    .await
    .unwrap();
    for source in [
        "https://b23.tv/b-short",
        "分享 https://v.douyin.com/d-short",
        "https://www.douyin.com/jingxuan?modal_id=12345",
    ] {
        let preview = engine.preview(source).await.unwrap();
        let id = engine
            .start(&preview.id, &preview.variants[0].id)
            .await
            .unwrap();
        let task = finished(&engine, &id).await;
        assert_eq!(task.phase, Phase::Completed, "{:?}", task.error);
        assert!(task.bytes_received > 0);
        assert!(task.duration_seconds.is_some_and(|v| (v - 2.0).abs() < 0.5));
        assert_saved_sample(&engine, &task).await;
        let path = engine.completed_path(&id).unwrap();
        engine
            .inner
            .tools
            .verify(&path, &CancellationToken::new())
            .await
            .unwrap();
    }
    let requests = fixture.requests.lock().unwrap().clone();
    assert!(requests.iter().any(|r| r.contains("cid=2")));
    assert!(requests.iter().any(|r| r.contains("ttwid=fixture-guest")));
    for request in requests
        .iter()
        .filter(|r| r.lines().next().is_some_and(|l| l.contains(".mp4")))
    {
        assert!(!request.to_ascii_lowercase().contains("cookie:"));
        assert!(request.to_ascii_lowercase().contains("referer:"));
    }
    let history = std::fs::read_to_string(data.join("history.json")).unwrap();
    for secret in ["https://", "fixture-secret", "fixture-guest", "token="] {
        assert!(!history.contains(secret));
    }
    engine.shutdown().await;
}

#[tokio::test]
async fn platform_cancellation_and_private_redirects_are_enforced() {
    let temp = TempDir::new().unwrap();
    let fixture = Fixture::new(sample(temp.path()), true).await;
    let output = temp.path().join("output");
    let engine = Engine::open_inner(
        temp.path().join("data"),
        output.clone(),
        Network::platform_test(&fixture.origin),
    )
    .await
    .unwrap();
    assert!(matches!(
        engine.preview("https://b23.tv/escape").await,
        Err(DownloadError::InvalidSource)
    ));
    let preview = engine
        .preview("https://www.bilibili.com/video/av123?p=2")
        .await
        .unwrap();
    let id = engine
        .start(&preview.id, &preview.variants[0].id)
        .await
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while engine.snapshot().tasks[0].bytes_received == 0 {
        assert!(Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    engine.cancel(&id).await.unwrap();
    assert_eq!(finished(&engine, &id).await.phase, Phase::Cancelled);
    engine.shutdown().await;
    assert_eq!(std::fs::read_dir(output).unwrap().count(), 0);
}

#[tokio::test]
async fn audio_download_cannot_exceed_the_remaining_media_budget() {
    let fixture = Fixture::new(
        Sample {
            combined: vec![0; 32],
            video: vec![0; 32],
            audio: vec![0; 32],
        },
        false,
    )
    .await;
    let temp = TempDir::new().unwrap();
    let network = Network::platform_test(&fixture.origin);
    let result = network
        .download_with_limit(
            &Url::parse("https://media.example.test/audio.mp4").unwrap(),
            &HeaderMap::new(),
            16,
            &temp.path().join("audio"),
            &CancellationToken::new(),
            &|_, _| {},
        )
        .await;
    assert_eq!(result, Err(DownloadError::Limit));
    assert!(!temp.path().join("audio").exists());
}

#[tokio::test]
async fn media_fallback_restarts_cleanly_after_a_partial_transfer() {
    let temp = TempDir::new().unwrap();
    let media = sample(temp.path());
    let expected_bytes = media.combined.len() as u64;
    let fixture = Fixture::new(media, false).await;
    let engine = Engine::open_inner(
        temp.path().join("data"),
        temp.path().join("output"),
        Network::platform_test(&fixture.origin),
    )
    .await
    .unwrap();
    let view = VariantView {
        id: "test".into(),
        label: "测试".into(),
        width: None,
        height: None,
        bandwidth: None,
    };
    let media = Media {
        video: Url::parse("https://media.example.test/partial.mp4").unwrap(),
        video_backups: vec![Url::parse("https://media.example.test/sample.mp4").unwrap()],
        audio: None,
        headers: HeaderMap::new(),
    };
    let preview = engine
        .prepare(
            "合成备用线路".into(),
            Some(2.0),
            vec![view],
            HashMap::from([("test".into(), Source::Video(Box::new(media)))]),
        )
        .unwrap();
    let id = engine.start(&preview.id, "test").await.unwrap();
    let task = finished(&engine, &id).await;
    assert_eq!(task.phase, Phase::Completed, "{:?}", task.error);
    assert_eq!(task.bytes_received, expected_bytes);
    assert_saved_sample(&engine, &task).await;
    let requests = fixture.requests.lock().unwrap().clone();
    assert!(requests.iter().any(|r| r.starts_with("GET /partial.mp4 ")));
    assert!(requests.iter().any(|r| r.starts_with("GET /sample.mp4 ")));
    engine.shutdown().await;
    let output = temp.path().join("output");
    let files = std::fs::read_dir(&output)
        .unwrap()
        .map(|entry| std::fs::canonicalize(entry.unwrap().path()).unwrap())
        .collect::<Vec<_>>();
    assert_eq!(files, vec![engine.completed_path(&id).unwrap()]);
}
