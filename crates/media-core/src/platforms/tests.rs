use super::*;
use serde_json::json;

#[test]
fn accepts_supported_share_text_and_rejects_ambiguous_or_spoofed_links() {
    for input in [
        "2.31 复制打开抖音，看这个视频 https://v.douyin.com/abc123/ 视频分享",
        "【测试视频】\nhttps://b23.tv/abc123 。",
        "分享 HTTPS://v.douyin.com/abc123/ 视频",
        "【测试视频】HTTPS://v.douyin.com/abc123/",
        "分享https://b23.tv/abc123",
    ] {
        assert!(input_url(input).is_ok());
    }
    for input in [
        "分享 https://www.douyin.com.evil.test/video/123",
        "分享 https://example.test/sample.mp4",
        "https://v.douyin.com/a https://b23.tv/b",
        "分享 https://user:secret@www.douyin.com/video/123",
    ] {
        assert!(input_url(input).is_err(), "{input}");
    }
    assert!(platform(&input_url("https://example.test/sample.mp4").unwrap()).is_none());
}

#[test]
fn schemes_remain_case_insensitive_for_direct_and_platform_urls() {
    for input in [
        "HTTPS://example.test/sample.mp4",
        "hTtPs://www.bilibili.com/video/BV17x411w7KC",
        "HTTP://example.test/sample.mp4",
    ] {
        assert!(input_url(input).is_ok(), "{input}");
    }
    for input in [
        "FILE:///private/video.mp4",
        "分享 HTTPS://v.douyin.com/a https://b23.tv/b",
        "分享 HTTPS://www.douyin.com.evil.test/video/123",
    ] {
        assert!(input_url(input).is_err(), "{input}");
    }
}

#[test]
fn titles_do_not_persist_embedded_links_or_controls() {
    let value = title(
        Some("测试\nhttps://example.test/a?token=private 片段\u{0}"),
        "视频",
    );
    assert_eq!(value, "测试 [链接] 片段");
    assert_eq!(title(None, "视频"), "视频");
    assert_eq!(title(Some(&"字".repeat(300)), "视频").chars().count(), 160);
}

#[test]
fn bilibili_dash_selects_available_avc_and_aac_and_rejects_trials() {
    let mut play = dash();
    let parsed = bilibili::parse_play(&play, headers("https://www.bilibili.com/")).unwrap();
    assert_eq!(parsed.variants.len(), 2);
    assert_eq!(parsed.variants[0].view.height, Some(720));
    assert_eq!(parsed.duration, Some(2.0));
    assert!(parsed.variants[0].media.audio.is_some());
    assert_eq!(
        parsed.variants[0].media.headers[REFERER],
        "https://www.bilibili.com/"
    );
    play["is_preview"] = json!(1);
    assert!(matches!(
        bilibili::parse_play(&play, HeaderMap::new()),
        Err(DownloadError::PlatformRestricted)
    ));
    play["is_preview"] = json!(0);
    play["dash"]["audio"] = json!([]);
    assert!(bilibili::parse_play(&play, HeaderMap::new()).is_err());
}

#[test]
fn bilibili_rejects_multi_segment_and_non_http_media() {
    let mut play = json!({"durl":[{"url":"https://media.example.test/a.mp4"},{"url":"https://media.example.test/b.mp4"}]});
    assert!(matches!(
        bilibili::parse_play(&play, HeaderMap::new()),
        Err(DownloadError::Unsupported)
    ));
    play["durl"] = json!([{"url":"file:///private/video.mp4"}]);
    assert!(matches!(
        bilibili::parse_play(&play, HeaderMap::new()),
        Err(DownloadError::InvalidSource)
    ));
}

#[test]
fn bilibili_uses_standard_cdn_backups_without_opening_pcdn_ports() {
    let mut play = dash();
    play["dash"]["video"][0]["baseUrl"] = json!("https://pcdn.example.test:8082/video.mp4");
    play["dash"]["video"][0]["backupUrl"] = json!(["https://media.example.test/backup.mp4"]);
    let parsed = bilibili::parse_play(&play, HeaderMap::new()).unwrap();
    assert!(
        parsed
            .variants
            .iter()
            .any(|v| v.media.video.path() == "/backup.mp4")
    );
    assert!(
        parsed
            .variants
            .iter()
            .all(|v| v.media.video.port_or_known_default() == Some(443))
    );
}

#[test]
fn douyin_router_data_requires_the_requested_video() {
    let html = router(
        "12345",
        "https://media.example.test/sample.mp4?token=private",
    );
    let parsed = douyin::parse_page(&html, "12345", HeaderMap::new()).unwrap();
    assert_eq!(parsed.title, "合成抖音样本");
    assert_eq!(parsed.duration, Some(2.0));
    assert!(parsed.variants[0].media.video.query().is_some());
    assert!(matches!(
        douyin::parse_page(&html, "99999", HeaderMap::new()),
        Err(DownloadError::PlatformRestricted)
    ));
    assert!(douyin::parse_page("<html>请完成验证</html>", "12345", HeaderMap::new()).is_err());
}

#[test]
fn douyin_render_data_and_bitrate_variants_are_supported() {
    let item = json!({"aweme_id":"12345","desc":"测试","video":{"duration":2000,"bit_rate":[
        {"bit_rate":200,"play_addr":{"height":720,"url_list":["https://media.example.test/720.mp4"]}},
        {"bit_rate":100,"play_addr":{"height":360,"url_list":["https://media.example.test/360.mp4"]}}
    ]}});
    let encoded = percent_encoding::utf8_percent_encode(
        &item.to_string(),
        percent_encoding::NON_ALPHANUMERIC,
    )
    .to_string();
    let html = format!("<script id=\"RENDER_DATA\" type=\"application/json\">{encoded}</script>");
    let parsed = douyin::parse_page(&html, "12345", HeaderMap::new()).unwrap();
    assert_eq!(parsed.variants.len(), 2);
    assert_eq!(parsed.variants[0].view.height, Some(720));
}

#[test]
fn douyin_rejects_image_posts_and_local_protocols() {
    let html = router("12345", "file:///private.mp4");
    assert!(matches!(
        douyin::parse_page(&html, "12345", HeaderMap::new()),
        Err(DownloadError::InvalidSource)
    ));
    let html = format!(
        "window._ROUTER_DATA = {};",
        json!({"aweme_id":"12345","images":[{}],"video":{}})
    );
    assert!(matches!(
        douyin::parse_page(&html, "12345", HeaderMap::new()),
        Err(DownloadError::Unsupported)
    ));
}

pub(crate) fn dash() -> Value {
    json!({"timelength":2000,"dash":{"video":[
        {"codecs":"avc1.64001F","height":360,"width":640,"bandwidth":100,"baseUrl":"https://media.example.test/video.mp4"},
        {"codecs":"avc1.64001F","height":720,"width":1280,"bandwidth":200,"base_url":"https://media.example.test/video.mp4"},
        {"codecs":"hev1.1.6","height":1080,"baseUrl":"https://media.example.test/hevc.mp4"}
    ],"audio":[{"codecs":"mp4a.40.2","bandwidth":100,"baseUrl":"https://media.example.test/audio.mp4"}]}})
}

pub(crate) fn router(id: &str, media: &str) -> String {
    format!(
        "<script>window._ROUTER_DATA = {}; function after() {{}}</script>",
        json!({"loaderData":{"video_(id)/page":{"videoInfoRes":{"item_list":[{"aweme_id":id,"desc":"合成抖音样本","video":{"duration":2000,"width":160,"height":90,"play_addr":{"url_list":[media]}}}]}}}})
    )
}
