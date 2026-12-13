import { randomBytes } from "node:crypto";
import { chmod, link, lstat, mkdir, mkdtemp, readFile, rm, rmdir, writeFile } from "node:fs/promises";
import path from "node:path";
import { fileURLToPath } from "node:url";
import {
  createKeychainPassword, exists, keychainHasPassword, localDirectories, LOCAL_PRIVATE_KEY,
  LOCAL_PUBLIC_KEY, LOCAL_RELEASE_DIR, protectedPrivateKey, PUBLIC_KEY_FILE, publicKey,
  removeNewKeychainPassword, ROOT,
} from "./credentials";

// 独立 worker 经 stdin 接收密码，调用同一 Tauri NAPI；密码不进入 OS argv 或临时文件。
async function generateWorker() {
  try {
    const request: unknown = await Bun.stdin.json();
    if (!request || typeof request !== "object" || !("password" in request) || !("file" in request)
      || typeof request.password !== "string" || !/^[A-Za-z0-9_-]{64}$/.test(request.password)
      || typeof request.file !== "string" || path.dirname(path.dirname(request.file)) !== LOCAL_RELEASE_DIR
      || !path.basename(path.dirname(request.file)).startsWith(".initialize-") || path.basename(request.file) !== "updater.key") {
      throw new Error("无效初始化请求");
    }
    const { run } = await import("@tauri-apps/cli");
    await run(["signer", "generate", "--ci", "--password", request.password, "--write-keys", request.file], "media-release");
    const probe = path.join(path.dirname(request.file), "key-check");
    await writeFile(probe, "media-downloader signing key initialization check\n", { mode: 0o600, flag: "wx" });
    await run(["signer", "sign", "--private-key-path", request.file, "--password", request.password, "--app-version", "0.0.0", probe], "media-release");
  } catch {
    // 不透传 NAPI 错误，避免其中包含传入的敏感参数。
    process.exitCode = 1;
  }
}

export async function initializeKey() {
  if (process.platform !== "darwin") throw new Error("本机安全初始化仅支持 macOS Keychain；其他发布环境须显式提供凭据。");
  await localDirectories(true);
  const lock = path.join(LOCAL_RELEASE_DIR, ".initialize.lock");
  try { await mkdir(lock, { mode: 0o700 }); }
  catch { throw new Error("发行初始化锁已存在；不会自动覆盖或轮换密钥，请核对之前的操作。"); }
  let staging: string | undefined;
  let password: string | undefined;
  let stored = false;
  const created: string[] = [];
  let succeeded = false;
  try {
    for (const file of [LOCAL_PRIVATE_KEY, LOCAL_PUBLIC_KEY, PUBLIC_KEY_FILE]) {
      if (await exists(file)) throw new Error("项目发行私钥或公钥已存在，拒绝重新生成；请核对已有凭据。");
    }
    if (await keychainHasPassword()) throw new Error("项目 Keychain 凭据已存在，拒绝重新生成；请核对已有凭据。");
    password = randomBytes(48).toString("base64url");
    await createKeychainPassword(password);
    stored = true;
    staging = await mkdtemp(path.join(LOCAL_RELEASE_DIR, ".initialize-"));
    await chmod(staging, 0o700);
    const file = path.join(staging, "updater.key");
    const child = Bun.spawn([process.execPath, fileURLToPath(import.meta.url), "--generate-worker"], {
      cwd: ROOT, stdin: new TextEncoder().encode(JSON.stringify({ file, password })), stdout: "pipe", stderr: "pipe",
    });
    const [code] = await Promise.all([child.exited, new Response(child.stdout).arrayBuffer(), new Response(child.stderr).arrayBuffer()]);
    if (code !== 0) throw new Error("专用签名密钥生成或解密自检失败；未输出签名器原始日志。");
    await chmod(file, 0o600);
    await chmod(`${file}.pub`, 0o600);
    await protectedPrivateKey(file);
    const fixed = await publicKey(`${file}.pub`);
    const release = path.dirname(PUBLIC_KEY_FILE);
    await mkdir(release, { recursive: true });
    const releaseInfo = await lstat(release);
    if (!releaseInfo.isDirectory() || releaseInfo.isSymbolicLink()) throw new Error("仓库发行公钥目录不可为符号链接。");
    // link 与 wx 都拒绝覆盖：并发变动也不能替换既有密钥。
    await link(file, LOCAL_PRIVATE_KEY); created.push(LOCAL_PRIVATE_KEY);
    await link(`${file}.pub`, LOCAL_PUBLIC_KEY); created.push(LOCAL_PUBLIC_KEY);
    await writeFile(PUBLIC_KEY_FILE, `${fixed}\n`, { mode: 0o644, flag: "wx" }); created.push(PUBLIC_KEY_FILE);
    if ((await readFile(PUBLIC_KEY_FILE, "utf8")).trim() !== fixed) throw new Error("固定公钥写入后核对失败。");
    succeeded = true;
    console.log("已建立本项目专用更新签名：私钥为本机 0600 文件，强密码保存在登录 Keychain，固定公钥已写入 release/updater.pubkey。请备份私钥及 Keychain 恢复材料；本操作未构建或部署应用。");
  } finally {
    if (!succeeded) {
      for (const file of created.reverse()) await rm(file);
      if (stored && password) await removeNewKeychainPassword(password);
    }
    if (staging) await rm(staging, { recursive: true, force: true });
    await rmdir(lock);
  }
}

if (import.meta.main) {
  if (Bun.argv.length === 3 && Bun.argv[2] === "--generate-worker") {
    await generateWorker();
  } else {
    try {
      if (Bun.argv.length !== 2) throw new Error("用法：bun scripts/release/initialize-key.ts；本命令只初始化一次，不提供覆盖选项。");
      await initializeKey();
    } catch (error) {
      console.error(error instanceof Error ? error.message : "专用发行凭据初始化失败。");
      process.exitCode = 1;
    }
  }
}
