# 仓库与 Actions

遵循上级 `PROJECT_CONVENTIONS.md`。独立仓库为 [`yxswy57/media-downloader`](https://github.com/yxswy57/media-downloader)，与本地项目同名，使用私有可见性。保留本地全部中文提交历史，不创建重复仓库、不强制覆盖远程分支。

## 当前核对

2026-12-14：已通过 GitHub API 确认 CLI 账号为 `yxswy57`，新建上述私有仓库，当前账号具有管理与推送权限，默认分支为 `main`。本地 `main` 无 `.github/workflows/*.yml` 或 `*.yaml`，全部既有历史也没有工作流，因此无旧工作流需要迁移。

代码已通过本地检查，首次推送前核实远端为空并完成全历史秘密/运行产物检查。使用普通 `git push -u origin main` 保留本地历史，再核对远端提交与本地 HEAD 一致。公网预览发布与 GitHub 推送分别验收，推送不触发本站额外部署。

## 分支边界

- `main` 保留日常代码、本地验证/构建/发布脚本；独立功能或问题完成并检查后适时推送。
- 所有工作流 YAML 只在 `prod`，唯一外部触发入口为 `on: { push: { branches: [prod] } }`；不允许主分支、PR、标签、定时或手动触发。
- 当前尚未配置 Actions，不将“没有触发”称为 CI 已通过。以后创建生产分支工作流时在独立 checkout 中操作，推送前核对仅允许 `push prod`。
- 将主分支代码合入 `prod` 时保留其专属工作流，不把 `prod` 强制重置到 `main`，也不将生产工作流带回 `main`。首次推送 `prod` 可能执行工作流，须按该次实际发布任务进行。
