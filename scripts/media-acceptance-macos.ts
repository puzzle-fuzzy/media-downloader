import { randomUUID } from "node:crypto";
import { mkdir, readFile, writeFile } from "node:fs/promises";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { AcceptanceProcesses } from "./acceptance/process";

const root = path.resolve(fileURLToPath(new URL("..", import.meta.url)));

async function main() {
  if (process.platform !== "darwin" || process.arch !== "arm64") {
    throw new Error("当前隔离原生验收仅准备 macOS Apple 芯片工具，其他平台需独立验收。");
  }
  const processes = new AcceptanceProcesses();
  try {
      const directory = path.join(root, ".artifacts", `media-acceptance-${randomUUID()}`);
      await mkdir(directory, { recursive: true });
      const tools = path.join(root, ".artifacts/media-tools/darwin-aarch64");
      const config = path.join(directory, "config.json");
      await writeFile(config, JSON.stringify({
        productName: "Media Acceptance", identifier: "com.yxswy.media-downloader.media-smoke",
        app: { windows: [{ label: "main", title: "媒体下载 · 隔离验收", width: 1120, height: 760, minWidth: 820, minHeight: 560 }] },
        bundle: {
          createUpdaterArtifacts: false,
          externalBin: [path.join(tools, "ffmpeg"), path.join(tools, "ffprobe")],
          resources: { [path.join(tools, "licenses")]: "licenses/media-tools/" },
          macOS: { signingIdentity: "-" },
        },
      }));
      const run = async (args: string[], cwd = root) => {
        const child = processes.spawn(args, { cwd, stdin: "inherit", stdout: "inherit", stderr: "inherit" });
        if (await processes.wait(child) !== 0) throw new Error(`${path.basename(args[0])} 未完成。`);
      };
      await run(["cargo", "build", "-p", "media-core", "--features", "test-fixtures", "--example", "acceptance_server"]);
      await run([path.join(root, "node_modules/.bin/tauri"), "build", "--debug", "--features", "media-fixtures", "--bundles", "app", "--config", config], path.join(root, "apps/desktop"));
      const app = path.join(root, "target/debug/bundle/macos/Media Acceptance.app");
      const executable = path.join(app, "Contents/MacOS/media-downloader-desktop");
      const info = path.join(directory, "fixture.json");
      // 保留用户原 HOME；应用不继承工具覆盖变量或 shell 开发 PATH。
      const baseEnv = {
        PATH: "/usr/bin:/bin", HOME: process.env.HOME, USER: process.env.USER,
        LOGNAME: process.env.LOGNAME, TMPDIR: process.env.TMPDIR, LANG: "en_US.UTF-8", LC_ALL: "C",
      };
      const server = processes.spawn([path.join(root, "target/debug/examples/acceptance_server")], {
        cwd: root,
        env: {
          ...baseEnv, MEDIA_DOWNLOADER_ACCEPTANCE_INFO_PATH: info,
          MEDIA_DOWNLOADER_FFMPEG_PATH: path.join(app, "Contents/MacOS/ffmpeg"),
          MEDIA_DOWNLOADER_FFPROBE_PATH: path.join(app, "Contents/MacOS/ffprobe"),
        },
        stdout: Bun.file(path.join(directory, "fixture.log")), stderr: Bun.file(path.join(directory, "fixture-error.log")),
      }, "SIGINT");
    let origin = "";
    const deadline = Date.now() + 15_000;
    while (Date.now() < deadline) {
      processes.check();
      const text = await readFile(info, "utf8").catch(() => "");
      if (text) { origin = JSON.parse(text).origin; break; }
      if (server.exitCode !== null) throw new Error("合成样本服务启动失败，请查看隔离目录中的日志。");
      await Bun.sleep(100);
    }
    const url = new URL(origin);
    if (url.protocol !== "http:" || url.hostname !== "127.0.0.1" || !url.port || url.pathname !== "/") {
      throw new Error("合成样本服务没有提供准确的回环来源。");
    }
    const output = path.join(directory, "downloads");
    const data = path.join(directory, "data");
    const application = processes.spawn([executable], {
      cwd: root, env: {
        ...baseEnv, MEDIA_DOWNLOADER_DATA_DIR: data, MEDIA_DOWNLOADER_OUTPUT_DIR: output,
        MEDIA_DOWNLOADER_MEDIA_FIXTURE_ORIGIN: origin,
      },
      stdout: Bun.file(path.join(directory, "app.log")), stderr: Bun.file(path.join(directory, "app-error.log")),
    });
    await writeFile(path.join(directory, "session.json"), JSON.stringify({
      app, origin, data, output, appPid: application.pid, serverPid: server.pid,
      debugFixture: true, path: baseEnv.PATH, createdAt: new Date().toISOString(),
    }, null, 2));
    console.log(`原生隔离验收目录：${directory}`);
    console.log(`MP4：${origin}/fixture/sample.mp4`);
    console.log(`独立音轨 HLS：${origin}/fixture/master.m3u8`);
    console.log("这是隔离 debug 包；不代表干净系统首装或生产来源验收。关闭应用后样本服务自动退出。");
    if (await processes.wait(application) !== 0) throw new Error("隔离应用异常退出，请检查验收日志。");
  } finally {
    await processes.close();
  }
  if (processes.stopped) throw new Error("验收已中断，隔离进程已清理。");
}

main().catch((error: unknown) => {
  console.error(error instanceof Error ? error.message : "原生媒体验收未完成。");
  process.exitCode = 1;
});
