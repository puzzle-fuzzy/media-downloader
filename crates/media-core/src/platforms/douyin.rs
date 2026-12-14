use reqwest::header::{COOKIE, SET_COOKIE, USER_AGENT};

use super::*;

const MOBILE_UA: &str = "Mozilla/5.0 (iPhone; CPU iPhone OS 17_0 like Mac OS X) AppleWebKit/605.1.15 Version/17.0 Mobile/15E148 Safari/604.1";

fn video_id(url: &Url) -> Result<String> {
    let path: Vec<_> = url.path().trim_matches('/').split('/').collect();
    let modal_ids: Vec<_> = url
        .query_pairs()
        .filter(|(key, _)| key == "modal_id")
        .collect();
    let modal_id = match modal_ids.as_slice() {
        [] => None,
        [(_, value)] => Some(value.as_ref()),
        _ => return Err(DownloadError::InvalidSource),
    };
    let id = match path.as_slice() {
        ["video", id] | ["share", "video", id] => {
            if modal_id.is_some_and(|modal| modal != *id) {
                return Err(DownloadError::InvalidSource);
            }
            Some(*id)
        }
        ["note" | "live", ..] | ["share", "slides", ..] => return Err(DownloadError::Unsupported),
        // 精选、推荐、搜索、个人页等浏览入口通过 modal_id 指定当前打开的视频。
        // 不向这些路由取媒体，统一使用经过校验的 ID 访问固定的移动分享页。
        _ => modal_id,
    }
    .ok_or(DownloadError::Unsupported)?;
    if !(1..=24).contains(&id.len())
        || !id.bytes().all(|c| c.is_ascii_digit())
        || id.bytes().all(|c| c == b'0')
    {
        return Err(DownloadError::InvalidSource);
    }
    Ok(id.to_owned())
}

pub(super) async fn resolve(
    url: &Url,
    network: &Network,
    cancel: &CancellationToken,
) -> Result<Resolved> {
    let id = video_id(url)?;
    let mut headers = headers("https://www.douyin.com/");
    headers.insert(USER_AGENT, HeaderValue::from_static(MOBILE_UA));
    let share = media_url(&format!("https://www.iesdouyin.com/share/video/{id}/"))?;
    let (_, body) = network
        .bytes(&share, &headers, crate::MAX_METADATA, cancel)
        .await?;
    let html = std::str::from_utf8(&body).map_err(|_| DownloadError::InvalidMedia)?;
    match parse_page(html, &id, headers.clone()) {
        Ok(value) => return Ok(value),
        Err(DownloadError::PlatformRestricted) => {}
        Err(error) => return Err(error),
    }
    // 有些公开分享页需要匿名访客标识。只在内存里使用站点下发的 ttwid，不读浏览器登录信息。
    let registration = media_url("https://ttwid.bytedance.com/ttwid/union/register/")?;
    let (_, response) = network.fetch(&registration, &HeaderMap::new(), None,
        Some(r#"{"region":"cn","aid":1768,"needFid":false,"service":"www.ixigua.com","migrate_info":{"ticket":"","source":"node"},"cbUrlProtocol":"https","union":true}"#), cancel).await?;
    let cookie = response
        .headers()
        .get_all(SET_COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .filter_map(|v| v.split(';').next())
        .find(|v| v.starts_with("ttwid=") && v.len() > 6 && v.len() <= 4096)
        .ok_or(DownloadError::PlatformRestricted)?;
    headers.insert(
        COOKIE,
        HeaderValue::from_str(cookie).map_err(|_| DownloadError::PlatformRestricted)?,
    );
    let (_, body) = network
        .bytes(&share, &headers, crate::MAX_METADATA, cancel)
        .await?;
    // CDN 只需要 Referer/UA，匿名访客 Cookie 不进入 Prepared 或媒体请求。
    headers.remove(COOKIE);
    parse_page(
        std::str::from_utf8(&body).map_err(|_| DownloadError::InvalidMedia)?,
        &id,
        headers,
    )
}

pub(super) fn parse_page(html: &str, id: &str, headers: HeaderMap) -> Result<Resolved> {
    let data = assigned_json(html, "window._ROUTER_DATA")
        .or_else(|| assigned_json(html, "_ROUTER_DATA"))
        .or_else(|| {
            let script = html
                .split_once("id=\"RENDER_DATA\"")?
                .1
                .split_once('>')?
                .1
                .split_once("</script>")?
                .0;
            serde_json::from_str(
                &percent_encoding::percent_decode_str(script)
                    .decode_utf8()
                    .ok()?,
            )
            .ok()
        })
        .ok_or(DownloadError::PlatformRestricted)?;
    let item = find_item(&data, id, 0).ok_or(DownloadError::PlatformRestricted)?;
    parse_item(item, headers)
}

fn find_item<'a>(data: &'a Value, id: &str, depth: usize) -> Option<&'a Value> {
    if depth > 16 {
        return None;
    }
    if data["aweme_id"]
        .as_str()
        .or_else(|| data["awemeId"].as_str())
        == Some(id)
        && data.get("video").is_some()
    {
        return Some(data);
    }
    match data {
        Value::Object(map) => map.values().find_map(|v| find_item(v, id, depth + 1)),
        Value::Array(items) => items.iter().find_map(|v| find_item(v, id, depth + 1)),
        _ => None,
    }
}

fn address(video: &Value) -> Option<&Value> {
    video.get("play_addr").or_else(|| video.get("playAddr"))
}

fn track_urls(addr: &Value) -> Result<(Url, Vec<Url>)> {
    let mut candidates = addr["url_list"]
        .as_array()
        .or_else(|| addr["urlList"].as_array())
        .ok_or(DownloadError::Unsupported)?
        .iter()
        .filter_map(Value::as_str);
    let video = media_url(candidates.next().ok_or(DownloadError::Unsupported)?)?;
    let mut backups = Vec::new();
    for value in candidates.take(7) {
        if let Ok(url) = media_url(value)
            && url != video
            && !backups.contains(&url)
        {
            backups.push(url);
        }
    }
    if backups.len() < 7
        && let Some(url) = alternate_line(&video)
        && !backups.contains(&url)
    {
        backups.push(url);
    }
    Ok((video, backups))
}

/// 仅为已知、未签名的带水印播放接口选择备用线路；不改 CDN 主机或受签名保护的查询。
fn alternate_line(url: &Url) -> Option<Url> {
    if url.scheme() != "https"
        || url.host_str() != Some("aweme.snssdk.com")
        || url.port_or_known_default() != Some(443)
        || url.path() != "/aweme/v1/playwm/"
    {
        return None;
    }
    let pairs: Vec<_> = url.query_pairs().collect();
    if !pairs
        .iter()
        .all(|(k, _)| matches!(k.as_ref(), "line" | "logo_name" | "ratio" | "video_id"))
        || pairs.iter().filter(|(k, _)| k == "line").count() != 1
        || !pairs.iter().any(|(k, v)| k == "line" && v == "0")
        || pairs.iter().filter(|(k, _)| k == "video_id").count() != 1
    {
        return None;
    }
    let mut backup = url.clone();
    backup.query_pairs_mut().clear().extend_pairs(
        pairs
            .iter()
            .map(|(k, v)| (k.as_ref(), if k == "line" { "1" } else { v.as_ref() })),
    );
    Some(backup)
}

fn parse_item(item: &Value, headers: HeaderMap) -> Result<Resolved> {
    if item
        .get("images")
        .is_some_and(|v| v.as_array().is_some_and(|a| !a.is_empty()))
    {
        return Err(DownloadError::Unsupported);
    }
    let video = &item["video"];
    if video["is_drm"].as_bool() == Some(true) || video["is_drm"].as_u64() == Some(1) {
        return Err(DownloadError::Unsupported);
    }
    let mut variants = Vec::new();
    if let Some(rates) = video["bit_rate"]
        .as_array()
        .or_else(|| video["bitRateList"].as_array())
    {
        for rate in rates.iter().take(32) {
            let Some(addr) = address(rate) else { continue };
            if rate["is_h265"].as_u64() == Some(1) || rate["is_h265"].as_bool() == Some(true) {
                continue;
            }
            if let Ok((url, backups)) = track_urls(addr) {
                let height = addr["height"].as_u64();
                variants.push(Variant {
                    view: VariantView {
                        id: format!("d{}", variants.len()),
                        label: height.map_or_else(|| "可用版本".into(), |h| format!("{h}p")),
                        width: addr["width"].as_u64(),
                        height,
                        bandwidth: rate["bit_rate"]
                            .as_u64()
                            .or_else(|| rate["bitRate"].as_u64()),
                    },
                    media: Media {
                        video: url,
                        video_backups: backups,
                        audio: None,
                        headers: headers.clone(),
                    },
                });
            }
        }
    }
    if variants.is_empty() {
        let addr = address(video).ok_or(DownloadError::Unsupported)?;
        let (url, backups) = track_urls(addr)?;
        let height = video["height"].as_u64();
        variants.push(Variant {
            view: VariantView {
                id: "d0".into(),
                label: height.map_or_else(|| "原始版本".into(), |h| format!("{h}p")),
                width: video["width"].as_u64(),
                height,
                bandwidth: None,
            },
            media: Media {
                video: url,
                video_backups: backups,
                audio: None,
                headers,
            },
        });
    }
    variants.sort_by_key(|v| std::cmp::Reverse((v.view.height, v.view.bandwidth)));
    Ok(Resolved {
        title: title(item["desc"].as_str(), "抖音视频"),
        duration: duration(&video["duration"], 1000.0)
            .or_else(|| duration(&item["duration"], 1000.0)),
        variants,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn playback_fallback_keeps_watermarks_and_never_rewrites_signed_queries() {
        let primary = "https://aweme.snssdk.com/aweme/v1/playwm/?video_id=fixture&ratio=720p&line=0&logo_name=douyin";
        let (video, backups) = track_urls(&serde_json::json!({"url_list":[primary]})).unwrap();
        assert_eq!(video.as_str(), primary);
        assert_eq!(backups.len(), 1);
        assert_eq!(backups[0].path(), "/aweme/v1/playwm/");
        assert!(
            backups[0]
                .query_pairs()
                .any(|(k, v)| k == "line" && v == "1")
        );
        assert!(
            backups[0]
                .query_pairs()
                .any(|(k, v)| k == "logo_name" && v == "douyin")
        );
        assert!(
            alternate_line(&Url::parse(&format!("{primary}&sign=fixture-secret")).unwrap())
                .is_none()
        );
        assert!(
            alternate_line(
                &Url::parse(&primary.replace("aweme.snssdk.com", "example.test")).unwrap()
            )
            .is_none()
        );
        let (_, backups) = track_urls(&serde_json::json!({"url_list":["https://media.example.test/a.mp4", "https://media.example.test/b.mp4"]})).unwrap();
        assert_eq!(backups[0].path(), "/b.mp4");
    }

    #[test]
    fn accepts_video_share_and_modal_links_but_not_profiles_notes_or_live() {
        for input in [
            "https://www.douyin.com/video/12345",
            "https://www.iesdouyin.com/share/video/12345/",
            "https://www.douyin.com/?modal_id=12345",
            "https://www.douyin.com/user/test?modal_id=12345",
            "https://www.douyin.com/jingxuan?modal_id=12345",
            "https://www.douyin.com/recommend?modal_id=12345",
            "https://www.douyin.com/discover?modal_id=12345",
            "https://www.douyin.com/search/test?modal_id=12345",
        ] {
            assert_eq!(video_id(&Url::parse(input).unwrap()).unwrap(), "12345");
        }
        for input in [
            "https://www.douyin.com/user/test",
            "https://www.douyin.com/note/12345",
            "https://www.douyin.com/video/not-id",
            "https://www.douyin.com/live/12345",
            "https://www.douyin.com/note/12345?modal_id=12345",
            "https://www.douyin.com/live/12345?modal_id=12345",
            "https://www.douyin.com/share/slides/12345?modal_id=12345",
        ] {
            assert!(video_id(&Url::parse(input).unwrap()).is_err());
        }
    }

    #[test]
    fn modal_ids_must_be_valid_unambiguous_and_match_explicit_video_paths() {
        for input in [
            "https://www.douyin.com/jingxuan?modal_id=",
            "https://www.douyin.com/jingxuan?modal_id=0",
            "https://www.douyin.com/jingxuan?modal_id=abc",
            "https://www.douyin.com/jingxuan?modal_id=12345&modal_id=67890",
            "https://www.douyin.com/video/12345?modal_id=67890",
            "https://www.douyin.com/jingxuan?modal_id=1234567890123456789012345",
        ] {
            assert!(matches!(
                video_id(&Url::parse(input).unwrap()),
                Err(DownloadError::InvalidSource)
            ));
        }
        assert_eq!(
            video_id(&Url::parse("https://www.douyin.com/video/12345?modal_id=12345").unwrap())
                .unwrap(),
            "12345"
        );
    }
}
