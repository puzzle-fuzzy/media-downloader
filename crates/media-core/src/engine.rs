//! 历史只保存结果；可重放的网络来源只在本进程内存中。
#[cfg(test)]
#[path = "platform_pipeline_tests.rs"]
mod platform_pipeline_tests;
use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use chrono::Utc;
use reqwest::header::HeaderMap;
use serde::{Deserialize, Serialize};
use tokio::sync::{Notify, Semaphore};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::hls::{self, Track};
use crate::network::Network;
#[cfg(feature = "test-fixtures")]
use crate::network::source_url;
use crate::platforms::{self, Media};
use crate::{
    DownloadError, MediaTools, Phase, Preview, Result, Snapshot, Task, VariantView, random_id,
};

#[derive(Clone)]
enum Source {
    Video(Box<Media>),
    Hls(Box<hls::Variant>),
}
#[derive(Clone)]
struct Prepared {
    view: Preview,
    sources: HashMap<String, Source>,
    created: Instant,
    started: Option<(String, String)>,
}
#[derive(Clone, Serialize, Deserialize)]
struct Record {
    task: Task,
    path: Option<PathBuf>,
    staging: Option<PathBuf>,
}
#[derive(Serialize, Deserialize)]
struct History {
    version: u32,
    output: PathBuf,
    records: Vec<Record>,
}
#[derive(Clone)]
struct Running {
    cancel: CancellationToken,
    done: Arc<Notify>,
    finished: Arc<AtomicBool>,
}
struct State {
    history: History,
    prepared: HashMap<String, Prepared>,
    running: HashMap<String, Running>,
}
struct Inner {
    state: Mutex<State>,
    history_path: PathBuf,
    _lock: File,
    network: Network,
    tools: MediaTools,
    slots: Arc<Semaphore>,
    handles: Mutex<Vec<JoinHandle<()>>>,
    stopping: AtomicBool,
    lifetime: CancellationToken,
}

#[derive(Clone)]
pub struct Engine {
    inner: Arc<Inner>,
}

impl Engine {
    pub async fn open(data_dir: PathBuf, output_dir: PathBuf) -> Result<Self> {
        Self::open_inner(data_dir, output_dir, Network::default()).await
    }

    /// 仅独立验收构建可放行一个准确的回环来源，生产构建没有此入口。
    #[cfg(feature = "test-fixtures")]
    pub async fn open_fixture(
        data_dir: PathBuf,
        output_dir: PathBuf,
        origin: &str,
    ) -> Result<Self> {
        let url = source_url(origin)?;
        let host = url
            .host_str()
            .ok_or(DownloadError::InvalidSource)?
            .trim_matches(['[', ']']);
        let ip = host
            .parse::<std::net::IpAddr>()
            .map_err(|_| DownloadError::InvalidSource)?;
        if !ip.is_loopback() {
            return Err(DownloadError::InvalidSource);
        }
        Self::open_inner(
            data_dir,
            output_dir,
            Network::test(url.origin().ascii_serialization()),
        )
        .await
    }

    async fn open_inner(data_dir: PathBuf, output_dir: PathBuf, network: Network) -> Result<Self> {
        tokio::fs::create_dir_all(&data_dir)
            .await
            .map_err(|_| DownloadError::Storage)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&data_dir, std::fs::Permissions::from_mode(0o700))
                .map_err(|_| DownloadError::Storage)?;
        }
        let data_dir = std::fs::canonicalize(data_dir).map_err(|_| DownloadError::Storage)?;
        let mut lock_options = OpenOptions::new();
        lock_options
            .create(true)
            .truncate(false)
            .read(true)
            .write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            lock_options.mode(0o600);
        }
        let lock = lock_options
            .open(data_dir.join("engine.lock"))
            .map_err(|_| DownloadError::Storage)?;
        lock.try_lock().map_err(|_| DownloadError::Busy)?;
        let history_path = data_dir.join("history.json");
        let mut history = match std::fs::read(&history_path) {
            Ok(bytes) if bytes.len() <= 4 * 1024 * 1024 => {
                serde_json::from_slice::<History>(&bytes).map_err(|_| DownloadError::Storage)?
            }
            Ok(_) => return Err(DownloadError::Storage),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => History {
                version: 1,
                output: output_dir,
                records: Vec::new(),
            },
            Err(_) => return Err(DownloadError::Storage),
        };
        if history.version != 1 || history.records.len() > 200 {
            return Err(DownloadError::Storage);
        }
        tokio::fs::create_dir_all(&history.output)
            .await
            .map_err(|_| DownloadError::Storage)?;
        history.output =
            std::fs::canonicalize(&history.output).map_err(|_| DownloadError::Storage)?;
        for record in &mut history.records {
            if record.task.phase == Phase::Completed && record.task.file_size.is_none() {
                // 旧历史没有成品大小；只补真实普通文件，不拿接收量推算，也不跟随文件链接。
                record.task.file_size = record
                    .path
                    .as_deref()
                    .and_then(|path| std::fs::symlink_metadata(path).ok())
                    .filter(|metadata| metadata.is_file() && !metadata.file_type().is_symlink())
                    .map(|metadata| metadata.len());
            }
            if record.task.phase.active() {
                record.task.phase = Phase::Interrupted;
                record.task.error = Some("上次下载已中断，请重新解析来源后下载".into());
                record.task.progress = None;
            }
            if let Some(staging) = record.staging.clone()
                && cleanup(&staging, &record.task.id).await
            {
                record.staging = None;
            }
        }
        save(&history_path, &history)?;
        Ok(Self {
            inner: Arc::new(Inner {
                state: Mutex::new(State {
                    history,
                    prepared: HashMap::new(),
                    running: HashMap::new(),
                }),
                history_path,
                _lock: lock,
                network,
                tools: MediaTools::discover(),
                slots: Arc::new(Semaphore::new(2)),
                handles: Mutex::new(Vec::new()),
                stopping: AtomicBool::new(false),
                lifetime: CancellationToken::new(),
            }),
        })
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.inner
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub fn snapshot(&self) -> Snapshot {
        let state = self.state();
        Snapshot {
            folder_label: state
                .history
                .output
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
            tools: self.inner.tools.status(),
            tasks: state
                .history
                .records
                .iter()
                .map(|record| record.task.clone())
                .collect(),
        }
    }

    pub async fn preview(&self, source: &str) -> Result<Preview> {
        if self.inner.stopping.load(Ordering::Acquire) {
            return Err(DownloadError::Cancelled);
        }
        let input = platforms::input_url(source)?;
        let cancel = self.inner.lifetime.child_token();
        if let Some(resolved) = platforms::resolve(&input, &self.inner.network, &cancel).await? {
            let variants = resolved.variants.iter().map(|v| v.view.clone()).collect();
            let sources = resolved
                .variants
                .into_iter()
                .map(|v| (v.view.id, Source::Video(Box::new(v.media))))
                .collect();
            return self.prepare(resolved.title, resolved.duration, variants, sources);
        }
        let (url, mut response) = self
            .inner
            .network
            .fetch(&input, &HeaderMap::new(), None, None, &cancel)
            .await?;
        let is_manifest = url.path().to_ascii_lowercase().ends_with(".m3u8")
            || response
                .headers()
                .get("content-type")
                .and_then(|v| v.to_str().ok())
                .is_some_and(|v| v.contains("mpegurl"));
        let first = tokio::select! {
            () = cancel.cancelled() => return Err(DownloadError::Cancelled),
            next = response.chunk() => next.map_err(|_| DownloadError::Network)?.ok_or(DownloadError::InvalidMedia)?,
        };
        let mut first = first.to_vec();
        while first.len() < 12 {
            let chunk = tokio::select! { () = cancel.cancelled() => return Err(DownloadError::Cancelled), chunk = response.chunk() => chunk.map_err(|_| DownloadError::Network)? };
            let Some(chunk) = chunk else {
                break;
            };
            first.extend_from_slice(&chunk);
        }
        let is_manifest = is_manifest || first.starts_with(b"#EXTM3U");
        let (variants, sources, duration) = if is_manifest {
            if response
                .content_length()
                .is_some_and(|size| size > crate::MAX_METADATA)
                || first.len() as u64 > crate::MAX_METADATA
            {
                return Err(DownloadError::Limit);
            }
            let mut body = first.to_vec();
            loop {
                let chunk = tokio::select! { () = cancel.cancelled() => return Err(DownloadError::Cancelled), chunk = response.chunk() => chunk.map_err(|_| DownloadError::Network)? };
                let Some(chunk) = chunk else {
                    break;
                };
                if body.len().saturating_add(chunk.len()) as u64 > crate::MAX_METADATA {
                    return Err(DownloadError::Limit);
                }
                body.extend_from_slice(&chunk);
            }
            let resolved = hls::resolve(
                Track {
                    url: url.clone(),
                    body: Some(body),
                },
                &self.inner.network,
                &HeaderMap::new(),
                &cancel,
            )
            .await?;
            let variants = resolved
                .variants
                .iter()
                .map(|v| v.view.clone())
                .collect::<Vec<_>>();
            let sources = resolved
                .variants
                .into_iter()
                .map(|v| (v.view.id.clone(), Source::Hls(Box::new(v))))
                .collect();
            (variants, sources, resolved.duration)
        } else {
            // URL 后缀不作格式证明；至少先核对真实 ISO-BMFF 文件头，成品再经 ffprobe。
            let mut header = first.to_vec();
            while header.len() < 12 {
                let chunk = tokio::select! { () = cancel.cancelled() => return Err(DownloadError::Cancelled), chunk = response.chunk() => chunk.map_err(|_| DownloadError::Network)? };
                let Some(chunk) = chunk else {
                    break;
                };
                header.extend_from_slice(&chunk);
            }
            if header.len() < 12
                || !matches!(
                    &header[4..8],
                    b"ftyp" | b"moov" | b"mdat" | b"wide" | b"free" | b"skip"
                )
            {
                return Err(DownloadError::Unsupported);
            }
            let variant = VariantView {
                id: "original".into(),
                label: "原始版本".into(),
                width: None,
                height: None,
                bandwidth: None,
            };
            (
                vec![variant],
                HashMap::from([(
                    "original".into(),
                    Source::Video(Box::new(Media {
                        video: url.clone(),
                        video_backups: Vec::new(),
                        audio: None,
                        headers: HeaderMap::new(),
                    })),
                )]),
                None,
            )
        };
        self.prepare(title(&url), duration, variants, sources)
    }

    fn prepare(
        &self,
        title: String,
        duration: Option<f64>,
        variants: Vec<VariantView>,
        sources: HashMap<String, Source>,
    ) -> Result<Preview> {
        let view = Preview {
            id: random_id()?,
            title,
            duration_seconds: duration,
            variants,
        };
        let mut state = self.state();
        if self.inner.stopping.load(Ordering::Acquire) {
            return Err(DownloadError::Cancelled);
        }
        state
            .prepared
            .retain(|_, entry| entry.created.elapsed() < Duration::from_secs(600));
        if state.prepared.len() >= 32 {
            return Err(DownloadError::Busy);
        }
        state.prepared.insert(
            view.id.clone(),
            Prepared {
                view: view.clone(),
                sources,
                created: Instant::now(),
                started: None,
            },
        );
        Ok(view)
    }

    pub async fn start(&self, preview_id: &str, variant_id: &str) -> Result<String> {
        // 与 shutdown 共用登记锁，防止退出已经取走名单后再登记后台任务。
        let mut handles = self
            .inner
            .handles
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !self.inner.tools.available() {
            return Err(DownloadError::ToolsUnavailable);
        }
        let (id, source, output, running) = {
            let mut state = self.state();
            if self.inner.stopping.load(Ordering::Acquire) {
                return Err(DownloadError::Cancelled);
            }
            let prepared = state
                .prepared
                .get(preview_id)
                .filter(|v| v.created.elapsed() < Duration::from_secs(600))
                .ok_or(DownloadError::Expired)?;
            if let Some((old_variant, old_id)) = &prepared.started {
                return if old_variant == variant_id {
                    Ok(old_id.clone())
                } else {
                    Err(DownloadError::Expired)
                };
            }
            let source = prepared
                .sources
                .get(variant_id)
                .ok_or(DownloadError::Expired)?
                .clone();
            let view = prepared.view.clone();
            if state.running.len() >= 20 {
                return Err(DownloadError::Busy);
            }
            let id = random_id()?;
            let output = state.history.output.clone();
            crate::space::ensure_room(&output, 0)?;
            let staging = output.join(format!(".media-download-{id}"));
            let task = Task {
                id: id.clone(),
                title: view.title,
                phase: Phase::Queued,
                bytes_received: 0,
                total_bytes: None,
                progress: None,
                error: None,
                created_at: Utc::now().to_rfc3339(),
                file_name: None,
                file_size: None,
                duration_seconds: view.duration_seconds,
            };
            state.history.records.insert(
                0,
                Record {
                    task,
                    path: None,
                    staging: Some(staging),
                },
            );
            if state.history.records.len() > 200
                && let Some(index) = state
                    .history
                    .records
                    .iter()
                    .rposition(|record| !record.task.phase.active())
            {
                state.history.records.remove(index);
            }
            if let Err(error) = save(&self.inner.history_path, &state.history) {
                state.history.records.remove(0);
                return Err(error);
            }
            state
                .prepared
                .get_mut(preview_id)
                .ok_or(DownloadError::Expired)?
                .started = Some((variant_id.to_owned(), id.clone()));
            let running = Running {
                cancel: self.inner.lifetime.child_token(),
                done: Arc::new(Notify::new()),
                finished: Arc::new(AtomicBool::new(false)),
            };
            state.running.insert(id.clone(), running.clone());
            (id, source, output, running)
        };
        let engine = self.clone();
        let task_id = id.clone();
        let handle = tokio::spawn(async move {
            engine.run(&task_id, source, output, &running.cancel).await;
            running.finished.store(true, Ordering::Release);
            running.done.notify_waiters();
            engine.state().running.remove(&task_id);
        });
        handles.retain(|h| !h.is_finished());
        handles.push(handle);
        Ok(id)
    }

    pub async fn cancel(&self, id: &str) -> Result<()> {
        let running = {
            let state = self.state();
            let record = state
                .history
                .records
                .iter()
                .find(|r| r.task.id == id)
                .ok_or(DownloadError::NotFound)?;
            if !record.task.phase.active() {
                return Ok(());
            }
            let running = state.running.get(id).cloned().ok_or(DownloadError::Busy)?;
            running.cancel.cancel();
            running
        };
        loop {
            let wait = running.done.notified();
            if running.finished.load(Ordering::Acquire) {
                return Ok(());
            }
            wait.await;
        }
    }

    pub async fn set_folder(&self, folder: PathBuf) -> Result<()> {
        if !folder.is_dir() {
            return Err(DownloadError::Storage);
        }
        let folder = tokio::fs::canonicalize(folder)
            .await
            .map_err(|_| DownloadError::Storage)?;
        crate::space::ensure_room(&folder, 0)?;
        let mut state = self.state();
        let old = std::mem::replace(&mut state.history.output, folder);
        if let Err(error) = save(&self.inner.history_path, &state.history) {
            state.history.output = old;
            return Err(error);
        }
        Ok(())
    }

    pub fn completed_path(&self, id: &str) -> Result<PathBuf> {
        let state = self.state();
        let record = state
            .history
            .records
            .iter()
            .find(|r| r.task.id == id && r.task.phase == Phase::Completed)
            .ok_or(DownloadError::NotFound)?;
        let path = record.path.as_ref().ok_or(DownloadError::NotFound)?;
        let metadata = std::fs::symlink_metadata(path).map_err(|_| DownloadError::NotFound)?;
        if !metadata.is_file() || metadata.file_type().is_symlink() {
            return Err(DownloadError::NotFound);
        }
        Ok(path.clone())
    }

    pub async fn shutdown(&self) {
        let handles = {
            let mut handles = self
                .inner
                .handles
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            self.inner.stopping.store(true, Ordering::Release);
            self.inner.lifetime.cancel();
            std::mem::take(&mut *handles)
        };
        for handle in handles {
            let _ = handle.await;
        }
    }

    fn update(&self, id: &str, durable: bool, update: impl FnOnce(&mut Record)) -> Result<()> {
        let mut state = self.state();
        let record = state
            .history
            .records
            .iter_mut()
            .find(|r| r.task.id == id)
            .ok_or(DownloadError::NotFound)?;
        update(record);
        if durable {
            save(&self.inner.history_path, &state.history)?;
        }
        Ok(())
    }

    async fn run(&self, id: &str, source: Source, output: PathBuf, cancel: &CancellationToken) {
        let staging = output.join(format!(".media-download-{id}"));
        let permit = tokio::select! {
            () = cancel.cancelled() => Err(DownloadError::Cancelled),
            permit = self.inner.slots.clone().acquire_owned() => permit.map_err(|_| DownloadError::Cancelled),
        };
        let result = match permit {
            Ok(_permit) => self.execute(id, source, &output, &staging, cancel).await,
            Err(error) => Err(error),
        };
        let cleaned = cleanup(&staging, id).await;
        if let Err(error) = result {
            let _ = self.update(id, true, |record| {
                record.task.phase = if error == DownloadError::Cancelled {
                    Phase::Cancelled
                } else {
                    Phase::Failed
                };
                record.task.error = Some(error.to_string());
                record.task.progress = None;
                if cleaned {
                    record.staging = None;
                }
            });
        } else {
            let _ = self.update(id, true, |record| {
                if cleaned {
                    record.staging = None;
                }
            });
        }
    }

    async fn execute(
        &self,
        id: &str,
        source: Source,
        output: &Path,
        staging: &Path,
        cancel: &CancellationToken,
    ) -> Result<()> {
        crate::space::ensure_room(output, 0)?;
        tokio::fs::create_dir(staging)
            .await
            .map_err(|_| DownloadError::Storage)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(staging, std::fs::Permissions::from_mode(0o700))
                .map_err(|_| DownloadError::Storage)?;
        }
        self.update(id, true, |r| r.task.phase = Phase::Downloading)?;
        let headers = HeaderMap::new();
        let (video, audio, duration, is_hls) = match source {
            Source::Video(media) => {
                let path = staging.join("source.mp4");
                let received = std::sync::atomic::AtomicU64::new(0);
                let report = |delta, total: Option<u64>| {
                    let bytes = received
                        .fetch_add(delta, Ordering::Relaxed)
                        .saturating_add(delta);
                    let total = if media.audio.is_some() { None } else { total };
                    let _ = self.update(id, false, |r| {
                        r.task.bytes_received = bytes;
                        r.task.total_bytes = total;
                        r.task.progress = total
                            .filter(|t| *t > 0)
                            .map(|t| (bytes as f64 / t as f64).min(1.0));
                    });
                };
                let mut candidates = std::iter::once(media.video.clone())
                    .chain(media.video_backups.clone())
                    .peekable();
                while let Some(url) = candidates.next() {
                    match self
                        .inner
                        .network
                        .download(&url, &media.headers, None, &path, cancel, &report)
                        .await
                    {
                        Ok(_) => break,
                        Err(DownloadError::Network | DownloadError::SourceUnavailable)
                            if candidates.peek().is_some() =>
                        {
                            if cancel.is_cancelled() {
                                return Err(DownloadError::Cancelled);
                            }
                            match tokio::fs::remove_file(&path).await {
                                Ok(()) => {}
                                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                                Err(_) => return Err(DownloadError::Storage),
                            }
                            received.store(0, Ordering::Relaxed);
                            self.update(id, false, |r| {
                                r.task.bytes_received = 0;
                                r.task.total_bytes = None;
                                r.task.progress = None;
                            })?;
                        }
                        Err(error) => return Err(error),
                    }
                }
                let audio = if let Some(url) = &media.audio {
                    let audio = staging.join("audio.mp4");
                    self.inner
                        .network
                        .download_with_limit(
                            url,
                            &media.headers,
                            crate::MAX_BYTES.saturating_sub(received.load(Ordering::Relaxed)),
                            &audio,
                            cancel,
                            &report,
                        )
                        .await?;
                    Some(audio)
                } else {
                    None
                };
                let duration = self
                    .snapshot()
                    .tasks
                    .into_iter()
                    .find(|t| t.id == id)
                    .and_then(|t| t.duration_seconds);
                (path, audio, duration, false)
            }
            Source::Hls(variant) => {
                let (video, audio, duration) = hls::materialize(
                    &variant,
                    staging,
                    &self.inner.network,
                    &headers,
                    cancel,
                    &|bytes, _, _| {
                        let _ = self.update(id, false, |r| {
                            r.task.bytes_received = bytes;
                            r.task.total_bytes = None;
                            r.task.progress = None;
                        });
                    },
                )
                .await?;
                (video, audio, Some(duration), true)
            }
        };
        let downloaded = self
            .snapshot()
            .tasks
            .into_iter()
            .find(|t| t.id == id)
            .map_or(0, |t| t.bytes_received);
        crate::space::ensure_room(staging, downloaded)?;
        self.update(id, true, |r| {
            r.task.phase = Phase::Merging;
            r.task.progress = None;
        })?;
        let merged = staging.join("complete.mp4");
        self.inner
            .tools
            .mux(
                &video,
                audio.as_deref(),
                is_hls,
                &merged,
                cancel,
                &|elapsed| {
                    let _ = self.update(id, false, |r| {
                        r.task.progress = duration
                            .filter(|v| *v > 0.0)
                            .map(|d| (elapsed / d).min(1.0))
                    });
                },
            )
            .await?;
        self.update(id, true, |r| {
            r.task.phase = Phase::Checking;
            r.task.progress = None;
        })?;
        let actual_duration = self.inner.tools.verify(&merged, cancel).await?;
        if duration
            .is_some_and(|expected| (expected - actual_duration).abs() > (expected * 0.02).max(1.0))
        {
            return Err(DownloadError::InvalidMedia);
        }
        let file_size = tokio::fs::metadata(&merged)
            .await
            .map_err(|_| DownloadError::Storage)?
            .len();
        let title = self
            .snapshot()
            .tasks
            .into_iter()
            .find(|t| t.id == id)
            .ok_or(DownloadError::NotFound)?
            .title;
        // 发布与取消互相排序：已完成原子发布后，取消不再删除用户的成品。
        let mut state = self.state();
        if cancel.is_cancelled() {
            return Err(DownloadError::Cancelled);
        }
        let path = publish(&merged, output, &title)?;
        let record = state
            .history
            .records
            .iter_mut()
            .find(|r| r.task.id == id)
            .ok_or(DownloadError::NotFound)?;
        record.task.phase = Phase::Completed;
        record.task.progress = Some(1.0);
        record.task.error = None;
        record.task.duration_seconds = Some(actual_duration);
        record.task.file_name = path.file_name().map(|v| v.to_string_lossy().into_owned());
        record.task.file_size = Some(file_size);
        record.path = Some(path);
        save(&self.inner.history_path, &state.history)?;
        Ok(())
    }
}

fn title(url: &Url) -> String {
    let last = url
        .path_segments()
        .and_then(Iterator::last)
        .filter(|s| !s.is_empty())
        .unwrap_or("video");
    let decoded = percent_encoding::percent_decode_str(last).decode_utf8_lossy();
    let stem = decoded
        .rsplit_once('.')
        .map_or(decoded.as_ref(), |(stem, _)| stem);
    safe_file_stem(stem)
}

fn safe_file_stem(stem: &str) -> String {
    let value = stem
        .chars()
        .filter(|c| !c.is_control() && !"/\\:*?\"<>|".contains(*c))
        .scan(0, |bytes, c| {
            *bytes += c.len_utf8();
            if *bytes <= 160 { Some(c) } else { None }
        })
        .collect::<String>();
    let value = value.trim_matches([' ', '.']);
    let upper = value
        .split('.')
        .next()
        .unwrap_or_default()
        .to_ascii_uppercase()
        .replace('¹', "1")
        .replace('²', "2")
        .replace('³', "3");
    if value.is_empty()
        || matches!(
            upper.as_str(),
            "CON"
                | "CONIN$"
                | "CONOUT$"
                | "PRN"
                | "AUX"
                | "NUL"
                | "COM1"
                | "COM2"
                | "COM3"
                | "COM4"
                | "COM5"
                | "COM6"
                | "COM7"
                | "COM8"
                | "COM9"
                | "LPT1"
                | "LPT2"
                | "LPT3"
                | "LPT4"
                | "LPT5"
                | "LPT6"
                | "LPT7"
                | "LPT8"
                | "LPT9"
        )
    {
        "video".into()
    } else {
        value.into()
    }
}

fn publish(temporary: &Path, output: &Path, title: &str) -> Result<PathBuf> {
    let title = safe_file_stem(title);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(temporary, std::fs::Permissions::from_mode(0o600))
            .map_err(|_| DownloadError::Storage)?;
    }
    OpenOptions::new()
        .read(true)
        .write(true)
        .open(temporary)
        .and_then(|file| file.sync_all())
        .map_err(|_| DownloadError::Storage)?;
    for suffix in 0..10_000 {
        let name = if suffix == 0 {
            format!("{title}.mp4")
        } else {
            format!("{title} ({suffix}).mp4")
        };
        let target = output.join(name);
        match std::fs::hard_link(temporary, &target) {
            Ok(()) => {
                #[cfg(unix)]
                File::open(output)
                    .and_then(|file| file.sync_all())
                    .map_err(|_| DownloadError::Storage)?;
                return Ok(target);
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => (),
            Err(_) => return Err(DownloadError::Storage),
        }
    }
    Err(DownloadError::Storage)
}

async fn cleanup(path: &Path, id: &str) -> bool {
    if id.len() != 32
        || !id.bytes().all(|v| v.is_ascii_hexdigit())
        || path
            .file_name()
            .is_none_or(|v| v != format!(".media-download-{id}").as_str())
    {
        return false;
    }
    match tokio::fs::symlink_metadata(path).await {
        Ok(metadata) if metadata.file_type().is_symlink() => {
            tokio::fs::remove_file(path).await.is_ok()
        }
        Ok(metadata) if metadata.is_dir() => tokio::fs::remove_dir_all(path).await.is_ok(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => true,
        Ok(_) | Err(_) => false,
    }
}

fn save(path: &Path, history: &History) -> Result<()> {
    let bytes = serde_json::to_vec(history).map_err(|_| DownloadError::Storage)?;
    let temporary = path.with_file_name(format!(".history-{}.json", random_id()?));
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let result = (|| {
        let mut file = options
            .open(&temporary)
            .map_err(|_| DownloadError::Storage)?;
        file.write_all(&bytes)
            .and_then(|()| file.sync_all())
            .map_err(|_| DownloadError::Storage)?;
        drop(file);
        std::fs::rename(&temporary, path).map_err(|_| DownloadError::Storage)?;
        #[cfg(unix)]
        File::open(path.parent().ok_or(DownloadError::Storage)?)
            .and_then(|file| file.sync_all())
            .map_err(|_| DownloadError::Storage)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(temporary);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_names_are_bounded_and_do_not_retain_url_parameters() {
        assert_eq!(
            title(&Url::parse("https://example.com/CON.mp4?signature=secret").unwrap()),
            "video"
        );
        assert_eq!(
            title(&Url::parse("https://example.com/a%2Fb%3Ac.mp4?signature=secret").unwrap()),
            "abc"
        );
        let long = "视频".repeat(100);
        let name = title(&Url::parse(&format!("https://example.com/{long}.mp4")).unwrap());
        assert!(name.len() <= 160);
        assert!(name.chars().all(|c| c == '视' || c == '频'));
    }

    #[test]
    fn windows_reserved_names_remain_reserved_before_additional_extensions() {
        for name in [
            "CON.txt.mp4",
            "PRN.foo.mp4",
            "LPT1.backup.mp4",
            "COM².backup.mp4",
            "CONIN$.data.mp4",
        ] {
            assert_eq!(
                title(&Url::parse(&format!("https://example.com/{name}")).unwrap()),
                "video",
                "{name}"
            );
        }
        assert_eq!(
            title(&Url::parse("https://example.com/contact.mp4").unwrap()),
            "contact"
        );
    }

    #[test]
    fn platform_titles_cannot_escape_the_output_folder_or_overflow_file_names() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source");
        let output = temp.path().join("output");
        std::fs::write(&source, b"synthetic").unwrap();
        std::fs::create_dir(&output).unwrap();
        for name in ["../../unsafe\\title:part?", "CON", &"标题".repeat(200)] {
            let result = publish(&source, &output, name).unwrap();
            assert_eq!(result.parent(), Some(output.as_path()));
            assert!(result.file_name().unwrap().to_string_lossy().len() < 180);
        }
    }

    #[tokio::test]
    async fn a_second_engine_cannot_mutate_the_same_history() {
        let temporary = tempfile::tempdir().unwrap();
        let data = temporary.path().join("data");
        let output = temporary.path().join("downloads");
        let first = Engine::open(data.clone(), output.clone()).await.unwrap();
        assert!(matches!(
            Engine::open(data.clone(), output.clone()).await,
            Err(DownloadError::Busy)
        ));
        first.shutdown().await;
        drop(first);
        let restored = Engine::open(data, output).await.unwrap();
        restored.shutdown().await;
    }

    #[tokio::test]
    async fn corrupt_history_is_preserved_instead_of_reset() {
        let temporary = tempfile::tempdir().unwrap();
        let history = temporary.path().join("history.json");
        std::fs::write(&history, b"broken-original-history").unwrap();
        assert!(matches!(
            Engine::open(
                temporary.path().to_path_buf(),
                temporary.path().join("downloads")
            )
            .await,
            Err(DownloadError::Storage)
        ));
        assert_eq!(std::fs::read(history).unwrap(), b"broken-original-history");
    }

    #[tokio::test]
    async fn legacy_completed_history_backfills_only_real_file_sizes() {
        let temporary = tempfile::tempdir().unwrap();
        let data = temporary.path().join("data");
        let output = temporary.path().join("downloads");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir_all(&output).unwrap();
        let complete = output.join("saved.mp4");
        std::fs::write(&complete, vec![0; 18_613]).unwrap();
        let legacy = |id: char, path: &Path, phase: &str| {
            serde_json::json!({
                "task": {
                    "id": id.to_string().repeat(32),
                    "title": "legacy sample",
                    "phase": phase,
                    "bytesReceived": 19_456,
                    "totalBytes": null,
                    "progress": 1.0,
                    "error": null,
                    "createdAt": "2026-12-14T02:00:00Z",
                    "fileName": "saved.mp4",
                    "durationSeconds": 2.0
                },
                "path": path,
                "staging": null
            })
        };
        let mut records = vec![
            legacy('a', &complete, "completed"),
            legacy('b', &output.join("moved.mp4"), "completed"),
            legacy('c', &output, "completed"),
            legacy('d', &complete, "failed"),
        ];
        #[cfg(unix)]
        {
            let link = output.join("linked.mp4");
            std::os::unix::fs::symlink(&complete, &link).unwrap();
            records.push(legacy('e', &link, "completed"));
        }
        let mut known = legacy('f', &complete, "completed");
        known["task"]["fileSize"] = serde_json::json!(12_000);
        records.push(known);
        std::fs::write(
            data.join("history.json"),
            serde_json::to_vec(&serde_json::json!({
                "version": 1,
                "output": output,
                "records": records
            }))
            .unwrap(),
        )
        .unwrap();

        let engine = Engine::open(data.clone(), output).await.unwrap();
        let snapshot = engine.snapshot();
        let task = |id: char| {
            snapshot
                .tasks
                .iter()
                .find(|task| task.id == id.to_string().repeat(32))
                .unwrap()
        };
        assert_eq!(task('a').file_size, Some(18_613));
        assert_eq!(task('a').bytes_received, 19_456);
        for id in ['b', 'c', 'd'] {
            assert_eq!(task(id).file_size, None);
        }
        #[cfg(unix)]
        assert_eq!(task('e').file_size, None);
        // 已记录的完成大小代表当次成品，不因用户之后修改文件而重算。
        assert_eq!(task('f').file_size, Some(12_000));
        let stored: serde_json::Value =
            serde_json::from_slice(&std::fs::read(data.join("history.json")).unwrap()).unwrap();
        assert_eq!(stored["version"], 1);
        assert_eq!(stored["records"][0]["task"]["fileSize"], 18_613);
        assert_eq!(stored["records"][0]["task"]["bytesReceived"], 19_456);
        assert!(stored["records"][1]["task"]["fileSize"].is_null());
        engine.shutdown().await;
    }

    #[tokio::test]
    async fn crash_recovery_marks_interrupted_and_cleans_only_owned_staging() {
        let temporary = tempfile::tempdir().unwrap();
        let data = temporary.path().join("data");
        let output = temporary.path().join("downloads");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir_all(&output).unwrap();
        let id = random_id().unwrap();
        let staging = output.join(format!(".media-download-{id}"));
        std::fs::create_dir(&staging).unwrap();
        std::fs::write(staging.join("partial.ts"), b"partial").unwrap();
        std::fs::write(output.join("keep.mp4"), b"existing-file").unwrap();
        save(
            &data.join("history.json"),
            &History {
                version: 1,
                output: output.clone(),
                records: vec![Record {
                    task: Task {
                        id: id.clone(),
                        title: "sample".into(),
                        phase: Phase::Downloading,
                        bytes_received: 7,
                        total_bytes: Some(10),
                        progress: Some(0.7),
                        error: None,
                        created_at: Utc::now().to_rfc3339(),
                        file_name: None,
                        file_size: None,
                        duration_seconds: None,
                    },
                    path: None,
                    staging: Some(staging.clone()),
                }],
            },
        )
        .unwrap();
        let engine = Engine::open(data, output.clone()).await.unwrap();
        assert_eq!(engine.snapshot().tasks[0].phase, Phase::Interrupted);
        assert!(!staging.exists());
        assert_eq!(
            std::fs::read(output.join("keep.mp4")).unwrap(),
            b"existing-file"
        );
        assert!(engine.completed_path(&id).is_err());
        engine.shutdown().await;
    }
}
