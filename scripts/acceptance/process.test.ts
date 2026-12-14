import { describe, expect, test } from "bun:test";
import { mkdtemp, readFile, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import path from "node:path";
import { AcceptanceProcesses } from "./process";

const io = { stdout: "ignore" as const, stderr: "ignore" as const };
const moduleUrl = new URL("./process.ts", import.meta.url).href;

function alive(pid: number, group = false) {
  try { process.kill(group ? -pid : pid, 0); return true; }
  catch (error) {
    if ((error as NodeJS.ErrnoException).code === "ESRCH") return false;
    throw error;
  }
}

function killOwnedGroup(pid: number) {
  try { process.kill(-pid, "SIGKILL"); }
  catch (error) { if ((error as NodeJS.ErrnoException).code !== "ESRCH") throw error; }
}

async function readReady(file: string) {
  const deadline = Date.now() + 5_000;
  while (Date.now() < deadline) {
    const body = await readFile(file, "utf8").catch((error: NodeJS.ErrnoException) => {
      if (error.code !== "ENOENT") throw error;
      return "";
    });
    if (body) return JSON.parse(body) as { group: number; descendant?: number };
    await Bun.sleep(10);
  }
  throw new Error("隔离子进程未在时限内准备完成");
}

describe.skipIf(process.platform === "win32")("隔离验收进程生命周期", () => {
  test("直接子进程退出后仍清理其同组后代", async () => {
    const directory = await mkdtemp(path.join(tmpdir(), "media-process-"));
    const ready = path.join(directory, "ready.json");
    const scope = new AcceptanceProcesses(150, 1_000);
    try {
      const child = scope.spawn([process.execPath, "-e", `
        const descendant = Bun.spawn(["/bin/sleep", "30"], { stdin: "ignore", stdout: "ignore", stderr: "ignore" });
        await Bun.write(${JSON.stringify(ready)}, JSON.stringify({ group: process.pid, descendant: descendant.pid }));
        process.exit(0);
      `], io);
      const record = await readReady(ready);
      expect(await scope.wait(child)).toBe(0);
      expect(alive(record.group, true)).toBe(false);
      expect(alive(record.descendant!)).toBe(false);
    } finally {
      await scope.close();
      await rm(directory, { recursive: true, force: true });
    }
  }, 10_000);

  test("步骤间收到真实 SIGINT 后禁止新任务，但允许必要清理", async () => {
    const directory = await mkdtemp(path.join(tmpdir(), "media-process-"));
    const ready = path.join(directory, "ready.json");
    const work = path.join(directory, "unexpected-work");
    const cleanup = path.join(directory, "cleanup-complete");
    const harness = Bun.spawn([process.execPath, "-e", `
      import { AcceptanceProcesses } from ${JSON.stringify(moduleUrl)};
      const scope = new AcceptanceProcesses(150, 1000);
      try {
        await Bun.write(${JSON.stringify(ready)}, JSON.stringify({ group: process.pid }));
        while (!scope.stopped) await Bun.sleep(10);
        let rejected = false;
        try { scope.spawn([${JSON.stringify(process.execPath)}, "-e", ${JSON.stringify(`await Bun.write(${JSON.stringify(work)}, "unexpected");`)}], ${JSON.stringify(io)}); }
        catch { rejected = true; }
        if (!rejected) throw new Error("interrupted work was started");
        const child = scope.spawnCleanup([${JSON.stringify(process.execPath)}, "-e", ${JSON.stringify(`await Bun.write(${JSON.stringify(cleanup)}, "cleaned");`)}], ${JSON.stringify(io)});
        if (await scope.wait(child) !== 0) throw new Error("cleanup failed");
      } finally { await scope.close(); }
    `], { ...io, detached: true });
    try {
      await readReady(ready);
      process.kill(harness.pid, "SIGINT");
      expect(await harness.exited).toBe(0);
      expect(await Bun.file(work).exists()).toBe(false);
      expect(await readFile(cleanup, "utf8")).toBe("cleaned");
    } finally {
      if (harness.exitCode === null) killOwnedGroup(harness.pid);
      await harness.exited;
      await rm(directory, { recursive: true, force: true });
    }
  }, 10_000);

  test("真实 SIGTERM 有界回收忽略终止信号的进程及其后代", async () => {
    const directory = await mkdtemp(path.join(tmpdir(), "media-process-"));
    const ready = path.join(directory, "ready.json");
    const workerReady = path.join(directory, "worker.json");
    const worker = `
      process.on("SIGTERM", () => {});
      process.on("SIGINT", () => {});
      const descendant = Bun.spawn(["/bin/sleep", "30"], { stdin: "ignore", stdout: "ignore", stderr: "ignore" });
      await Bun.write(${JSON.stringify(workerReady)}, JSON.stringify({ group: process.pid, descendant: descendant.pid }));
      setInterval(() => {}, 1000);
    `;
    const harness = Bun.spawn([process.execPath, "-e", `
      import { AcceptanceProcesses } from ${JSON.stringify(moduleUrl)};
      const scope = new AcceptanceProcesses(150, 1000);
      try {
        const child = scope.spawn([${JSON.stringify(process.execPath)}, "-e", ${JSON.stringify(worker)}], ${JSON.stringify(io)});
        while (!await Bun.file(${JSON.stringify(workerReady)}).exists()) await Bun.sleep(10);
        await Bun.write(${JSON.stringify(ready)}, await Bun.file(${JSON.stringify(workerReady)}).text());
        try { await scope.wait(child); }
        catch (error) { if (!scope.stopped) throw error; }
        if (!scope.stopped) throw new Error("signal was not recorded");
      } finally { await scope.close(); }
    `], { ...io, detached: true });
    let record: Awaited<ReturnType<typeof readReady>> | undefined;
    try {
      record = await readReady(ready);
      const started = Date.now();
      process.kill(harness.pid, "SIGTERM");
      expect(await harness.exited).toBe(0);
      expect(Date.now() - started).toBeLessThan(4_000);
      expect(alive(record.group, true)).toBe(false);
      expect(alive(record.descendant!)).toBe(false);
    } finally {
      if (harness.exitCode === null) killOwnedGroup(harness.pid);
      if (record && alive(record.group, true)) killOwnedGroup(record.group);
      await harness.exited;
      await rm(directory, { recursive: true, force: true });
    }
  }, 10_000);

  test("必要清理命令超时也会被有界终止", async () => {
    const scope = new AcceptanceProcesses(150, 1_000);
    try {
      const child = scope.spawnCleanup([process.execPath, "-e", `
        process.on("SIGTERM", () => {});
        setInterval(() => {}, 1000);
      `], io, 150);
      const started = Date.now();
      expect(await scope.wait(child)).not.toBe(0);
      expect(Date.now() - started).toBeLessThan(4_000);
      expect(alive(child.pid, true)).toBe(false);
    } finally { await scope.close(); }
  }, 10_000);
});
