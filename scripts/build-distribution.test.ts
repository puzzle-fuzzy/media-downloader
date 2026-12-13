import { afterEach, describe, expect, test } from "bun:test";
import { createHash } from "node:crypto";
import { lstat, mkdir, mkdtemp, readFile, rm, symlink, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { buildDistribution } from "./build-distribution";

const temporary: string[] = [];
afterEach(async () => { await Promise.all(temporary.splice(0).map((path) => rm(path, { recursive: true, force: true }))); });

async function fixture() {
  const folder = await mkdtemp(join(tmpdir(), "media-distribution-"));
  temporary.push(folder);
  const release = join(folder, "prepared");
  const bytes = Buffer.from("fixture bytes: this test covers distribution hashing, not updater signing");
  const digest = createHash("sha256").update(bytes).digest("hex");
  const fileName = "media-downloader_0.1.1_darwin-aarch64.app.tar.gz";
  const object = join(release, "updates/objects", digest, fileName);
  await mkdir(dirname(object), { recursive: true });
  await mkdir(join(release, "updates/releases"), { recursive: true });
  await writeFile(object, bytes);
  const signature = "fixture: signature authenticity is tested upstream in release:prepare";
  await writeFile(`${object}.sig`, signature);
  const manifest = { version: "0.1.1", notes: "预览构建测试", pub_date: "2026-12-14T00:00:00Z", platforms: { "darwin-aarch64": { url: `https://media.yxswy.com/updates/objects/${digest}/${fileName}`, signature } } };
  const serialized = JSON.stringify(manifest) + "\n";
  await writeFile(join(release, "updates/latest.json"), serialized);
  await writeFile(join(release, "updates/releases/0.1.1.json"), serialized);
  return { folder, release, object, digest, manifest, bytes };
}

describe("静态分发构建", () => {
  test("未发布状态仅复制公开页面，真实产物生成预览信息且不复制隐藏资料", async () => {
    const source = await fixture();
    const empty = join(source.folder, "empty");
    await buildDistribution({ output: empty });
    expect(JSON.parse(await readFile(join(empty, "data/release.json"), "utf8")).status).toBe("unavailable");
    expect(await Bun.file(join(empty, "README.md")).exists()).toBe(false);
    await mkdir(join(source.release, ".release-staging"));
    await writeFile(join(source.release, ".release-staging/private.key"), "test-only sentinel");
    const output = join(source.folder, "public");
    await buildDistribution({ output, release: source.release, mediaTools: "external" });
    const data = JSON.parse(await readFile(join(output, "data/release.json"), "utf8"));
    expect(data.release.channel).toBe("preview");
    expect(data.release.downloads[0]).toMatchObject({ platform: "darwin-aarch64", sha256: source.digest, size: source.bytes.length, codeSigning: "unsigned", mediaTools: "external" });
    expect(await Bun.file(join(output, ".release-staging/private.key")).exists()).toBe(false);
    expect(await readFile(join(output, "updates/latest.json"), "utf8")).toBe(JSON.stringify(source.manifest) + "\n");
  });

  test("已有输出和输入输出互相包含都拒绝，保留原有文件", async () => {
    const source = await fixture();
    const output = join(source.folder, "existing");
    await mkdir(output);
    await writeFile(join(output, "keep"), "original");
    await expect(buildDistribution({ output, release: source.release })).rejects.toThrow("输出目录已经存在");
    expect(await readFile(join(output, "keep"), "utf8")).toBe("original");
    await expect(buildDistribution({ output: join(source.release, "public"), release: source.release })).rejects.toThrow("互相包含");
    await expect(buildDistribution({ output: source.folder, release: source.release })).rejects.toThrow("互相包含");
  });

  test("内容篡改、符号链接或未验收平台失败并清理新输出", async () => {
    const source = await fixture();
    const output = join(source.folder, "failed");
    await writeFile(source.object, "tampered artifact");
    await expect(buildDistribution({ output, release: source.release })).rejects.toThrow("摘要");
    expect(await lstat(output).catch(() => null)).toBeNull();
    await rm(source.object);
    const target = join(source.folder, "artifact");
    await writeFile(target, source.bytes);
    await symlink(target, source.object);
    await expect(buildDistribution({ output, release: source.release })).rejects.toThrow("普通非空文件");
    expect(await lstat(output).catch(() => null)).toBeNull();
    const unsupported = { ...source.manifest, platforms: { "windows-x86_64": source.manifest.platforms["darwin-aarch64"] } };
    await writeFile(join(source.release, "updates/latest.json"), JSON.stringify(unsupported));
    await expect(buildDistribution({ output, release: source.release })).rejects.toThrow("只允许已验收");
    expect(await lstat(output).catch(() => null)).toBeNull();
    for (const url of ["http://media.yxswy.com/updates/objects/invalid/app.app.tar.gz", "https://example.com/updates/objects/invalid/app.app.tar.gz", "https://media.yxswy.com/downloads/app.app.tar.gz"]) {
      const invalid = { ...source.manifest, platforms: { "darwin-aarch64": { ...source.manifest.platforms["darwin-aarch64"], url } } };
      const serialized = JSON.stringify(invalid) + "\n";
      await writeFile(join(source.release, "updates/latest.json"), serialized);
      await writeFile(join(source.release, "updates/releases/0.1.1.json"), serialized);
      await expect(buildDistribution({ output, release: source.release })).rejects.toThrow("专属 HTTPS");
      expect(await lstat(output).catch(() => null)).toBeNull();
    }
  });
});
