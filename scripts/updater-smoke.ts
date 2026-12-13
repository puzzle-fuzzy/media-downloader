// 仅本机真实升级验收：临时密钥、独立应用标识、精确回环源和私有数据目录。
import { cp, mkdir, mkdtemp, readFile, readdir, rm, writeFile } from "node:fs/promises";
import path from "node:path";
import { fileURLToPath } from "node:url";

const root = path.resolve(fileURLToPath(new URL("..", import.meta.url)));
const oldVersion = "0.1.0";
const newVersion = "0.1.1";

async function run(args: string[], env: Record<string, string | undefined> = {}) {
  const child = Bun.spawn(args, {
    cwd: path.join(root, "apps/desktop"),
    env: { ...process.env, ...env },
    stdin: "ignore", stdout: "pipe", stderr: "pipe",
  });
  // signer 可能向标准输出写入密钥，始终消费但不打印工具原始报文。
  const [code] = await Promise.all([child.exited, new Response(child.stdout).arrayBuffer(), new Response(child.stderr).arrayBuffer()]);
  if (code !== 0) throw new Error(`隔离升级验收工具执行失败（${path.basename(args[0])}，退出码 ${code}），未触及生产配置。`);
}

async function main() {
  if (process.platform !== "darwin") throw new Error("此真实应用替换验收脚本目前只适用于 macOS；Windows 需单独安装验收。");
  await mkdir(path.join(root, ".artifacts"), { recursive: true });
  const folder = await mkdtemp(path.join(root, ".artifacts/updater-smoke-"));
  await run(["chmod", "700", folder]);
  const key = path.join(folder, "fixture.key");
  const cli = path.join(root, "node_modules/.bin/tauri");
  await run([cli, "signer", "generate", "--ci", "--password", "", "--write-keys", key]);
  const publicKey = (await readFile(`${key}.pub`, "utf8")).trim();
  let manifest: string | null = null;
  let archive: string | null = null;
  const server = Bun.serve({
    hostname: "127.0.0.1", port: 0,
    fetch(request) {
      const url = new URL(request.url);
      if (request.method !== "GET") return new Response(null, { status: 405 });
      if (url.pathname === "/updates/latest.json") return manifest
        ? new Response(manifest, { headers: { "content-type": "application/json", "cache-control": "no-store" } })
        : new Response(null, { status: 204 });
      if (url.pathname === "/updates/fixture.app.tar.gz" && archive) return new Response(Bun.file(archive));
      return new Response(null, { status: 404 });
    },
  });
  const endpoint = `http://127.0.0.1:${server.port}/updates/latest.json`;
  const env = {
    MEDIA_DOWNLOADER_UPDATER_PUBLIC_KEY: publicKey,
    MEDIA_DOWNLOADER_UPDATER_TEST_ENDPOINT: endpoint,
    TAURI_SIGNING_PRIVATE_KEY: key,
    TAURI_SIGNING_PRIVATE_KEY_PASSWORD: "",
    TAURI_SIGNING_PRIVATE_KEY_PATH: undefined,
  };
  try {
    const source = path.join(root, "target/debug/bundle/macos/Media Updater Smoke.app");
    const configs = path.join(folder, "configs");
    await mkdir(configs);
    for (const version of [newVersion, oldVersion]) {
      console.log(`正在构建隔离验收应用 ${version}（不使用生产签名或更新源）…`);
      const config = path.join(configs, `${version}.json`);
      await writeFile(config, JSON.stringify({
        version,
        productName: "Media Updater Smoke",
        identifier: "com.yxswy.media-downloader.updater-smoke",
        bundle: { createUpdaterArtifacts: true },
        plugins: { updater: { pubkey: publicKey, dangerousInsecureTransportProtocol: true } },
      }) + "\n");
      await run([cli, "build", "--debug", "--bundles", "app", "--features", "updater-fixtures", "--config", config], env);
      const destination = path.join(folder, version === newVersion ? "new" : "installed");
      await mkdir(destination);
      await cp(source, path.join(destination, "Media Updater Smoke.app"), { recursive: true });
      if (version === newVersion) {
        archive = path.join(folder, "fixture.app.tar.gz");
        await cp(`${source}.tar.gz`, archive);
        await cp(`${source}.tar.gz.sig`, `${archive}.sig`);
      }
    }
    if (!archive) throw new Error("Tauri 未生成新版更新包");
    const signature = (await readFile(`${archive}.sig`, "utf8")).trim();
    const target = process.arch === "arm64" ? "darwin-aarch64" : "darwin-x86_64";
    manifest = JSON.stringify({
      version: newVersion, notes: "隔离验收：真实打包版本 0.1.0 → 0.1.1，验证下载、签名、应用替换与重启。",
      pub_date: new Date().toISOString(),
      platforms: { [target]: { url: `http://127.0.0.1:${server.port}/updates/fixture.app.tar.gz`, signature } },
    });
    const installed = path.join(folder, "installed/Media Updater Smoke.app");
    const data = path.join(folder, "data");
    const output = path.join(folder, "downloads");
    const executables = await readdir(path.join(installed, "Contents/MacOS"));
    if (executables.length !== 1) throw new Error("隔离应用可执行文件不唯一");
    const application = Bun.spawn([path.join(installed, "Contents/MacOS", executables[0])], {
      cwd: folder,
      env: { ...process.env, MEDIA_DOWNLOADER_DATA_DIR: data, MEDIA_DOWNLOADER_OUTPUT_DIR: output },
      stdout: "ignore", stderr: Bun.file(path.join(folder, "fixture-runtime.log")),
    });
    console.log(JSON.stringify({ app: installed, endpoint, folder, oldVersion, newVersion, pid: application.pid }));
    console.log("请在此独立应用中检查并执行更新，重启后确认当前版本。验收后退出应用，再在终端按 Ctrl+C 清理临时私钥与回环服务。");
    await new Promise<void>((resolve) => {
      process.once("SIGINT", resolve);
      process.once("SIGTERM", resolve);
    });
    if (application.exitCode === null) application.kill();
    await writeFile(path.join(folder, "manifest.json"), manifest);
    await rm(key, { force: true });
    console.log("隔离服务已结束，临时私钥已清除。保留的公钥和应用仅供复查，不是生产发布资料。");
  } finally {
    server.stop(true);
    await rm(key, { force: true });
  }
}

main().catch((error: unknown) => {
  console.error(error instanceof Error ? error.message : "隔离升级验收失败");
  process.exitCode = 1;
});
