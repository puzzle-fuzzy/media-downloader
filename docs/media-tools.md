# 媒体工具与发行边界

## 开发运行

下载核心通过以下顺序查找 FFmpeg 与 ffprobe：

1. `MEDIA_DOWNLOADER_FFMPEG_PATH` 与 `MEDIA_DOWNLOADER_FFPROBE_PATH`。
2. 应用可执行文件旁边。
3. 系统 PATH。
4. 当前用户 `.local/bin`，macOS 的 Homebrew 常见位置。

完整的媒体保存流程需要两项工具。界面反映实际发现状态；开发机已经安装工具不等于应用包已经包含工具。

## macOS Apple 芯片候选的独立工具

2026-12-14 已从 FFmpeg 官方 `9.1` 原始源码构建本项目专用 `ffmpeg`、`ffprobe`，不复制开发机上的 pkgx 包装脚本或 GPL 工具。两个程序通过子进程调用，应用本身不链接 `libav*` 库；指定环境变量仍允许替换为其他可执行程序。

本次真实构建为 Mach-O arm64，最低 macOS 13.0；FFmpeg 库静态链接进独立工具，动态依赖仅包含系统 `libSystem`、CoreFoundation、CoreVideo 和 CoreMedia。没有 Homebrew/pkgx 路径或其他非系统动态库。关闭网络、自动探测外部库、GPL、nonfree 和 version3 组件；配置实际报告 `LGPL version 2.1 or later`。保留原生 `lavfi` 测试输入，其余设备输入关闭，以便验收工具自行生成合成样本。

此范围仅覆盖已实际构建的 `darwin-aarch64`，不代表 Windows 或 Intel macOS 已构建、打包或真机验证。包内媒体程序及许可是否完整、干净系统首次运行等结果由最终应用验收记录说明。

## 重建与材料

构建需要本机 Apple 芯片 macOS、Xcode 命令行工具、Bun、make、curl、xz，以及 GnuPG；没有 `gpg` 时脚本可使用已安装的 `pkgx +gnupg.org gpg` 验证官方发行签名。

```sh
bun scripts/media-tools/build-macos.ts
```

脚本固定源码版本、SHA-256 和上游签名指纹，验证成功才构建；不会读取项目生产签名密钥。

| 项目 | 固定值 |
| --- | --- |
| 来源 | `https://ffmpeg.org/releases/ffmpeg-9.1.tar.xz` |
| 源码 SHA-256 | `1a4d394ae63d190a526cd052eb4415c156b5c5e2df37efab41a7de0b8fde2433` |
| 官方 PGP 签名指纹 | `FCF986EA15E6E293A5644F10B4322F04D67658D8` |
| 二进制与实际构建 manifest | `.artifacts/media-tools/darwin-aarch64/` |
| 供 Tauri `externalBin` 打包 | `ffmpeg-aarch64-apple-darwin`、`ffprobe-aarch64-apple-darwin` |
| 供真实媒体测试使用 | `.artifacts/media-tools/darwin-aarch64/bin/ffmpeg`、`bin/ffprobe` |
| 随应用分发的许可与完整对应材料 | `.artifacts/media-tools/darwin-aarch64/licenses/` |
| 同站公开材料 | `.artifacts/media-tools/public/third-party/ffmpeg-9.1/` |

公开目录包含未修改的完整官方源码压缩包及 PGP 签名、公钥、`COPYING.LGPLv2.1`、上游 `LICENSE.md`、归属 `NOTICE.txt`、构建和替换说明、构建脚本、实际 `config.h/config.mak`、版本与二进制摘要。源码没有修改，`changes.diff` 为空。构建配置不启用 GPL 或 nonfree，不等于已对所有发行法律问题作出保证。

工具 manifest 的二进制摘要对应原始编译输出。Tauri 打包时会对 sidecar 作 ad-hoc 签名，签名改变文件字节；最终应用以完整更新包的数字签名和 SHA-256 核对。

分发地址固定为 `https://media.yxswy.com/third-party/ffmpeg-9.1/`；本机准备材料与真正公网部署分别记录。应用包应包含这些材料，分发页面也应提供 FFmpeg 归属与对应源码下载入口。

参考：[FFmpeg 官方源码与发行签名](https://ffmpeg.org/download.html)、[官方许可说明](https://ffmpeg.org/legal.html)。

## 安全调用

核心下载器校验网络来源与重定向，媒体程序只处理本任务重建的本地内容。命令参数不经过 shell；取消和退出等待子进程结束。完整来源链接、签名参数和媒体工具原始输出不进入普通历史或界面错误。

网络解析默认使用系统 DNS；系统只返回代理 Fake-IP 时，会向固定的 Cloudflare DoH 服务查询目标域名。此请求包含域名，不包含媒体路径、签名参数或下载内容。普通私网结果仍直接拒绝。
