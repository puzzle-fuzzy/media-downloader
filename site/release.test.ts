import { describe, expect, test } from "bun:test";
import { parseCatalog } from "./download.js";

function available() {
  return {
    schemaVersion: 1,
    status: "available",
    release: {
      channel: "preview",
      version: "0.1.1",
      publishedAt: "2026-12-14T00:00:00Z",
      notes: "预览版，测试下载与安装。",
      downloads: [{
        platform: "darwin-aarch64",
        url: `/updates/objects/${"a".repeat(64)}/media-downloader_0.1.1_darwin-aarch64.app.tar.gz`,
        fileName: "media-downloader_0.1.1_darwin-aarch64.app.tar.gz",
        size: 48123456,
        sha256: "a".repeat(64),
        minimumSystem: "macOS 13 或更高版本",
        codeSigning: "unsigned",
        mediaTools: "external",
      }],
    },
  };
}

describe("公开分发信息", () => {
  test("未发布不产生安装包，真实预览包保留未公证及外部依赖状态", () => {
    expect(parseCatalog({ schemaVersion: 1, status: "unavailable", message: "尚未开放下载", release: null }).release).toBeNull();
    const result = parseCatalog(available());
    expect(result.status).toBe("available");
    expect(result.release?.channel).toBe("preview");
    expect(result.release?.downloads[0].url).toStartWith("https://media.yxswy.com/updates/objects/");
    expect(result.release?.downloads[0].codeSigning).toBe("unsigned");
    expect(result.release?.downloads[0].mediaTools).toBe("external");
  });

  test("不接受外站、非HTTPS、带凭据或不属于下载目录的链接", () => {
    for (const url of ["https://example.com/downloads/app.dmg", "http://media.yxswy.com/downloads/app.dmg", "javascript:alert(1)", "//example.com/downloads/app.dmg", "https://u:p@media.yxswy.com/downloads/app.dmg", "/downloads/../data/release.json", "/downloads/app.dmg?token=value", "/downloads/app.dmg#fragment"]) {
      const source = available();
      source.release.downloads[0].url = url;
      expect(() => parseCatalog(source)).toThrow();
    }
  });

  test("缺校验值、未知平台、重复平台或包格式错误时不展示下载", () => {
    const cases = [
      { sha256: "" },
      { platform: "linux-aarch64" },
      { codeSigning: "unknown" },
      { mediaTools: "pending" },
      { size: 0 },
      { fileName: "app.exe", url: "/downloads/app.exe" },
    ];
    for (const change of cases) {
      const source = available();
      Object.assign(source.release.downloads[0], change);
      expect(() => parseCatalog(source)).toThrow();
    }
    const source = available();
    source.release.downloads.push(source.release.downloads[0]);
    expect(() => parseCatalog(source)).toThrow();
  });
});
