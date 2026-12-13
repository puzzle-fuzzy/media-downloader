import { lstat, mkdir, readFile, writeFile } from "node:fs/promises";
import { fileURLToPath } from "node:url";
import path from "node:path";

// 正式构建先校验发布条件，避免生成未嵌入可信公钥的“正式包”。
const root = path.resolve(fileURLToPath(new URL("..", import.meta.url)));

async function main() {
  const args = process.argv.slice(2);
  if (args.length !== 2 || args[0] !== "--version" || !/^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)$/.test(args[1])) {
    throw new Error("用法：bun scripts/build-release.ts --version <主版本.次版本.修订号>");
  }
  const keyPath = path.join(root, "release/updater.pubkey");
  const info = await lstat(keyPath).catch(() => null);
  if (!info?.isFile() || info.isSymbolicLink() || info.size > 4096) {
    throw new Error("尚未配置 release/updater.pubkey，不能生成生产更新包。请先准备并登记本项目的真实更新公钥。");
  }
  const publicKey = (await readFile(keyPath, "utf8")).trim();
  const decoded = Buffer.from(publicKey, "base64").toString("utf8");
  const encodedKey = decoded.trim().split(/\r?\n/)[1];
  const keyBytes = Buffer.from(encodedKey ?? "", "base64");
  if (!decoded.startsWith("untrusted comment:") || keyBytes.length !== 42 || keyBytes.subarray(0, 2).toString("ascii") !== "Ed") {
    throw new Error("生产更新公钥格式无效，请使用本项目 Tauri signer 生成的公钥文件。");
  }
  const configured = process.env.MEDIA_DOWNLOADER_UPDATER_PUBLIC_KEY?.trim();
  if (configured && configured !== publicKey) throw new Error("构建环境中的更新公钥与已登记公钥不一致。");
  const signingKey = process.env.TAURI_SIGNING_PRIVATE_KEY ?? process.env.TAURI_SIGNING_PRIVATE_KEY_PATH;
  if (!signingKey) {
    throw new Error("缺少 Tauri 更新签名凭据，不能生成生产更新包。私钥只由发布环境提供，不写入仓库。");
  }
  if (process.env.MEDIA_DOWNLOADER_UPDATER_TEST_ENDPOINT) {
    throw new Error("生产构建不能使用隔离验收更新源。");
  }
  const generated = path.join(root, ".artifacts/release-build");
  await mkdir(generated, { recursive: true });
  const override = path.join(generated, "version.json");
  await writeFile(override, JSON.stringify({ version: args[1], plugins: { updater: { pubkey: publicKey } } }) + "\n");
  const cli = path.join(root, "node_modules/.bin", process.platform === "win32" ? "tauri.cmd" : "tauri");
  const child = Bun.spawn([
    cli, "build", "--config", "src-tauri/tauri.release.conf.json", "--config", override,
  ], {
    cwd: path.join(root, "apps/desktop"),
    env: { ...process.env, TAURI_SIGNING_PRIVATE_KEY: signingKey, MEDIA_DOWNLOADER_UPDATER_PUBLIC_KEY: publicKey },
    stdin: "inherit", stdout: "inherit", stderr: "inherit",
  });
  const code = await child.exited;
  if (code !== 0) throw new Error("正式更新包构建失败，请检查构建记录。没有执行上传或线上清单切换。");
  console.log("正式签名产物已在本机生成；仍需准备并验证更新清单、部署和真实旧版升级。");
}

main().catch((error: unknown) => {
  console.error(error instanceof Error ? error.message : "正式构建未完成。");
  process.exitCode = 1;
});
