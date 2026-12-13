# 域名、更新与发布

## 状态与责任

项目最终域名为 `https://media.yxswy.com`，唯一分配表为上级目录的 `PROJECT_CONVENTIONS.md`。这个域名可承载产品介绍、安装包和更新，不改变本地下载、免账户的产品范围。

2026-12-14 已配置本站 DNS、HTTPS 与独立分发入口，建立项目专用更新签名密钥。当前以用户明确认可的未公证预览版交付；公网发布版本与升级证据见 [部署记录](deployment.md)。更新数字签名不等于 Apple Developer ID 签名、公证或 Windows 真机验收。

桌面统一使用 Tauri 2。更新包由专用签名密钥签名，客户端使用已内置的公钥验证，并要求签名绑定版本。应用平台代码签名、公证和更新签名是不同层次，均须按最终发行方式准备。

## 固定更新入口

- 更新清单：`https://media.yxswy.com/updates/latest.json`。
- 安装与更新对象：`https://media.yxswy.com/updates/objects/<SHA-256>/<固定文件名>`。
- 不可变历史清单：`updates/releases/<version>.json`，用于发布记录与排查。
- 生产客户端内置公钥来自 `release/updater.pubkey`；此文件必须是 Tauri CLI 生成的公钥内容，不能填写路径、空值或演示公钥。

`latest.json` 使用 Tauri 2 的静态格式：`version`、`notes`、`pub_date` 和 `platforms`。平台键例如 `darwin-aarch64`、`darwin-x86_64`、`windows-x86_64`。平台条目中的签名是 `.sig` 文件内容，不是 URL。

## 首次密钥与打包

由发布者在受保护环境中生成本项目自己的密钥，妥善保存私钥与恢复材料，再将生成的 `.pub` 公钥放入 `release/updater.pubkey`。不要复用 Assemble 的私钥，不把私钥、密码或私有凭据提交仓库。

本机已经执行一次安全初始化：

```sh
bun run release:init-key
```

该入口拒绝覆盖已有公钥、私钥或 Keychain 项。加密私钥保存在 `~/.config/media-downloader/release/updater.key`（目录 0700、文件 0600），强密码位于登录 Keychain 的服务 `com.yxswy.media-downloader.updater`、账户 `release-key`；只有公钥提交仓库。密码不进入命令行参数或日志。本机 `release:build` 会读取安全凭据并核对固定公钥，不需要手工打印密码。

独立发布环境仍可通过密钥管理器提供 `TAURI_SIGNING_PRIVATE_KEY` 及 `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`；前者可为受保护密钥路径。不要把密码粘贴到聊天、命令行参数或文档。Tauri 构建不从 `.env` 自动读取这些变量。私钥与 Keychain 恢复材料须一起备份，当前尚未完成异机恢复演练。

先 `bun run release:media-tools` 重建固定工具，再使用 `bun run release:build --version 0.1.2 --bundles app`。入口核对实际工具摘要、许可与对应源码，配置 `bundle.createUpdaterArtifacts: true`，将两个工具打到可执行文件旁，将完整许可/源码打入 Resources。当前只支持已验收的 macOS Apple 芯片，默认 ad-hoc 签名不能称为正式开发者签名。首次基线必须包含更新公钥和入口；历史上不带更新器的构建需要先安装基线。

Tauri 2 产物为：

| 平台 | 自动更新使用的文件 | 配套签名 |
| --- | --- | --- |
| macOS | `Media Downloader.app.tar.gz` | `.app.tar.gz.sig` |
| Windows NSIS | `*-setup.exe` | `.exe.sig` |
| Windows MSI | `*.msi` | `.msi.sig` |

macOS 的 DMG 用于手动安装，不能填入此自动更新清单。Windows 默认 Tauri 2 产物使用安装器自身，不采用旧版 updater ZIP。若手工签名，必须使用 `tauri signer sign --app-version <版本>` 绑定版本；正常 `tauri build` 会设置此字段。

## 本机准备发布目录

先构建验证器：

```sh
cargo build --locked -p media-release-tools
```

创建发布说明 JSON。路径相对于说明文件目录解析，版本必须与实际构建和签名一致，只登记有真实产物的平台：

```json
{
  "version": "0.1.1",
  "pubDate": "2026-12-14T00:00:00.000Z",
  "notesFile": "notes.md",
  "artifacts": [
    {
      "target": "darwin-aarch64",
      "path": "Media Downloader.app.tar.gz",
      "signatureFile": "Media Downloader.app.tar.gz.sig"
    },
    {
      "target": "windows-x86_64",
      "path": "Media-Downloader-setup.exe",
      "signatureFile": "Media-Downloader-setup.exe.sig"
    }
  ]
}
```

执行：

```sh
bun scripts/release/prepare.ts --spec /发布资料/release.json --output /本机发布目录
```

CLI 固定读取仓库的 `release/updater.pubkey`，不接受发布说明里的公钥替换。Rust 验证器复用 `minisign-verify`，检查真实签名、签名中的版本绑定、文件长度和 SHA-256；工具不读取私钥。所有平台都验证成功后才公布不可变对象并原子替换 `updates/latest.json`。

源文件、签名和公钥必须是普通文件，单个更新包最多 1 GiB，与客户端接收边界一致。工具检查 Mac gzip、Windows PE/MSI 的容器标记，但这不能代替真实安装、架构或应用内部版本验收。发布卷需要支持硬链接及同目录原子重命名。脚本识别一个平台键不代表本项目已验证该平台；Windows 未验收时不得用合成文件补成“已支持”。

同版本不同内容拒绝覆盖；不允许降级 latest 或让新版清单遗漏已发布的平台。重复执行完全相同的发布说明可保持相同结果。失败时不会将无效产物写进 latest，已有版本和对象保留；维护锁不会自动当成过期锁删除。

## 正式部署步骤

在获得具体生产授权并完成 DNS、证书与静态入口配置后，先复制和核对对象，再复制历史清单，最后原子替换 latest。不得先公开指向尚未上传文件的清单。

更新清单建议 `Cache-Control: no-store`；内容寻址对象可用长期 immutable 缓存。按原始字节提供已签名的文件，不能在服务端重新打包或改写内容。`media.yxswy.com` 不承载用户上传的任意 HTML，也不因此共享其他项目的 Cookie 或令牌。

发布工具只生成本机目录，不负责上传、DNS、证书或远程命令，也不声称已部署成功。

生成预览站点目录：

```sh
bun run build:distribution --output /新的本机分发目录 --release /本机发布目录 --media-tools included
```

它再次核对产物真实大小与内容地址，只公开选定静态页面、清单引用的对象和 FFmpeg 对应源码白名单；不复制私钥或隐藏 staging。当前明确输出 `preview` / `unsigned`，没有实际包时不生成下载按钮。服务端按 [部署记录](deployment.md) 将完整新目录核验后原子切换，保留旧目录。

## 真包升级验收

每个平台分别使用同一专用签名密钥构建实际旧版和新版，在独立测试安装位置完成：

1. 旧版显示真实版本，检查更新后读到新版与更新说明。
2. 通过一键操作下载，反馈真实阶段；签名和版本绑定验证后才能安装。
3. 活动媒体任务存在时，更新安装按应用已确定的生命周期策略处理，不能无提示中断用户下载。
4. 安装及必要重启后确认进程和应用内部版本变为新版，既有历史与已保存文件保留。
5. 损坏包、错误签名、签名版本与清单不一致、网络中断和不可写安装位置均有明确反馈，旧版本仍可使用。
6. 根据安装器与系统分别验证权限请求，Windows 与 macOS 的通过结果不互相替代。

临时测试密钥、回环源和合成签名文件只验证本机机制。只有真实打包旧版升新版、公网源检查及最终签名条件均通过后，才记录对应平台的生产更新完成。

macOS 可运行 `bun run acceptance:update:mac`，自动准备临时密钥、独立旧/新版应用和回环服务，然后在独立应用中执行更新。验收后先退出应用，再按 Ctrl+C 停止脚本，临时私钥随之删除。它使用 Tauri bundler 的正式更新包格式，禁止改用携带 AppleDouble 元数据的 BSD tar 手工压缩包。实际执行结果及范围见 [验证记录](validation.md)。

## 当前未完成项

- 私钥与 Keychain 恢复材料的备份及异机恢复演练。
- Apple Developer ID 与公证凭据尚未具备，用户已认可暂以明确标注的预览版交付。
- Windows、Intel Mac 的独立媒体工具、安装、更新与真机验收。
- 下载后受 Gatekeeper 约束的干净 macOS 首次安装；本机打包启动不能替代这项。

参考：[Tauri 2 Updater 官方文档](https://v2.tauri.app/plugin/updater/)。
