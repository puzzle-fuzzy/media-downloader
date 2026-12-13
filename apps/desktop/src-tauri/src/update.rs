//! 更新源、公钥和安装都留在 Rust；网页只接收状态并调用具名命令。
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use media_core::Engine;
use serde::Serialize;
use tauri::AppHandle;
use tauri_plugin_updater::{Update, UpdaterExt};
use tokio::sync::{Mutex as AsyncMutex, MutexGuard as AsyncGuard};
use url::Url;

const ENDPOINT: &str = "https://media.yxswy.com/updates/latest.json";
const EMBEDDED_KEY: &str = include_str!(concat!(env!("OUT_DIR"), "/updater-public-key"));
#[cfg(all(feature = "updater-fixtures", debug_assertions))]
const TEST_ENDPOINT: &str = include_str!(concat!(env!("OUT_DIR"), "/updater-test-endpoint"));
const MAX_UPDATE_BYTES: u64 = 1024 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Phase {
    Unconfigured,
    Idle,
    Checking,
    UpToDate,
    Available,
    Downloading,
    Installing,
    Restarting,
    Failed,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateSnapshot {
    current_version: String,
    phase: Phase,
    version: Option<String>,
    notes: Option<String>,
    downloaded_bytes: u64,
    total_bytes: Option<u64>,
    message: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum MediaMode {
    #[default]
    Ready,
    Updating,
    RestartRequired,
    Closing,
}

#[derive(Clone, Default)]
pub(crate) struct MediaGate(Arc<AsyncMutex<MediaMode>>);
impl MediaGate {
    pub async fn ready(&self) -> Result<AsyncGuard<'_, MediaMode>, String> {
        let mode = self.0.lock().await;
        media_permission(*mode).map_err(str::to_owned)?;
        Ok(mode)
    }
    pub async fn closing(&self) {
        *self.0.lock().await = MediaMode::Closing;
    }
}

fn media_permission(mode: MediaMode) -> Result<(), &'static str> {
    match mode {
        MediaMode::Ready => Ok(()),
        MediaMode::Updating => Err("正在更新应用，请等待更新完成"),
        MediaMode::RestartRequired => Err("下载服务已停止，请重新启动应用后继续"),
        MediaMode::Closing => Err("应用正在退出"),
    }
}

fn installed_bundle() -> bool {
    #[cfg(target_os = "macos")]
    {
        let Ok(executable) = std::env::current_exe() else {
            return false;
        };
        let Some(macos) = executable.parent() else {
            return false;
        };
        let Some(contents) = macos.parent() else {
            return false;
        };
        let Some(bundle) = contents.parent() else {
            return false;
        };
        macos.file_name().is_some_and(|v| v == "MacOS")
            && contents.file_name().is_some_and(|v| v == "Contents")
            && bundle.extension().is_some_and(|v| v == "app")
    }
    #[cfg(not(target_os = "macos"))]
    {
        true
    }
}

fn install_permission(mode: MediaMode, active: bool) -> Result<(), &'static str> {
    media_permission(mode)?;
    if active {
        Err("请等待下载任务结束，或取消任务后再更新")
    } else {
        Ok(())
    }
}

#[derive(Clone)]
struct Policy {
    endpoint: Url,
    fixture: bool,
}
impl Policy {
    fn production() -> Self {
        Self {
            endpoint: Url::parse(ENDPOINT).expect("fixed updater endpoint"),
            fixture: false,
        }
    }

    #[cfg(all(feature = "updater-fixtures", debug_assertions))]
    fn fixture(endpoint: &str) -> Option<Self> {
        let endpoint = Url::parse(endpoint).ok()?;
        if endpoint.scheme() != "http"
            || endpoint.host_str() != Some("127.0.0.1")
            || endpoint.port().is_none_or(|p| p == 0)
            || !endpoint.username().is_empty()
            || endpoint.password().is_some()
            || endpoint.query().is_some()
            || endpoint.fragment().is_some()
            || endpoint.path() != "/updates/latest.json"
        {
            return None;
        }
        Some(Self {
            endpoint,
            fixture: true,
        })
    }

    fn accepts(&self, url: &Url) -> bool {
        let base = url.scheme() == self.endpoint.scheme()
            && url.host_str() == self.endpoint.host_str()
            && url.port_or_known_default() == self.endpoint.port_or_known_default()
            && url.username().is_empty()
            && url.password().is_none()
            && url.fragment().is_none();
        base && (self.fixture
            || (url.scheme() == "https" && url.port_or_known_default() == Some(443)))
    }
    fn message(&self, text: &str) -> String {
        if self.fixture {
            format!("隔离更新验收：{text}")
        } else {
            text.to_owned()
        }
    }
}

fn compiled_policy() -> Option<Policy> {
    #[cfg(all(feature = "updater-fixtures", debug_assertions))]
    if !TEST_ENDPOINT.trim().is_empty() {
        return Policy::fixture(TEST_ENDPOINT.trim());
    }
    Some(Policy::production())
}

fn valid_key(value: &str) -> bool {
    value.len() <= 16_384
        && STANDARD
            .decode(value.trim())
            .ok()
            .and_then(|bytes| String::from_utf8(bytes).ok())
            .is_some_and(|text| minisign_verify::PublicKey::decode(&text).is_ok())
}

pub(crate) fn configured_key() -> Option<String> {
    valid_key(EMBEDDED_KEY).then(|| EMBEDDED_KEY.trim().to_owned())
}

struct State {
    view: UpdateSnapshot,
    candidate: Option<Update>,
}
#[derive(Clone)]
pub(crate) struct Updates {
    state: Arc<Mutex<State>>,
    operation: Arc<AsyncMutex<()>>,
    key: Option<String>,
    policy: Option<Policy>,
}

impl Updates {
    pub fn new(version: String) -> Self {
        Self::with_configuration(version, configured_key(), compiled_policy())
    }

    fn with_configuration(version: String, key: Option<String>, policy: Option<Policy>) -> Self {
        let configured = key.as_deref().is_some_and(valid_key) && policy.is_some();
        let message = if configured {
            policy
                .as_ref()
                .filter(|p| p.fixture)
                .map(|p| p.message("临时签名和本机更新源，仅用于验收"))
        } else {
            Some("生产更新尚未配置有效公钥与更新源；本地下载仍可使用".to_owned())
        };
        Self {
            state: Arc::new(Mutex::new(State {
                view: UpdateSnapshot {
                    current_version: version,
                    phase: if configured {
                        Phase::Idle
                    } else {
                        Phase::Unconfigured
                    },
                    version: None,
                    notes: None,
                    downloaded_bytes: 0,
                    total_bytes: None,
                    message,
                },
                candidate: None,
            })),
            operation: Arc::new(AsyncMutex::new(())),
            key,
            policy,
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
    pub fn installing(&self) -> bool {
        self.state().view.phase == Phase::Installing
    }

    pub fn snapshot(&self) -> UpdateSnapshot {
        self.state().view.clone()
    }
    fn message(&self, value: &str) -> String {
        self.policy
            .as_ref()
            .map_or_else(|| value.to_owned(), |p| p.message(value))
    }
    fn fail(&self, text: &str) -> UpdateSnapshot {
        let mut state = self.state();
        state.view.phase = Phase::Failed;
        state.view.message = Some(self.message(text));
        state.view.clone()
    }

    fn updater<R: tauri::Runtime>(
        &self,
        app: &AppHandle<R>,
        engine: &Engine,
    ) -> Result<tauri_plugin_updater::Updater, String> {
        let policy = self
            .policy
            .clone()
            .ok_or_else(|| "更新尚未配置".to_owned())?;
        let public_key = self.key.clone().ok_or_else(|| "更新尚未配置".to_owned())?;
        let cleanup_engine = engine.clone();
        app.updater_builder()
            .pubkey(public_key)
            .endpoints(vec![policy.endpoint.clone()])
            .map_err(|_| "更新源配置不可用".to_owned())?
            .timeout(Duration::from_secs(1800))
            .version_comparator(|current, remote| remote.version > current)
            .configure_client(move |client| {
                let policy = policy.clone();
                client.redirect(reqwest::redirect::Policy::custom(move |attempt| {
                    if attempt.previous().len() < 5 && policy.accepts(attempt.url()) {
                        attempt.follow()
                    } else {
                        attempt.error("更新地址不在允许的来源内")
                    }
                }))
            })
            .on_before_exit(move || {
                tauri::async_runtime::block_on(cleanup_engine.shutdown());
                // Windows 安装器启动失败时仍需显示失败反馈，不能提前隐藏窗口或清空 Tauri 资源。
            })
            .build()
            .map_err(|_| "当前安装位置或更新配置不可用，请使用正式安装版".to_owned())
    }

    pub async fn check<R: tauri::Runtime>(
        &self,
        app: &AppHandle<R>,
        engine: &Engine,
    ) -> Result<UpdateSnapshot, String> {
        let _operation = self
            .operation
            .try_lock()
            .map_err(|_| "正在检查或安装更新，请稍候".to_owned())?;
        if self.snapshot().phase == Phase::Unconfigured {
            return Ok(self.snapshot());
        }
        {
            let mut state = self.state();
            state.view.phase = Phase::Checking;
            state.view.message = None;
            state.view.downloaded_bytes = 0;
            state.view.total_bytes = None;
            state.candidate = None;
            state.view.version = None;
            state.view.notes = None;
        }
        let updater = match self.updater(app, engine) {
            Ok(updater) => updater,
            Err(message) => return Ok(self.fail(&message)),
        };
        let result = tokio::time::timeout(Duration::from_secs(30), updater.check()).await;
        match result {
            Ok(Ok(Some(update))) => {
                if !self
                    .policy
                    .as_ref()
                    .is_some_and(|p| p.accepts(&update.download_url))
                {
                    return Ok(self.fail("更新包地址不在允许的来源内，未下载或安装"));
                }
                let mut state = self.state();
                state.view.phase = Phase::Available;
                state.view.version = Some(update.version.clone());
                state.view.notes = update
                    .body
                    .as_deref()
                    .map(|notes| notes.chars().take(16_384).collect());
                state.view.message = Some(self.message("新版本可用"));
                state.candidate = Some(update);
                Ok(state.view.clone())
            }
            Ok(Ok(None)) => {
                let mut state = self.state();
                state.view.phase = Phase::UpToDate;
                state.view.version = None;
                state.view.notes = None;
                state.view.message = Some(self.message("已是最新版本"));
                Ok(state.view.clone())
            }
            Ok(Err(_)) | Err(_) => Ok(self.fail("暂时无法检查更新，请检查网络后重试")),
        }
    }

    pub async fn install<R: tauri::Runtime>(
        &self,
        app: &AppHandle<R>,
        engine: &Engine,
        gate: &MediaGate,
    ) -> Result<UpdateSnapshot, String> {
        let _operation = self
            .operation
            .try_lock()
            .map_err(|_| "正在检查或安装更新，请稍候".to_owned())?;
        if self.snapshot().phase == Phase::Unconfigured {
            return Ok(self.snapshot());
        }
        if !installed_bundle() {
            return Err("请在打包安装的应用中升级；开发进程不执行安装".to_owned());
        }
        let update = self
            .state()
            .candidate
            .clone()
            .ok_or_else(|| "请先检查更新".to_owned())?;
        if !self
            .policy
            .as_ref()
            .is_some_and(|p| p.accepts(&update.download_url))
        {
            return Ok(self.fail("更新包地址不在允许的来源内，未下载或安装"));
        }
        {
            let mut mode = gate.0.lock().await;
            if let Err(message) = install_permission(
                *mode,
                engine
                    .snapshot()
                    .tasks
                    .iter()
                    .any(|task| task.phase.active()),
            ) {
                self.state().view.message = Some(self.message(message));
                return Err(message.to_owned());
            }
            *mode = MediaMode::Updating;
        }
        {
            let mut state = self.state();
            state.view.phase = Phase::Downloading;
            state.view.downloaded_bytes = 0;
            state.view.total_bytes = None;
            state.view.message = Some(self.message("正在下载并校验更新包"));
        }
        let (limit_tx, limit_rx) = tokio::sync::oneshot::channel::<()>();
        let mut limit_tx = Some(limit_tx);
        let download = update.download(
            |chunk, total| {
                let mut state = self.state();
                state.view.downloaded_bytes =
                    state.view.downloaded_bytes.saturating_add(chunk as u64);
                state.view.total_bytes = total;
                if (state.view.downloaded_bytes > MAX_UPDATE_BYTES
                    || total.is_some_and(|size| size > MAX_UPDATE_BYTES))
                    && let Some(sender) = limit_tx.take()
                {
                    let _ = sender.send(());
                }
            },
            || {
                self.state().view.message = Some(self.message("更新包已下载，正在验证签名"));
            },
        );
        let bytes = tokio::select! {
            biased;
            _ = limit_rx => Err("更新包超出大小限制，未安装"),
            result = download => result.map_err(|error| update_failure(&error)),
        };
        // 下载完成与限额通知可能在同一轮就绪，安装前再核对最终长度。
        let bytes = bytes.and_then(|bytes| {
            if bytes.len() as u64 <= MAX_UPDATE_BYTES {
                Ok(bytes)
            } else {
                Err("更新包超出大小限制，未安装")
            }
        });
        let bytes = match bytes {
            Ok(bytes) => bytes,
            Err(message) => {
                let mut mode = gate.0.lock().await;
                if *mode == MediaMode::Updating {
                    *mode = MediaMode::Ready;
                }
                drop(mode);
                return Ok(self.fail(message));
            }
        };
        {
            let mut mode = gate.0.lock().await;
            if *mode != MediaMode::Updating
                || engine
                    .snapshot()
                    .tasks
                    .iter()
                    .any(|task| task.phase.active())
            {
                if *mode == MediaMode::Updating {
                    *mode = MediaMode::Ready;
                }
                return Ok(self.fail("应用状态已经变化，请重新启动后再更新"));
            }
            *mode = MediaMode::RestartRequired;
        }
        self.state().view.phase = Phase::Installing;
        self.state().view.message = Some(self.message("正在安装更新，完成后将重新启动"));
        engine.shutdown().await;
        let result = tauri::async_runtime::spawn_blocking(move || update.install(bytes)).await;
        match result {
            Ok(Ok(())) => {
                self.state().view.phase = Phase::Restarting;
                self.state().view.message = Some(self.message("更新已安装，正在重新启动"));
                app.restart();
            }
            Ok(Err(error)) => {
                #[cfg(all(feature = "updater-fixtures", debug_assertions))]
                if self.policy.as_ref().is_some_and(|policy| policy.fixture) {
                    eprintln!("UPDATER_FIXTURE_INSTALL_ERROR: {error:?}");
                }
                Ok(self.fail(installation_failure(&error)))
            }
            Err(_) => Ok(self.fail("更新安装任务未能完成，下载服务已停止；请重新启动应用后继续")),
        }
    }
}

fn installation_failure(error: &tauri_plugin_updater::Error) -> &'static str {
    use tauri_plugin_updater::Error;
    match error {
        Error::Io(error) if error.kind() == std::io::ErrorKind::PermissionDenied => {
            "没有替换应用的权限，下载服务已停止；请重新启动后检查安装位置权限"
        }
        Error::Io(error) if error.kind() == std::io::ErrorKind::NotFound => {
            "安装所需文件不存在，下载服务已停止；请重新启动应用后重试"
        }
        Error::InvalidUpdaterFormat | Error::BinaryNotFoundInArchive => {
            "更新包格式与当前平台不兼容，下载服务已停止；请重新启动后检查安装包"
        }
        Error::TempDirNotFound | Error::TempDirNotOnSameMountPoint => {
            "无法准备安装临时目录，下载服务已停止；请重新启动后检查磁盘与目录权限"
        }
        Error::PreviousAppNotRestored(_) => {
            "更新失败且原应用未能自动恢复，请重新安装官方安装包；当前下载服务已停止"
        }
        Error::Minisign(_)
        | Error::Base64(_)
        | Error::SignatureUtf8(_)
        | Error::SignedVersionMismatch { .. }
        | Error::MissingSignedVersion => {
            "安装前签名校验失败，未安装；下载服务已停止，请重新启动应用"
        }
        _ => "更新安装失败，下载服务已停止；请重新启动应用后继续",
    }
}

fn update_failure(error: &tauri_plugin_updater::Error) -> &'static str {
    use tauri_plugin_updater::Error;
    match error {
        Error::Minisign(_)
        | Error::Base64(_)
        | Error::SignatureUtf8(_)
        | Error::SignedVersionMismatch { .. }
        | Error::MissingSignedVersion => "更新包签名校验失败，未安装；本地下载仍可使用",
        _ => "更新包下载失败，未安装；请检查网络后重试",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // 上游 updater 的公开验收向量：临时测试公钥，只签名文本 test，绝不用于发行配置。
    const TEST_KEY: &str = "untrusted comment: minisign public key: A49EF4746FA6E6D7\nRWTX5qZvdPSepDGWg2bz8n6ArQnBMwgQK1geVosorcbLzcunD+KJ+cYe";
    const TEST_SIGNATURE: &str = "untrusted comment: signature from tauri secret key\nRUTX5qZvdPSepPF2zsjvP/L/TQtBLRnWRvaq+4omK1UEugtQp/USrGiI1v762sDy3id3aor7bRC9ETyeot6lMHHrWoZ5hjUM1Qc=\ntrusted comment: timestamp:1791649051\tfile:payload\tversion:2.0.0\nDDq2CLOEl5cQmC2eJRHlnZPVViOZsu1CjpPKQoei4A/XBfkDqGO0B+QMrcrHgEQ5qV3mne75tdFWhJpqUXh9AA==";

    #[test]
    fn candidate_urls_and_redirects_must_remain_on_the_production_origin() {
        let policy = Policy::production();
        assert!(
            policy
                .accepts(&Url::parse("https://media.yxswy.com/updates/0.2.0/app.tar.gz").unwrap())
        );
        for value in [
            "http://media.yxswy.com/updates/app",
            "https://media.yxswy.com:444/app",
            "https://media.yxswy.com.evil.test/app",
            "https://evil.test/app",
            "file:///tmp/app",
            "https://user:password@media.yxswy.com/app",
            "https://media.yxswy.com/app#fragment",
        ] {
            assert!(!policy.accepts(&Url::parse(value).unwrap()), "{value}");
        }
    }

    #[test]
    fn missing_or_invalid_key_never_reports_a_successful_check() {
        for key in [None, Some("invalid-public-key".into())] {
            let updates =
                Updates::with_configuration("0.1.0".into(), key, Some(Policy::production()));
            assert_eq!(updates.snapshot().phase, Phase::Unconfigured);
            assert!(updates.state().candidate.is_none());
        }
        let updates = Updates::with_configuration(
            "0.1.0".into(),
            Some(STANDARD.encode(TEST_KEY)),
            Some(Policy::production()),
        );
        assert_eq!(updates.snapshot().phase, Phase::Idle);
        assert_eq!(updates.snapshot().version, None);
    }

    #[tokio::test]
    async fn media_gate_rejects_new_tasks_until_failed_install_is_restarted() {
        let gate = MediaGate::default();
        assert!(gate.ready().await.is_ok());
        *gate.0.lock().await = MediaMode::Updating;
        assert!(gate.ready().await.is_err());
        *gate.0.lock().await = MediaMode::RestartRequired;
        assert!(gate.ready().await.is_err());
        gate.closing().await;
        assert!(gate.ready().await.is_err());
    }

    #[tokio::test]
    async fn checking_and_installing_are_mutually_exclusive_without_waiting() {
        let updates = Updates::with_configuration(
            "0.1.0".into(),
            Some(STANDARD.encode(TEST_KEY)),
            Some(Policy::production()),
        );
        let operation = updates.operation.try_lock().unwrap();
        assert!(updates.operation.try_lock().is_err());
        drop(operation);
        assert!(updates.operation.try_lock().is_ok());
    }

    #[test]
    fn all_active_media_phases_block_installation_but_terminal_tasks_do_not() {
        use media_core::Phase as Download;
        for phase in [
            Download::Queued,
            Download::Downloading,
            Download::Merging,
            Download::Checking,
        ] {
            assert!(install_permission(MediaMode::Ready, phase.active()).is_err());
        }
        for phase in [
            Download::Completed,
            Download::Failed,
            Download::Cancelled,
            Download::Interrupted,
        ] {
            assert!(install_permission(MediaMode::Ready, phase.active()).is_ok());
        }
    }

    #[tokio::test]
    async fn unconfigured_checks_do_not_require_plugin_state_or_network() {
        let temporary = tempfile::tempdir().unwrap();
        let engine = Engine::open(
            temporary.path().join("data"),
            temporary.path().join("downloads"),
        )
        .await
        .unwrap();
        let app = tauri::test::mock_app(); // 未注册 updater；意外访问 updater_builder 会立即失败。
        for key in [None, Some("invalid".to_owned())] {
            let updates =
                Updates::with_configuration("0.1.0".into(), key, Some(Policy::production()));
            assert_eq!(
                updates.check(app.handle(), &engine).await.unwrap().phase,
                Phase::Unconfigured
            );
        }
        engine.shutdown().await;
    }

    #[test]
    fn real_plugin_rejects_tampered_or_wrong_version_artifacts_before_install() {
        let mut context = tauri::test::mock_context(tauri::test::noop_assets());
        context.config_mut().plugins.0.insert(
            "updater".into(),
            serde_json::json!({"pubkey":"", "requireSignedVersion":true}),
        );
        let app = tauri::test::mock_builder()
            .plugin(
                tauri_plugin_updater::Builder::new()
                    .pubkey(STANDARD.encode(TEST_KEY))
                    .build(),
            )
            .build(context)
            .unwrap();
        let updater = app
            .updater_builder()
            .target("test-target")
            .executable_path("runtime-path/app")
            .configure_client(|_| panic!("离线签名测试不能访问网络"))
            .endpoints(vec![Url::parse(ENDPOINT).unwrap()])
            .unwrap()
            .build()
            .unwrap();
        let mut manifest = serde_json::json!({"version":"2.0.0", "platforms":{"test-target":{"url":"https://media.yxswy.com/updates/test.tar.gz","signature":STANDARD.encode(TEST_SIGNATURE)}}});
        let update = updater.restore_update(manifest.clone()).unwrap().unwrap();
        update.verify(b"test").unwrap();
        let error = update.verify(b"tampered").unwrap_err();
        assert!(update_failure(&error).contains("签名校验失败"));
        assert!(update.install(b"tampered").is_err());
        manifest["version"] = serde_json::json!("3.0.0");
        let wrong = updater.restore_update(manifest).unwrap().unwrap();
        assert!(matches!(
            wrong.verify(b"test"),
            Err(tauri_plugin_updater::Error::SignedVersionMismatch { .. })
        ));
        let updates = Updates::with_configuration(
            "0.1.0".into(),
            Some(STANDARD.encode(TEST_KEY)),
            Some(Policy::production()),
        );
        let failed = updates.fail(update_failure(&error));
        assert_eq!(failed.phase, Phase::Failed);
        assert!(failed.message.unwrap().contains("未安装"));
    }

    #[cfg(all(feature = "updater-fixtures", debug_assertions))]
    #[test]
    fn fixture_exception_is_exact_and_never_accepts_arbitrary_local_services() {
        let policy = Policy::fixture("http://127.0.0.1:48123/updates/latest.json").unwrap();
        assert!(policy.accepts(&Url::parse("http://127.0.0.1:48123/updates/app.tar.gz").unwrap()));
        assert!(!policy.accepts(&Url::parse("http://127.0.0.1:48124/updates/app.tar.gz").unwrap()));
        assert!(!policy.accepts(&Url::parse("http://localhost:48123/updates/app.tar.gz").unwrap()));
        assert!(Policy::fixture("http://192.168.1.2:48123/updates/latest.json").is_none());
        assert!(Policy::fixture("http://127.0.0.1:48123/another.json").is_none());
    }
}
