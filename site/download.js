const platforms = {
  "darwin-aarch64": { label: "macOS · Apple 芯片", system: "macOS", mac: true },
  "darwin-x86_64": { label: "macOS · Intel 芯片", system: "macOS", mac: true },
  "windows-x86_64": { label: "Windows · Intel / AMD（x64）", system: "Windows", mac: false },
  "windows-aarch64": { label: "Windows · ARM64", system: "Windows", mac: false },
};

function object(value) {
  return value !== null && typeof value === "object" && !Array.isArray(value);
}

function text(value, maximum) {
  if (typeof value !== "string" || !value.trim() || value.length > maximum || value.includes("\0")) {
    throw new Error("发布信息字段无效");
  }
  return value;
}

function downloadUrl(value, origin) {
  const base = new URL(origin);
  const url = new URL(text(value, 2048), base);
  const local = base.protocol === "http:" && ["localhost", "127.0.0.1", "[::1]"].includes(base.hostname);
  if (url.origin !== base.origin || (!local && url.protocol !== "https:")
    || url.username || url.password || url.hash || url.search
    || !(url.pathname.startsWith("/downloads/") || url.pathname.startsWith("/updates/objects/"))) {
    throw new Error("安装包地址无效");
  }
  return url.href;
}

/** 发布状态不完整时不提供安装链接；全部文本仅以 textContent 写入页面。 */
export function parseCatalog(value, origin = "https://media.yxswy.com") {
  if (!object(value) || value.schemaVersion !== 1) throw new Error("发布信息格式无效");
  if (value.status === "unavailable" && value.release === null) {
    return { status: "unavailable", message: text(value.message, 500), release: null };
  }
  const release = value.release;
  if (value.status !== "available" || !object(release)
    || !["preview", "stable"].includes(release.channel)
    || !/^\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?$/.test(text(release.version, 80))
    || !Number.isFinite(Date.parse(text(release.publishedAt, 40)))
    || !Array.isArray(release.downloads) || release.downloads.length < 1 || release.downloads.length > 4) {
    throw new Error("发布信息不完整");
  }
  const seen = new Set();
  const downloads = release.downloads.map((item) => {
    if (!object(item) || !Object.hasOwn(platforms, item.platform) || seen.has(item.platform)
      || !["unsigned", "signed", "notarized"].includes(item.codeSigning)
      || !["included", "external"].includes(item.mediaTools)
      || (!platforms[item.platform].mac && item.codeSigning === "notarized")
      || !Number.isSafeInteger(item.size) || item.size <= 0
      || !/^[a-f0-9]{64}$/.test(item.sha256)) throw new Error("平台安装包信息无效");
    seen.add(item.platform);
    const fileName = text(item.fileName, 250);
    if (/[\\/\r\n]/.test(fileName)) throw new Error("安装包文件名无效");
    const url = downloadUrl(item.url, origin);
    if (decodeURIComponent(new URL(url).pathname.split("/").at(-1)) !== fileName) {
      throw new Error("安装包文件名不一致");
    }
    const supportedFormat = platforms[item.platform].mac
      ? /\.(?:dmg|app\.tar\.gz)$/.test(fileName)
      : /\.(?:exe|msi)$/.test(fileName);
    if (!supportedFormat) throw new Error("安装包格式与平台不一致");
    return {
      platform: item.platform,
      fileName,
      url,
      size: item.size,
      sha256: item.sha256,
      minimumSystem: text(item.minimumSystem, 150),
      codeSigning: item.codeSigning,
      mediaTools: item.mediaTools,
    };
  });
  return {
    status: "available",
    release: {
      channel: release.channel,
      version: release.version,
      publishedAt: release.publishedAt,
      notes: text(release.notes, 32768),
      downloads,
    },
  };
}

export function formatSize(bytes) {
  if (bytes < 1024 ** 2) return `${(bytes / 1024).toFixed(1)} KB`;
  if (bytes < 1024 ** 3) return `${(bytes / 1024 ** 2).toFixed(1)} MB`;
  return `${(bytes / 1024 ** 3).toFixed(2)} GB`;
}

function displayRelease(release, document) {
  const element = (id) => document.getElementById(id);
  const setText = (id, value) => { element(id).textContent = value; };
  const preview = release.channel === "preview";
  setText("release-channel", preview ? "预览版" : "正式版");
  element("release-channel").hidden = false;
  setText("release-version", `版本 ${release.version}`);
  const date = new Intl.DateTimeFormat("zh-CN", { year: "numeric", month: "2-digit", day: "2-digit", timeZone: "Asia/Shanghai" }).format(new Date(release.publishedAt));
  setText("release-date", `发布于 ${date}`);
  setText("release-notes", release.notes);
  const select = element("platform");
  select.replaceChildren();
  for (const item of release.downloads) {
    const option = document.createElement("option");
    option.value = item.platform;
    option.textContent = platforms[item.platform].label;
    select.append(option);
  }
  const updateSelection = () => {
    const item = release.downloads.find((candidate) => candidate.platform === select.value);
    if (!item) return;
    const platform = platforms[item.platform];
    const warnings = [];
    if (preview) warnings.push("此版本用于预览与验证，功能和安装体验仍在完善。");
    if (platform.mac && item.codeSigning !== "notarized") {
      warnings.push("尚未通过 Apple 公证，macOS 可能阻止打开。");
    } else if (!platform.mac && item.codeSigning === "unsigned") {
      warnings.push("尚未使用 Windows 代码签名，系统可能提示无法验证发布者。");
    }
    if (item.mediaTools === "external") warnings.push("安装包不含 FFmpeg / ffprobe，需在本机准备后使用。");
    setText("release-warning", warnings.join(" ") || "安装前请核对系统与处理器类型。");
    setText("minimum-system", item.minimumSystem);
    setText("code-signing", item.codeSigning === "unsigned" ? "未使用正式开发者签名" : "已签名");
    element("notarization-row").hidden = !platform.mac;
    setText("notarization", item.codeSigning === "notarized" ? "已通过" : "未完成");
    setText("media-tools", item.mediaTools === "included" ? "已包含 FFmpeg / ffprobe" : "需在本机准备 FFmpeg / ffprobe");
    setText("download-label", `下载 ${platform.system} ${preview ? "预览版" : "版"}`);
    setText("download-size", `${formatSize(item.size)} · ${item.fileName.endsWith(".app.tar.gz") ? "压缩包" : "安装包"}`);
    setText("package-description", item.fileName.endsWith(".app.tar.gz") ? "下载后解压，得到桌面应用（.app）。" : "请安装与你的处理器类型对应的版本。");
    setText("checksum", item.sha256);
    setText("package-filename", item.fileName);
    const link = element("download-link");
    link.href = item.url;
    link.setAttribute("download", item.fileName);
  };
  select.onchange = updateSelection;
  updateSelection();
  element("release-status").hidden = true;
  element("release-content").hidden = false;
}

if (typeof document !== "undefined") {
  const state = document.getElementById("release-status");
  const retry = document.getElementById("retry-release");
  if (state && retry) {
    let pending = false;
    const load = async () => {
      if (pending) return;
      pending = true;
      retry.hidden = true;
      document.getElementById("release-content").hidden = true;
      document.getElementById("release-channel").hidden = true;
      document.getElementById("download-link").removeAttribute("href");
      state.hidden = false;
      state.textContent = "正在读取发布信息…";
      try {
        const response = await fetch("/data/release.json", { credentials: "omit", cache: "no-store", signal: AbortSignal.timeout(15000) });
        if (!response.ok) throw new Error("发布信息暂不可用");
        const body = await response.text();
        if (body.length > 65536) throw new Error("发布信息过大");
        const catalog = parseCatalog(JSON.parse(body), window.location.origin);
        if (catalog.status === "available") displayRelease(catalog.release, document);
        else state.textContent = catalog.message;
      } catch {
        state.textContent = "暂时无法确认可用安装包，请稍后重试。";
        retry.hidden = false;
      } finally {
        pending = false;
      }
    };
    retry.addEventListener("click", load);
    void load();
  }
}
