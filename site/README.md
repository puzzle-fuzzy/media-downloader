# 产品分发页

此目录是无运行时依赖的静态站点。部署时只复制 `index.html`、`styles.css`、`download.js`、`favicon.svg` 和 `data/`；不要公开此说明或测试源文件。根会话负责集成构建、部署与实际渲染验收。

页面用途为真实安装包分发和支持说明，不接收媒体链接、不提供在线代下载、无需账户。没有可下载产物时不放置占位下载按钮。发布信息读取失败、格式不全或地址超出本域下载目录时，不提供下载链接。

## 发布信息协议

默认 `data/release.json` 为未发布状态：

```json
{"schemaVersion":1,"status":"unavailable","message":"安装包正在准备，尚未开放下载。","release":null}
```

有真实产物且校验、文件大小与签名状态已核实后，由发布工具生成：

```json
{
  "schemaVersion": 1,
  "status": "available",
  "release": {
    "channel": "preview",
    "version": "0.1.1",
    "publishedAt": "2026-12-14T00:00:00Z",
    "notes": "实际版本说明，纯文本。",
    "downloads": [
      {
        "platform": "darwin-aarch64",
        "url": "/updates/objects/<实际SHA-256>/media-downloader_0.1.1_darwin-aarch64.app.tar.gz",
        "fileName": "media-downloader_0.1.1_darwin-aarch64.app.tar.gz",
        "size": 48123456,
        "sha256": "<实际64位小写十六进制摘要>",
        "minimumSystem": "macOS 13 或更高版本",
        "codeSigning": "unsigned",
        "mediaTools": "external"
      }
    ]
  }
}
```

示例不能直接发布：大小和摘要必须替换为真实产物信息。可选平台只有 `darwin-aarch64`、`darwin-x86_64`、`windows-x86_64`、`windows-aarch64`；只登记实际产生的平台。下载 URL 必须同源 HTTPS 且位于 `/downloads/` 或 `/updates/objects/`，不得带查询参数或凭据。回环 HTTP 仅用于本机静态预览。

- `channel`：`preview` / `stable`。当前应为 `preview`。
- `codeSigning`：`unsigned`（未使用正式开发者签名，包含 ad-hoc）、`signed`（正式开发者签名）、`notarized`（正式签名且 Apple 公证通过，仅 macOS）。更新包的 updater 签名不等于此处的系统代码签名。
- `mediaTools`：`external`（需用户在本机准备 FFmpeg/ffprobe）、`included`（实际安装包已经包含）。
- 页面按字段明确显示开发者签名、Apple 公证和媒体工具条件；不会教用户绕过 Gatekeeper。

## 页面参考

2026-12-14 读取了 [HandBrake 官方 Downloads 页面](https://handbrake.fr/downloads.php)。采用“真实版本 → 系统与处理器 → 下载格式 → 校验信息 → 安装帮助”的分发信息顺序，不采用它支持的所有平台或具体版本文案。它是实际软件下载页；本项目只展示自己已有的包。尝试读取 [VLC macOS 下载页](https://www.videolan.org/vlc/download-macosx.html)，工具不可访问，因此不把它作为已核实的界面依据。

本页使用中性色与系统字体；主对象是可下载的应用包，首屏同时显示预览与安装限制。没有伪造的运行任务、后台截图或网页下载输入框。

## 验证

`bun test site/release.test.ts` 验证未发布、真实预览字段、同源地址和缺失/不一致信息的失败关闭。实际部署前还需在宽屏和 390px / 320px 检查：未发布、读取失败与重试、实际预览包、长文件名、展开校验信息及键盘焦点。
