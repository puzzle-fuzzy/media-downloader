import { describe, expect, test } from "bun:test";
import { chmod, mkdtemp, rm, symlink, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import path from "node:path";
import { buildRequest } from "../build-release";
import {
  createKeychainPassword, keychainHasPassword, KEYCHAIN_ACCOUNT, KEYCHAIN_SERVICE,
  protectedDirectory, protectedPrivateKey, readKeychainPassword, removeNewKeychainPassword,
  signingCredentials, validPublicKey, type SecretCommand,
} from "./credentials";

function keychain(initial?: string) {
  let value = initial;
  const calls: { args: string[]; input?: string }[] = [];
  const command: SecretCommand = async (args, input) => {
    calls.push({ args, input });
    if (args[0] === "-i") {
      value = input?.match(/ -w ([A-Za-z0-9_-]{64})\n$/)?.[1];
      return { code: value ? 0 : 1, output: "" };
    }
    if (args[0] === "delete-generic-password") { value = undefined; return { code: 0, output: "" }; }
    return value ? { code: 0, output: args.includes("-w") ? `${value}\n` : "attributes" } : { code: 44, output: "" };
  };
  return { calls, command };
}

describe("专用发行凭据", () => {
  test("Keychain 密码只通过 stdin 创建，已有项拒绝覆盖", async () => {
    const password = "a".repeat(64);
    const fixture = keychain();
    await createKeychainPassword(password, fixture.command);
    expect(await readKeychainPassword(fixture.command)).toBe(password);
    const creation = fixture.calls.find((call) => call.input);
    expect(creation?.args).toEqual(["-i", "-q"]);
    expect(creation?.input).toBe(`add-generic-password -s ${KEYCHAIN_SERVICE} -a ${KEYCHAIN_ACCOUNT} -w ${password}\n`);
    expect(fixture.calls.some((call) => call.args.some((arg) => arg.includes(password)))).toBe(false);
    await expect(createKeychainPassword("b".repeat(64), fixture.command)).rejects.toThrow("拒绝覆盖");
    expect(await readKeychainPassword(fixture.command)).toBe(password);
    await expect(removeNewKeychainPassword("b".repeat(64), fixture.command)).rejects.toThrow("已变化");
    await removeNewKeychainPassword(password, fixture.command);
    expect(await keychainHasPassword(fixture.command)).toBe(false);
  });

  test("系统存储失败和无效密码不能继续，错误不包含凭据", async () => {
    const failure: SecretCommand = async () => ({ code: 36, output: "sensitive simulated output" });
    await expect(keychainHasPassword(failure)).rejects.toThrow("无法检查本机 Keychain");
    await expect(readKeychainPassword(failure)).rejects.toThrow("无法读取项目专用 Keychain");
    await expect(createKeychainPassword("short", failure)).rejects.toThrow("格式无效");
    const missing: SecretCommand = async () => ({ code: 44, output: "" });
    await expect(createKeychainPassword("a".repeat(64), missing)).rejects.toThrow("保存或回读失败");
  });

  test("本机凭据必须是独占普通目录和0600普通文件", async () => {
    const folder = await mkdtemp(path.join(tmpdir(), "media-credentials-permissions-"));
    try {
      await chmod(folder, 0o700);
      await protectedDirectory(folder);
      await chmod(folder, 0o755);
      await expect(protectedDirectory(folder)).rejects.toThrow("权限不安全");
      await chmod(folder, 0o700);
      const file = path.join(folder, "fixture.key");
      await writeFile(file, "isolated permission fixture, not a key", { mode: 0o600 });
      await protectedPrivateKey(file);
      await chmod(file, 0o644);
      await expect(protectedPrivateKey(file)).rejects.toThrow("权限不安全");
      await chmod(file, 0o600);
      await symlink(file, path.join(folder, "link.key"));
      await expect(protectedPrivateKey(path.join(folder, "link.key"))).rejects.toThrow("权限不安全");
    } finally { await rm(folder, { recursive: true, force: true }); }
  });

  test("显式发布环境保留且生产入口拒绝测试源", async () => {
    const explicit = { TAURI_SIGNING_PRIVATE_KEY: "/protected/fixture.key", TAURI_SIGNING_PRIVATE_KEY_PASSWORD: "fixture-password" };
    expect(await signingCredentials(explicit)).toEqual({ key: explicit.TAURI_SIGNING_PRIVATE_KEY, password: explicit.TAURI_SIGNING_PRIVATE_KEY_PASSWORD, source: "environment" });
    await expect(signingCredentials({ ...explicit, MEDIA_DOWNLOADER_UPDATER_TEST_ENDPOINT: "http://127.0.0.1:1/updates/latest.json" })).rejects.toThrow("不能使用隔离验收更新源");
    expect(await signingCredentials({ TAURI_SIGNING_PRIVATE_KEY_PATH: "/protected/fixture.key" })).toEqual({ key: "/protected/fixture.key", password: undefined, source: "environment" });
  });

  test("公钥只接受Tauri编码格式，构建参数限定版本与实际bundle", () => {
    const bytes = Buffer.alloc(42); bytes.write("Ed");
    const publicKey = Buffer.from(`untrusted comment: isolated public key fixture\n${bytes.toString("base64")}`).toString("base64");
    expect(validPublicKey(publicKey)).toBe(true);
    for (const value of ["", "/path/to/key", publicKey + "\ninvalid", Buffer.from("not a public key").toString("base64")]) expect(validPublicKey(value)).toBe(false);
    expect(buildRequest(["--version", "0.1.0"])).toEqual({ version: "0.1.0", bundles: null });
    expect(buildRequest(["--version", "0.1.1", "--bundles", "app"])).toEqual({ version: "0.1.1", bundles: "app" });
    expect(buildRequest(["--version", "1.2.3", "--bundles", "app,dmg"])).toEqual({ version: "1.2.3", bundles: "app,dmg" });
    for (const args of [["--version", "v0.1.0"], ["--version", "01.1.0"], ["--version", "1.2.3", "--bundles", "app;echo"], ["--version", "1.2.3", "--features", "updater-fixtures"]]) expect(() => buildRequest(args)).toThrow("用法");
  });
});
