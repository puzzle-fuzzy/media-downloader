use super::*;

fn video_id(url: &Url) -> Result<(String, usize)> {
    let segments: Vec<_> = url.path().trim_matches('/').split('/').collect();
    if segments.len() != 2 || segments[0] != "video" {
        return Err(DownloadError::Unsupported);
    }
    let id = segments[1];
    let valid =
        (id.starts_with("BV") && id.len() == 12 && id.bytes().all(|c| c.is_ascii_alphanumeric()))
            || id.strip_prefix("av").is_some_and(|v| {
                v.bytes().all(|c| c.is_ascii_digit()) && v.parse::<u64>().is_ok_and(|n| n > 0)
            });
    if !valid {
        return Err(DownloadError::InvalidSource);
    }
    let pages: Vec<_> = url.query_pairs().filter(|(k, _)| k == "p").collect();
    let page = match pages.as_slice() {
        [] => 1,
        [(_, value)] => value
            .parse::<usize>()
            .ok()
            .filter(|n| *n > 0)
            .ok_or(DownloadError::InvalidSource)?,
        _ => return Err(DownloadError::InvalidSource),
    };
    Ok((id.to_owned(), page))
}

fn api_data(value: &Value) -> Result<&Value> {
    match value["code"].as_i64() {
        Some(0) => value
            .get("data")
            .filter(|v| v.is_object())
            .ok_or(DownloadError::InvalidMedia),
        Some(-404 | 62002) => Err(DownloadError::SourceUnavailable),
        _ => Err(DownloadError::PlatformRestricted),
    }
}

pub(super) async fn resolve(
    url: &Url,
    network: &Network,
    cancel: &CancellationToken,
) -> Result<Resolved> {
    let (id, page) = video_id(url)?;
    let headers = headers("https://www.bilibili.com/");
    let key = if id.starts_with("BV") { "bvid" } else { "aid" };
    let id_value = id.strip_prefix("av").unwrap_or(&id);
    let mut metadata_url = media_url("https://api.bilibili.com/x/web-interface/view")?;
    metadata_url.query_pairs_mut().append_pair(key, id_value);
    let metadata = json(&metadata_url, network, &headers, cancel).await?;
    let metadata = api_data(&metadata)?;
    // 互动视频需要选择剧情分支；不能悄悄只下载其中一段。
    if metadata["rights"]["is_stein_gate"].as_u64() == Some(1) {
        return Err(DownloadError::Unsupported);
    }
    let part = metadata["pages"]
        .as_array()
        .and_then(|pages| pages.get(page - 1))
        .ok_or(DownloadError::InvalidSource)?;
    let cid = part["cid"]
        .as_u64()
        .filter(|v| *v > 0)
        .ok_or(DownloadError::InvalidMedia)?;
    let mut play_url = media_url("https://api.bilibili.com/x/player/playurl")?;
    play_url
        .query_pairs_mut()
        .append_pair(key, id_value)
        .append_pair("cid", &cid.to_string())
        .append_pair("qn", "64")
        .append_pair("fnval", "16")
        .append_pair("fnver", "0")
        .append_pair("fourk", "0");
    let play = json(&play_url, network, &headers, cancel).await?;
    let play = api_data(&play)?;
    let mut resolved = parse_play(play, headers)?;
    resolved.title = title(metadata["title"].as_str(), "B站视频");
    if metadata["pages"]
        .as_array()
        .is_some_and(|pages| pages.len() > 1)
    {
        resolved.title = title(
            Some(&format!(
                "{} · P{page} {}",
                resolved.title,
                title(part["part"].as_str(), "")
            )),
            "B站视频",
        );
    }
    resolved.duration = resolved
        .duration
        .or_else(|| duration(&part["duration"], 1.0));
    Ok(resolved)
}

fn track_url(track: &Value) -> Result<Url> {
    let primary = track["baseUrl"]
        .as_str()
        .or_else(|| track["base_url"].as_str());
    let backups = track["backupUrl"]
        .as_array()
        .or_else(|| track["backup_url"].as_array());
    // 平台可能优先返回 8082/4483 的 PCDN；选择平台同时提供的标准 HTTP(S) CDN，
    // 保留 Network 原有端口与逐跳公网校验，不为平台链接放宽本机网络边界。
    primary
        .into_iter()
        .chain(backups.into_iter().flatten().filter_map(Value::as_str))
        .take(16)
        .filter_map(|value| media_url(value).ok())
        .find(|url| {
            matches!(
                (url.scheme(), url.port_or_known_default()),
                ("https", Some(443)) | ("http", Some(80))
            )
        })
        .ok_or(DownloadError::InvalidSource)
}

pub(super) fn parse_play(play: &Value, headers: HeaderMap) -> Result<Resolved> {
    if play["is_preview"].as_u64() == Some(1) || play["is_preview"].as_bool() == Some(true) {
        return Err(DownloadError::PlatformRestricted);
    }
    let mut variants = Vec::new();
    if let Some(videos) = play["dash"]["video"].as_array() {
        let audios = play["dash"]["audio"]
            .as_array()
            .ok_or(DownloadError::Unsupported)?;
        let audio = audios
            .iter()
            .filter(|a| a["codecs"].as_str().is_some_and(|c| c.starts_with("mp4a")))
            .max_by_key(|a| a["bandwidth"].as_u64())
            .ok_or(DownloadError::Unsupported)?;
        let audio = track_url(audio)?;
        // 首轮固定 AVC/AAC，匹配现有预览包中媒体工具和跨平台 MP4 播放范围。
        for video in videos
            .iter()
            .filter(|v| v["codecs"].as_str().is_some_and(|c| c.starts_with("avc1")))
            .take(32)
        {
            let height = video["height"].as_u64();
            variants.push(Variant {
                view: VariantView {
                    id: format!("b{}", variants.len()),
                    label: height.map_or_else(|| "可用版本".into(), |h| format!("{h}p")),
                    width: video["width"].as_u64(),
                    height,
                    bandwidth: video["bandwidth"].as_u64(),
                },
                media: Media {
                    video: track_url(video)?,
                    video_backups: Vec::new(),
                    audio: Some(audio.clone()),
                    headers: headers.clone(),
                },
            });
        }
    } else if let Some(parts) = play["durl"].as_array() {
        // 多段 FLV 需要另外的拼接流程，本轮不能把首段标为完整视频。
        if parts.len() != 1 {
            return Err(DownloadError::Unsupported);
        }
        let url = parts[0]["url"]
            .as_str()
            .ok_or(DownloadError::InvalidMedia)
            .and_then(media_url)?;
        if play["format"].as_str().is_some_and(|f| f.contains("flv")) {
            return Err(DownloadError::Unsupported);
        }
        variants.push(Variant {
            view: VariantView {
                id: "b0".into(),
                label: "可用版本".into(),
                width: None,
                height: None,
                bandwidth: None,
            },
            media: Media {
                video: url,
                video_backups: Vec::new(),
                audio: None,
                headers,
            },
        });
    }
    variants.sort_by_key(|v| std::cmp::Reverse((v.view.height, v.view.bandwidth)));
    if variants.is_empty() {
        return Err(DownloadError::Unsupported);
    }
    Ok(Resolved {
        title: String::new(),
        duration: duration(&play["timelength"], 1000.0),
        variants,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_video_ids_pages_and_restricted_api_responses() {
        for input in [
            "https://www.bilibili.com/video/BV17x411w7KC?p=2",
            "https://m.bilibili.com/video/av123",
        ] {
            assert!(video_id(&Url::parse(input).unwrap()).is_ok());
        }
        for input in [
            "https://www.bilibili.com/video/BVbad",
            "https://www.bilibili.com/video/av0",
            "https://www.bilibili.com/video/av+1",
            "https://www.bilibili.com/video/av123?p=0",
            "https://www.bilibili.com/video/av123?p=1&p=2",
            "https://www.bilibili.com/bangumi/play/ep123",
        ] {
            assert!(video_id(&Url::parse(input).unwrap()).is_err());
        }
        assert!(matches!(
            api_data(&serde_json::json!({"code":-352})),
            Err(DownloadError::PlatformRestricted)
        ));
        assert!(matches!(
            api_data(&serde_json::json!({"code":-404})),
            Err(DownloadError::SourceUnavailable)
        ));
    }
}
