# RsType

[![CI](https://github.com/ytywxw/RsType/actions/workflows/ci.yml/badge.svg)](https://github.com/ytywxw/RsType/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/ytywxw/RsType)](https://github.com/ytywxw/RsType/releases)
[![License](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](LICENSE)

> 顺手、安静的 Linux 中文输入法（fcitx5 + Rust）

RsType 是一款面向 Linux 桌面的拼音输入法：**Rust 引擎**负责音节切分、词库、整句解码、候选排序与用户学习；**fcitx5 薄适配层**负责与桌面输入框架对接。本地优先、无账号、无广告，输入内容只在本机处理；仅自动更新会按更新源联网（可在设置中关闭）。

<p align="center">
  <img src="docs/images/candidate-nihao-light.png" alt="浅色候选窗" width="680"><br>
  <img src="docs/images/candidate-nihao-dark.png" alt="暗色候选窗" width="680">
</p>

## 功能特性

- **拼音输入**：全拼、简拼、长句整句、隔音符（`xi'an`）、错键还原（`nihso → 你好`）、16 组可配置模糊音、中英混打（`woaigithub → 我爱GitHub`）与英文前缀补全。
- **候选与按键**：词网格 + 词二元语法/跳词 bigram 排序；每页最多 9 个候选并按宽度自适应排版；`↓` 展开多行网格，方向键/数字选词，`- =`、`↑ ↓`、`Tab / Shift+Tab` 翻页；分段上屏、以词定字 `[ ]`、忘词 `Ctrl+Delete`。
- **智能辅助**：日期时间、计算器与金额大写转换、`v` 工具栏（计算 / 剪贴板 / 常用语 / 表情 / 符号搜索）、emoji 推荐、联想（`Tab`）、状态栏中英与全半角切换。
- **标点与配对**：中文全角标点、括号/引号自动配对并居中光标，数字内 `. , : ;` 保持半角，Shift+Space 切换全半角字符。
- **剪贴板历史**：独立服务原生读取 X11 文本/图片，保留天数可配、支持置顶/删除/清空，仅本机保存。
- **外观**：浅色/暗色候选窗主题，1x/2x 高 DPI 适配，跟随桌面深浅色（X11/UKUI）。
- **设置窗口**：卡片式设置（输入 / 快捷键 / 外观 / 常用语 / 高级 / 关于），支持配置 JSON 导入导出、首次运行向导、个人词库管理、快捷键速查搜索。
- **自动更新**：内置 GitHub Releases 更新源，后台每天最多检查一次、发现新版本桌面提醒，确认后一键下载、校验 SHA256 并授权安装；可关闭。
- **隐私**：无账号、无云端，不上传输入内容；词库、配置、剪贴板历史与用户词频均保存在本机（打字统计默认关闭，仅按天聚合计数、不含内容）。

## 截图

| 设置窗口 · 输入 | 设置窗口 · 快捷键 |
| --- | --- |
| ![输入设置](docs/images/settings-input.png) | ![快捷键](docs/images/settings-shortcuts.png) |
| **设置窗口 · 外观** | **设置窗口 · 高级** |
| ![外观设置](docs/images/settings-appearance.png) | ![高级设置](docs/images/settings-advanced.png) |

## 安装

### 下载安装包（推荐）

从 [GitHub Releases](https://github.com/ytywxw/RsType/releases) 下载对应架构的 `.deb`：

| 架构 | 安装包 |
| --- | --- |
| x86_64（amd64） | `rstype_<version>_amd64.deb` |
| aarch64（arm64） | `rstype_<version>_arm64.deb` |

```bash
sudo apt install ./rstype_0.1.0_amd64.deb

# 当前会话立即启用（以桌面用户执行；或注销重新登录）
/usr/libexec/rstype/rstype-session-start

# 打开设置 / 环境自检 / 快捷键速查
rstype-settings
rstype-config doctor
rstype-config shortcuts
```

说明：

- **适用系统**：银河麒麟 V10 SP1（x86_64 / X11）已实机运行验证；Kylin V11（x86_64 / arm64）可构建打包，X11 会话可用；其他使用 fcitx5 的 Linux 发行版可从源码构建。
- 安装包**自包含**带补丁的 fcitx5 5.1.12 运行时、插件、主题、词库与设置窗口，**与发行版 `fcitx5` / `fcitx5-data` 等包冲突，请勿混装**。
- 登录自启动脚本会停用旧 fcitx4 并接管桌面输入法；需要保留 fcitx4 进程时设置 `RSTYPE_KEEP_FCITX4=1`。卸载后注销重新登录，系统原有输入法自启动会恢复。
- 升级或卸载不会删除用户数据（`~/.config/rstype`、`~/.local/share/rstype` 中的配置、常用语、用户词频、剪贴板历史）。

### 从源码构建

依赖：Rust stable、CMake、Ninja、gcc/g++、dpkg-dev、patchelf、python3、PyQt5（设置窗口运行时）。首次构建无需 root，会将带补丁的 fcitx5 5.1.12 与 RsType 安装到 `~/.local`：

```bash
# 1. 准备带补丁的 fcitx5 5.1.12 开发环境（已有可跳过；--force 强制重编）
./scripts/build-fcitx5-dev.sh

# 2. 构建并安装 RsType（缺词库时会自动获取 rime-ice 并构建 lexicon.bin）
./scripts/install-dev.sh

# 3. 自检；如需把当前桌面会话切到 RsType（可回滚）
rstype-config doctor
./scripts/switch-desktop.sh enable
```

手动生成完整词库快照（约 134 MB，不入库）：

```bash
./scripts/fetch-lexicon.sh
./scripts/fetch-corpus.sh   # 可选：下载语料用于二元语法校准
python3 scripts/annotate-tencent.py  # 可选：补充长尾词注音
./target/release/rstype-dict build --rime-dir .cache/rime-ice --out data/lexicon.bin \
  --corpus .cache/corpus/corpus_all.txt
```

在本机打包 `.deb`：`./scripts/package-deb.sh`（生成 `dist/rstype_<version>_<arch>.deb`）；跨架构远程构建见 [`docs/跨架构打包与远程构建.md`](docs/跨架构打包与远程构建.md)。

## 使用

- **切换中英文**：单按 `Shift`（默认左右均可，可在设置中调整）；或 fcitx5 全局快捷键（默认 `Ctrl+Space`）。中文状态按住 `Shift` + 字母直接输出大写。
- **选词/翻页**：数字键选词，空格/回车首选上屏，`Esc` 取消，`- =` / `↑ ↓` / `PgUp PgDn` / `Tab Shift+Tab` 翻页；`↓` 展开多行候选网格。
- 完整快捷键见 [`docs/快捷键.md`](docs/快捷键.md)，或打开设置窗口「快捷键」页搜索，或终端执行 `rstype-config shortcuts`。

常用命令：

| 命令 | 作用 |
| --- | --- |
| `rstype-settings` | 打开设置窗口（导出/导入配置可用 `--export-config` / `--import-config`） |
| `rstype-config doctor` | 环境自检（fcitx5、插件、词库、主题、profile 等） |
| `rstype-config setup` | 将 RsType 加入 fcitx5 输入法列表并设为默认 |
| `rstype-config reload` / `theme auto` | 重载配置 / 按系统深浅色写入主题配置 |
| `rstype-config check-update` | 检查更新（`--auto` 每日一次、`--notify` 桌面提醒、`--json`） |
| `rstype-config update --install` | 下载更新、校验 SHA256 并授权安装后重启 fcitx5 |
| `rstype-config logs` | 导出诊断日志（不含输入内容） |

配置文件位于 `~/.config/rstype/rstype.conf`，常用语位于 `~/.local/share/rstype/phrases.tsv`，用户词库位于 `~/.local/share/rstype/user.tsv`；自动更新机制见 [`docs/自动更新方案.md`](docs/自动更新方案.md)。

## 项目结构

```
crates/rstype-core/         Rust 输入引擎：切分、词库、整句解码、候选、标点配对、剪贴板历史、统计
crates/rstype-dict/         rime-ice 词库 → lexicon.bin 构建工具
crates/rstype-config/       配置读写、环境自检、自动更新与 rstype-config 命令
crates/rstype-ffi/          C ABI（引擎 / 标点动作 / 剪贴板 / 统计 / 平台辅助）
crates/rstype-cli/          rstype-cli（type / demo / bench / doctor）
crates/rstype-clipboardd/   独立剪贴板服务（X11 文本、PNG、历史持久化、Unix socket IPC）
crates/rstype-inputd/       独立输入服务（D-Bus org.rstype.Input）
crates/rstype-platform-x11/ 平台辅助层（XTest 注入、UKUI 开始菜单辅助）
crates/rstype-stats/        打字统计独立存储（按天聚合、不含内容）
addon/                      fcitx5 C++ 薄适配层（只做事件转发、候选/预编辑呈现与动作执行）
themes/                     配色中心 palette.json 与候选窗主题（浅/暗，1x/2x）
settings/                   PyQt5 设置窗口
scripts/                    构建、安装、打包、发布与测试/门禁脚本
tools/                      评测集（tools/eval/cases.tsv）与 e2e 测试客户端
patches/                    fcitx5 5.1.12 补丁（候选网格、主题、菜单、构建兼容等）
packaging/deb/              deb 维护脚本与系统默认配置
docs/                       快捷键、自动更新、平台/插件契约、打包发布说明与截图
```

架构约定：核心业务与判定逻辑都在 Rust 侧，`addon/` 仅保留 fcitx5 薄适配与桥接，不新增业务分支（详见 [`CONTRIBUTING.md`](CONTRIBUTING.md) 与 [`docs/平台适配契约-platform-ime.md`](docs/平台适配契约-platform-ime.md)）。

## 开发与贡献

```bash
cargo test --workspace --release        # 单元测试
./scripts/e2e-dbus-test.sh              # fcitx5 端到端上屏测试
./scripts/phase-r-gate.sh               # 回归门禁（评测、e2e、自检、addon 审计）
```

- 参与贡献请阅读 [`CONTRIBUTING.md`](CONTRIBUTING.md)；分支与发布流程见 [`docs/GitHub协作与发布流程.md`](docs/GitHub协作与发布流程.md)。
- 版本变更见 [`CHANGELOG.md`](CHANGELOG.md)；CI 配置见 [`.github/workflows/ci.yml`](.github/workflows/ci.yml)。
- 评测与回归基线见 [`docs/PhaseR-回归基线与门禁.md`](docs/PhaseR-回归基线与门禁.md)；扩展与插件接口见 [`docs/插件能力接口与宿主契约-v0.md`](docs/插件能力接口与宿主契约-v0.md)。

## 许可

代码以 **MIT OR Apache-2.0** 双许可发布（见 [`LICENSE`](LICENSE)、[`LICENSE-APACHE`](LICENSE-APACHE)）。
词库数据（rime-ice，GPL-3.0）、内置 fcitx5 运行时（LGPL-2.1-or-later）等第三方组件与数据许可见 [`THIRD_PARTY_NOTICES.md`](THIRD_PARTY_NOTICES.md)。
