//! 平台只解析元数据；所有媒体仍由受限 Network 下载，FFmpeg 只读取本地文件。
mod bilibili;
mod douyin;

use reqwest::header::{HeaderMap, HeaderValue, REFERER};
use serde_json::Value;
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::network::{Network, source_url};
use crate::{DownloadError, Result, VariantView};

#[derive(Clone)]
pub(crate) struct Media {
    pub video: Url,
    pub video_backups: Vec<Url>,
    pub audio: Option<Url>,
    pub headers: HeaderMap,
}

pub(crate) struct Variant {
    pub view: VariantView,
    pub media: Media,
}

pub(crate) struct Resolved {
    pub title: String,
    pub duration: Option<f64>,
    pub variants: Vec<Variant>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Platform {
    Bilibili,
    Douyin,
}

fn platform(url: &Url) -> Option<Platform> {
    match url.host_str()? {
        "bilibili.com" | "www.bilibili.com" | "m.bilibili.com" | "b23.tv" => {
            Some(Platform::Bilibili)
        }
        "douyin.com" | "www.douyin.com" | "m.douyin.com" | "v.douyin.com" | "iesdouyin.com"
        | "www.iesdouyin.com" => Some(Platform::Douyin),
        _ => None,
    }
}

/// 分享文案只接受一个已支持平台的链接；普通媒体直链继续使用严格 URL 输入。
pub(crate) fn input_url(input: &str) -> Result<Url> {
    let input = input.trim();
    if input.len() > 16_384 {
        return Err(DownloadError::InvalidSource);
    }
    let lower = input.to_ascii_lowercase();
    // URL scheme 本身不区分大小写；无空格的分享文案仍继续提取平台链接。
    if !input.chars().any(char::is_whitespace)
        && (lower.starts_with("https://") || lower.starts_with("http://"))
    {
        return source_url(input);
    }
    let starts: Vec<_> = lower
        .match_indices("http://")
        .chain(lower.match_indices("https://"))
        .map(|(index, _)| index)
        .collect();
    if starts.len() != 1 {
        return Err(DownloadError::InvalidSource);
    }
    let text = &input[starts[0]..];
    let end = text
        .find(|c: char| c.is_whitespace() || "，。！？；、<>\"'“”‘’（）【】".contains(c))
        .unwrap_or(text.len());
    let url = source_url(text[..end].trim_end_matches(['.', ',', '!', ';', ')', ']']))?;
    platform(&url).ok_or(DownloadError::InvalidSource)?;
    Ok(url)
}

pub(crate) async fn resolve(
    input: &Url,
    network: &Network,
    cancel: &CancellationToken,
) -> Result<Option<Resolved>> {
    let Some(kind) = platform(input) else {
        return Ok(None);
    };
    let mut url = input.clone();
    if matches!(url.host_str(), Some("b23.tv" | "v.douyin.com")) {
        let (target, _) = network
            .fetch(&url, &HeaderMap::new(), None, None, cancel)
            .await?;
        if platform(&target) != Some(kind)
            || matches!(target.host_str(), Some("b23.tv" | "v.douyin.com"))
        {
            return Err(DownloadError::InvalidSource);
        }
        url = target;
    }
    match kind {
        Platform::Bilibili => bilibili::resolve(&url, network, cancel).await.map(Some),
        Platform::Douyin => douyin::resolve(&url, network, cancel).await.map(Some),
    }
}

fn headers(referer: &'static str) -> HeaderMap {
    HeaderMap::from_iter([(REFERER, HeaderValue::from_static(referer))])
}

async fn json(
    url: &Url,
    network: &Network,
    headers: &HeaderMap,
    cancel: &CancellationToken,
) -> Result<Value> {
    let (_, bytes) = network
        .bytes(url, headers, crate::MAX_METADATA, cancel)
        .await?;
    serde_json::from_slice(&bytes).map_err(|_| DownloadError::PlatformRestricted)
}

fn media_url(value: &str) -> Result<Url> {
    let value = if value.starts_with("//") {
        format!("https:{value}")
    } else {
        value.to_owned()
    };
    source_url(&value)
}

fn duration(value: &Value, scale: f64) -> Option<f64> {
    value
        .as_f64()
        .map(|v| v / scale)
        .filter(|v| v.is_finite() && *v > 0.0)
}

/// 标题来自不可信平台，不把 URL、查询参数或控制字符带入任务和历史。
fn title(value: Option<&str>, fallback: &str) -> String {
    let cleaned = value
        .unwrap_or_default()
        .split_whitespace()
        .map(|word| {
            if word.to_ascii_lowercase().contains("http:")
                || word.to_ascii_lowercase().contains("https:")
            {
                "[链接]"
            } else {
                word
            }
        })
        .collect::<Vec<_>>()
        .join(" ");
    let cleaned: String = cleaned
        .chars()
        .filter(|c| !c.is_control())
        .take(160)
        .collect();
    if cleaned.trim().is_empty() {
        fallback.to_owned()
    } else {
        cleaned
    }
}

/// 从 JS 赋值后读取一个 JSON 值，不执行页面脚本，也不依赖分号/脚本结束标签的位置。
fn assigned_json(html: &str, marker: &str) -> Option<Value> {
    let rest = html.split_once(marker)?.1.trim_start();
    let rest = rest.strip_prefix('=')?.trim_start();
    serde_json::Deserializer::from_str(rest)
        .into_iter::<Value>()
        .next()?
        .ok()
}

#[cfg(test)]
pub(crate) mod tests;
