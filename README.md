# RsType

[![CI](https://github.com/ytywxw/RsType/actions/workflows/ci.yml/badge.svg)](https://github.com/ytywxw/RsType/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/ytywxw/RsType)](https://github.com/ytywxw/RsType/releases)
[![License](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](LICENSE)

> 顺手、安静的 Linux 中文输入法（fcitx5 + Rust）

RsType 是一款面向 Linux 桌面的拼音输入法：**Rust 引擎**负责音节切分、词库、整句解码、候选排序与用户学习；**fcitx5 薄适配层**负责与桌面输入框架对接。本地优先、无账号、无广告，输入内容只在本机处理；仅自动更新会联网检查新版本（可在设置中关闭）。

<p align="center">
  <img src="docs/images/candidate-nihao-light.png" alt="浅色候选窗" width="680"><br>
  <img src="docs/images/candidate-nihao-dark.png" alt="暗色候选窗" width="680">
</p>

## 功能特性

- **拼音输入**：全拼、简拼、长句整句、隔音符、错键还原、16 组模糊音、中英混打与英文前缀补全；分段上屏、以词定字 `[ ]`、忘词 `Ctrl+Delete`。
- **内置方案**：双拼 7 套（自然码、小鹤、微软、搜狗、智能ABC、紫光、拼音加加）与五笔 86 / 98，各方案独立用户词频，数据缺失时自动回退全拼。
- **u 模式与繁体**：u 模式支持笔画、通配与 2–4 部件拆字；繁体输出为简→繁转换（默认关）；双拼/五笔下用 `Shift+U` / 大写 `V` 进入 u 模式与工具栏。
- **候选与效率**：候选条宽度自适应、右侧向下箭头展开 6 列网格；`v` 工具栏（计算 / 剪贴板 / 常用语 / 表情 / 符号）、联想（`Tab`）、日期时间与计算器、中文标点与括号引号自动配对。
- **输入体验**：分音节显示、光标编辑、分号/引号选词、中英/数字自动空格（可选）、短按 `Shift` 切中英、大写混写候选、英文自造词两次确认学习；托盘图标与中英切换提示。
- **外观与设置**：浅/暗候选窗主题（1x/2x、跟随系统）；八页设置窗口（输入 / 快捷键 / 外观 / 常用语 / 统计 / 智能助手 / 高级 / 关于），支持配置导入导出与首次运行向导。
- **内置智能助手（默认关）**：输入框/候选条内联互译（中↔英、外文直录、目标语言/正式语气，BYOK 或本地翻译器后端）；本地离线语音转文字（按住语音键说话、松开识别、内联预览，支持离线导入/显式下载模型与模型清单）；语音整理 AI 润色（仅作用于语音转写，BYOK 去口水话/补标点）。全部默认关闭，模型与运行时二进制不随包内置、不静默下载；详见 [`docs/内置智能助手模块.md`](docs/内置智能助手模块.md)。
- **隐私与扩展**：无账号、不上传输入内容；打字统计默认关（仅按天聚合、物理键位热力图）；开发者模式仅本机 JSONL；输入法环境一键切换（仅当前用户）；GitHub Releases 自动更新可关。

## 截图

| 输入 · 基础 | 输入 · 输入方式 |
| --- | --- |
| ![输入设置](docs/images/settings-input.png) | ![输入方式](docs/images/settings-input-options.png) |
| **外观（候选窗预览）** | **快捷键** |
| ![外观设置](docs/images/settings-appearance.png) | ![快捷键](docs/images/settings-shortcuts.png) |
| **统计（按键热力图）** | **常用语与剪贴板** |
| ![统计](docs/images/settings-stats.png) | ![常用语](docs/images/settings-phrases.png) |

## 安装

从 [GitHub Releases](https://github.com/ytywxw/RsType/releases) 下载对应架构的安装包：x86_64 选 `rstype_<version>_amd64.deb`，aarch64 选 `rstype_<version>_arm64.deb`。

```bash
sudo apt install ./rstype_<version>_amd64.deb
/usr/libexec/rstype/rstype-session-start   # 当前会话立即启用（或注销重新登录）
rstype-settings                            # 打开设置
rstype-config doctor                       # 环境自检
```

- **适用系统**：银河麒麟 V10 SP1（x86_64 / X11）已实机运行验证；Ubuntu 22.04/24.04、Debian 12/13 已在虚拟机中验证目标发行版内构建、安装/升级/卸载与依赖解析（x86_64）；针对 VM 发现的构建脚本缺陷与 Qt5 前端缺失已补齐修复（含随包构建 fcitx5-qt Qt5 前端插件、自动补齐数据/依赖，待干净 VM 复跑确认），复跑通过前仍暂不宣称开箱可用，详见 [`docs/多发行版构建与安装.md`](docs/多发行版构建与安装.md)；Kylin V11 / Wayland 与 arm64 尚未实机验证，暂不宣称支持（见 [`docs/兼容性矩阵.md`](docs/兼容性矩阵.md)）。
- 安装包自包含带补丁的 fcitx5 5.1.12 运行时、插件、主题、词库与设置窗口，**与发行版 `fcitx5` / `fcitx5-data` 等包冲突，请勿混装**；升级或卸载不会删除用户数据（`~/.config/rstype`、`~/.local/share/rstype`）。

### 从源码构建

依赖 Rust stable、CMake、Ninja、gcc/g++、dpkg-dev、patchelf、python3、PyQt5。首次构建无需 root，会安装带补丁的 fcitx5 5.1.12 与 RsType 到 `~/.local`（打包 deb 另需 Qt5 开发包 `qtbase5-dev`、`qtbase5-private-dev`、`qtbase5-dev-tools` 以构建随包 Qt5 前端插件）：

```bash
./scripts/build-fcitx5-dev.sh   # 准备带补丁的 fcitx5 5.1.12 开发环境（已有可跳过）
./scripts/install-dev.sh        # 构建并安装 RsType（缺词库时自动获取 rime-ice 并构建）
rstype-config doctor
./scripts/switch-desktop.sh enable   # 可选：把当前桌面会话切到 RsType（可回滚）
```

手动生成完整词库快照（约 140 MB，不入库）：

```bash
./scripts/fetch-lexicon.sh && ./scripts/fetch-corpus.sh
./target/release/rstype-dict build --rime-dir .cache/rime-ice --out data/lexicon.bin \
  --corpus .cache/corpus/corpus_all.txt --overrides data/lexicon-overrides.tsv
```

本机打包：`./scripts/package-deb.sh`；跨架构远程构建见 [`docs/跨架构打包与远程构建.md`](docs/跨架构打包与远程构建.md)。

## 使用

- **切换中英文**：短按 `Shift`（可在设置中开启/关闭）或 fcitx5 全局快捷键（默认 `Ctrl+Space`）；全拼中文状态按住 `Shift` + 字母进入候选并保留大小写。
- **选词与展开**：数字键选词，空格/回车首选上屏，`- =` / `↑ ↓` / `PgUp PgDn` / `Tab Shift+Tab` 翻页；`↓` 或点击候选条右侧向下箭头展开 6 列候选网格。完整键位见 [`docs/快捷键.md`](docs/快捷键.md) 或 `rstype-config shortcuts`。
- **输入法环境切换（仅当前用户）**：设置「高级」页、托盘菜单或 `rstype-config env use-system` 切回原输入法，`rstype-config env use-rstype` 再切回 RsType；不改系统配置、不影响其他用户。
- **配置与数据**：配置文件 `~/.config/rstype/rstype.conf`，常用语与用户词库位于 `~/.local/share/rstype/`。完整配置项与常用命令见 [`docs/配置说明.md`](docs/配置说明.md)，自动更新机制见 [`docs/自动更新方案.md`](docs/自动更新方案.md)。

## 项目结构

```
crates/rstype-core/        Rust 输入引擎：切分、词库、整句解码、候选、方案、标点配对、统计、devlog
crates/rstype-assist/      内置智能助手后端与 CLI（默认关；BYOK 翻译/语音整理、本地离线语音与本地翻译后端、模型存储与模型清单）
crates/rstype-{config,ffi,cli,dict}/        配置/自检/更新、C ABI、命令行工具、词库构建
crates/rstype-{clipboardd,inputd,platform-x11,stats}/  独立剪贴板/输入服务、X11 平台辅助、统计存储
addon/                     fcitx5 C++ 薄适配层（事件转发、候选/预编辑呈现与动作执行）
settings/ themes/          PyQt5 设置窗口；配色中心与候选窗主题
scripts/ tools/           构建/打包/发布/测试门禁脚本；评测集与 e2e 客户端
packaging/ patches/ docs/ deb 配置与上游许可；fcitx5 5.1.12 补丁；工程文档与截图
```

核心业务与判定逻辑都在 Rust 侧，`addon/` 只保留 fcitx5 薄适配（见 [`CONTRIBUTING.md`](CONTRIBUTING.md) 与 [`docs/平台适配契约-platform-ime.md`](docs/平台适配契约-platform-ime.md)）。

## 开发与贡献

```bash
cargo test --workspace --release   # 单元测试
./scripts/e2e-dbus-test.sh         # fcitx5 端到端上屏测试
./scripts/phase-r-gate.sh          # 回归门禁（评测、e2e、自检、addon 审计）
```

- 贡献流程见 [`CONTRIBUTING.md`](CONTRIBUTING.md)，分支与发布见 [`docs/GitHub协作与发布流程.md`](docs/GitHub协作与发布流程.md)，版本记录见 [`CHANGELOG.md`](CHANGELOG.md)。
- 其他文档：[`docs/快捷键.md`](docs/快捷键.md)、[`docs/配置说明.md`](docs/配置说明.md)、[`docs/兼容性矩阵.md`](docs/兼容性矩阵.md)、[`docs/多发行版构建与安装.md`](docs/多发行版构建与安装.md)、[`docs/内置智能助手模块.md`](docs/内置智能助手模块.md)。

## 许可

代码以 **MIT OR Apache-2.0** 双许可发布（[`LICENSE`](LICENSE)、[`LICENSE-APACHE`](LICENSE-APACHE)）。第三方组件与数据来源、许可全文见 [`THIRD_PARTY_NOTICES.md`](THIRD_PARTY_NOTICES.md) 与 `packaging/deb/licenses/`；词库快照不随源码仓库分发，由仓库脚本获取上游数据后在本地构建。
