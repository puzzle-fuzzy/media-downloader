//! 隔离验收入口：仅 test-fixtures 编译，所有数据与媒体均为本次合成内容。
use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use media_core::Engine;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

struct Reply {
    status: &'static str,
    kind: &'static str,
    bytes: Vec<u8>,
    extra: String,
}

impl Reply {
    fn json(value: Value) -> Self {
        Self {
            status: "200 OK",
            kind: "application/json; charset=utf-8",
            bytes: serde_json::to_vec(&value).expect("JSON"),
            extra: String::new(),
        }
    }

    fn error(status: &'static str, message: &str) -> Self {
        Self {
            status,
            ..Self::json(json!({"error":message}))
        }
    }
}

fn ffmpeg(args: &[&str], folder: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let executable =
        std::env::var_os("MEDIA_DOWNLOADER_FFMPEG_PATH").unwrap_or_else(|| "ffmpeg".into());
    let output = Command::new(executable)
        .args(["-nostdin", "-hide_banner", "-loglevel", "error", "-y"])
        .args(args)
        .current_dir(folder)
        .output()?;
    if !output.status.success() {
        return Err("无法生成隔离验收媒体，请检查 FFmpeg 是否可用".into());
    }
    Ok(())
}

fn fixtures(folder: &Path) -> Result<HashMap<String, Vec<u8>>, Box<dyn std::error::Error>> {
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
    )?;
    ffmpeg(
        &[
            "-i",
            "sample.mp4",
            "-an",
            "-c:v",
            "copy",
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
    )?;
    ffmpeg(
        &[
            "-i",
            "sample.mp4",
            "-vn",
            "-c:a",
            "copy",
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
    )?;
    let mut files = HashMap::new();
    for entry in std::fs::read_dir(folder)? {
        let path = entry?.path();
        if path.is_file() {
            files.insert(
                format!(
                    "/fixture/{}",
                    path.file_name()
                        .and_then(|name| name.to_str())
                        .ok_or("样本文件名无效")?
                ),
                std::fs::read(path)?,
            );
        }
    }
    files.insert("/fixture/master.m3u8".into(), b"#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"audio\",NAME=\"Audio\",DEFAULT=YES,AUTOSELECT=YES,URI=\"audio.m3u8\"\n#EXT-X-STREAM-INF:BANDWIDTH=200000,RESOLUTION=160x90,AUDIO=\"audio\"\nvideo.m3u8\n".to_vec());
    files.insert(
        "/fixture/live.m3u8".into(),
        b"#EXTM3U\n#EXT-X-TARGETDURATION:5\n#EXTINF:5,\nvideo-000.ts\n".to_vec(),
    );
    // 合法 free box 扩大下载体积，测试未知总量写入时的低空间保护。
    let mut unbounded = files["/fixture/sample.mp4"].clone();
    let padding = 256 * 1024_u32;
    unbounded.extend_from_slice(&padding.to_be_bytes());
    unbounded.extend_from_slice(b"free");
    unbounded.resize(unbounded.len() + padding as usize - 8, 0);
    files.insert("/fixture/unbounded.mp4".into(), unbounded);
    Ok(files)
}

fn string<'a>(input: &'a Value, field: &str) -> Result<&'a str, &'static str> {
    input[field].as_str().ok_or("请求参数无效")
}

async fn api(engine: &Engine, command: &str, input: Value) -> Reply {
    let result: Result<Value, String> = match command {
        "get_snapshot" => Ok(serde_json::to_value(engine.snapshot()).expect("snapshot")),
        "preview_download" => match string(&input, "source") {
            Ok(source) => engine
                .preview(source)
                .await
                .map(|preview| serde_json::to_value(preview).expect("preview"))
                .map_err(|error| error.to_string()),
            Err(error) => Err(error.into()),
        },
        "start_download" => match (string(&input, "previewId"), string(&input, "variantId")) {
            (Ok(preview), Ok(variant)) => engine
                .start(preview, variant)
                .await
                .map(Value::String)
                .map_err(|error| error.to_string()),
            _ => Err("请求参数无效".into()),
        },
        "cancel_download" => match string(&input, "taskId") {
            Ok(id) => engine
                .cancel(id)
                .await
                .map(|()| Value::Null)
                .map_err(|error| error.to_string()),
            Err(error) => Err(error.into()),
        },
        "choose_folder" | "open_file" | "reveal_file" => {
            Err("此隔离网页验收入口不执行系统操作，请在桌面应用中验证。".into())
        }
        _ => return Reply::error("404 Not Found", "没有此验收命令"),
    };
    match result {
        Ok(value) => Reply::json(value),
        Err(error) => Reply::error("400 Bad Request", &error),
    }
}

fn content_kind(path: &str) -> &'static str {
    if path.ends_with(".html") {
        "text/html; charset=utf-8"
    } else if path.ends_with(".js") {
        "text/javascript; charset=utf-8"
    } else if path.ends_with(".css") {
        "text/css; charset=utf-8"
    } else if path.ends_with(".svg") {
        "image/svg+xml"
    } else if path.ends_with(".m3u8") {
        "application/vnd.apple.mpegurl"
    } else if path.ends_with(".mp4") {
        "video/mp4"
    } else if path.ends_with(".ts") {
        "video/mp2t"
    } else {
        "application/octet-stream"
    }
}

async fn connection(
    mut stream: TcpStream,
    engine: Engine,
    origin: Arc<String>,
    files: Arc<HashMap<String, Vec<u8>>>,
    web: Arc<PathBuf>,
) {
    let mut received = Vec::new();
    let mut buffer = [0; 4096];
    let header_end = loop {
        if let Some(index) = received.windows(4).position(|part| part == b"\r\n\r\n") {
            break index + 4;
        }
        if received.len() > 16_384 {
            return;
        }
        let Ok(count) = stream.read(&mut buffer).await else {
            return;
        };
        if count == 0 {
            return;
        }
        received.extend_from_slice(&buffer[..count]);
    };
    let headers = String::from_utf8_lossy(&received[..header_end]).to_string();
    let first = headers.lines().next().unwrap_or_default();
    let mut parts = first.split_whitespace();
    let method = parts.next().unwrap_or_default();
    let target = parts.next().unwrap_or_default();
    let path = target.split('?').next().unwrap_or(target);
    let header = |name: &str| {
        headers.lines().find_map(|line| {
            let (key, value) = line.split_once(':')?;
            key.eq_ignore_ascii_case(name).then_some(value.trim())
        })
    };
    let body_length = header("content-length")
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(0);
    if body_length > 64 * 1024 {
        return;
    }
    while received.len() < header_end + body_length {
        let Ok(count) = stream.read(&mut buffer).await else {
            return;
        };
        if count == 0 {
            return;
        }
        received.extend_from_slice(&buffer[..count]);
    }
    let mut response = if let Some(command) = path.strip_prefix("/api/") {
        if method != "POST" {
            Reply::error("405 Method Not Allowed", "验收命令只接受 POST")
        } else if header("origin") != Some(origin.as_str())
            || header("content-type").is_none_or(|kind| !kind.starts_with("application/json"))
        {
            Reply::error("403 Forbidden", "验收命令只接受本机同源网页")
        } else {
            match serde_json::from_slice(&received[header_end..header_end + body_length]) {
                Ok(input) => api(&engine, command, input).await,
                Err(_) => Reply::error("400 Bad Request", "JSON 请求无效"),
            }
        }
    } else if !matches!(method, "GET" | "HEAD") {
        Reply::error("405 Method Not Allowed", "只读静态资源")
    } else if let Some(bytes) = files.get(path) {
        Reply {
            status: "200 OK",
            kind: content_kind(path),
            bytes: bytes.clone(),
            extra: "Accept-Ranges: bytes\r\n".into(),
        }
    } else {
        let relative = if path == "/" {
            "index.html"
        } else {
            path.trim_start_matches('/')
        };
        if relative.contains('%')
            || relative.contains('\\')
            || !Path::new(relative)
                .components()
                .all(|component| matches!(component, Component::Normal(_)))
        {
            Reply::error("404 Not Found", "页面不存在")
        } else {
            match tokio::fs::read(web.join(relative)).await {
                Ok(bytes) => Reply {
                    status: "200 OK",
                    kind: content_kind(relative),
                    bytes,
                    extra: String::new(),
                },
                Err(_) => Reply::error("404 Not Found", "页面不存在，请先构建网页"),
            }
        }
    };
    if response.status == "200 OK"
        && path.starts_with("/fixture/")
        && let Some((start, end)) = header("range")
            .and_then(|value| value.strip_prefix("bytes="))
            .and_then(|value| value.split_once('-'))
        && let Ok(start) = start.parse::<usize>()
    {
        let total = response.bytes.len();
        let end = end
            .parse::<usize>()
            .unwrap_or(total.saturating_sub(1))
            .min(total.saturating_sub(1));
        if start < total && start <= end {
            response.bytes = response.bytes[start..=end].to_vec();
            response.status = "206 Partial Content";
            response
                .extra
                .push_str(&format!("Content-Range: bytes {start}-{end}/{total}\r\n"));
        }
    }
    let unbounded = path == "/fixture/unbounded.mp4" && response.status == "200 OK";
    let length = if unbounded {
        String::new()
    } else {
        format!("Content-Length: {}\r\n", response.bytes.len())
    };
    let headers = format!(
        "HTTP/1.1 {}\r\nContent-Type: {}\r\n{length}Cache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\n{}Connection: close\r\n\r\n",
        response.status, response.kind, response.extra
    );
    if stream.write_all(headers.as_bytes()).await.is_ok() && method != "HEAD" {
        if unbounded {
            for chunk in response.bytes.chunks(512) {
                if stream.write_all(chunk).await.is_err() {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        } else {
            let _ = stream.write_all(&response.bytes).await;
        }
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let temporary = TempDir::new()?;
    let sample_dir = temporary.path().join("samples");
    std::fs::create_dir(&sample_dir)?;
    let files = Arc::new(fixtures(&sample_dir)?);
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let origin = Arc::new(format!("http://{}", listener.local_addr()?));
    let engine = Engine::open_fixture(
        temporary.path().join("data"),
        temporary.path().join("downloads"),
        &origin,
    )
    .await?;
    let web = Arc::new(
        std::env::var_os("MEDIA_DOWNLOADER_ACCEPTANCE_WEB_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../web/acceptance-dist")
            }),
    );
    println!("隔离媒体验收：{origin}");
    println!("合成 MP4：{origin}/fixture/sample.mp4");
    println!("独立音轨 HLS：{origin}/fixture/master.m3u8");
    println!("拒绝直播样本：{origin}/fixture/live.m3u8");
    if let Some(path) = std::env::var_os("MEDIA_DOWNLOADER_ACCEPTANCE_INFO_PATH") {
        std::fs::write(
            path,
            serde_json::to_vec(&json!({"origin": origin.as_str()}))?,
        )?;
    }
    println!("数据仅保存在临时目录；Ctrl+C 退出并清理。");
    loop {
        tokio::select! {
            accepted = listener.accept() => {
                let (stream, _) = accepted?;
                tokio::spawn(connection(stream, engine.clone(), origin.clone(), files.clone(), web.clone()));
            }
            _ = tokio::signal::ctrl_c() => break,
        }
    }
    engine.shutdown().await;
    Ok(())
}
