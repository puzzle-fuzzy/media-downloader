// 仅构建本机静态分发目录。签名校验由 release:prepare 完成；此处重新核对实际字节与内容地址。
import { createHash } from "node:crypto";
import { constants } from "node:fs";
import { copyFile, lstat, mkdir, readFile, readdir, realpath, rm, writeFile } from "node:fs/promises";
import { basename, dirname, join, relative, resolve, sep } from "node:path";
import { fileURLToPath } from "node:url";

const SITE = fileURLToPath(new URL("../site/", import.meta.url));
const ORIGIN = "https://media.yxswy.com";
const MAX_ARTIFACT = 1024 ** 3;
const MAX_METADATA = 256 * 1024;
const ASSETS = ["index.html", "styles.css", "download.js", "favicon.svg"];
const MEDIA_SOURCE = fileURLToPath(new URL("../.artifacts/media-tools/public/third-party/ffmpeg-9.1/", import.meta.url));
const MEDIA_MATERIALS = ["index.html", "ffmpeg-9.1.tar.xz", "ffmpeg-9.1.tar.xz.asc", "ffmpeg-devel.asc", "COPYING.LGPLv2.1", "LICENSE.md", "NOTICE.txt", "BUILD.md", "README.md", "build-macos.ts", "config.h", "config.mak", "manifest.json", "changes.diff"];
// 与分发页保持相同版本范围；正式构建入口当前只接受 X.Y.Z。
const VERSION = /^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)(?:-[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*)?$/;
type Entry = { url: string; signature: string };
type Manifest = { version: string; pub_date: string; notes: string; platforms: Record<string, Entry> };
type Download = { platform: string; url: string; fileName: string; size: number; sha256: string; minimumSystem: string; codeSigning: "unsigned"; mediaTools: "included" | "external" };
export type DistributionOptions = { output: string; release?: string; mediaTools?: "included" | "external" };

function record(value: unknown): value is Record<string, unknown> {
  return value !== null && typeof value === "object" && !Array.isArray(value);
}

function text(value: unknown, maximum: number): string {
  if (typeof value !== "string" || !value.trim() || value.length > maximum || value.includes("\0")) throw new Error("发布清单含无效文字字段");
  return value;
}

function contains(parent: string, child: string) {
  const subpath = relative(parent, child);
  return subpath === "" || (subpath !== ".." && !subpath.startsWith(`..${sep}`) && !subpath.startsWith(sep));
}

async function directory(path: string) {
  const info = await lstat(path);
  if (!info.isDirectory() || info.isSymbolicLink()) throw new Error("发布输入目录不能是符号链接");
}

async function regular(path: string, maximum: number) {
  const info = await lstat(path);
  if (!info.isFile() || info.isSymbolicLink() || info.size <= 0 || info.size > maximum) throw new Error("发布输入必须是大小受限的普通非空文件");
  return info;
}

async function readText(path: string, maximum: number) {
  await regular(path, maximum);
  const bytes = await readFile(path);
  if (bytes.length > maximum) throw new Error("发布信息过大");
  return new TextDecoder("utf-8", { fatal: true }).decode(bytes);
}

function manifest(value: unknown): Manifest {
  if (!record(value) || !record(value.platforms) || Object.keys(value).sort().join(",") !== "notes,platforms,pub_date,version") throw new Error("更新清单格式无效");
  const version = text(value.version, 80);
  if (!VERSION.test(version) || version.split("+", 1)[0].split("-").slice(1).join("-").split(".").some((part) => /^0\d+$/.test(part))) throw new Error("更新清单版本无效");
  const published = text(value.pub_date, 40);
  if (!/^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d{3})?Z$/.test(published)
    || !Number.isFinite(Date.parse(published))
    || new Date(published).toISOString().replace(".000Z", "Z") !== published.replace(".000Z", "Z")) throw new Error("更新清单发布时间无效");
  const keys = Object.keys(value.platforms);
  if (keys.length !== 1 || keys[0] !== "darwin-aarch64") throw new Error("当前公开预览只允许已验收的 macOS Apple 芯片平台");
  const platform = value.platforms["darwin-aarch64"];
  if (!record(platform) || Object.keys(platform).sort().join(",") !== "signature,url") throw new Error("更新平台字段无效");
  return {
    version,
    pub_date: published,
    notes: text(value.notes, 32768),
    platforms: { "darwin-aarch64": { url: text(platform.url, 2048), signature: text(platform.signature, 16384) } },
  };
}

function artifactAddress(version: string, entry: Entry) {
  const url = new URL(entry.url);
  const match = /^\/updates\/objects\/([a-f0-9]{64})\/([^/]+)$/.exec(url.pathname);
  const fileName = `media-downloader_${version}_darwin-aarch64.app.tar.gz`;
  if (url.origin !== ORIGIN || url.protocol !== "https:" || url.username || url.password || url.search || url.hash
    || !match || match[2] !== fileName) throw new Error("更新产物必须位于专属 HTTPS 域名的内容寻址目录");
  return { sha256: match[1], fileName, relative: join("updates", "objects", match[1], fileName), url: url.href };
}

async function hash(path: string) {
  const digest = createHash("sha256");
  let size = 0;
  for await (const bytes of Bun.file(path).stream()) {
    size += bytes.length;
    if (size > MAX_ARTIFACT) throw new Error("更新包超过 1 GiB 边界");
    digest.update(bytes);
  }
  if (!size) throw new Error("不能公开空更新包");
  return { size, sha256: digest.digest("hex") };
}

/** 输入应来自已通过真实签名验证的 release:prepare。本工具不读取私钥、不上传、不调用 Cargo。 */
export async function buildDistribution(options: DistributionOptions) {
  if (!options.output || (options.mediaTools !== undefined && !["included", "external"].includes(options.mediaTools))) throw new Error("分发构建选项无效");
  const requested = resolve(options.output);
  // 父目录必须已经存在，以原子 mkdir 保证拒绝覆盖，失败时只删除本次创建的目录。
  const output = join(await realpath(dirname(requested)), basename(requested));
  const site = await realpath(SITE);
  const release = options.release ? await realpath(resolve(options.release)) : undefined;
  if (options.release) await directory(resolve(options.release));
  if ([site, ...(release ? [release] : [])].some((input) => contains(input, output) || contains(output, input))) throw new Error("分发输入与输出不能相同或互相包含");
  try { await mkdir(output, { mode: 0o755 }); }
  catch (error) {
    if ((error as NodeJS.ErrnoException).code === "EEXIST") throw new Error("输出目录已经存在，拒绝覆盖；请指定一个新目录");
    throw error;
  }
  try {
    for (const name of ASSETS) {
      await regular(join(site, name), 1024 ** 2);
      await copyFile(join(site, name), join(output, name), constants.COPYFILE_EXCL);
    }
    await mkdir(join(output, "data"), { mode: 0o755 });
    if (options.mediaTools === "included") {
      await directory(MEDIA_SOURCE);
      const destination = join(output, "third-party/ffmpeg-9.1");
      await mkdir(destination, { recursive: true, mode: 0o755 });
      for (const name of MEDIA_MATERIALS) {
        const source = join(MEDIA_SOURCE, name);
        if (name !== "changes.diff") await regular(source, 32 * 1024 ** 2);
        else {
          const info = await lstat(source);
          if (!info.isFile() || info.isSymbolicLink() || info.size !== 0) throw new Error("FFmpeg 原始源码差异记录与未修改发行不一致");
        }
        await copyFile(source, join(destination, name), constants.COPYFILE_EXCL);
      }
    }
    if (!release) {
      await writeFile(join(output, "data/release.json"), `${JSON.stringify({ schemaVersion: 1, status: "unavailable", message: "安装包正在准备，尚未开放下载。", release: null }, null, 2)}\n`, { flag: "wx", mode: 0o644 });
      return { status: "unavailable" as const, output };
    }
    await directory(join(release, "updates"));
    await directory(join(release, "updates/objects"));
    await directory(join(release, "updates/releases"));
    const latestText = await readText(join(release, "updates/latest.json"), MAX_METADATA);
    const latest = manifest(JSON.parse(latestText));
    const names = (await readdir(join(release, "updates/releases"))).filter((name) => !name.startsWith(".") && name.endsWith(".json")).sort();
    if (!names.includes(`${latest.version}.json`)) throw new Error("最新清单缺少对应的不可变版本记录");
    const checked = new Map<string, Download>();
    await mkdir(join(output, "updates/releases"), { recursive: true, mode: 0o755 });
    for (const name of names) {
      const historyText = await readText(join(release, "updates/releases", name), MAX_METADATA);
      const history = manifest(JSON.parse(historyText));
      if (name !== `${history.version}.json` || (history.version === latest.version && historyText !== latestText)) throw new Error("不可变版本记录与更新清单不一致");
      const entry = history.platforms["darwin-aarch64"];
      const address = artifactAddress(history.version, entry);
      await directory(join(release, "updates/objects", address.sha256));
      const source = join(release, address.relative);
      const sourceInfo = await regular(source, MAX_ARTIFACT);
      const signature = await readText(`${source}.sig`, 16384);
      if (signature.trim() !== entry.signature.trim()) throw new Error("更新包签名文件与清单不一致");
      let download = checked.get(address.relative);
      if (!download) {
        const target = join(output, address.relative);
        await mkdir(dirname(target), { recursive: true, mode: 0o755 });
        await copyFile(source, target, constants.COPYFILE_EXCL);
        // 校验复制后的真实字节，防止输入在复制期间变化或源目录被改写。
        const copied = await hash(target);
        if (copied.sha256 !== address.sha256 || copied.size !== sourceInfo.size) throw new Error("更新包实际内容与地址摘要或文件大小不一致");
        await writeFile(`${target}.sig`, signature, { flag: "wx", mode: 0o644 });
        download = { platform: "darwin-aarch64", url: address.url, fileName: address.fileName, size: copied.size, sha256: copied.sha256, minimumSystem: "macOS 13 或更高版本", codeSigning: "unsigned", mediaTools: options.mediaTools ?? "external" };
        checked.set(address.relative, download);
      }
      await writeFile(join(output, "updates/releases", name), historyText, { flag: "wx", mode: 0o644 });
    }
    const current = artifactAddress(latest.version, latest.platforms["darwin-aarch64"]);
    const download = checked.get(current.relative);
    if (!download) throw new Error("没有验证到当前版本的真实更新包");
    const catalog = { schemaVersion: 1, status: "available", release: { channel: "preview", version: latest.version, publishedAt: latest.pub_date, notes: latest.notes, downloads: [download] } };
    await writeFile(join(output, "data/release.json"), `${JSON.stringify(catalog, null, 2)}\n`, { flag: "wx", mode: 0o644 });
    await writeFile(join(output, "updates/latest.json"), latestText, { flag: "wx", mode: 0o644 });
    return { status: "available" as const, version: latest.version, output };
  } catch (error) {
    await rm(output, { recursive: true, force: true });
    throw error;
  }
}

if (import.meta.main) {
  try {
    const args = Bun.argv.slice(2);
    const fields = new Map<string, string>();
    for (let index = 0; index < args.length; index += 2) {
      const key = args[index], value = args[index + 1];
      if (!["--output", "--release", "--media-tools"].includes(key) || !value || value.startsWith("--") || fields.has(key)) throw new Error("用法：bun scripts/build-distribution.ts --output <新目录> [--release <已验证发布目录>] [--media-tools included|external]");
      fields.set(key, value);
    }
    if (!fields.has("--output")) throw new Error("必须指定新的 --output 分发目录，且其父目录须已存在");
    const result = await buildDistribution({ output: fields.get("--output")!, release: fields.get("--release"), mediaTools: fields.get("--media-tools") as DistributionOptions["mediaTools"] });
    console.log(result.status === "available" ? `已构建 ${result.version} 的未签名 macOS Apple 芯片预览分发目录；尚未上传。` : "已构建未发布状态的静态分发页；尚未上传。");
  } catch (error) {
    console.error(error instanceof Error ? error.message : "静态分发构建失败");
    process.exitCode = 1;
  }
}
