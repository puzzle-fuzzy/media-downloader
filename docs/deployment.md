# 域名、分发与认证边界

更新日期：2026-12-14，Asia/Shanghai。域名唯一分配来源为上级 [PROJECT_CONVENTIONS.md](../../PROJECT_CONVENTIONS.md)。用户本轮已授权继续部署，并确认暂以明确标注的未公证预览版交付。

## 状态

| 项目 | 当前状态 |
| --- | --- |
| DNS | 权威 DNS、1.1.1.1 与 223.5.5.5 均核实 A 记录 `101.35.246.159`，本机解析也已生效 |
| 域名用途 | 本地工具的产品入口、安装包分发与更新；不提供公共代下载服务 |
| HTTPS | 本站 Let's Encrypt 证书已签发，至北京时间 2027-03-14 00:11:46 有效 |
| 自动续期 | 既有 `certbot-renew.timer` 覆盖本站；本站 hook 校验并平滑重载 Nginx，真实 dry-run 通过 |
| 产品入口 | 已实际部署并由 Chrome 打开，不提供在线代下载 |
| 预览包 | 已公开 `0.1.1`，仅 macOS Apple 芯片、macOS 13+ |
| 公网升级 | 真实 release 旧包 `0.1.0 → 0.1.1` 下载、验签、安装与自动重启通过；历史和成品保留 |
| 更新签名 | 专用固定公钥已提交；加密私钥仅在本机 0700/0600 目录，密码保存在 Keychain |
| 系统签名 | 仅 ad-hoc；缺 Apple Developer ID 和公证凭据，用户已认可预览状态 |
| 媒体工具 | 独立 FFmpeg/ffprobe 9.1，随包包含许可及完整对应源码 |
| 共享认证 | 本项目无需账户、未接入；共享服务状态以其自身记录为准 |

## 地址约定

- 产品入口：`https://media.yxswy.com/`。
- 生产更新清单：`https://media.yxswy.com/updates/latest.json`。
- 版本文件：`https://media.yxswy.com/updates/objects/<sha256>/<file-name>`，发布工具生成实际文件和地址。
- 页面发布信息：`https://media.yxswy.com/data/release.json`。
- FFmpeg 许可与对应源码：`https://media.yxswy.com/third-party/ffmpeg-9.1/`。
- 普通安装包与更新产物按实际支持平台发布，不能给未生成的平台配置虚假下载。

清单短缓存或不缓存，签名过的不可变产物可以长期缓存。更新内容是公开分发资料，不依赖本项目账户或共享认证会话；客户端仍须用内置可信公钥核对更新包签名。

## 部署材料

SSH 沿用现有 `yxswy.com`。只新增本项目目录与本站虚拟主机，Nginx 不运行下载核心、不提供账户或上传 API。

- 静态根 `/srv/media-downloader/public` 指向 `/srv/media-downloader/releases/` 内完整版本目录，保留旧目录供恢复。
- 当前版本目录 `/srv/media-downloader/releases/release-20261213T174158Z-qidxkhlb`（UTC 标识，对应北京时间 2026-12-14 01:41:58）。
- `deploy/nginx-http.conf` 用于首次证书签发，挑战目录 `/var/www/media-downloader-acme`；签发后安装 `deploy/nginx.conf` 为 `/etc/nginx/conf.d/media.yxswy.com.conf`。
- `deploy/82-media-downloader-nginx.sh` 安装到 Certbot deploy hook 目录，只响应本站证书。
- 首次变更记录和其他 Nginx 配置摘要位于 `/var/backups/media-downloader/first-deploy-8sgbQj/`。

HTTP 跳转 HTTPS。清单与发布信息使用 `no-store`，内容寻址对象长期 immutable 缓存，按原字节提供并支持 Range；关闭目录索引和点文件访问。

发布前必须核对：

1. 域名和 HTTPS 证书对应实际服务器。
2. 更新清单只引用已经完整上传且通过签名验证的产物。
3. 先上传不可变产物，最后切换清单，保留上一版本用于恢复。
4. 从真实旧版打包应用执行升级，分别核对 Windows/macOS 的下载、验签、安装与重启。

用 `release:prepare` 验签，再用 `build:distribution` 生成全新公开目录。将不含本机 xattr、链接或私密文件的归档传至 `/root/media-downloader-deploy-stage/`，核对归档 SHA-256 后，使用 `deploy/activate-release.py` 验证并在项目锁内原子切换 `public` 链接；不改 Nginx、不删除旧目录。恢复站点时可指回旧目录，但不能把清单回退当作已安装客户端的版本恢复。

## 本轮验收

完整预览分发归档 SHA-256：`c6ac03fb499ad2c36b7ee29aea06c9eedbc969a18254faab23a8dcdba0ba5f12`，本机与服务器一致。

`0.1.1` 更新包大小 `40,157,003` 字节，SHA-256：`fdfe350d6a0dc71974efaedc12b75daafbe0e4d78c7af094b65bcda690e7df2b`。浏览器实际下载摘要一致，固定 HTTPS 源的真实 `0.1.0 → 0.1.1` 升级通过，记录见 [validation.md](validation.md)。

已在系统 PATH 只有 `/usr/bin:/bin` 的真实打包旧版中，通过公网合成 MP4 完成下载、成品检查与历史记录。尚未验证干净 macOS 下载后的 Gatekeeper 首次安装行为，不提供绕过系统保护的说明。

## 认证约定

原本不需要账户的下载和更新继续免登录。将来确有云端私有资料等账户需求时，使用共享认证提供的稳定身份标识、显式应用回调、会话退出与迁移约定；本项目独立管理资源权限。

共享认证不代表把 Cookie 或令牌开放给所有 `yxswy.com` 子域。本轮不创建账号入口。

剩余：Apple 正式发行签名、公证与干净系统首次安装；Windows/Intel Mac 独立工具、安装和升级真机验收；私钥与 Keychain 恢复材料的备份及异机恢复演练。预览版可访问不代表这些事项完成。
