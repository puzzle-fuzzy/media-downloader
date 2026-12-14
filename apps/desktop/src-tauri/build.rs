use base64::Engine as _;
use std::{env, fs, path::PathBuf};

fn main() {
    if env::var_os("CARGO_FEATURE_MEDIA_FIXTURES").is_some()
        && env::var("PROFILE").as_deref() != Ok("debug")
    {
        panic!("隔离媒体验收仅允许 debug 构建，不能进入正式发行");
    }
    println!("cargo:rerun-if-env-changed=MEDIA_DOWNLOADER_UPDATER_PUBLIC_KEY");
    println!("cargo:rerun-if-env-changed=MEDIA_DOWNLOADER_UPDATER_TEST_ENDPOINT");
    let root = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("manifest directory"))
        .ancestors()
        .nth(3)
        .expect("repository root")
        .to_path_buf();
    let public_key_path = root.join("release/updater.pubkey");
    println!("cargo:rerun-if-changed={}", public_key_path.display());
    let supplied = env::var("MEDIA_DOWNLOADER_UPDATER_PUBLIC_KEY").unwrap_or_default();
    let supplied = supplied.trim();
    let fixed = match fs::read_to_string(&public_key_path) {
        Ok(value) => Some(value.trim().to_owned()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(_) => panic!("无法读取固定的更新公钥文件 release/updater.pubkey"),
    };
    let test_endpoint = env::var("MEDIA_DOWNLOADER_UPDATER_TEST_ENDPOINT").unwrap_or_default();
    let fixture =
        env::var_os("CARGO_FEATURE_UPDATER_FIXTURES").is_some() && !test_endpoint.trim().is_empty();
    if fixture && env::var("PROFILE").as_deref() != Ok("debug") {
        panic!("隔离更新验收仅允许 debug 构建，不能进入正式发行");
    }
    let public_key = if fixture {
        if supplied.is_empty() {
            panic!("隔离更新验收必须显式提供临时公钥");
        }
        supplied.to_owned()
    } else {
        if let Some(fixed) = &fixed {
            if !supplied.is_empty() && supplied != fixed {
                panic!("编译公钥与固定文件 release/updater.pubkey 不一致");
            }
        } else if env::var("PROFILE").as_deref() == Ok("release") {
            panic!("正式发行缺少 release/updater.pubkey，不能构建可交付版本");
        }
        fixed.unwrap_or_else(|| supplied.to_owned())
    };
    if env::var("PROFILE").as_deref() == Ok("release") {
        let valid = base64::engine::general_purpose::STANDARD
            .decode(public_key.trim())
            .ok()
            .and_then(|bytes| String::from_utf8(bytes).ok())
            .is_some_and(|text| minisign_verify::PublicKey::decode(&text).is_ok());
        if !valid {
            panic!("正式发行更新公钥无效，不能构建可交付版本");
        }
    }
    if public_key.len() > 16_384 {
        panic!("更新公钥文件过大");
    }
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("output directory"));
    fs::write(out.join("updater-public-key"), public_key)
        .expect("write embedded updater public key");
    fs::write(
        out.join("updater-test-endpoint"),
        if fixture { test_endpoint.trim() } else { "" },
    )
    .expect("write isolated updater endpoint");
    tauri_build::build();
}
