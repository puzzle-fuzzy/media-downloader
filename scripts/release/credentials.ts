import { lstat, mkdir, readFile } from "node:fs/promises";
import { homedir } from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

export const ROOT = path.resolve(fileURLToPath(new URL("../..", import.meta.url)));
export const KEYCHAIN_SERVICE = "com.yxswy.media-downloader.updater";
export const KEYCHAIN_ACCOUNT = "release-key";
export const PUBLIC_KEY_FILE = path.join(ROOT, "release/updater.pubkey");
export const LOCAL_RELEASE_DIR = path.join(homedir(), ".config/media-downloader/release");
export const LOCAL_PRIVATE_KEY = path.join(LOCAL_RELEASE_DIR, "updater.key");
export const LOCAL_PUBLIC_KEY = `${LOCAL_PRIVATE_KEY}.pub`;

export type SecretCommand = (args: string[], input?: string) => Promise<{ code: number; output: string }>;

// 所有系统凭据输出只留在内存；上层错误不得拼接原始 stdout/stderr。
export const securityCommand: SecretCommand = async (args, input) => {
  const child = Bun.spawn(["/usr/bin/security", ...args], {
    stdin: input === undefined ? "ignore" : new TextEncoder().encode(input),
    stdout: "pipe", stderr: "pipe",
  });
  const timeout = setTimeout(() => child.kill(), 30_000);
  try {
    const [code, output] = await Promise.all([
      child.exited,
      new Response(child.stdout).text(),
      new Response(child.stderr).arrayBuffer(),
    ]);
    return { code, output };
  } finally { clearTimeout(timeout); }
};

export async function keychainHasPassword(command: SecretCommand = securityCommand): Promise<boolean> {
  const result = await command(["find-generic-password", "-s", KEYCHAIN_SERVICE, "-a", KEYCHAIN_ACCOUNT]);
  if (result.code === 0) return true;
  if (result.code === 44) return false;
  throw new Error("无法检查本机 Keychain；请先解锁登录钥匙串，未创建或替换任何发行凭据。");
}

export async function readKeychainPassword(command: SecretCommand = securityCommand): Promise<string> {
  const result = await command(["find-generic-password", "-s", KEYCHAIN_SERVICE, "-a", KEYCHAIN_ACCOUNT, "-w"]);
  const value = result.output.replace(/\r?\n$/, "");
  if (result.code !== 0 || !/^[A-Za-z0-9_-]{64}$/.test(value)) {
    throw new Error("无法读取项目专用 Keychain 密码；未执行构建，请检查登录钥匙串和发行凭据。");
  }
  return value;
}

export async function createKeychainPassword(password: string, command: SecretCommand = securityCommand) {
  if (!/^[A-Za-z0-9_-]{64}$/.test(password)) throw new Error("内部发行密码格式无效");
  if (await keychainHasPassword(command)) throw new Error("项目 Keychain 凭据已存在，拒绝覆盖；请核对既有公钥与私钥。");
  // -i 从 stdin 读取命令，密码不出现在进程参数；不使用 -U 或放宽访问范围的 -A。
  const result = await command(["-i", "-q"], `add-generic-password -s ${KEYCHAIN_SERVICE} -a ${KEYCHAIN_ACCOUNT} -w ${password}\n`);
  if (result.code !== 0 || await readKeychainPassword(command) !== password) {
    throw new Error("Keychain 保存或回读失败，未生成正式私钥；请检查项目凭据项后重试。");
  }
}

export async function removeNewKeychainPassword(password: string, command: SecretCommand = securityCommand) {
  // 只回滚本次刚创建且密码一致的条目，不能清除不属于本次操作的凭据。
  if (await readKeychainPassword(command) !== password) throw new Error("Keychain 凭据已变化，保留原项供人工核对。");
  const result = await command(["delete-generic-password", "-s", KEYCHAIN_SERVICE, "-a", KEYCHAIN_ACCOUNT]);
  if (result.code !== 0) throw new Error("临时初始化失败，Keychain 项未能清理；请保留现场后人工核对。");
}

export async function exists(file: string): Promise<boolean> {
  try { await lstat(file); return true; }
  catch (error) { if ((error as NodeJS.ErrnoException).code === "ENOENT") return false; throw error; }
}

function owned(uid: number) {
  return typeof process.getuid !== "function" || uid === process.getuid();
}

export async function protectedDirectory(directory: string, create = false, strict = true) {
  if (create && !await exists(directory)) await mkdir(directory, { mode: 0o700 });
  const info = await lstat(directory).catch(() => null);
  if (!info?.isDirectory() || info.isSymbolicLink() || !owned(info.uid)
    || (info.mode & (strict ? 0o777 : 0o022)) !== (strict ? 0o700 : 0)) {
    throw new Error("本机发行目录缺失、归属不符或权限不安全；项目目录必须为当前用户独占的 0700 普通目录。");
  }
}

export async function localDirectories(create = false) {
  const config = path.dirname(path.dirname(LOCAL_RELEASE_DIR));
  await protectedDirectory(config, create, false);
  await protectedDirectory(path.dirname(LOCAL_RELEASE_DIR), create);
  await protectedDirectory(LOCAL_RELEASE_DIR, create);
}

export async function protectedPrivateKey(file: string) {
  const info = await lstat(file).catch(() => null);
  if (!info?.isFile() || info.isSymbolicLink() || !owned(info.uid) || (info.mode & 0o777) !== 0o600
    || info.size <= 0 || info.size > 16_384) {
    throw new Error("本机发行私钥缺失或权限不安全；需要当前用户拥有的 0600 普通文件。");
  }
}

export function validPublicKey(value: string): boolean {
  if (!value || value.length > 4096 || !/^[A-Za-z0-9+/]+={0,2}$/.test(value)) return false;
  const decoded = Buffer.from(value, "base64").toString("utf8").trim();
  const lines = decoded.split(/\r?\n/);
  if (lines.length !== 2 || !lines[0].startsWith("untrusted comment:") || !/^[A-Za-z0-9+/]+={0,2}$/.test(lines[1])) return false;
  const key = Buffer.from(lines[1], "base64");
  return key.length === 42 && key.subarray(0, 2).toString("ascii") === "Ed";
}

export async function publicKey(file = PUBLIC_KEY_FILE): Promise<string> {
  const info = await lstat(file).catch(() => null);
  if (!info?.isFile() || info.isSymbolicLink() || info.size > 4096) throw new Error("尚未配置有效 release/updater.pubkey，不能生成生产更新包。");
  const value = (await readFile(file, "utf8")).trim();
  if (!validPublicKey(value)) throw new Error("生产更新公钥格式无效，请核对本项目 Tauri 公钥文件。");
  return value;
}

export async function signingCredentials(environment: Record<string, string | undefined> = process.env) {
  if (environment.MEDIA_DOWNLOADER_UPDATER_TEST_ENDPOINT) throw new Error("生产构建不能使用隔离验收更新源。");
  const explicit = environment.TAURI_SIGNING_PRIVATE_KEY || environment.TAURI_SIGNING_PRIVATE_KEY_PATH;
  if (explicit) return { key: explicit, password: environment.TAURI_SIGNING_PRIVATE_KEY_PASSWORD, source: "environment" as const };
  if (process.platform !== "darwin") throw new Error("缺少 Tauri 更新签名凭据；本机 Keychain 回退仅支持 macOS。");
  await localDirectories();
  await protectedPrivateKey(LOCAL_PRIVATE_KEY);
  const fixed = await publicKey();
  if (await publicKey(LOCAL_PUBLIC_KEY) !== fixed) throw new Error("本机发行公钥与仓库固定公钥不一致，拒绝构建。");
  return { key: LOCAL_PRIVATE_KEY, password: await readKeychainPassword(), source: "keychain" as const };
}
