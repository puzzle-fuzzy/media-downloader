# media-downloader

本地媒体下载工具，以 Rust 为核心，桌面界面使用 Tauri 2 和 React。

首批已实现 MP4 直链与有限点播 M3U8 的解析、下载、独立音轨合并、校验与保存，以及任务取消、历史和崩溃后的中断恢复。无需账户，不依赖 Assemble。

当前源码新增抖音和 B 站免登录公开视频的解析与下载，支持分享短链接、分享文案及 B 站指定分 P。实际范围和验证见[平台来源说明](docs/platform-sources.md)；已公开的旧预览包不因此自动具备新功能。

产品入口：[media.yxswy.com](https://media.yxswy.com)。当前公开方向为 macOS Apple 芯片预览版，尚未完成 Apple Developer ID 签名和公证，系统可能阻止打开；Windows 与 Intel Mac 尚未验收。预览包随附独立 FFmpeg/ffprobe、许可及完整对应源码。

## 本地运行

开发运行需要 Rust 1.100.0、Bun 和可用的 FFmpeg/ffprobe。Rust 工具链由仓库配置选择；公开预览包已内置媒体工具，普通 debug 开发包不自动复制工具，详见[媒体工具说明](docs/media-tools.md)。

```sh
bun install --frozen-lockfile
bun run dev
```

桌面应用自动启动本机网页开发服务。`bun run dev:web` 只启动界面开发页面，不提供独立的公网下载服务；正常产品运行由 Tauri 具名命令连接 Rust。

构建 macOS 开发候选应用：

```sh
bun run build:desktop --debug --bundles app
```

产物位于 `target/debug/bundle/macos/Media Downloader.app`。这不是经过公开发行签名或公证的正式安装包。Windows 开发版已能编译启动，安装包和升级仍需单独验收。

## 使用

1. 粘贴抖音、B 站、MP4 或点播 M3U8 链接，点击“解析链接”。抖音与 B 站也可粘贴含单个链接的分享文案。
2. 核对实际解析结果，有多个版本时选择后开始下载。
3. 下载、合并和检查分别显示状态；成品完整严格解码校验后保存并进入历史，长视频的检查可能需要额外时间。
4. 历史显示实际成品大小并提供打开与定位，失败可重新解析下载。同名成品自动编号。
5. 通过系统选择器更改保存目录，只影响之后开始的任务。退出应用会取消并等待活动任务结束。
6. “版本更新”提供检查、下载验签、安装与重启。存在活动媒体任务时禁止安装；未配置生产签名时明确显示尚未配置。

## 域名与更新发布

`https://media.yxswy.com` 用于产品入口、安装包分发和更新，DNS 与 HTTPS 已配置。本地下载仍无需登录。实际发布版本和公网升级结果见[部署记录](docs/deployment.md)。

正式构建固定读取 `release/updater.pubkey`，缺少有效公钥时拒绝发行构建；私钥通过安全环境注入，不写入仓库。发布工具会验签、核对签名版本并生成不可变产物与更新清单。命令、平台产物和未完成条件见[更新发布说明](docs/releases.md)及[部署边界](docs/deployment.md)。

本机已建立专用加密私钥和 Keychain 凭据；不要再次执行初始化来轮换密钥。重建独立工具与预览包：

```sh
bun run release:media-tools
bun run release:build --version 0.1.2 --bundles app
```

## 验证

```sh
bun run verify
bun run test:media
```

`verify` 包含网页和验收脚本类型检查、界面与子进程生命周期测试、网页生产构建、发布验签测试、Rust 格式与严格 Clippy、全部单元和真实媒体集成测试，需要 FFmpeg/ffprobe。真实样本在临时目录生成，不下载公网视频、不操作用户媒体。

本机原生包与真实低空间验收：

```sh
bun run acceptance:media:mac
bun run acceptance:space:mac
```

前者构建带独立工具的隔离 debug 包与合成回环样本，关闭应用后服务退出；后者新建、填充并卸载专属小容量磁盘卷，验证空间不足与恢复。它们不代表干净系统首装，平台结果与剩余条件见[可靠性验收](docs/reliability-acceptance.md)。`media-fixtures` 只允许 debug 构建，不能用于正式发布。

如需隔离浏览器验收：

```sh
bunx vite build --config web/vite.config.ts --mode acceptance --outDir acceptance-dist
cargo run -p media-core --features test-fixtures --example acceptance_server
```

打开服务打印的回环地址，用它打印的合成 MP4/HLS 来源走真实下载流程。Ctrl+C 退出后清理临时数据。该入口与回环来源例外仅存在于显式验收构建，生产前端没有 HTTP 回退。

## 当前边界

- 来源仅限标准 HTTP/HTTPS 公网地址，逐跳核验重定向；不读取浏览器 Cookie 或账号。
- 两任务执行槽、二十个活动任务、二百条历史；媒体内容有 100 GiB 资源边界，另有磁盘余量检查。
- 普通视频没有断点续传。退出取消，异常终止后未完成记录标记为中断；重新下载需重新解析。
- 保存卷必须支持同卷硬链接；不支持时如实返回保存失败，不退回可能覆盖文件的写法。
- 抖音与 B 站仅支持免登录可访问的视频；不包含登录凭据导入、付费/受保护内容、图文、互动视频、合集批量或直播。B 站默认第一 P，可用 `p=` 指定分 P。
- 尚未包含磁力、浏览器扩展或云端处理。
- macOS 既有版本通过本机打包、启动和相关界面操作；新增平台适配的 Windows 检查与真实来源样本见[平台来源说明](docs/platform-sources.md)。这些结果不代替安装包、干净系统、外置盘或全部来源兼容性验收。

- [产品范围](PRODUCT.md)
- [实施计划](docs/roadmap.md)
- [开发约定](AGENTS.md)
- [仓库与 Actions 约定](docs/github.md)
- [实际验证记录](docs/validation.md)
