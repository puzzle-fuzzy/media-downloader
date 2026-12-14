//! 媒体程序只读取本任务本地文件；参数不经 shell，输出有界，退出时显式停止并等待。

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

use crate::{DownloadError, Result};

/// 只允许已知容器，不让伪装的视频触发 concat、播放清单或其他可引用外部文件的解封装器。
async fn container(path: &Path) -> Result<&'static str> {
    let mut file = tokio::fs::File::open(path)
        .await
        .map_err(|_| DownloadError::Storage)?;
    let mut prefix = [0; 12];
    file.read_exact(&mut prefix)
        .await
        .map_err(|_| DownloadError::InvalidMedia)?;
    if &prefix[..4] == b"\x1a\x45\xdf\xa3" {
        return Ok("matroska");
    }
    if matches!(
        &prefix[4..8],
        b"ftyp" | b"moov" | b"mdat" | b"wide" | b"free" | b"skip"
    ) {
        return Ok("mov");
    }
    Err(DownloadError::InvalidMedia)
}

#[derive(Debug, Clone)]
pub struct MediaTools {
    ffmpeg: Option<PathBuf>,
    ffprobe: Option<PathBuf>,
}

/// PATH 里找不到时再看这几个地方。
///
/// 从启动台、托盘或开机启动项起来的应用，拿不到用户在 shell 里设的 PATH：macOS 上
/// launchd 只给系统的那几个目录。而 Homebrew 和不少工具正是装在这些用户级或第三方的
/// 位置里——2026-11-26 在真机上就撞上了：终端里找得到 FFmpeg，装好的应用却说没找到。
fn usual_places(home: Option<PathBuf>) -> Vec<PathBuf> {
    let mut places = Vec::new();
    if let Some(home) = home {
        places.push(home.join(".local").join("bin"));
    }
    if cfg!(target_os = "macos") {
        places.push(PathBuf::from("/opt/homebrew/bin"));
        places.push(PathBuf::from("/usr/local/bin"));
    }
    places
}

/// 找一个媒体程序，按先后：指定的环境变量、本程序旁边、PATH、常见安装位置。
fn locate(
    name: &str,
    variable: Option<std::ffi::OsString>,
    beside_exe: Option<PathBuf>,
    path: Option<std::ffi::OsString>,
    usual: &[PathBuf],
) -> Option<PathBuf> {
    if let Some(path) = variable.map(PathBuf::from).filter(|path| path.is_file()) {
        return Some(path);
    }
    let filename = format!("{name}{}", std::env::consts::EXE_SUFFIX);
    if let Some(path) = beside_exe
        .map(|parent| parent.join(&filename))
        .filter(|path| path.is_file())
    {
        return Some(path);
    }
    path.and_then(|paths| {
        std::env::split_paths(&paths)
            .map(|path| path.join(&filename))
            .find(|path| path.is_file())
    })
    .or_else(|| {
        usual
            .iter()
            .map(|place| place.join(&filename))
            .find(|path| path.is_file())
    })
}

fn find(name: &str, variable: &str) -> Option<PathBuf> {
    locate(
        name,
        std::env::var_os(variable),
        std::env::current_exe()
            .ok()
            .and_then(|path| path.parent().map(ToOwned::to_owned)),
        std::env::var_os("PATH"),
        &usual_places(
            std::env::var_os("HOME")
                .or_else(|| std::env::var_os("USERPROFILE"))
                .map(PathBuf::from),
        ),
    )
}

impl MediaTools {
    pub fn discover() -> Self {
        Self {
            ffmpeg: find("ffmpeg", "MEDIA_DOWNLOADER_FFMPEG_PATH"),
            ffprobe: find("ffprobe", "MEDIA_DOWNLOADER_FFPROBE_PATH"),
        }
    }
    pub fn status(&self) -> crate::ToolStatus {
        crate::ToolStatus {
            ffmpeg: self.ffmpeg.is_some(),
            ffprobe: self.ffprobe.is_some(),
        }
    }

    pub fn available(&self) -> bool {
        self.ffmpeg.is_some() && self.ffprobe.is_some()
    }

    fn mux_command(
        &self,
        video: &Path,
        audio: Option<&Path>,
        hls: bool,
        output: &Path,
        format: &str,
        audio_format: Option<&str>,
    ) -> Result<Command> {
        let program = self
            .ffmpeg
            .as_ref()
            .ok_or(DownloadError::ToolsUnavailable)?;
        let directory = video.parent().ok_or(DownloadError::Storage)?;
        if output.parent() != Some(directory)
            || audio.is_some_and(|path| path.parent() != Some(directory))
        {
            return Err(DownloadError::Storage);
        }
        let mut command = Command::new(program);
        // Windows 规范路径的 \\?\ 前缀会被 HLS 当成 URL 根；固定工作目录并仅传本任务文件名。
        command.current_dir(directory);
        command.args([
            "-nostdin",
            "-v",
            "error",
            "-xerror",
            "-y",
            "-progress",
            "pipe:1",
            "-stats_period",
            "0.5",
        ]);
        command.args([
            "-protocol_whitelist",
            "file,crypto,pipe",
            "-err_detect",
            "explode",
        ]);
        if hls {
            command.args([
                "-allowed_extensions",
                "ALL",
                "-seg_format_options",
                "format_whitelist=mpegts,mov,aac",
            ]);
        } else {
            command.args(["-f", format]);
        }
        command
            .arg("-i")
            .arg(video.file_name().ok_or(DownloadError::Storage)?);
        if let Some(audio) = audio {
            command.args([
                "-protocol_whitelist",
                "file,crypto,pipe",
                "-err_detect",
                "explode",
            ]);
            if hls {
                command.args([
                    "-allowed_extensions",
                    "ALL",
                    "-seg_format_options",
                    "format_whitelist=mpegts,mov,aac",
                ]);
            } else {
                command.args(["-f", audio_format.ok_or(DownloadError::InvalidMedia)?]);
            }
            command
                .arg("-i")
                .arg(audio.file_name().ok_or(DownloadError::Storage)?);
        }
        command.args(["-map", "0:v:0"]);
        command.args(if audio.is_some() {
            ["-map", "1:a:0"]
        } else {
            ["-map", "0:a:0?"]
        });
        command
            .args([
                "-c",
                "copy",
                "-map_metadata",
                "-1",
                "-movflags",
                "+faststart",
                "-f",
                "mp4",
            ])
            .arg(output.file_name().ok_or(DownloadError::Storage)?);
        command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        #[cfg(windows)]
        command.creation_flags(0x0800_0000);
        Ok(command)
    }

    pub(crate) async fn mux(
        &self,
        video: &Path,
        audio: Option<&Path>,
        hls: bool,
        output: &Path,
        cancel: &CancellationToken,
        progress: &(dyn Fn(f64) + Sync),
    ) -> Result<()> {
        let format = if hls { "hls" } else { container(video).await? };
        let audio_format = if !hls {
            match audio {
                Some(path) => Some(container(path).await?),
                None => None,
            }
        } else {
            None
        };
        let mut command = self.mux_command(video, audio, hls, output, format, audio_format)?;
        let mut child = command
            .spawn()
            .map_err(|_| DownloadError::ToolsUnavailable)?;
        let stdout = child.stdout.take().ok_or(DownloadError::Processing)?;
        let read = async {
            let mut reader = BufReader::new(stdout.take(1024 * 1024)).lines();
            while let Some(line) = reader
                .next_line()
                .await
                .map_err(|_| DownloadError::Processing)?
            {
                if line.len() > 4096 {
                    return Err(DownloadError::Processing);
                }
                if let Some(value) = line
                    .strip_prefix("out_time_us=")
                    .and_then(|v| v.parse::<f64>().ok())
                    .filter(|v| v.is_finite() && *v >= 0.0)
                {
                    progress(value / 1_000_000.0);
                }
            }
            Ok(())
        };
        let result = tokio::select! {
            () = cancel.cancelled() => Err(DownloadError::Cancelled),
            result = tokio::time::timeout(Duration::from_mins(30),read) => result.unwrap_or(Err(DownloadError::Processing)),
        };
        if let Err(error) = result {
            let _ = child.kill().await;
            let _ = child.wait().await;
            return Err(error);
        }
        let status = tokio::select! {
            () = cancel.cancelled() => { let _ = child.kill().await; let _ = child.wait().await; return Err(DownloadError::Cancelled); },
            value = tokio::time::timeout(Duration::from_secs(30),child.wait()) => if let Ok(Ok(value)) = value { value } else { let _ = child.kill().await; let _ = child.wait().await; return Err(DownloadError::Processing); },
        };
        if !status.success() {
            return Err(DownloadError::Processing);
        }
        Ok(())
    }

    pub(crate) async fn verify(&self, path: &Path, cancel: &CancellationToken) -> Result<f64> {
        let format = container(path).await?;
        let mut command = Command::new(
            self.ffprobe
                .as_ref()
                .ok_or(DownloadError::ToolsUnavailable)?,
        );
        command
            .args([
                "-v",
                "error",
                "-protocol_whitelist",
                "file",
                "-f",
                format,
                "-show_entries",
                "format=duration,format_name:stream=codec_type",
                "-of",
                "json",
            ])
            .arg(path)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        #[cfg(windows)]
        command.creation_flags(0x0800_0000);
        let mut child = command
            .spawn()
            .map_err(|_| DownloadError::ToolsUnavailable)?;
        let stdout = child.stdout.take().ok_or(DownloadError::Processing)?;
        let mut bytes = Vec::new();
        let read = async {
            stdout
                .take(65_537)
                .read_to_end(&mut bytes)
                .await
                .map_err(|_| DownloadError::InvalidMedia)
        };
        let result = tokio::select! { () = cancel.cancelled() => Err(DownloadError::Cancelled), value = tokio::time::timeout(Duration::from_secs(60),read) => value.unwrap_or(Err(DownloadError::InvalidMedia)) };
        if result.is_err() || bytes.len() > 65_536 {
            let _ = child.kill().await;
            let _ = child.wait().await;
            return Err(result.err().unwrap_or(DownloadError::InvalidMedia));
        }
        let status = tokio::select! { () = cancel.cancelled() => { let _ = child.kill().await; let _ = child.wait().await; return Err(DownloadError::Cancelled); }, value = tokio::time::timeout(Duration::from_secs(30),child.wait()) => if let Ok(Ok(status)) = value { status } else {let _=child.kill().await;let _=child.wait().await;return Err(DownloadError::InvalidMedia);} };
        if !status.success() {
            return Err(DownloadError::InvalidMedia);
        }
        let value: Value =
            serde_json::from_slice(&bytes).map_err(|_| DownloadError::InvalidMedia)?;
        if !value
            .get("streams")
            .and_then(Value::as_array)
            .is_some_and(|streams| {
                streams
                    .iter()
                    .any(|stream| stream.get("codec_type").and_then(Value::as_str) == Some("video"))
            })
        {
            return Err(DownloadError::InvalidMedia);
        }
        let duration = value
            .get("format")
            .and_then(|v| v.get("duration"))
            .and_then(Value::as_str)
            .and_then(|v| v.parse::<f64>().ok())
            .filter(|v| v.is_finite() && *v > 0.0)
            .ok_or(DownloadError::InvalidMedia)?;
        // ffprobe 只读取元信息；即使采样表存在而负载损坏或被截断，也可能返回成功。
        // 成品必须完整解码且实际输出视频帧，才能交给发布步骤。
        self.decode(path, format, cancel).await?;
        Ok(duration)
    }

    async fn decode(&self, path: &Path, format: &str, cancel: &CancellationToken) -> Result<()> {
        if cancel.is_cancelled() {
            return Err(DownloadError::Cancelled);
        }
        let mut command = Command::new(
            self.ffmpeg
                .as_ref()
                .ok_or(DownloadError::ToolsUnavailable)?,
        );
        command
            .args([
                "-nostdin",
                "-v",
                "error",
                "-xerror",
                "-progress",
                "pipe:1",
                "-stats_period",
                "0.5",
                "-protocol_whitelist",
                "file",
                "-err_detect",
                "explode",
                "-threads",
                "2",
                "-f",
                format,
                "-i",
            ])
            .arg(path)
            .args([
                "-map", "0:v:0", "-map", "0:a:0?", "-sn", "-dn", "-f", "null", "-",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        #[cfg(windows)]
        command.creation_flags(0x0800_0000);
        let mut child = command
            .spawn()
            .map_err(|_| DownloadError::ToolsUnavailable)?;
        let stdout = child.stdout.take().ok_or(DownloadError::Processing)?;
        let mut decoded_frame = false;
        let read = async {
            let mut reader = BufReader::new(stdout.take(1024 * 1024)).lines();
            while let Some(line) = reader
                .next_line()
                .await
                .map_err(|_| DownloadError::InvalidMedia)?
            {
                if line.len() > 4096 {
                    return Err(DownloadError::InvalidMedia);
                }
                if line
                    .strip_prefix("frame=")
                    .and_then(|value| value.trim().parse::<u64>().ok())
                    .is_some_and(|frames| frames > 0)
                {
                    decoded_frame = true;
                }
            }
            Ok(())
        };
        let result = tokio::select! {
            () = cancel.cancelled() => Err(DownloadError::Cancelled),
            value = tokio::time::timeout(Duration::from_mins(30), read) => value.unwrap_or(Err(DownloadError::InvalidMedia)),
        };
        if let Err(error) = result {
            let _ = child.kill().await;
            let _ = child.wait().await;
            return Err(error);
        }
        let status = tokio::select! {
            () = cancel.cancelled() => {
                let _ = child.kill().await;
                let _ = child.wait().await;
                return Err(DownloadError::Cancelled);
            },
            value = tokio::time::timeout(Duration::from_secs(30), child.wait()) => {
                if let Ok(Ok(status)) = value { status } else {
                    let _ = child.kill().await;
                    let _ = child.wait().await;
                    return Err(DownloadError::InvalidMedia);
                }
            },
        };
        if status.success() && decoded_frame {
            Ok(())
        } else {
            Err(DownloadError::InvalidMedia)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tool(directory: &Path) -> PathBuf {
        std::fs::create_dir_all(directory).unwrap();
        let path = directory.join(format!("ffmpeg{}", std::env::consts::EXE_SUFFIX));
        std::fs::write(&path, b"tool").unwrap();
        path
    }

    #[test]
    fn a_tool_in_a_usual_place_is_found_when_the_path_does_not_have_it() {
        let dir = tempfile::tempdir().unwrap();
        let usual = dir.path().join("usual");
        let found = tool(&usual);
        assert_eq!(
            locate(
                "ffmpeg",
                None,
                None,
                Some(std::ffi::OsString::from("/nonexistent")),
                std::slice::from_ref(&usual),
            ),
            Some(found.clone())
        );
        assert_eq!(locate("ffmpeg", None, None, None, &[usual]), Some(found));
        assert_eq!(locate("ffmpeg", None, None, None, &[]), None);
    }

    #[test]
    fn an_explicit_path_and_the_path_variable_win_over_usual_places() {
        let dir = tempfile::tempdir().unwrap();
        let explicit = tool(&dir.path().join("explicit"));
        let on_path = tool(&dir.path().join("on-path"));
        let usual = tool(&dir.path().join("usual"));
        let path = std::env::join_paths([dir.path().join("on-path"), dir.path().join("elsewhere")])
            .unwrap();
        assert_eq!(
            locate(
                "ffmpeg",
                Some(explicit.as_path().as_os_str().to_owned()),
                None,
                Some(path.clone()),
                std::slice::from_ref(&usual),
            ),
            Some(explicit)
        );
        assert_eq!(
            locate(
                "ffmpeg",
                None,
                None,
                Some(path),
                std::slice::from_ref(&usual)
            ),
            Some(on_path)
        );
    }

    #[test]
    fn a_tool_beside_the_executable_wins_over_the_path() {
        let dir = tempfile::tempdir().unwrap();
        let beside = tool(&dir.path().join("beside"));
        tool(&dir.path().join("on-path"));
        let path = std::env::join_paths([dir.path().join("on-path")]).unwrap();
        assert_eq!(
            locate(
                "ffmpeg",
                None,
                Some(dir.path().join("beside")),
                Some(path),
                &[],
            ),
            Some(beside)
        );
    }

    #[test]
    fn usual_places_start_with_the_users_own_bin() {
        let home = PathBuf::from("/home/alex");
        let places = usual_places(Some(home.clone()));
        assert_eq!(places[0], home.join(".local").join("bin"));
        if cfg!(target_os = "macos") {
            assert!(places.contains(&PathBuf::from("/opt/homebrew/bin")));
        }
        assert!(
            usual_places(None)
                .iter()
                .all(|place| !place.starts_with("/home"))
        );
    }

    #[cfg(feature = "test-fixtures")]
    fn real_media_tools() -> MediaTools {
        let tools = MediaTools::discover();
        assert!(tools.available(), "真实媒体回归需要 FFmpeg 和 ffprobe");
        tools
    }

    #[cfg(feature = "test-fixtures")]
    fn synthesize(tools: &MediaTools, directory: &Path, video: bool, audio: bool) -> PathBuf {
        let path = directory.join(match (video, audio) {
            (true, true) => "video-audio.mp4",
            (true, false) => "silent.mp4",
            (false, true) => "audio.m4a",
            (false, false) => unreachable!(),
        });
        let mut command = std::process::Command::new(tools.ffmpeg.as_ref().unwrap());
        command.args(["-nostdin", "-hide_banner", "-v", "error", "-y"]);
        if video {
            command.args(["-f", "lavfi", "-i", "testsrc2=s=160x90:r=12"]);
        }
        if audio {
            command.args(["-f", "lavfi", "-i", "sine=frequency=600:sample_rate=22050"]);
        }
        command.args(["-t", "2"]);
        if video {
            command.args(["-c:v", "mpeg4", "-q:v", "6"]);
        }
        if audio {
            command.args(["-c:a", "aac"]);
        }
        let output = command
            .args(["-movflags", "+faststart"])
            .arg(&path)
            .output()
            .expect("真实 FFmpeg 必须可执行");
        assert!(
            output.status.success(),
            "合成媒体失败：{}",
            String::from_utf8_lossy(&output.stderr)
        );
        path
    }

    #[cfg(feature = "test-fixtures")]
    fn probe(tools: &MediaTools, path: &Path, entries: &str) -> Value {
        let output = std::process::Command::new(tools.ffprobe.as_ref().unwrap())
            .args(["-v", "error", "-show_entries", entries, "-of", "json"])
            .arg(path)
            .output()
            .expect("真实 ffprobe 必须可执行");
        assert!(output.status.success(), "测试样本应能被 ffprobe 读取元信息");
        serde_json::from_slice(&output.stdout).unwrap()
    }

    #[cfg(feature = "test-fixtures")]
    #[tokio::test]
    async fn metadata_success_does_not_accept_corrupt_or_truncated_video() {
        let tools = real_media_tools();
        let directory = tempfile::tempdir().unwrap();
        let source = synthesize(&tools, directory.path(), true, true);
        let cancel = CancellationToken::new();
        let duration = tools.verify(&source, &cancel).await.unwrap();
        assert!((1.9..2.1).contains(&duration));

        let packets = probe(&tools, &source, "packet=codec_type,pos,size");
        let packet = packets["packets"]
            .as_array()
            .unwrap()
            .iter()
            .find(|packet| packet["codec_type"] == "video")
            .unwrap();
        let position: usize = packet["pos"].as_str().unwrap().parse().unwrap();
        let length: usize = packet["size"].as_str().unwrap().parse().unwrap();
        let original = std::fs::read(&source).unwrap();
        let mut damaged = original.clone();
        damaged[position..position + length].fill(0xff);
        let corrupt = directory.path().join("corrupt.mp4");
        std::fs::write(&corrupt, damaged).unwrap();
        let truncated = directory.path().join("truncated.mp4");
        std::fs::write(&truncated, &original[..original.len() * 3 / 4]).unwrap();

        for path in [&corrupt, &truncated] {
            // 回归前仅依赖这些元信息，两种损坏样本都会被误判为完整成品。
            let metadata = probe(&tools, path, "format=duration:stream=codec_type");
            assert_eq!(metadata["format"]["duration"], "2.000000");
            assert!(
                metadata["streams"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|stream| { stream["codec_type"] == "video" })
            );
            assert_eq!(
                tools.verify(path, &cancel).await,
                Err(DownloadError::InvalidMedia)
            );
        }
        assert_eq!(
            tools
                .mux(
                    &truncated,
                    None,
                    false,
                    &directory.path().join("partial-output.mp4"),
                    &cancel,
                    &|_| {},
                )
                .await,
            Err(DownloadError::Processing)
        );
    }

    #[cfg(feature = "test-fixtures")]
    #[tokio::test]
    async fn silent_video_is_valid_but_requested_audio_must_exist() {
        let tools = real_media_tools();
        let directory = tempfile::tempdir().unwrap();
        let silent = synthesize(&tools, directory.path(), true, false);
        let audio = synthesize(&tools, directory.path(), false, true);
        let cancel = CancellationToken::new();
        assert!(tools.verify(&silent, &cancel).await.is_ok());
        assert_eq!(
            tools.verify(&audio, &cancel).await,
            Err(DownloadError::InvalidMedia)
        );
        let playlist = |name: &str, segment: &Path| {
            let path = directory.path().join(name);
            std::fs::write(
                &path,
                format!(
                    "#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-TARGETDURATION:2\n#EXTINF:2.0,\n{}\n#EXT-X-ENDLIST\n",
                    segment.file_name().unwrap().to_str().unwrap()
                ),
            )
            .unwrap();
            path
        };
        let video_playlist = playlist("video.m3u8", &silent);
        let audio_playlist = playlist("audio.m3u8", &audio);
        assert_eq!(
            tools
                .mux(
                    &video_playlist,
                    Some(&video_playlist),
                    true,
                    &directory.path().join("missing-audio.mp4"),
                    &cancel,
                    &|_| {},
                )
                .await,
            Err(DownloadError::Processing)
        );
        let complete = directory.path().join("with-audio.mp4");
        tools
            .mux(
                &video_playlist,
                Some(&audio_playlist),
                true,
                &complete,
                &cancel,
                &|_| {},
            )
            .await
            .unwrap();
        assert!(tools.verify(&complete, &cancel).await.is_ok());
        let metadata = probe(&tools, &complete, "stream=codec_type");
        assert!(
            metadata["streams"]
                .as_array()
                .unwrap()
                .iter()
                .any(|stream| stream["codec_type"] == "audio")
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn cancelling_a_stalled_decode_stops_and_reaps_the_tool() {
        use std::os::unix::fs::PermissionsExt;

        let directory = tempfile::tempdir().unwrap();
        let program = directory.path().join("decoder");
        let marker = directory.path().join("decoder.pid");
        // 此替身只检查子进程取消边界；媒体完整性由上面的真实 FFmpeg 回归验证。
        std::fs::write(
            &program,
            b"#!/bin/sh\nprintf '%s' \"$$\" > \"$0.pid\"\nexec /bin/sleep 30\n",
        )
        .unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700)).unwrap();
        let tools = MediaTools {
            ffmpeg: Some(program),
            ffprobe: None,
        };
        let path = directory.path().join("input.mp4");
        let cancel = CancellationToken::new();
        let worker_cancel = cancel.clone();
        let worker = tokio::spawn(async move { tools.decode(&path, "mov", &worker_cancel).await });
        let pid = tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                if let Ok(value) = std::fs::read_to_string(&marker)
                    && value.trim().parse::<u32>().is_ok()
                {
                    break value;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("子进程应实际启动");
        assert!(
            std::process::Command::new("/bin/kill")
                .args(["-0", pid.trim()])
                .output()
                .unwrap()
                .status
                .success(),
            "取消前应有正在运行的媒体进程"
        );
        cancel.cancel();
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(3), worker)
                .await
                .expect("取消不应等待解码超时")
                .unwrap(),
            Err(DownloadError::Cancelled)
        );
        assert!(
            !std::process::Command::new("/bin/kill")
                .args(["-0", pid.trim()])
                .output()
                .unwrap()
                .status
                .success(),
            "取消返回前必须终止并收割媒体进程"
        );
    }
}
