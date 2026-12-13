// 只准备本机发布目录；安装包校验通过后才切换 latest.json，不接触生产服务器。
import { createHash, randomUUID } from "node:crypto";
import { constants } from "node:fs";
import { copyFile, link, lstat, mkdir, open, readFile, rename, rm, rmdir } from "node:fs/promises";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

export const UPDATE_ORIGIN = "https://media.yxswy.com";
export const TARGETS = ["darwin-aarch64", "darwin-x86_64", "windows-x86_64", "windows-aarch64"] as const;
type Target = typeof TARGETS[number];
type ArtifactSpec = { target: Target; path: string; signatureFile: string };
export type ReleaseSpec = { version: string; pubDate: string; notesFile: string; artifacts: ArtifactSpec[] };
type Entry = { url: string; signature: string };
type Manifest = { version: string; notes: string; pub_date: string; platforms: Record<string, Entry> };
type Options = { output: string; sourceDirectory: string; publicKeyFile: string; verifier?: string };
type Verified = { sha256: string; size: number };
const MAX_METADATA = 256 * 1024;
const MAX_ARTIFACT = 1024 ** 3;
const ROOT = resolve(dirname(fileURLToPath(import.meta.url)), "../..");

function record(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function fields(value: Record<string, unknown>, names: string[]) {
  if (Object.keys(value).length !== names.length || names.some((name) => !(name in value))) {
    throw new Error("发布说明字段不完整或含未知字段");
  }
}

function text(value: unknown, name: string, max: number): string {
  if (typeof value !== "string" || !value.trim() || value.length > max || value.includes("\0")) {
    throw new Error(`${name}无效`);
  }
  return value;
}

export function parseSpec(value: unknown): ReleaseSpec {
  if (!record(value)) throw new Error("发布说明必须是 JSON 对象");
  fields(value, ["version", "pubDate", "notesFile", "artifacts"]);
  const version = text(value.version, "版本", 80);
  if (!/^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)(?:-[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*)?(?:\+[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*)?$/.test(version)) {
    throw new Error("版本必须是标准 SemVer，不带 v 前缀");
  }
  const prerelease = version.split("+", 1)[0].split("-").slice(1).join("-");
  if (prerelease.split(".").some((part) => /^0\d+$/.test(part))) throw new Error("预发布版本的数字字段不能有前导零");
  const date = text(value.pubDate, "发布时间", 40);
  if (!/^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d{3})?Z$/.test(date) || !Number.isFinite(Date.parse(date))) {
    throw new Error("发布时间必须是 UTC RFC 3339 时间");
  }
  const pubDate = new Date(date).toISOString();
  if (pubDate.replace(".000Z", "Z") !== date.replace(".000Z", "Z")) throw new Error("发布时间不是有效日期");
  if (!Array.isArray(value.artifacts) || !value.artifacts.length || value.artifacts.length > TARGETS.length) {
    throw new Error("需要一至四个平台的真实更新产物");
  }
  const seen = new Set<string>();
  const artifacts = value.artifacts.map((item): ArtifactSpec => {
    if (!record(item)) throw new Error("更新产物说明无效");
    fields(item, ["target", "path", "signatureFile"]);
    const target = text(item.target, "平台", 40) as Target;
    if (!TARGETS.includes(target) || seen.has(target)) throw new Error("更新平台不支持或重复");
    seen.add(target);
    return { target, path: text(item.path, "安装包路径", 4096), signatureFile: text(item.signatureFile, "签名路径", 4096) };
  }).sort((a, b) => a.target.localeCompare(b.target));
  return { version, pubDate, notesFile: text(value.notesFile, "更新说明路径", 4096), artifacts };
}

async function regular(path: string, limit: number) {
  const info = await lstat(path);
  if (!info.isFile() || info.isSymbolicLink() || info.size > limit) throw new Error("发布输入必须是大小受限的普通文件");
  return info;
}

async function readText(path: string, limit: number): Promise<string> {
  await regular(path, limit);
  const bytes = await readFile(path);
  if (bytes.length > limit) throw new Error("发布输入过大");
  return new TextDecoder("utf-8", { fatal: true }).decode(bytes);
}

async function directory(path: string) {
  await mkdir(path, { recursive: true });
  const info = await lstat(path);
  if (!info.isDirectory() || info.isSymbolicLink()) throw new Error("发布目录不能是符号链接");
}

async function syncDirectory(path: string) {
  if (process.platform === "win32") return;
  const handle = await open(path, "r");
  try { await handle.sync(); } finally { await handle.close(); }
}

async function durable(path: string, content: string) {
  const file = await open(path, "wx", 0o644);
  try { await file.writeFile(content); await file.sync(); } finally { await file.close(); }
}

async function unchanged(path: string, content: string): Promise<boolean> {
  try { return await readText(path, MAX_METADATA) === content; }
  catch (error) { if ((error as NodeJS.ErrnoException).code === "ENOENT") return false; throw error; }
}

async function immutable(source: string, target: string) {
  try { await link(source, target); }
  catch (error) {
    if ((error as NodeJS.ErrnoException).code !== "EEXIST") throw new Error("发布卷必须支持硬链接与原子切换");
    const a = await regular(source, MAX_ARTIFACT), b = await regular(target, MAX_ARTIFACT);
    if (a.size !== b.size || await hash(source) !== await hash(target)) throw new Error("已有不可变发布对象内容冲突");
  }
}

async function hash(path: string): Promise<string> {
  const digest = createHash("sha256");
  const stream = Bun.file(path).stream();
  for await (const chunk of stream) digest.update(chunk);
  return digest.digest("hex");
}

function suffix(artifact: ArtifactSpec): string {
  if (artifact.target.startsWith("darwin-") && artifact.path.endsWith(".app.tar.gz")) return ".app.tar.gz";
  if (artifact.target.startsWith("windows-") && artifact.path.endsWith(".exe")) return ".exe";
  if (artifact.target.startsWith("windows-") && artifact.path.endsWith(".msi")) return ".msi";
  throw new Error("Mac 更新使用 .app.tar.gz，Windows 更新使用 .exe 或 .msi，不能使用 DMG 或旧版 ZIP");
}

async function format(path: string, extension: string) {
  const file = await open(path, "r");
  const head = Buffer.alloc(8);
  try { await file.read(head, 0, 8, 0); } finally { await file.close(); }
  const valid = extension === ".app.tar.gz" ? head.subarray(0, 3).equals(Buffer.from([0x1f, 0x8b, 8]))
    : extension === ".exe" ? head.subarray(0, 2).toString() === "MZ"
    : head.toString("hex") === "d0cf11e0a1b11ae1";
  if (!valid) throw new Error("安装包内容与目标平台格式不符");
}

async function verify(options: Options, key: string, signature: string, artifact: string, version: string): Promise<Verified> {
  const args = ["verify", "--public-key", key, "--signature", signature, "--artifact", artifact, "--version", version];
  const command = options.verifier ? [options.verifier, ...args] : ["cargo", "run", "--quiet", "--locked", "-p", "media-release-tools", "--", ...args];
  const process = Bun.spawn(command, { cwd: ROOT, stdout: "pipe", stderr: "pipe" });
  const [status, output] = await Promise.all([process.exited, new Response(process.stdout).text(), new Response(process.stderr).text()]);
  if (status !== 0) throw new Error("更新产物签名、公钥或版本验证失败；发布目录未切换");
  const result: unknown = JSON.parse(output);
  if (!record(result) || typeof result.sha256 !== "string" || !/^[a-f0-9]{64}$/.test(result.sha256)
    || typeof result.size !== "number" || !Number.isSafeInteger(result.size) || result.size <= 0 || result.size > MAX_ARTIFACT) {
    throw new Error("发布验证器返回无效结果");
  }
  return { sha256: result.sha256, size: result.size };
}

export async function prepareRelease(input: unknown, options: Options): Promise<Manifest> {
  const spec = parseSpec(input);
  const notes = await readText(resolve(options.sourceDirectory, spec.notesFile), 32768);
  const keyText = (await readText(resolve(options.publicKeyFile), 4096)).trim();
  if (!keyText) throw new Error("生产更新公钥尚未配置");
  const output = resolve(options.output);
  await directory(output);
  const lock = join(output, ".release-lock");
  try { await mkdir(lock, { mode: 0o700 }); }
  catch { throw new Error("发布目录正被使用；确认没有发布进程后再人工检查锁目录"); }
  const staging = join(output, `.release-${randomUUID()}`);
  try {
    await mkdir(staging, { mode: 0o700 });
    const keyPath = join(staging, "updater.pubkey");
    await durable(keyPath, keyText);
    const platforms: Record<string, Entry> = {};
    const ready: Array<{ temporary: string; signaturePath: string; sha256: string; name: string }> = [];
    for (const [index, artifact] of spec.artifacts.entries()) {
      const source = resolve(options.sourceDirectory, artifact.path);
      const signatureText = (await readText(resolve(options.sourceDirectory, artifact.signatureFile), 16384)).trim();
      if (!signatureText) throw new Error("更新签名不能为空");
      const sourceInfo = await regular(source, MAX_ARTIFACT);
      if (!sourceInfo.size) throw new Error("不能发布空安装包");
      const extension = suffix(artifact);
      const temporary = join(staging, `artifact-${index}`);
      await copyFile(source, temporary, constants.COPYFILE_EXCL);
      const signaturePath = join(staging, `artifact-${index}.sig`);
      await durable(signaturePath, signatureText);
      await format(temporary, extension);
      const checked = await verify(options, keyPath, signaturePath, temporary, spec.version);
      const file = await open(temporary, "r+");
      try { await file.chmod(0o644); await file.sync(); } finally { await file.close(); }
      const name = `media-downloader_${spec.version}_${artifact.target}${extension}`;
      platforms[artifact.target] = { url: `${UPDATE_ORIGIN}/updates/objects/${checked.sha256}/${name}`, signature: signatureText };
      ready.push({ temporary, signaturePath, sha256: checked.sha256, name });
    }
    const manifest: Manifest = { version: spec.version, notes, pub_date: spec.pubDate, platforms };
    const serialized = `${JSON.stringify(manifest, null, 2)}\n`;
    if (Buffer.byteLength(serialized) > MAX_METADATA) throw new Error("更新清单过大");
    const updates = join(output, "updates"), objects = join(updates, "objects"), releases = join(updates, "releases");
    await directory(updates); await directory(objects); await directory(releases);
    const latest = join(updates, "latest.json"), versioned = join(releases, `${spec.version}.json`);
    try {
      const previous: unknown = JSON.parse(await readText(latest, MAX_METADATA));
      if (!record(previous) || typeof previous.version !== "string" || !record(previous.platforms)) throw new Error("现有更新清单无效");
      if (Bun.semver.order(spec.version, previous.version) < 0) throw new Error("不能把最新发布版本降级");
      if (Object.keys(previous.platforms).some((target) => !(target in platforms))) throw new Error("新版清单不能遗漏已发布的平台");
    } catch (error) { if ((error as NodeJS.ErrnoException).code !== "ENOENT") throw error; }
    try {
      await regular(versioned, MAX_METADATA);
      if (!(await unchanged(versioned, serialized))) throw new Error("同一版本已经发布过不同内容，请增加版本号");
    } catch (error) { if ((error as NodeJS.ErrnoException).code !== "ENOENT") throw error; }
    for (const artifact of ready) {
      const folder = join(objects, artifact.sha256);
      await directory(folder);
      await immutable(artifact.temporary, join(folder, artifact.name));
      await immutable(artifact.signaturePath, join(folder, `${artifact.name}.sig`));
      await syncDirectory(folder);
    }
    await syncDirectory(objects);
    const candidate = join(staging, "latest.json");
    await durable(candidate, serialized);
    await immutable(candidate, versioned);
    await syncDirectory(releases);
    if (!(await unchanged(latest, serialized))) {
      const switching = join(updates, `.latest-${randomUUID()}.json`);
      await link(candidate, switching);
      await rename(switching, latest);
      await syncDirectory(updates);
    }
    return manifest;
  } finally {
    await rm(staging, { recursive: true, force: true });
    await rmdir(lock);
  }
}

if (import.meta.main) {
  try {
    const args = Bun.argv.slice(2);
    if (args.length !== 4 || args[0] !== "--spec" || args[2] !== "--output") throw new Error("用法：bun scripts/release/prepare.ts --spec <发布说明.json> --output <本机发布目录>");
    const specPath = resolve(args[1]);
    const spec: unknown = JSON.parse(await readText(specPath, MAX_METADATA));
    const manifest = await prepareRelease(spec, { output: args[3], sourceDirectory: dirname(specPath), publicKeyFile: join(ROOT, "release/updater.pubkey") });
    console.log(`已准备 ${manifest.version} 的 ${Object.keys(manifest.platforms).length} 个平台更新；尚未部署。`);
  } catch (error) {
    console.error(error instanceof Error ? error.message : "发布准备失败");
    process.exitCode = 1;
  }
}
