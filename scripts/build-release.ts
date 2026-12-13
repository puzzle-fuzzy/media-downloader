import { createHash } from "node:crypto";
import { lstat, mkdir, readFile, writeFile } from "node:fs/promises";
import { fileURLToPath } from "node:url";
import path from "node:path";
import { publicKey as readPublicKey, signingCredentials } from "./release/credentials";

// 正式构建先校验发布条件，避免生成未嵌入可信公钥的“正式包”。
const root = path.resolve(fileURLToPath(new URL("..", import.meta.url)));

export function buildRequest(args: string[]) {
  if ((args.length !== 2 && args.length !== 4) || args[0] !== "--version" || !/^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)$/.test(args[1])
    || args.length === 4 && (args[2] !== "--bundles" || !["app", "dmg", "app,dmg"].includes(args[3]))) {
    throw new Error("用法：bun scripts/build-release.ts --version <主版本.次版本.修订号> [--bundles app|dmg|app,dmg]");
  }
  return { version: args[1], bundles: args.length === 4 ? args[3] : null };
}

async function main() {
  const request = buildRequest(process.argv.slice(2));
  const publicKey = await readPublicKey();
  const configured = process.env.MEDIA_DOWNLOADER_UPDATER_PUBLIC_KEY?.trim();
  if (configured && configured !== publicKey) throw new Error("构建环境中的更新公钥与已登记公钥不一致。");
  const signing = await signingCredentials();
  if (process.platform !== "darwin" || process.arch !== "arm64") {
    throw new Error("当前仅完成 macOS Apple 芯片预览包的独立媒体工具；其他平台须先完成工具打包与真机验收。");
  }
  const tools = path.join(root, ".artifacts/media-tools/darwin-aarch64");
  const toolManifest = JSON.parse(await readFile(path.join(tools, "manifest.json"), "utf8"));
  if (toolManifest.version !== "9.1" || toolManifest.target !== "darwin-aarch64" || toolManifest.license !== "LGPL-2.1-or-later") {
    throw new Error("独立媒体工具版本、平台或许可材料与发行要求不一致。");
  }
  for (const name of ["ffmpeg", "ffprobe"]) {
    const file = path.join(tools, `${name}-aarch64-apple-darwin`);
    const info = await lstat(file).catch(() => null);
    if (!info?.isFile() || info.isSymbolicLink() || info.size < 1024 * 1024) {
      throw new Error("缺少独立媒体工具，请先运行 bun scripts/media-tools/build-macos.ts；不能把启动脚本当作发行工具。");
    }
    const digest = createHash("sha256");
    for await (const bytes of Bun.file(file).stream()) digest.update(bytes);
    const expected = toolManifest.binaries?.find((item: { name: string }) => item.name === name);
    if (expected?.sha256 !== digest.digest("hex") || expected?.size !== info.size) {
      throw new Error("独立媒体工具已变化，请重建并核对许可材料后再发行。");
    }
  }
  const materials = path.join(tools, "licenses");
  if (!(await lstat(path.join(materials, "source-materials/ffmpeg-9.1.tar.xz")).catch(() => null))?.isFile()) {
    throw new Error("缺少媒体工具许可和对应源码材料，不能生成公开预览包。");
  }
  const generated = path.join(root, ".artifacts/release-build");
  await mkdir(generated, { recursive: true });
  const override = path.join(generated, "version.json");
  await writeFile(override, JSON.stringify({
    version: request.version,
    plugins: { updater: { pubkey: publicKey } },
    bundle: {
      externalBin: [path.join(tools, "ffmpeg"), path.join(tools, "ffprobe")],
      resources: { [materials]: "licenses/media-tools/" },
      macOS: { signingIdentity: process.env.APPLE_SIGNING_IDENTITY || "-" },
    },
  }) + "\n");
  const cli = path.join(root, "node_modules/.bin/tauri");
  const child = Bun.spawn([
    cli, "build", "--config", "src-tauri/tauri.release.conf.json", "--config", override,
    ...(request.bundles ? ["--bundles", request.bundles] : []),
  ], {
    cwd: path.join(root, "apps/desktop"),
    env: { ...process.env, TAURI_SIGNING_PRIVATE_KEY: signing.key, TAURI_SIGNING_PRIVATE_KEY_PASSWORD: signing.password, MEDIA_DOWNLOADER_UPDATER_PUBLIC_KEY: publicKey },
    stdin: "inherit", stdout: "inherit", stderr: "inherit",
  });
  const code = await child.exited;
  if (code !== 0) throw new Error("正式更新包构建失败，请检查构建记录。没有执行上传或线上清单切换。");
  console.log("更新签名产物已在本机生成；系统代码签名与公证状态另行核对，仍需部署及真实旧版升级验收。");
}

if (import.meta.main) main().catch((error: unknown) => {
  console.error(error instanceof Error ? error.message : "正式构建未完成。");
  process.exitCode = 1;
});
