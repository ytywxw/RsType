# GitHub 仓库分支与发布流程

远程仓库：<https://github.com/ytywxw/RsType>（公开，默认分支 `main`）

## 分支模型

| 分支 | 用途 | 规则 |
| --- | --- | --- |
| `develop` | 全部日常开发提交 | 所有改动先提交到这里；只有通过测试的版本才允许合入 `main` |
| `main` | 正式发布分支 | 只在用户明确说「发版」时，从 `develop` 合并（`--no-ff`）并打 `v<version>` 标签 |

- GitHub 默认分支保持 `main`，仅表示「最新正式版」。
- 不要直接在 `main` 上改代码；修 bug 也先到 `develop`，发版时统一合入。
- `release` 包和更新清单只挂在 GitHub Releases，**不提交进仓库**（`dist/`、`*.deb` 已在 `.gitignore` 中）。

## 日常提交（develop）

```bash
git checkout develop
# 改代码、验证（本机用户级 ~/.local 验证即可）
git add -A
git commit -m "feat(scope): 简述"
GIT_TERMINAL_PROMPT=0 git push origin develop
```

- 凭据：`~/.git-credentials` 中存 GitHub PAT（`https://<user>:<token>@github.com`），由 `git config --global credential.helper store` 读取。
- 本机访问 github.com 需绕过默认代理：推送前 `unset http_proxy https_proxy all_proxy HTTP_PROXY HTTPS_PROXY ALL_PROXY`（`release.sh` 已内置）。

## 发版（main + GitHub Release）

用户说「发版」后按顺序执行：

1. 确认版本号：修改 `Cargo.toml` 的 `version`（必要时同步文档），提交到 `develop` 并推送。
2. 合并到 `main` 并推送：

   ```bash
   git checkout main
   git merge --no-ff develop -m "release: v0.1.0"
   git push origin main
   ```

3. 构建安装包：

   ```bash
   ./scripts/package-deb.sh                    # 生成 dist/rstype_<version>_<arch>.deb
   ```

   arm64 包需在 arm64 机器上执行；每个架构的包都放在同一个 Release 里。

4. 一键发布（打标签、推送、生成更新清单、创建 Release 并上传资产）：

   ```bash
   export GITHUB_TOKEN=ghp_xxx   # 或提前把 PAT 写入 ~/.git-credentials
   ./scripts/release.sh 0.1.0 "首个公开版本" amd64
   # 多架构：./scripts/release.sh 0.1.0 "说明" amd64 arm64
   ```

   等价手工步骤：

   ```bash
   git tag -a v0.1.0 -m "RsType v0.1.0" && git push origin v0.1.0
   OUT=update-amd64.json ./scripts/make-update-manifest.sh 0.1.0 \
       dist/rstype_0.1.0_amd64.deb \
       https://github.com/ytywxw/RsType/releases/download/v0.1.0/rstype_0.1.0_amd64.deb \
       "更新说明" amd64
   # 到 https://github.com/ytywxw/RsType/releases/new 选择标签 v0.1.0，
   # 上传 dist/rstype_0.1.0_amd64.deb、update-amd64.json（及 SHA256SUMS）
   ```

## Release 资产约定

| 资产 | 说明 |
| --- | --- |
| `rstype_<version>_<arch>.deb` | 系统级安装包（自包含 fcitx5 运行时），架构 `amd64` / `arm64` |
| `update-<arch>.json` | 自动更新清单，由 `scripts/make-update-manifest.sh` 生成，含 `version`/`url`/`sha256`/`notes`/`arch` |
| `SHA256SUMS` | 上述文件的校验和 |

客户端内置更新清单仓库为 `DEFAULT_UPDATE_REPO = "ytywxw/RsType"`，检查地址固定为：
`https://github.com/ytywxw/RsType/releases/latest/download/update-<arch>.json`。
因此每个 Release 都必须包含对应架构的 `update-<arch>.json`，且其中 `url` 指向同一 Release 下的 `.deb`。

x86_64（amd64）/ arm64 包不要求构建机与发版机是同一台：`scripts/package-deb-remote.sh <user@host>`
（按目标机 `uname -m` 自动识别架构；也可用 `scripts/package-deb-amd64-remote.sh` /
`scripts/package-deb-arm64-remote.sh` 固定架构）会在一台临时指定的 amd64 或 arm64 机器上完成
完整构建并把 `rstype_<version>_<arch>.deb`、`update-<arch>.json` 取回本机 `dist/`
（机器信息与凭据只在当次命令行/环境变量提供，不写入仓库），
详见 `docs/跨架构打包与远程构建.md`。`dist/` 备齐后按本节发版，`scripts/release.sh <version> [notes] amd64 arm64`
会把两个架构的资产都上传到同一个 Release。

## Release Notes 必备标注

每次发版（`scripts/release.sh <version> "备注" ...` 或手工创建 Release）必须如实写明当前验证边界，不得扩大支持范围：

- **Kylin V11 / Wayland**：尚未实机验证，暂不宣称支持（`v0.3.x` 在有 V11 实机并通过验证后再宣布）。
- **Ubuntu 22.04/24.04、Debian 12/13**：仅完成依赖元数据核对与目标发行版内构建说明，**未实机/容器验证安装、升级与卸载**；rpm/Arch 打包暂缓，不宣称开箱可用。
- **自动更新清单**：当前发布流水线只上传通用 `update-<arch>.json`；发行版专用 `update-<distro>-<arch>.json` 为可选扩展、当前未启用。

## 公开内容范围

- **提交**：源码（`crates/`、`addon/`、`settings/`）、主题与正式图标（`themes/`、`assets/logo/` 正式文件）、打包/发布/开发脚本（`scripts/`）、fcitx5 补丁（`patches/`）、测试脚本、评测集与 e2e 工具（`tools/`）、工程文档（`docs/` 下除内部文档外的内容）、`README.md`、`LICENSE`、`Cargo.toml`。
- **不提交**：`.workbuddy/`（内部工作记忆与竞品记录）、内部规划与过程报告（`docs/RsType-产品需求与功能规划.md`、`docs/RsType-后续版本与插件生态规划.md`、`docs/M0-验证报告与进展.md`）、构建产物与缓存（`target/`、`.cache/`、`dist/`、`*.deb`、`__pycache__/`、`data/*.bin` 等）、logo 草稿（`assets/logo/drafts/`、`assets/logo/preview.html`）。
- 这些内部文件已从本仓库全部历史中剔除，并由 `.gitignore` / `.git/info/exclude` 拦截；不要把内部文档、个人路径或第三方品牌名重新加回公开内容。
