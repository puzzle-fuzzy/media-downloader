//! 独立的本机媒体下载：来源只在内存，成品校验后无覆盖发布。
#![cfg_attr(test, allow(clippy::pedantic))]

mod engine;
mod hls;
mod media;
mod network;
mod platforms;
mod space;

pub use engine::Engine;
pub use media::MediaTools;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Phase {
    Queued,
    Downloading,
    Merging,
    Checking,
    Completed,
    Failed,
    Cancelled,
    Interrupted,
}

impl Phase {
    pub fn active(self) -> bool {
        matches!(
            self,
            Self::Queued | Self::Downloading | Self::Merging | Self::Checking
        )
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Task {
    pub id: String,
    pub title: String,
    pub phase: Phase,
    pub bytes_received: u64,
    pub total_bytes: Option<u64>,
    pub progress: Option<f64>,
    pub error: Option<String>,
    pub created_at: String,
    pub file_name: Option<String>,
    /// 校验后成品的实际字节数，与网络接收量分别保存。
    #[serde(default)]
    pub file_size: Option<u64>,
    pub duration_seconds: Option<f64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VariantView {
    pub id: String,
    pub label: String,
    pub width: Option<u64>,
    pub height: Option<u64>,
    pub bandwidth: Option<u64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Preview {
    pub id: String,
    pub title: String,
    pub duration_seconds: Option<f64>,
    pub variants: Vec<VariantView>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolStatus {
    pub ffmpeg: bool,
    pub ffprobe: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    pub folder_label: String,
    pub tools: ToolStatus,
    pub tasks: Vec<Task>,
}

/// 错误没有来源网址、文件路径和外部程序输出，可直接交付界面。
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum DownloadError {
    #[error("仅支持公开的 HTTP(S) 媒体链接，请检查地址")]
    InvalidSource,
    #[error("来源暂不可用或链接已过期，请重新解析")]
    SourceUnavailable,
    #[error(
        "平台要求登录、访问权限或验证，当前仅支持免登录可访问的视频，请稍后重试或换一个公开链接"
    )]
    PlatformRestricted,
    #[error("网络连接失败，请检查网络后重试")]
    Network,
    #[error("暂不支持此媒体格式、直播或受保护内容")]
    Unsupported,
    #[error("媒体超出当前资源边界")]
    Limit,
    #[error("媒体不完整或格式校验失败")]
    InvalidMedia,
    #[error("无法保存文件，请检查目录权限")]
    Storage,
    #[error("未找到 FFmpeg 或 ffprobe，请先配置媒体工具")]
    ToolsUnavailable,
    #[error("媒体合并失败，请重新下载")]
    Processing,
    #[error("已取消")]
    Cancelled,
    #[error("解析结果已过期，请重新解析")]
    Expired,
    #[error("任务正在处理，或另一个实例正在使用数据目录")]
    Busy,
    #[error("保存磁盘空间不足")]
    NoSpace,
    #[error("未找到任务或完成文件已移走")]
    NotFound,
}

pub type Result<T> = std::result::Result<T, DownloadError>;
pub(crate) const MAX_BYTES: u64 = 100 * 1024 * 1024 * 1024;
pub(crate) const MAX_METADATA: u64 = 4 * 1024 * 1024;
pub(crate) const MIN_FREE_BYTES: u64 = 200 * 1024 * 1024;

pub(crate) fn random_id() -> Result<String> {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).map_err(|_| DownloadError::Storage)?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}
