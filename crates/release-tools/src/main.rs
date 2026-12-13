//! 发布前核验签名和版本绑定；只读公钥，不接触私钥。
use std::collections::BTreeMap;
use std::fs::File;
use std::io::Read;
use std::path::Path;

use base64::Engine as _;
use minisign_verify::{PublicKey, Signature};
use sha2::{Digest, Sha256};

const MAX_ARTIFACT: u64 = 1024 * 1024 * 1024;

fn regular(path: &Path, limit: u64) -> Result<File, &'static str> {
    let metadata = std::fs::symlink_metadata(path).map_err(|_| "发布文件不可读")?;
    if !metadata.is_file() || metadata.file_type().is_symlink() || metadata.len() > limit {
        return Err("发布输入必须是大小受限的普通文件");
    }
    let file = File::open(path).map_err(|_| "发布文件不可读")?;
    let opened = file.metadata().map_err(|_| "发布文件不可读")?;
    if !opened.is_file() || opened.len() != metadata.len() {
        return Err("发布输入在读取时变化");
    }
    Ok(file)
}

fn encoded(path: &Path, limit: u64) -> Result<String, &'static str> {
    let file = regular(path, limit)?;
    let mut text = String::new();
    file.take(limit + 1)
        .read_to_string(&mut text)
        .map_err(|_| "签名或公钥编码无效")?;
    if text.len() as u64 > limit {
        return Err("签名或公钥过大");
    }
    let text = text.trim();
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(text)
        .map_err(|_| "只接受 Tauri 生成的 base64 签名或公钥")?;
    String::from_utf8(bytes).map_err(|_| "签名或公钥编码无效")
}

fn signed_version(comment: &str) -> Option<&str> {
    let mut versions = comment
        .split('\t')
        .filter_map(|item| item.strip_prefix("version:"));
    let first = versions.next()?;
    versions.next().is_none().then_some(first)
}

fn verify(arguments: &BTreeMap<String, String>) -> Result<serde_json::Value, &'static str> {
    if arguments.len() != 4 {
        return Err("需要 --public-key、--signature、--artifact、--version");
    }
    let get = |name: &str| arguments.get(name).ok_or("发布验证参数缺失");
    let version = semver::Version::parse(get("--version")?).map_err(|_| "版本必须是标准 SemVer")?;
    let key = PublicKey::decode(&encoded(Path::new(get("--public-key")?), 4096)?)
        .map_err(|_| "更新公钥无效")?;
    let signature = Signature::decode(&encoded(Path::new(get("--signature")?), 16384)?)
        .map_err(|_| "更新签名无效")?;
    if signed_version(signature.trusted_comment()) != Some(version.to_string().as_str()) {
        return Err("更新签名绑定的版本与发布版本不一致");
    }
    let mut verifier = key
        .verify_stream(&signature)
        .map_err(|_| "签名算法或公钥不匹配")?;
    let mut artifact = regular(Path::new(get("--artifact")?), MAX_ARTIFACT)?;
    if artifact.metadata().map_err(|_| "发布文件不可读")?.len() == 0 {
        return Err("不能发布空安装包");
    }
    let mut digest = Sha256::new();
    let mut size = 0u64;
    let mut buffer = [0u8; 65536];
    loop {
        let read = artifact.read(&mut buffer).map_err(|_| "安装包读取失败")?;
        if read == 0 {
            break;
        }
        size = size.checked_add(read as u64).ok_or("安装包过大")?;
        if size > MAX_ARTIFACT {
            return Err("安装包过大");
        }
        verifier.update(&buffer[..read]);
        digest.update(&buffer[..read]);
    }
    verifier
        .finalize()
        .map_err(|_| "安装包签名校验失败，请勿发布")?;
    let sha256 = digest
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    Ok(serde_json::json!({"sha256":sha256,"size":size}))
}

fn arguments() -> Result<BTreeMap<String, String>, &'static str> {
    let mut values = std::env::args().skip(1);
    if values.next().as_deref() != Some("verify") {
        return Err(
            "用法：media-release-tools verify --public-key <文件> --signature <文件> --artifact <文件> --version <版本>",
        );
    }
    let mut result = BTreeMap::new();
    while let Some(flag) = values.next() {
        if !["--public-key", "--signature", "--artifact", "--version"].contains(&flag.as_str()) {
            return Err("未知发布验证参数");
        }
        let value = values.next().ok_or("发布验证参数缺少值")?;
        if result.insert(flag, value).is_some() {
            return Err("发布验证参数重复");
        }
    }
    Ok(result)
}

fn main() {
    match arguments().and_then(|input| verify(&input)) {
        Ok(report) => println!("{report}"),
        Err(message) => {
            eprintln!("{message}");
            std::process::exit(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signed_version_is_a_separate_unique_trusted_field() {
        assert_eq!(
            signed_version("timestamp:1\tfile:a\tversion:1.2.3"),
            Some("1.2.3")
        );
        assert_eq!(signed_version("timestamp:1\tfile:version:1.2.3"), None);
        assert_eq!(signed_version("version:1.2.3\tversion:1.2.4"), None);
    }

    #[test]
    fn missing_signing_inputs_fail_closed() {
        let arguments = BTreeMap::from([
            ("--version".into(), "1.2.3".into()),
            ("--public-key".into(), "/missing/key".into()),
            ("--signature".into(), "/missing/signature".into()),
            ("--artifact".into(), "/missing/artifact".into()),
        ]);
        assert!(verify(&arguments).is_err());
    }
}
