import { randomUUID } from "node:crypto";
import { mkdir, rm, rmdir, stat, statfs, writeFile } from "node:fs/promises";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { AcceptanceProcesses } from "./acceptance/process";

const root = path.resolve(fileURLToPath(new URL("..", import.meta.url)));
const testName = "real_low_space_preflight_streaming_and_recovery";

async function main() {
  if (process.platform !== "darwin") throw new Error("此验收需要 macOS 的 hdiutil，不代表其他平台已通过。");
  const disk = await statfs(root, { bigint: true });
  if (disk.bavail * disk.bsize < 1024n ** 3n) throw new Error("本机可用空间不足 1 GiB，暂不创建隔离磁盘映像。");
  const directory = path.join(root, ".artifacts", `space-acceptance-${randomUUID()}`);
  await mkdir(directory, { recursive: true });
  const image = path.join(directory, "volume.dmg");
  const mount = path.join(directory, "mount");
  await mkdir(mount);
  let attached = false;
  const processes = new AcceptanceProcesses();
  const run = async (args: string[], env = process.env, cleanup = false) => {
    const options = { cwd: root, env, stdout: "pipe" as const, stderr: "pipe" as const };
    const running = cleanup ? processes.spawnCleanup(args, options) : processes.spawn(args, options);
    const [stdout, stderr, code] = await Promise.all([
      new Response(running.stdout).text(), new Response(running.stderr).text(), processes.wait(running),
    ]);
    if (code !== 0) throw new Error(`${path.basename(args[0])} 退出 ${code}：${stderr.slice(-4000)}`);
    return { stdout, stderr };
  };
  try {
    await run(["/usr/bin/hdiutil", "create", "-size", "384m", "-fs", "HFS+", "-volname", "Media Acceptance", "-nospotlight", image]);
    await run(["/usr/bin/hdiutil", "attach", "-nobrowse", "-mountpoint", mount, image]);
    attached = true;
    await writeFile(path.join(mount, ".media-acceptance-volume"), "media-low-space-v1\n", { flag: "wx" });
    console.log("已挂载独立 384 MiB HFS+ 卷，开始真实低空间与恢复回归。");
    const tools = path.join(root, ".artifacts/media-tools/darwin-aarch64");
    const result = await run([
      "cargo", "test", "-p", "media-core", "--features", "test-fixtures", "--test", "media_pipeline", testName,
      "--", "--ignored", "--exact", "--nocapture",
    ], {
      ...process.env,
      CARGO_TERM_COLOR: "never",
      MEDIA_ACCEPTANCE_LOW_SPACE_DIR: mount,
      MEDIA_DOWNLOADER_FFMPEG_PATH: process.env.MEDIA_DOWNLOADER_FFMPEG_PATH || path.join(tools, "ffmpeg-aarch64-apple-darwin"),
      MEDIA_DOWNLOADER_FFPROBE_PATH: process.env.MEDIA_DOWNLOADER_FFPROBE_PATH || path.join(tools, "ffprobe-aarch64-apple-darwin"),
    });
    await writeFile(path.join(directory, "test.log"), result.stdout + result.stderr);
    processes.check();
    if (!result.stdout.includes("1 passed")) throw new Error("没有实际执行低空间测试，不能记为通过。");
    await writeFile(path.join(directory, "result.json"), JSON.stringify({
      test: testName, platform: `${process.platform}-${process.arch}`, filesystem: "HFS+", capacityMiB: 384,
      passed: true, checkedAt: new Date().toISOString(),
    }, null, 2));
    processes.check();
    console.log(result.stdout.trim());
    console.log(`验收日志：${directory}`);
  } finally {
    try {
      // 先等待测试及其 FFmpeg 全部退出，再卸载；中断不能跳过必要清理。
      await processes.stopAll();
      attached ||= (await stat(mount)).dev !== (await stat(directory)).dev;
      if (attached) {
        await run(["/usr/bin/hdiutil", "detach", mount], process.env, true);
        attached = false;
      }
      if (!attached) {
        await rm(image, { force: true });
        await rmdir(mount).catch((error: NodeJS.ErrnoException) => {
          if (error.code !== "ENOENT") throw error;
        });
      }
    } finally {
      await processes.close();
    }
  }
  if (processes.stopped) throw new Error("验收已中断，隔离进程与挂载已清理。");
}

main().catch((error: unknown) => {
  console.error(error instanceof Error ? error.message : "低空间验收未完成。");
  process.exitCode = 1;
});
