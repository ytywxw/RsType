# 跨架构打包与 ARM 远程构建

RsType 的 `.deb` 默认在本机（x86_64 开发机）用 `scripts/package-deb.sh` 生成 amd64 包。
ARM（aarch64）机器会经常更换，且新机器往往缺少 Rust 工具链、fcitx5 开发文件和可用 apt 源；
因此提供一条固定的“本机准备 + 远端原生构建 + 取回资产”流程，**不把任何机器地址、镜像地址或凭据写进仓库**。

## 一键流程

```bash
# 目标机 SSH 可达（建议密钥/ssh-agent；密码也可临时用环境变量传入）
./scripts/package-deb-arm64-remote.sh <user@host> [选项]

# 例：需要密码时（不落盘，通过 SSH_ASKPASS 传递）
RSTYPE_SSH_PASSWORD='...' ./scripts/package-deb-arm64-remote.sh <user@host>

# 例：换新机器、远端目录/预置目录用默认值，强制重建依赖与 fcitx5
./scripts/package-deb-arm64-remote.sh <user@host> --refresh-deps --force-fcitx5

# 例：目标机 sources.list 不可读或要用其他 arm64 源时，提供本地源文件（不入库）
./scripts/package-deb-arm64-remote.sh <user@host> --repos-file ./arm64-repos.txt
# arm64-repos.txt 每行格式同 apt sources.list：`URL SUITE [COMP...]`，可带 deb 前缀，
# 如 `http://mirror.example/ubuntu focal main universe`
```

完成后本机 `dist/` 会更新：

- `dist/rstype_<version>_arm64.deb`（已校验远端/本机 sha256 一致）
- `dist/update-arm64.json`（`url` 指向 `v<version>` Release 下的 arm64 deb）
- `dist/SHA256SUMS`（包含 `dist/` 下所有架构的 deb 与更新清单）

脚本**不执行** `git push`、打标签或创建 GitHub Release；正式发版仍走
`docs/GitHub协作与发布流程.md`，发版前 `dist/` 备好对应架构的 deb 即可，
`scripts/release.sh <version> [notes] amd64 arm64` 会为每个架构重新生成清单与 `SHA256SUMS` 并上传。

## 步骤拆解

1. **本机探测目标机**：SSH 执行 `uname -m` 并读取 `/etc/apt/sources.list*` 中的 `deb` 源行
   （跳过仅限其他架构的条目），解析为 `URL SUITE COMP...` 列表；非 aarch64 直接拒绝
   （x86_64 请用本机 `package-deb.sh`）。也可用 `--repos-file FILE` / 环境变量
   `RSTYPE_ARM64_REPOS_FILE` 显式提供源列表；脚本与文档都不内置任何镜像地址。
2. **本机准备预置包**（缓存于 `.cache/arm64-remote/upload/`）：
   - 当前工作区源码快照 `rstype-src.tar.gz`（`git ls-files -co --exclude-standard`，含未提交/未跟踪的源码改动，忽略 `.gitignore` 与 `.git/info/exclude` 项，无需先 commit）；
   - `data/lexicon.bin` → `rstype-data.tar.gz`（词库快照不入库，需本机已生成）；
   - `scripts/arm64-fetch-deps.py --repos-file <解析出的源列表>` 解析 arm64 `Packages.gz`，
     下载约 65 个 dev 包/构建工具到 `debs/`（源地址来自目标机或调用方，脚本不内置）；
   - fcitx5 5.1.12 / xcb-imdkit 1.0.9 源码包（本地缺则从 codeload 下载）；
   - Rust 官方 aarch64 工具链 `rust-<ver>-aarch64-unknown-linux-gnu.tar.xz`
     （默认版本 `1.100.1`，镜像 `https://rsproxy.cn/dist`，可 `--rust-version` / `--rust-mirror` 覆盖）。
3. **上传**：整个预置目录以 `tar` 流经一次 SSH 传输到远端 `~/rstype-upload`（可用 `--prebuilt-dir` 改）。
4. **远端构建**（`scripts/arm64-remote-build.sh`，在远端 `~/RsType` 执行，可用 `--remote-dir` 改）：
   - 同步 `debs/*.deb` 并解压到 `<源码>/.cache/sysroot`；
     开发包里的 `.so` 符号链接若目标机系统已有同版运行时库则改指向系统库，
     无对应运行时库的断链移除（让 CMake 回退静态 `.a` 或跳过）；
     同时清掉旧版 `xcb-imdkit` 的 `.pc`/头文件，避免干扰从源码构建的 1.0.9；
   - 安装 Rust 工具链到 `~/.cache/rstype-tools/rust`（已存在则复用）；
   - 设置 `PATH`/`LD_LIBRARY_PATH`/`LIBRARY_PATH` 后依次运行
     `scripts/build-fcitx5-dev.sh`（安装带补丁的 fcitx5 5.1.12 到 `~/.local`）
     与 `scripts/package-deb.sh`（Rust 组件、addon、内置 fcitx5 运行时、打包 `dist/rstype_<ver>_arm64.deb`）。
5. **取回与收尾**：读回远端 deb 并比对 sha256，生成本机 `update-arm64.json` 与 `SHA256SUMS`。

## 目标机要求

- 架构 `aarch64`（arm64）；推荐 Kylin V11 一类 glibc 2.31 / focal 基线系统。
- 普通用户可写 `$HOME`；无需 root、无需目标机联网、无需目标机 apt 可用（依赖全部由本机上传）。
- 基础命令：`tar`、`dpkg-deb`、`dpkg-architecture`、`patchelf`、`gcc`/`g++`、`msgfmt`、`python3`（V11 桌面版默认具备）。
- 目标机系统需自带的运行时库即 deb `Depends` 中列出的库（V11 桌面版默认具备）；
  `libxcb-imdkit` 由构建产物随包附带，无需系统安装。

## 缓存与重试

- 本机缓存：`.cache/arm64-remote/upload/`（源码快照每次重建；词库 tar 按 mtime 增量；
  依赖 deb/Rust 工具链已存在则跳过下载）；完整远端日志在 `.cache/arm64-remote/remote-build.log`。
- 远端缓存：`~/.cache/rstype-tools/rust`、`~/.local`（fcitx5 开发安装）、源码目录下的
  `.cache/{debs,sysroot,build-*}` 与 `target/`。
- `--refresh-deps` 强制重建远端 `sysroot`；`--force-fcitx5` 强制重编 fcitx5 开发环境；
  换一台新机器只需替换 `<user@host>`，其余步骤相同。

## 注意事项

- 源码快照取当前工作区（`git ls-files -co --exclude-standard` + `tar`），**无需先 commit**；
  被 `.gitignore` / `.git/info/exclude` 排除的文件（`target/`、`.cache/`、`dist/`、`data/*.bin`、内部文档等）不会进包，
  `data/lexicon.bin` 通过 `rstype-data.tar.gz` 单独打包。
- `data/lexicon.bin` 被 `.gitignore` 排除，必须在本机先生成（见 README 词库构建说明），否则流程会提前报错。
- fcitx5 的 `data/CMakeLists.txt` 通过 `patches/fcitx5-5.1.12-skip-msgfmt-xml.patch` 改为直接复制
  desktop/metainfo 模板，绕过 gettext 0.19.8 `appdata ITS` 规则不匹配 `*.metainfo.xml.in`
  导致的 `msgfmt --xml` 失败；`build-fcitx5-dev.sh` 与 `package-deb.sh` 都会幂等应用，无需改系统 gettext。
- 目标机若重装后 SSH 主机指纹变化，会因 `StrictHostKeyChecking=accept-new` 报错；
  清掉旧 `known_hosts` 条目，或临时用 `RSTYPE_SSH_OPTS='-o UserKnownHostsFile=/dev/null'`。
- **不要在仓库、脚本或文档中记录具体机器地址、账号或密码**；每次通过命令行/环境变量临时提供。
