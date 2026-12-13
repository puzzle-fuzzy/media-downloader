import { afterAll, beforeAll, describe, expect, test } from "bun:test";
import { gzipSync } from "node:zlib";
import { mkdtemp, readFile, rm, symlink, truncate, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { parseSpec, prepareRelease, UPDATE_ORIGIN, type ReleaseSpec } from "./prepare";

const ROOT = resolve(dirname(fileURLToPath(import.meta.url)), "../..");
const CLI = join(ROOT, "node_modules/.bin", process.platform === "win32" ? "tauri.cmd" : "tauri");
let temporary: string;
let key: string;
let wrongKey: string;
let verifier: string;

async function command(args: string[], cwd = ROOT) {
  const env = { ...process.env };
  delete env.TAURI_SIGNING_PRIVATE_KEY;
  delete env.TAURI_SIGNING_PRIVATE_KEY_PATH;
  delete env.TAURI_SIGNING_PRIVATE_KEY_PASSWORD;
  const child = Bun.spawn(args, { cwd, env, stdout: "pipe", stderr: "pipe" });
  const [status, , errors] = await Promise.all([child.exited, new Response(child.stdout).text(), new Response(child.stderr).text()]);
  if (status !== 0) throw new Error(args[0] === "cargo" ? `发布验证器构建失败：${errors.slice(-12000)}` : "隔离签名验收命令失败；未输出签名器日志以避免泄露测试私钥");
}

async function artifact(folder: string, version = "1.2.3", name = "sample.app.tar.gz", signingKey = key) {
  const path = join(folder, name);
  await writeFile(path, name.endsWith(".exe") ? Buffer.from("MZ\0\0isolated installer fixture") : gzipSync("isolated updater payload; not an installable app"));
  await command([CLI, "signer", "sign", "-f", signingKey, "-p", "", "--app-version", version, path]);
  return { path, signatureFile: `${path}.sig` };
}

function spec(input: { path: string; signatureFile: string }, version = "1.2.3"): ReleaseSpec {
  return { version, pubDate: "2026-12-14T00:00:00.000Z", notesFile: join(temporary, "notes.md"), artifacts: [{ target: "darwin-aarch64", ...input }] };
}

async function options(publicKey = `${key}.pub`) {
  return { sourceDirectory: temporary, output: await mkdtemp(join(temporary, "output-")), publicKeyFile: publicKey, verifier };
}

beforeAll(async () => {
  temporary = await mkdtemp(join(tmpdir(), "media-updater-release-"));
  key = join(temporary, "fixture.key");
  wrongKey = join(temporary, "wrong.key");
  await command(["cargo", "build", "--locked", "-p", "media-release-tools"]);
  verifier = join(ROOT, "target/debug", process.platform === "win32" ? "media-release-tools.exe" : "media-release-tools");
  await command([CLI, "signer", "generate", "--ci", "-p", "", "-w", key]);
  await command([CLI, "signer", "generate", "--ci", "-p", "", "-w", wrongKey]);
  await writeFile(join(temporary, "notes.md"), "修复下载过程中的错误反馈。\n");
}, 120000);

afterAll(async () => { if (temporary) await rm(temporary, { recursive: true, force: true }); });

describe("静态更新发布", () => {
  test("真实 Tauri 签名可验，产物不可变且清单指向专属 HTTPS 域名", async () => {
    const input = await artifact(temporary, "1.2.3", "valid.app.tar.gz");
    const config = await options();
    const manifest = await prepareRelease(spec(input), config);
    expect(manifest.version).toBe("1.2.3");
    const entry = manifest.platforms["darwin-aarch64"];
    expect(entry.url).toMatch(/^https:\/\/media\.yxswy\.com\/updates\/objects\/[a-f0-9]{64}\/media-downloader_1\.2\.3_darwin-aarch64\.app\.tar\.gz$/);
    const local = join(config.output, new URL(entry.url).pathname);
    expect(Buffer.compare(await readFile(local), await readFile(input.path))).toBe(0);
    expect(entry.signature).toBe((await readFile(input.signatureFile, "utf8")).trim());
    expect(JSON.parse(await readFile(join(config.output, "updates/latest.json"), "utf8"))).toEqual(manifest);
    expect(await prepareRelease(spec(input), config)).toEqual(manifest);
  });

  test("损坏产物、错误公钥、错误版本和篡改可信注释均不能发布", async () => {
    const original = await artifact(temporary, "1.2.3", "trust.app.tar.gz");
    await expect(prepareRelease(spec(original), await options(`${wrongKey}.pub`))).rejects.toThrow("验证失败");
    await expect(prepareRelease(spec(original, "1.2.4"), await options())).rejects.toThrow("验证失败");
    const content = await readFile(original.path);
    await writeFile(original.path, Buffer.concat([content, Buffer.from("changed")]));
    await expect(prepareRelease(spec(original), await options())).rejects.toThrow("验证失败");
    await writeFile(original.path, content);
    const signature = (await readFile(original.signatureFile, "utf8")).trim();
    const decoded = Buffer.from(signature, "base64").toString("utf8").replace("version:1.2.3", "version:1.2.4");
    await writeFile(original.signatureFile, Buffer.from(decoded).toString("base64"));
    await expect(prepareRelease(spec(original, "1.2.4"), await options())).rejects.toThrow("验证失败");
  });

  test("新版准备失败不改变既有 latest，同版本不同说明拒绝覆盖", async () => {
    const original = await artifact(temporary, "1.2.3", "previous.app.tar.gz");
    const config = await options();
    await prepareRelease(spec(original), config);
    const latestPath = join(config.output, "updates/latest.json");
    const previous = await readFile(latestPath, "utf8");
    const next = await artifact(temporary, "1.2.4", "next.app.tar.gz");
    await writeFile(next.signatureFile, "not a signature");
    await expect(prepareRelease(spec(next, "1.2.4"), config)).rejects.toThrow();
    expect(await readFile(latestPath, "utf8")).toBe(previous);
    const notes = join(temporary, "changed-notes.md");
    await writeFile(notes, "不同内容");
    await expect(prepareRelease({ ...spec(original), notesFile: notes }, config)).rejects.toThrow("同一版本");
    expect(await readFile(latestPath, "utf8")).toBe(previous);
  });

  test("不能遗漏已发布的平台或让 latest 降级", async () => {
    const mac = await artifact(temporary, "1.2.3", "both.app.tar.gz");
    const windows = await artifact(temporary, "1.2.3", "both-setup.exe");
    const config = await options();
    const both = spec(mac);
    both.artifacts.push({ target: "windows-x86_64", ...windows });
    const manifest = await prepareRelease(both, config);
    expect(Object.keys(manifest.platforms)).toEqual(["darwin-aarch64", "windows-x86_64"]);
    expect(manifest.platforms["windows-x86_64"].url.startsWith(`${UPDATE_ORIGIN}/updates/objects/`)).toBe(true);
    const next = await artifact(temporary, "1.2.4", "only-mac.app.tar.gz");
    await expect(prepareRelease(spec(next, "1.2.4"), config)).rejects.toThrow("遗漏");
    const old = await artifact(temporary, "1.2.2", "old.app.tar.gz");
    await expect(prepareRelease(spec(old, "1.2.2"), config)).rejects.toThrow("降级");
  });

  test("空公钥、空签名、符号链接及平台格式错误失败关闭", async () => {
    const original = await artifact(temporary, "1.2.3", "inputs.app.tar.gz");
    const empty = join(temporary, "empty");
    await writeFile(empty, "");
    await expect(prepareRelease(spec(original), await options(empty))).rejects.toThrow("公钥");
    await expect(prepareRelease(spec({ ...original, signatureFile: empty }), await options())).rejects.toThrow("签名");
    if (process.platform !== "win32") {
      const linkPath = join(temporary, "linked.app.tar.gz");
      await symlink(original.path, linkPath);
      await expect(prepareRelease(spec({ ...original, path: linkPath }), await options())).rejects.toThrow("普通文件");
    }
    const large = join(temporary, "large.app.tar.gz");
    await writeFile(large, "");
    await truncate(large, 1024 ** 3 + 1);
    await expect(prepareRelease(spec({ ...original, path: large }), await options())).rejects.toThrow("大小受限");
    const bad = spec(original);
    bad.artifacts[0].target = "windows-x86_64";
    await expect(prepareRelease(bad, await options())).rejects.toThrow("Mac 更新");
    const fakeExe = await artifact(temporary, "1.2.3", "invalid.exe");
    await writeFile(fakeExe.path, "not a Windows executable");
    const wrongFormat = spec(fakeExe);
    wrongFormat.artifacts[0].target = "windows-x86_64";
    await expect(prepareRelease(wrongFormat, await options())).rejects.toThrow("格式不符");
  });

  test("严格解析版本、日期、重复平台与未知字段", () => {
    const original = spec({ path: "a.app.tar.gz", signatureFile: "a.sig" });
    expect(() => parseSpec({ ...original, version: "../1.2.3" })).toThrow();
    expect(() => parseSpec({ ...original, version: "1.2.3-01" })).toThrow();
    expect(() => parseSpec({ ...original, pubDate: "2026-02-30T00:00:00Z" })).toThrow();
    expect(() => parseSpec({ ...original, artifacts: [original.artifacts[0], original.artifacts[0]] })).toThrow();
    expect(() => parseSpec({ ...original, origin: "https://another.example" })).toThrow();
  });
});
