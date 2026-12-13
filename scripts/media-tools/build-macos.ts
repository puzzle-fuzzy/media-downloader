import { createHash } from "node:crypto";
import { chmod, copyFile, cp, lstat, mkdir, rename, writeFile } from "node:fs/promises";
import path from "node:path";
import { fileURLToPath } from "node:url";

// 专用的独立媒体子进程：不使用开发机的 pkgx/Homebrew FFmpeg，不链接到应用。
const ROOT = path.resolve(fileURLToPath(new URL("../..", import.meta.url)));
const VERSION = "9.1";
const SOURCE_SHA256 = "1a4d394ae63d190a526cd052eb4415c156b5c5e2df37efab41a7de0b8fde2433";
const SIGNER = "FCF986EA15E6E293A5644F10B4322F04D67658D8";
const FOLDER = path.join(ROOT, ".artifacts/media-tools");
const DOWNLOADS = path.join(FOLDER, "downloads");
const SOURCE = path.join(FOLDER, `ffmpeg-${VERSION}`);
const BUILD = path.join(FOLDER, "build-darwin-aarch64");
const OUTPUT = path.join(FOLDER, "darwin-aarch64");
const MATERIALS = path.join(FOLDER, "public/third-party", `ffmpeg-${VERSION}`);
const FLAGS = [
  "--prefix=/media-downloader-media-tools", "--cc=clang", "--arch=arm64", "--target-os=darwin",
  "--enable-static", "--disable-shared", "--disable-gpl", "--disable-nonfree", "--disable-version3",
  "--disable-autodetect", "--disable-network", "--disable-doc", "--disable-debug", "--disable-ffplay",
  "--disable-devices", "--enable-indev=lavfi", "--extra-cflags=-mmacosx-version-min=13.0", "--extra-ldflags=-mmacosx-version-min=13.0",
];

async function run(args: string[], cwd = ROOT, log?: string) {
  const process = Bun.spawn(args, { cwd, stdin: "ignore", stdout: "pipe", stderr: "pipe" });
  const [code, stdout, stderr] = await Promise.all([
    process.exited, new Response(process.stdout).text(), new Response(process.stderr).text(),
  ]);
  if (log) await writeFile(log, `${stdout}\n${stderr}`);
  if (code !== 0) throw new Error(`媒体工具构建失败：${args[0]}（${code}）。请检查 .artifacts/media-tools 下的构建记录。`);
  return { stdout, stderr };
}

async function sha256(filename: string): Promise<string> {
  const hash = createHash("sha256");
  for await (const chunk of Bun.file(filename).stream()) hash.update(chunk);
  return hash.digest("hex");
}

async function download(filename: string, url: string) {
  try {
    const info = await lstat(filename);
    if (!info.isFile() || info.isSymbolicLink()) throw new Error("媒体工具下载缓存必须是普通文件");
    return;
  } catch (error) { if ((error as NodeJS.ErrnoException).code !== "ENOENT") throw error; }
  const temporary = `${filename}.partial`;
  await run(["curl", "--fail", "--location", "--retry", "2", "--max-time", "180", "--proto", "=https", url, "--output", temporary]);
  await rename(temporary, filename);
}

function gpg(): string[] {
  if (Bun.which("gpg")) return ["gpg"];
  if (Bun.which("pkgx")) return ["pkgx", "+gnupg.org", "gpg"];
  throw new Error("需要 GnuPG 或 pkgx 的 GnuPG 用于验证 FFmpeg 官方发行签名");
}

const NOTICE = `Media Downloader distributes the unmodified FFmpeg ${VERSION} command-line programs ffmpeg and ffprobe as separate subprocesses.
These programs are licensed under the GNU Lesser General Public License, version 2.1 or later (LGPL-2.1-or-later).
Copyright (c) 2000-2026 the FFmpeg developers. FFmpeg is a trademark of Fabrice Bellard.
Media Downloader does not own FFmpeg. No restriction in Media Downloader limits your rights under the FFmpeg license.
No GPL, nonfree, version3, external codec library, or network component is enabled in this build.
The application does not link to FFmpeg libraries; it invokes these replaceable standalone executables.

Corresponding source, unmodified upstream signature, build instructions, configuration, and full license:
https://media.yxswy.com/third-party/ffmpeg-${VERSION}/

Upstream: https://ffmpeg.org/
License: https://www.gnu.org/licenses/old-licenses/lgpl-2.1.html
Source SHA-256: ${SOURCE_SHA256}
Release signer fingerprint: ${SIGNER}
`;

async function main() {
  if (process.platform !== "darwin" || process.arch !== "arm64") throw new Error("当前脚本只交付 macOS Apple 芯片原生构建，不代表 Intel 或 Windows 已支持");
  await mkdir(DOWNLOADS, { recursive: true });
  const archive = path.join(DOWNLOADS, `ffmpeg-${VERSION}.tar.xz`);
  const signature = `${archive}.asc`;
  const key = path.join(DOWNLOADS, "ffmpeg-devel.asc");
  await download(archive, `https://ffmpeg.org/releases/ffmpeg-${VERSION}.tar.xz`);
  if (await sha256(archive) !== SOURCE_SHA256) throw new Error("FFmpeg 官方源码 SHA-256 与已固定发行资料不一致");
  await download(signature, `https://ffmpeg.org/releases/ffmpeg-${VERSION}.tar.xz.asc`);
  await download(key, "https://ffmpeg.org/ffmpeg-devel.asc");
  const keyring = path.join(FOLDER, "gnupg");
  await mkdir(keyring, { recursive: true, mode: 0o700 });
  await chmod(keyring, 0o700);
  await run([...gpg(), "--homedir", keyring, "--batch", "--import", key]);
  const verified = await run([...gpg(), "--homedir", keyring, "--batch", "--no-auto-key-retrieve", "--status-fd", "1", "--verify", signature, archive]);
  await writeFile(path.join(FOLDER, "source-signature.log"), `${verified.stdout}\n${verified.stderr}`);
  if (!verified.stdout.includes(`[GNUPG:] VALIDSIG ${SIGNER} `)) throw new Error("FFmpeg 源码未由已固定的官方签名指纹验证");
  // 每次重新解包已验证的原始源文件；编译生成物始终留在单独 BUILD 目录。
  await run(["tar", "-xf", archive, "-C", FOLDER]);
  await mkdir(BUILD, { recursive: true });
  await run([path.join(SOURCE, "configure"), ...FLAGS], BUILD, path.join(BUILD, "configure.log"));
  console.log("官方源与签名已验证，正在构建独立 LGPL 媒体工具…");
  await run(["make", "-j8", "ffmpeg", "ffprobe"], BUILD, path.join(BUILD, "build.log"));
  await mkdir(path.join(OUTPUT, "bin"), { recursive: true });
  const metadata: Array<{ name: string; sha256: string; size: number; dependencies: string[] }> = [];
  for (const name of ["ffmpeg", "ffprobe"]) {
    const binary = path.join(BUILD, name);
    const { stdout: format } = await run(["file", binary]);
    if (!format.includes("Mach-O 64-bit executable arm64")) throw new Error("媒体工具不是目标平台的真实 Mach-O arm64 可执行文件");
    const { stdout: linked } = await run(["otool", "-L", binary]);
    const dependencies = linked.split("\n").slice(1).map((line) => line.trim().split(" (", 1)[0]).filter(Boolean);
    if (!dependencies.length || dependencies.some((value) => !value.startsWith("/usr/lib/") && !value.startsWith("/System/Library/"))) {
      throw new Error("媒体工具含非系统动态库依赖，不能作为独立安装包发行");
    }
    const version = await run(["/usr/bin/env", "-i", "PATH=/usr/bin:/bin", binary, "-version"]);
    if (!version.stdout.startsWith(`${name} version ${VERSION} `) || /--enable-(?:gpl|nonfree|version3)/.test(version.stdout)) {
      throw new Error("媒体工具版本或许可配置与固定构建不一致");
    }
    const destination = path.join(OUTPUT, `${name}-aarch64-apple-darwin`);
    await copyFile(binary, destination); await chmod(destination, 0o755);
    await copyFile(binary, path.join(OUTPUT, "bin", name)); await chmod(path.join(OUTPUT, "bin", name), 0o755);
    metadata.push({ name, sha256: await sha256(destination), size: (await lstat(destination)).size, dependencies });
  }
  const licenses = path.join(OUTPUT, "licenses");
  await mkdir(licenses, { recursive: true });
  await mkdir(MATERIALS, { recursive: true });
  for (const filename of ["COPYING.LGPLv2.1", "LICENSE.md"]) {
    await copyFile(path.join(SOURCE, filename), path.join(licenses, filename));
    await copyFile(path.join(SOURCE, filename), path.join(MATERIALS, filename));
  }
  await writeFile(path.join(licenses, "NOTICE.txt"), NOTICE);
  await writeFile(path.join(MATERIALS, "NOTICE.txt"), NOTICE);
  await copyFile(archive, path.join(MATERIALS, path.basename(archive)));
  await copyFile(signature, path.join(MATERIALS, path.basename(signature)));
  await copyFile(key, path.join(MATERIALS, path.basename(key)));
  await copyFile(path.join(BUILD, "config.h"), path.join(MATERIALS, "config.h"));
  await copyFile(path.join(BUILD, "ffbuild/config.mak"), path.join(MATERIALS, "config.mak"));
  await writeFile(path.join(MATERIALS, "changes.diff"), "");
  await copyFile(fileURLToPath(import.meta.url), path.join(MATERIALS, "build-macos.ts"));
  const buildNotes = `# FFmpeg ${VERSION}: corresponding source and build\n\nSource is the unchanged upstream tarball, verified with its detached PGP signature and pinned fingerprint ${SIGNER}. SHA-256: ${SOURCE_SHA256}. No source changes (changes.diff is empty).\n\nBuild platform: macOS arm64 with Xcode command line tools, Bun, make, curl, xz, GnuPG (or pkgx +gnupg.org gpg). Minimum deployment target: macOS 13.0. These tools are separate subprocesses; Media Downloader does not link against libav*.\n\nRebuild from the pristine extracted source into a sibling build directory:\n\n\`\`\`sh\nmkdir build\ncd build\n../ffmpeg-${VERSION}/configure ${FLAGS.map((value) => `'${value}'`).join(" ")}\nmake -j8 ffmpeg ffprobe\n\`\`\`\n\nFull automation is provided as build-macos.ts in the Media Downloader repository (scripts/media-tools/build-macos.ts). To modify and rebuild these tools you may replace the app's ffmpeg/ffprobe standalone executables; MEDIA_DOWNLOADER_FFMPEG_PATH and MEDIA_DOWNLOADER_FFPROBE_PATH also select alternative executables without relinking the application.\n`;
  await writeFile(path.join(MATERIALS, "BUILD.md"), buildNotes);
  await writeFile(path.join(MATERIALS, "README.md"), `# FFmpeg ${VERSION}\n\nThis directory contains the exact, unmodified corresponding source for the standalone ffmpeg and ffprobe programs bundled with Media Downloader.\n\n- Source: ffmpeg-${VERSION}.tar.xz (SHA-256 ${SOURCE_SHA256})\n- Upstream signature: ffmpeg-${VERSION}.tar.xz.asc; pinned signer: ${SIGNER}\n- License: COPYING.LGPLv2.1, LICENSE.md and NOTICE.txt\n- Build/replacement instructions: BUILD.md, build-macos.ts\n- Actual configuration and output hashes: config.h, config.mak, manifest.json\n- Source changes: none; changes.diff is empty\n`);
  await writeFile(path.join(licenses, "BUILD.md"), buildNotes);
  const manifest = { version: VERSION, target: "darwin-aarch64", license: "LGPL-2.1-or-later", sourceUrl: `https://ffmpeg.org/releases/ffmpeg-${VERSION}.tar.xz`, sourceSha256: SOURCE_SHA256, sourceSignerFingerprint: SIGNER, minimumSystem: "macOS 13.0", configure: FLAGS, binaries: metadata };
  const serialized = `${JSON.stringify(manifest, null, 2)}\n`;
  await writeFile(path.join(OUTPUT, "manifest.json"), serialized);
  await writeFile(path.join(MATERIALS, "manifest.json"), serialized);
  await writeFile(path.join(MATERIALS, "index.html"), `<!doctype html>\n<html lang="zh-CN"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1"><title>FFmpeg ${VERSION} 对应源码与许可</title></head><body><main><h1>FFmpeg ${VERSION} 对应源码与许可</h1><p>Media Downloader 随附的独立 ffmpeg 与 ffprobe 程序采用 LGPL 2.1 或更新版本，未启用 GPL、nonfree 或第三方编码库。应用通过子进程调用，不链接 FFmpeg 库。</p><p>下列材料与实际发布的媒体程序对应。<a href="/">返回媒体下载</a></p><ul><li><a href="ffmpeg-${VERSION}.tar.xz">下载完整、未修改的官方对应源码</a></li><li><a href="ffmpeg-${VERSION}.tar.xz.asc">官方 PGP 签名</a> · <a href="ffmpeg-devel.asc">官方签名公钥</a></li><li><a href="COPYING.LGPLv2.1">完整 LGPL 2.1 许可</a> · <a href="LICENSE.md">上游许可说明</a> · <a href="NOTICE.txt">归属说明</a></li><li><a href="BUILD.md">构建与替换说明</a> · <a href="build-macos.ts">自动构建脚本</a></li><li><a href="config.h">config.h</a> · <a href="config.mak">config.mak</a> · <a href="manifest.json">版本、配置与 SHA-256</a> · <a href="changes.diff">源码差异（无修改）</a></li></ul><p>源码 SHA-256：<code>${SOURCE_SHA256}</code></p></main></body></html>\n`);
  await cp(MATERIALS, path.join(licenses, "source-materials"), { recursive: true });
  console.log(`媒体工具已生成：${path.relative(ROOT, OUTPUT)}；对应源与许可：${path.relative(ROOT, MATERIALS)}`);
}

main().catch((error: unknown) => {
  console.error(error instanceof Error ? error.message : "媒体工具构建失败");
  process.exitCode = 1;
});
