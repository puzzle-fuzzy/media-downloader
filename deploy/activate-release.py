#!/usr/bin/env python3
"""Verify and atomically activate this project's uploaded static preview release.

Uses Python 3.8+ standard library only. This is not a signing tool: the archive
must come from release:prepare and build-distribution, with its SHA-256 supplied
by the deployer. Older releases are retained for rollback.
"""

import argparse
import datetime
import fcntl
import gzip
import hashlib
import json
import os
from pathlib import Path
import re
import secrets
import shutil
import stat
import sys
import tarfile
import tempfile


PROJECT_ROOT = Path("/srv/media-downloader")
UPLOAD_ROOT = Path("/root/media-downloader-deploy-stage")
ORIGIN = "https://media.yxswy.com"
MAX_TOTAL = 4 * 1024 ** 3
MAX_ARTIFACT = 1024 ** 3
MAX_ENTRIES = 20000
MAX_METADATA = 256 * 1024
VERSION = re.compile(r"(?:0|[1-9]\d*)\.(?:0|[1-9]\d*)\.(?:0|[1-9]\d*)(?:-[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*)?\Z")


class DeploymentError(Exception):
    pass


class BoundedTarInfo(tarfile.TarInfo):
    @classmethod
    def frombuf(cls, buffer, encoding, errors):
        member = super().frombuf(buffer, encoding, errors)
        if member.size < 0 or member.size > MAX_TOTAL:
            raise DeploymentError("归档条目大小无效或超过 4 GiB")
        if member.type in (tarfile.XHDTYPE, tarfile.XGLTYPE, tarfile.GNUTYPE_LONGNAME, tarfile.GNUTYPE_LONGLINK) and member.size > 1024 ** 2:
            raise DeploymentError("归档扩展路径元数据过大")
        return member


class BoundedExpandedStream:
    def __init__(self, source):
        self.source = source
        self.total = 0

    def read(self, size=-1):
        # Include tar headers and padding, preventing compressed metadata bombs.
        remaining = MAX_TOTAL + 64 * 1024 ** 2 - self.total
        block = self.source.read(min(size if size >= 0 else remaining + 1, remaining + 1))
        self.total += len(block)
        if self.total > MAX_TOTAL + 64 * 1024 ** 2:
            raise DeploymentError("归档解压流超过大小限制")
        return block


def require_directory(path):
    info = path.lstat()
    if not stat.S_ISDIR(info.st_mode) or stat.S_ISLNK(info.st_mode):
        raise DeploymentError("项目、暂存和版本目录必须是普通目录，不能为符号链接")


def require_file(path, maximum):
    info = path.lstat()
    if not stat.S_ISREG(info.st_mode) or not 0 < info.st_size <= maximum:
        raise DeploymentError("发布文件必须是大小受限的普通非空文件")
    return info


def digest_stream(source, maximum):
    digest = hashlib.sha256()
    total = 0
    while True:
        block = source.read(1024 * 1024)
        if not block:
            break
        total += len(block)
        if total > maximum:
            raise DeploymentError("发布文件超过大小限制")
        digest.update(block)
    return digest.hexdigest(), total


def unique_fields(pairs):
    value = {}
    for key, item in pairs:
        if key in value:
            raise DeploymentError("发布 JSON 含重复字段")
        value[key] = item
    return value


def read_json(path):
    require_file(path, MAX_METADATA)
    with path.open("r", encoding="utf-8") as source:
        return json.load(source, object_pairs_hook=unique_fields)


def current_release(root, releases):
    public = root / "public"
    if not stat.S_ISLNK(public.lstat().st_mode):
        raise DeploymentError("public 必须已经是指向本项目 releases 内版本目录的符号链接")
    target = public.resolve(strict=True)
    # Releases are direct children, avoiding another project's path or nested links.
    if target.parent != releases.resolve(strict=True):
        raise DeploymentError("public 的实际目标不在本项目 releases 目录内")
    require_directory(target)
    return target


def safe_parts(member):
    name = member.name
    if not isinstance(name, str) or len(name) > 4096 or name.startswith("/") or "\\" in name or "\0" in name:
        raise DeploymentError("归档含绝对路径或无效路径")
    raw = name.split("/")
    if ".." in raw:
        raise DeploymentError("归档路径不能包含 ..")
    parts = tuple(part for part in raw if part not in ("", "."))
    if any(part.startswith(".") for part in parts):
        raise DeploymentError("归档不能公开隐藏路径或暂存资料")
    if not (member.isdir() or member.isreg()) or member.issym() or member.islnk() or member.sparse is not None:
        raise DeploymentError("归档只允许普通目录和文件，不能包含链接或特殊文件")
    if member.isdir() and member.size != 0:
        raise DeploymentError("归档目录不能携带文件数据")
    if not parts and not member.isdir():
        raise DeploymentError("归档根路径不能是文件")
    return parts


def make_parents(stage, parts):
    current = stage
    for part in parts:
        current = current / part
        try:
            current.mkdir(mode=0o755)
        except FileExistsError:
            require_directory(current)
        os.chmod(str(current), 0o755)


def unpack(source, stage):
    total = 0
    count = 0
    seen = set()
    # Stream rather than collecting all headers; never use extract/extractall.
    with gzip.GzipFile(fileobj=source, mode="rb") as expanded, tarfile.open(fileobj=BoundedExpandedStream(expanded), mode="r|", tarinfo=BoundedTarInfo) as archive:
        for member in archive:
            count += 1
            if count > MAX_ENTRIES:
                raise DeploymentError("归档条目过多")
            parts = safe_parts(member)
            if not parts:
                continue
            if parts in seen:
                raise DeploymentError("归档含重复目标路径")
            seen.add(parts)
            destination = stage.joinpath(*parts)
            make_parents(stage, parts[:-1])
            if member.isdir():
                make_parents(stage, parts)
                continue
            if member.size < 0:
                raise DeploymentError("归档文件大小无效")
            total += member.size
            if total > MAX_TOTAL:
                raise DeploymentError("归档解压后的文件总量超过 4 GiB")
            flags = os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW
            descriptor = os.open(str(destination), flags, 0o644)
            with os.fdopen(descriptor, "wb") as output:
                content = archive.extractfile(member)
                if content is None:
                    raise DeploymentError("无法读取归档普通文件")
                remaining = member.size
                with content:
                    while remaining:
                        block = content.read(min(1024 * 1024, remaining))
                        if not block:
                            raise DeploymentError("归档文件数据不完整")
                        output.write(block)
                        remaining -= len(block)
                output.flush()
                os.fchmod(output.fileno(), 0o644)
                os.fsync(output.fileno())


def validate_release(stage):
    # Asset presence also prevents switching to an incomplete HTML-only upload.
    for name in ("index.html", "styles.css", "download.js", "favicon.svg"):
        require_file(stage / name, 1024 ** 2)
    catalog = read_json(stage / "data/release.json")
    latest = read_json(stage / "updates/latest.json")
    if not isinstance(catalog, dict) or catalog.get("schemaVersion") != 1 or catalog.get("status") != "available":
        raise DeploymentError("公开分发信息必须包含真实可下载的预览版本")
    release = catalog.get("release")
    if not isinstance(release, dict) or release.get("channel") != "preview":
        raise DeploymentError("本次仅允许明确标注的预览版本")
    version = release.get("version")
    if not isinstance(version, str) or VERSION.fullmatch(version) is None:
        raise DeploymentError("发布版本无效")
    if not isinstance(latest, dict) or latest.get("version") != version:
        raise DeploymentError("下载页版本与更新清单不一致")
    if release.get("publishedAt") != latest.get("pub_date") or release.get("notes") != latest.get("notes"):
        raise DeploymentError("下载页版本说明与更新清单不一致")
    platforms = latest.get("platforms")
    downloads = release.get("downloads")
    if not isinstance(platforms, dict) or set(platforms) != {"darwin-aarch64"}:
        raise DeploymentError("当前预览只允许已验证的 macOS Apple 芯片平台")
    if not isinstance(downloads, list) or len(downloads) != 1 or not isinstance(downloads[0], dict):
        raise DeploymentError("下载页平台信息无效")
    download = downloads[0]
    entry = platforms["darwin-aarch64"]
    if not isinstance(entry, dict) or download.get("platform") != "darwin-aarch64":
        raise DeploymentError("平台下载与更新条目不一致")
    if download.get("codeSigning") != "unsigned" or download.get("mediaTools") not in ("included", "external"):
        raise DeploymentError("预览包必须如实标注系统签名与媒体工具状态")
    digest = download.get("sha256")
    if not isinstance(digest, str) or re.fullmatch(r"[a-f0-9]{64}", digest) is None:
        raise DeploymentError("下载包摘要格式无效")
    filename = "media-downloader_{}_darwin-aarch64.app.tar.gz".format(version)
    relative = "updates/objects/{}/{}".format(digest, filename)
    expected_url = ORIGIN + "/" + relative
    if entry.get("url") != expected_url or download.get("url") not in (expected_url, "/" + relative) or download.get("fileName") != filename:
        raise DeploymentError("更新包必须位于本站 HTTPS 内容寻址目录，且与下载信息一致")
    artifact = stage / relative
    info = require_file(artifact, MAX_ARTIFACT)
    if type(download.get("size")) is not int or download["size"] != info.st_size:
        raise DeploymentError("下载包实际大小与公开信息不一致")
    with artifact.open("rb") as source:
        actual_digest, _ = digest_stream(source, MAX_ARTIFACT)
    if actual_digest != digest:
        raise DeploymentError("下载包实际 SHA-256 与公开信息不一致")
    signature = artifact.with_name(artifact.name + ".sig")
    require_file(signature, 16384)
    expected_signature = entry.get("signature")
    if not isinstance(expected_signature, str) or not expected_signature.strip() or signature.read_text(encoding="utf-8").strip() != expected_signature.strip():
        raise DeploymentError("更新包签名文件与清单不一致")
    history = read_json(stage / "updates/releases" / (version + ".json"))
    if history != latest:
        raise DeploymentError("最新更新清单与不可变版本记录不一致")
    return version


def sync_directory(path):
    descriptor = os.open(str(path), os.O_RDONLY | os.O_DIRECTORY)
    try:
        os.fsync(descriptor)
    finally:
        os.close(descriptor)


def activate(archive_path, expected_digest):
    if re.fullmatch(r"[a-f0-9]{64}", expected_digest) is None:
        raise DeploymentError("--sha256 必须是 64 位小写十六进制摘要")
    require_directory(PROJECT_ROOT)
    root = PROJECT_ROOT.resolve(strict=True)
    releases = root / "releases"
    require_directory(releases)
    require_directory(UPLOAD_ROOT)
    archive_path = Path(os.path.abspath(str(archive_path)))
    if archive_path.parent.resolve(strict=True) != UPLOAD_ROOT.resolve(strict=True) or not archive_path.name.endswith(".tar.gz"):
        raise DeploymentError("归档必须位于本项目固定上传暂存目录内")
    archive_path = UPLOAD_ROOT.resolve(strict=True) / archive_path.name
    require_file(archive_path, MAX_TOTAL)
    lock_descriptor = os.open(str(root / ".activate.lock"), os.O_RDWR | os.O_CREAT | os.O_NOFOLLOW, 0o600)
    with os.fdopen(lock_descriptor, "r+") as lock:
        if not stat.S_ISREG(os.fstat(lock.fileno()).st_mode):
            raise DeploymentError("项目部署锁不是普通文件")
        try:
            fcntl.flock(lock.fileno(), fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            raise DeploymentError("本项目已有部署切换正在进行")
        old = current_release(root, releases)
        flags = os.O_RDONLY | os.O_NOFOLLOW
        descriptor = os.open(str(archive_path), flags)
        stage = None
        temporary_link = None
        switched = False
        try:
            with os.fdopen(descriptor, "rb") as source:
                before = os.fstat(source.fileno())
                if not stat.S_ISREG(before.st_mode):
                    raise DeploymentError("上传归档不是普通文件")
                actual_digest, _ = digest_stream(source, MAX_TOTAL)
                if actual_digest != expected_digest:
                    raise DeploymentError("上传归档 SHA-256 不匹配，未切换")
                source.seek(0)
                prefix = "release-{}-".format(datetime.datetime.utcnow().strftime("%Y%m%dT%H%M%SZ"))
                stage = Path(tempfile.mkdtemp(prefix=prefix, dir=str(releases)))
                unpack(source, stage)
                after = os.fstat(source.fileno())
                if (before.st_size, before.st_mtime_ns, before.st_ino) != (after.st_size, after.st_mtime_ns, after.st_ino):
                    raise DeploymentError("上传归档在校验期间发生变化，未切换")
            version = validate_release(stage)
            os.chmod(str(stage), 0o755)
            sync_directory(stage)
            sync_directory(releases)
            if current_release(root, releases) != old:
                raise DeploymentError("public 在部署期间已被其他操作更改，未切换")
            temporary_link = root / (".public-" + secrets.token_hex(12))
            os.symlink(os.path.relpath(str(stage), str(root)), str(temporary_link))
            os.replace(str(temporary_link), str(root / "public"))
            switched = True
            sync_directory(root)
            return {"version": version, "newPath": str(stage), "oldPath": str(old)}
        finally:
            if temporary_link is not None:
                try:
                    temporary_link.unlink()
                except FileNotFoundError:
                    pass
            if stage is not None and not switched:
                shutil.rmtree(str(stage))


def main():
    parser = argparse.ArgumentParser(description="验证本站上传归档后原子切换 public，保留所有旧版本；不修改 Nginx 或其他项目。")
    parser.add_argument("--archive", required=True, help="/root/media-downloader-deploy-stage/ 内的 .tar.gz 归档")
    parser.add_argument("--sha256", required=True, help="本机构建归档的 64 位 SHA-256")
    arguments = parser.parse_args()
    try:
        print(json.dumps(activate(arguments.archive, arguments.sha256), ensure_ascii=False))
    except (DeploymentError, OSError, ValueError, tarfile.TarError) as error:
        print("部署切换失败：{}".format(error), file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
