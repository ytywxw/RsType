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

- **拼音输入**：全拼、简拼、长句整句、隔音符（`xi'an`）、错键还原（`nihso → 你好`）、16 组可配置模糊音、中英混打（`woaigithub → 我爱GitHub`）与英文前缀补全。
- **候选与按键**：词网格 + 词二元语法/跳词 bigram 排序；每页最多 9 个候选并按宽度自适应排版；候选条宽度按本页全部候选的实际宽度自适应（候选少时紧凑、不再撑满留大片空白；不再按 22 个行高硬截断，避免右端候选被裁掉一块），右侧向下箭头完整显示在条内并提示可按 `↓` 展开（点击箭头同样展开，不再显示左右翻页箭头）；`↓` 展开 6 列等宽网格（各行列对齐，长候选占多个相邻格），方向键/数字选词，`- =`、`↑ ↓`、`Tab / Shift+Tab` 翻页；分段上屏、以词定字 `[ ]`、忘词 `Ctrl+Delete`。
- **智能辅助**：日期时间、计算器与金额大写转换、`v` 工具栏（计算 / 剪贴板 / 常用语 / 表情 / 符号搜索）、emoji 推荐、联想（`Tab`）、状态栏中英与全半角切换；右键状态栏/托盘图标按功能分组提供中英、全半角标点、繁体输出与切换输入法环境（剪贴板/常用语保留在 `v` 工具栏）。
- **托盘图标与切换提示**：托盘/状态栏图标固定为品牌圆形镂空徽标（圆底、字形透明镂空，随包安装 16–256 多尺寸透明 PNG，并附不带遮罩的 evenodd 兼容 SVG 回退，兼容各面板图标加载与缓存），按 UKUI「窗口外观」选择：浅色（浅色任务栏）用深底镂空 `rstype-tray-dark`；深浅（`ukui-default`，任务栏为深色）与深色（`ukui-dark`）用浅底镂空 `rstype-tray-light`；`ukui-auto`（自动）等其余值默认浅底；不随中英文状态切换；单按 Shift、托盘菜单或 D-Bus 切换模式时，仍在输入框附近弹出「中文」/「英文」提示。
- **内置输入方案**：全拼（默认）、双拼 7 套（自然码、小鹤、微软、搜狗、智能ABC、紫光、拼音加加）与五笔 86 / 98 随包内置，设置中按方案类型与具体方案直接切换；双拼下编辑区显示转换后的全拼，各方案使用独立用户词频；五笔支持四码唯一自动上屏、第五码顶字、标点顶字、空码/余码提示与 `z` 临时拼音反查。
- **繁体输出与 u 模式**：繁体输出（简→繁，默认关，内置 OpenCC 映射表）；`u` 模式（默认开）支持五笔笔画/通配与 2–4 部件拆字，拼出前几个部件即逐步出现前缀候选；`u` 开头英文词/前缀（如 `user`、`usb`、`update`、`unix`、`upd`）与未知字母串像 `v` 模式一样给出英文补全或原样字母候选，不再一直提示继续输入部件。
- **输入模式与辅助功能**：设置「输入」页按子页签分为「基础」（方案类型：全拼 / 双拼 / 五笔分开选择，双拼与五笔各自在方案下拉中选择具体方案；中文标点样式）、「输入方式」（分音节显示与分隔符、汉字与字母/数字间自动空格）、「辅助功能」（错键还原、表情推荐、日期时间、五笔选项）与「词库」（模糊音、用户词频学习），逐项附一句用途说明；u 模式、v 工具栏、计算器、繁体输出、分号/引号选词、光标移动、联想与状态栏等开关以及中英文切换方式集中在「快捷键」页。
- **打字统计（默认关）**：只在本机按天聚合按键数、上屏字数、活跃时长、速度与各键次数，不记录输入文本、候选、应用名或按键顺序；可设保留天数并一键清空；设置「统计」页提供今日摘要、按键热力图（今日 / 近 7 天 / 近 30 天 / 全部；按物理键位统计：CapsLock 单独计数，左右 Shift/Ctrl/Win/Alt 合并为同一键位计数，Shift 组合符号归入对应底键如 `?`→`/`、`"`→`'`；功能键、导航键、小键盘等未单列键计入「其他」格）与「刷新」（先触发运行中统计落盘再读取）。
- **输入法环境一键切换（仅当前用户）**：按安装时保存的只读系统基准生成用户快照，可在设置「高级」页（单个切换按钮按当前模式显示「切换到系统输入法」/「切换回 RsType」）、托盘菜单「切换输入法环境」或命令行切回原输入法框架（fcitx4 / 系统 fcitx5 / ibus / 无框架）并再切回 RsType；不调用 `pkexec`、不改系统配置、不影响其他用户。
- **标点与配对**：中文全角标点、括号/引号自动配对并居中光标，数字内 `. , : ;` 保持半角，Shift+Space 切换全半角字符。
- **剪贴板历史**：独立服务原生读取 X11 文本/图片，保留天数可配、支持置顶/删除/清空，仅本机保存；设置「常用语」页内通过页签切换常用语列表与剪贴板历史（整页滚动展示全部条目、单行省略显示，不显示日期、图片项只显示文件名、列表无右键菜单；行内操作按钮只保留图标且悬停条目才显示：图钉置顶/取消置顶、垃圾桶删除，已置顶条目常显置顶图钉；服务未运行时回退只读展示本地历史文件）；`v` 工具栏剪贴板面板候选按约 8 个汉字宽预览（长文本以 … 截断、图片显示「图片 W×H」），常规候选条与展开网格每行约 3 条，选中仍上屏完整内容。
- **外观**：浅色/暗色候选窗主题，1x/2x 高 DPI 适配，跟随桌面深浅色（X11/UKUI）。
- **设置窗口**：卡片式自绘风格设置（导航为输入 / 快捷键 / 外观 / 常用语 / 统计 / 高级 / 关于；「常用语」页内再通过页签切换常用语与剪贴板；下拉框、弹窗、文件选择与确认提示均统一主题自绘）；「输入」页使用四个子页签按全拼 / 双拼 / 五笔分类选择方案（双拼方案 7 套、五笔方案 86 / 98 分别下拉选择）；「快捷键」页是功能开关与按键设置入口（u 模式、v 工具栏、计算器、繁体输出、分号/引号选词、光标移动、联想、状态栏开关，中英文切换方式可修改；固定键位展示键帽并标注「固定」，支持搜索）；卡片内操作按钮统一左对齐紧凑排列；支持输入法环境单按钮切换、数据可用性置灰提示、配置 JSON 导入导出、首次运行向导、个人词库管理。
- **自动更新**：从 GitHub Releases 检查更新，按架构（以及可选的发行版专用清单 `update-<distro>-<arch>.json`，取不到或不匹配时回退通用 `update-<arch>.json` 并提示）选择资产，后台每天最多检查一次、发现新版本桌面提醒，确认后一键下载、校验 SHA256 并授权安装；可关闭。
- **隐私**：无账号、无云端，不上传输入内容；词库、配置、剪贴板历史与用户词频均保存在本机（打字统计默认关闭，仅按天聚合计数、不含内容）。

## 截图

| 设置窗口 · 输入 | 设置窗口 · 快捷键 |
| --- | --- |
| ![输入设置](docs/images/settings-input.png) | ![快捷键](docs/images/settings-shortcuts.png) |
| **设置窗口 · 外观** | **设置窗口 · 统计** |
| ![外观设置](docs/images/settings-appearance.png) | ![统计](docs/images/settings-stats.png) |

## 安装

### 下载安装包（推荐）

从 [GitHub Releases](https://github.com/ytywxw/RsType/releases) 下载对应架构的 `.deb`：

| 架构 | 安装包 |
| --- | --- |
| x86_64（amd64） | `rstype_<version>_amd64.deb` |
| aarch64（arm64） | `rstype_<version>_arm64.deb` |

```bash
sudo apt install ./rstype_<version>_amd64.deb

# 当前会话立即启用（以桌面用户执行；或注销重新登录）
/usr/libexec/rstype/rstype-session-start

# 打开设置 / 环境自检 / 快捷键速查
rstype-settings
rstype-config doctor
rstype-config shortcuts
```

说明：

- **适用系统**：银河麒麟 V10 SP1（x86_64 / X11）已实机运行验证；Ubuntu 22.04/24.04、Debian 12/13 目前仅提供目标发行版内源码构建说明与依赖元数据核对，**尚未在这些发行版实机/容器安装、升级、卸载验证（暂不宣称开箱可用）**，详见 [`docs/多发行版构建与安装.md`](docs/多发行版构建与安装.md)。Kylin V11 / Wayland 尚未实机验证，暂不宣称支持（适配准备与验证脚本见仓库脚本，实机验证通过后更新本说明）。
- 安装包**自包含**带补丁的 fcitx5 5.1.12 运行时、插件、主题、词库与设置窗口，**与发行版 `fcitx5` / `fcitx5-data` 等包冲突，请勿混装**。
- 登录自启动脚本会停用旧 fcitx4 并接管桌面输入法（先预热内置 fcitx5，再结束旧进程并原子交接名称，已打开的应用通常无需重启）；安装时若检测到活动的本地 X11 会话会自动触发当前会话接管；需要保留 fcitx4 进程时设置 `RSTYPE_KEEP_FCITX4=1`。卸载后注销重新登录，系统原有输入法自启动会恢复。
- 升级或卸载不会删除用户数据（`~/.config/rstype`、`~/.local/share/rstype` 中的配置、常用语、用户词频、剪贴板历史）。
- **首次运行向导**：全新安装（尚无用户配置）时自动记录首次运行标记，登录/当前会话接管后在图形会话中自动弹出一次独立向导（完成基础偏好设置后不再重复弹出）；安装脚本与会话启动器均支持 `RSTYPE_SKIP_WIZARD=1` 跳过；之后可在设置「高级」页重新打开。
- 安装时会在 `/usr/share/rstype/env-baseline.json` 记录系统原输入法环境的只读基准（仅配置与路径，不改全局自启动）；各用户可通过设置窗口或 `rstype-config env use-system` / `use-rstype` 独立切换，其他用户或新登录用户仍按系统默认进入 RsType。切回 RsType 会预热新实例并原子交接，已打开的应用无需重启即可继续输入；切回系统输入法后需重开应用或注销重新登录。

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
  --corpus .cache/corpus/corpus_all.txt --overrides data/lexicon-overrides.tsv
```

在本机打包 `.deb`：`./scripts/package-deb.sh`（生成 `dist/rstype_<version>_<arch>.deb`）；跨架构远程构建见 [`docs/跨架构打包与远程构建.md`](docs/跨架构打包与远程构建.md)。

## 使用

- **切换中英文**：短按 `Shift`（≤400ms，左右均可；可在设置「快捷键 → 状态切换」开启 / 关闭 Shift 切换；按住 `Shift` 后松手不切换）；或 fcitx5 全局快捷键（默认 `Ctrl+Space`）。切换时仅在有输入焦点的输入框附近弹出「中文」/「英文」提示（无焦点不弹；托盘为固定品牌圆形镂空图标，不随模式切换）。全拼中文状态按住 `Shift` + 字母不再直接上屏，而是进入候选条并保留大小写（如输入 `RsType`：编辑区原样显示、候选首项为 `RsType` 原样词，空格/数字选择、回车原样上屏；大写作前缀 + 小写拼音会生成混合候选，如 `Upan` 候选含 `U盘`、`Cyuyan` 候选含 `C语言`）；英文模式仍直出大小写字母；双拼/五笔保持原有大写直出。
- **英文词与回车原样上屏**：中文状态输入未收录的英文词（如 `gerrit`）按回车原样上屏；连续两次回车确认后记入用户词库，后续输入该词或前缀会在候选中推荐；纯拼音串与双拼/五笔按键串不记为英文。
- **选词/翻页**：数字键选词，空格/回车首选上屏，`Esc` 取消，`- =` / `↑ ↓` / `PgUp PgDn` / `Tab Shift+Tab` 翻页；候选条右侧向下箭头提示可按 `↓` 展开（可点击），展开为 6 列等宽候选网格（长候选占多个相邻格、放不下自动换行）。
- **分音节显示**：组合中的拼音按音节以 `'` 分隔显示（如 `ni'hao`，简拼与半成品也分），上屏不带分隔符；可配置空格分隔。
- **自动空格 / 分号引号选词（默认关）**：可在 `~/.config/rstype/rstype.conf` 开启 `AutoSpaceCJKAlpha=True`（汉字↔字母）、`AutoSpaceCJKDigit=True`（汉字↔数字）、`SemicolonSelect=True`（组合中 `;` 选第 2 候选、`'` 选第 3 候选，候选不足时回退原行为）；保存后即时生效。
- **分音节 / 光标编辑（可配置）**：分音节显示默认开启（`PreSegment=True`）；`PreSegment=False` 关闭分音节显示；`SyllableSeparator=Space` 改用空格分隔；`CursorMoveMode=True` 后 `←`/`→` 在未完成拼音内移动光标插入或删除字母，翻页仍用 `PgUp`/`PgDn`（默认关闭，恢复方向键选候选的原行为）；均支持保存后即时生效。
- **繁体输出（默认关）**：`TraditionalOutput=True` 开启简→繁输出（内置 OpenCC 映射表，候选展示与上屏一致，不影响词频学习与常用语）；映射表缺失或损坏时自动回退简体；保存后即时生效。
- **u 模式（默认开）**：全拼下单打 `u` 进入，双拼 / 五笔下小写 `u` 是方案键、输入为空时按 `Shift+U`（大写 `U`）进入；编辑区先显示 `u` 与简短提示，`Esc` 或退格退出；笔画用 `h` 横、`s` 竖、`p` 撇、`n` 捺/点、`z` 折，`*` 通配任意单笔（如 `uh` → 一、`uh*` → 二）；部件拆字输入部件拼音（如 `uriyue` / `uri'yue` → 明、`uririri` → 晶、`ushuishuishui` → 淼），支持 2–4 个部件；拼出第一个完整部件即出现前缀候选（如 `uri` 即列出「日」开头的字），随输入逐步收敛，全部部件拼完的精确匹配排最前；只打了部件首字母、尚未拼出完整部件时保持简短引导提示、候选条不消失；**`u` 开头英文/异常字母串**：整词（`user`、`update`、`unix`）、缩写（`usb`）、英文前缀（`upd` → `update`）与未知字母串（`uqqq`）像 `v` 模式一样给出英文补全或原样字母候选，不再停留在“继续输入部件”提示；中文状态回车或空格可原样输出 `u` 或当前字母串；`UmodeEnabled=False` 可关闭并恢复原全拼行为，字库 `glyph.bin` 缺失或损坏时自动禁用且不影响全拼。
- **输入方案（默认全拼）**：在设置窗口「输入 → 基础」页先选「方案类型」（全拼 / 双拼 / 五笔）：双拼类型下从「双拼方案」下拉选择，五笔类型下从「五笔方案」下拉选择（五笔 86 / 五笔 98）；切换即时生效，也可直接写 `Scheme=`：双拼 7 套（`natural` 自然码、`flypy` 小鹤、`mspy` 微软、`sogou` 搜狗、`abc` 智能ABC、`ziguang` 紫光、`jiajia` 拼音加加）与五笔 86（`wubi86`）、五笔 98（`wubi98`）。双拼下编辑区显示转换后的全拼（如 `vsgo` 显示 `zhong'guo`），`u` 为声母键、按 `Shift+U` 进入 u 模式，`v` 为声母键、按 `Shift+V`（大写 `V`）打开工具栏/计算器（编辑区先显示 `v`）；双拼各方案使用独立的用户词频文件（`user-<id>.tsv`）；方案数据缺失或损坏时对应选项置灰并自动回退全拼。
- **五笔 86 / 98（`Scheme=wubi86` / `wubi98`）**：两套码表各自独立（五笔 98 仅提供 98 版编码表，用户词频分别存 `user-wubi86.tsv` / `user-wubi98.tsv`）；四码唯一自动上屏（`WubiAutoCommit=False` 可关）、第五码顶字、标点顶字、空码提示、候选后显示余码（`WubiShowRemaining=False` 可关）、`z` 临时拼音反查五笔编码（按空格/数字选词上屏后回到五笔）；不写入拼音用户词库与联想；`u`、`v` 是编码键，按 `Shift+U` 进入 u 模式、按 `Shift+V`（大写 `V`）打开工具栏/计算器。
- **输入设置子页签**：设置「输入」页分为「基础」（方案类型与双拼方案 / 五笔方案、中文标点样式）、「输入方式」（分音节显示与分隔符、汉字与字母/数字间自动空格）、「辅助功能」（错键还原、表情推荐、日期时间、五笔四码自动上屏/余码提示）和「词库」（模糊音、用户词频学习）；每项附一句用途说明，对应数据缺失或损坏时选项置灰并自动回退全拼。u 模式、v 工具栏、计算器、繁体输出、分号/引号选词、光标移动、联想与状态栏等快捷开关，以及单按 Shift 中英文切换方式，在设置「快捷键」页统一打开/关闭或修改；剪贴板历史开关、保留天数与清空位于「常用语」页的剪贴板页签。
- **打字统计（默认关）**：设置「统计」页开启后仅在本机按天聚合总按键数、上屏字数、活跃时长、速度、各键次数与连续天数，不记录输入文本、候选、应用名或按键顺序；「按键热力图」默认选中今日，可切换今日 / 近 7 天 / 近 30 天 / 全部，悬停查看各键次数与占比（按物理键位统计：CapsLock 单独着色，左右 Shift、Ctrl、Win、Alt 各自合并计数（两格同色），Shift 组合符号归并到底键（如 `?` 计入 `/`、`"` 计入 `'`、`:` 计入 `;`）；功能键、导航键、小键盘等未单列按键汇总在「其他」格）；「刷新」会先让运行中的输入法立即落盘统计再读取；可设置保留天数（1–365）并一键清空；数据文件位于 `~/.local/share/rstype/stats/YYYY-MM-DD.json`，可直接打开人工审计。
- **开发者模式（默认关）**：设置「高级 → 开发者模式」开启（需二次确认），或直接写 `DeveloperMode=True`；开启后仅把**上屏事件**以明文 JSONL 追加到本机 `~/.local/share/rstype/devlog.jsonl`（权限 0600），每条含版本、时间、应用名、方案 id、原始按键、转换全拼、上屏文本、上文（≤20 字）、当时候选前 10 及分数、选中序号，用于排序调试与生成评测用例；不记录未上屏按键与剪贴板内容，密码框不记录（终端 sudo / 自绘密码框无法识别），不上传、不参与诊断日志导出与同步；达到 2 MB 自动轮转到 `devlog.jsonl.1`；设置页显示条数与占用，可导出（0600）与一键清空；关闭时不建文件、零开销。
- **切回原输入法（仅当前用户）**：设置「高级」页「输入法环境」（单个按钮按当前模式显示「切换到系统输入法」/「切换回 RsType」）、托盘菜单「切换输入法环境」或终端 `rstype-config env use-system` 可停止 RsType 内置服务并按快照恢复原输入法框架（fcitx4 / 系统 fcitx5 / ibus / 无框架）的自启动与环境变量；`rstype-config env use-rstype` 再切回 RsType；`env toggle` 按当前模式取反，`env redetect` 重新探测快照。切换只写当前用户目录（`~/.config/rstype/env-mode`、`env-snapshot.json` 0600、`~/.config/autostart` 用户级 override、`~/.xinputrc`），不调用 `pkexec`、不改系统配置、不影响其他用户；原输入法配置会备份并在切回时恢复。切回 RsType 通常无需重启已打开的应用（个别应用异常时重开即可）；切回系统输入法后请重开应用或注销重新登录。
- **状态栏 / 托盘右键菜单**：托盘/状态栏图标固定为品牌圆形镂空徽标（按 UKUI「窗口外观」选择：浅色用深底 `rstype-tray-dark`，深浅/深色用浅底 `rstype-tray-light`，不随中英切换；多尺寸透明 PNG 为主，另附无遮罩 SVG 兼容回退）；右键按功能分组提供 中/英、全角/半角标点｜繁体输出｜切换输入法环境（`ShowStatusBar=True` 时显示）；「繁体输出」为可勾选开关（写回 `TraditionalOutput` 并同步所有输入框），「切换输入法环境」执行 `rstype-config env toggle`；剪贴板与常用语不占托盘菜单，仍通过 `v` 工具栏（`v` → 2 / 3）或设置「常用语」页的剪贴板页签管理。
- 完整快捷键见 [`docs/快捷键.md`](docs/快捷键.md)，或打开设置窗口「快捷键」页直接开关功能、修改中英文切换方式或搜索键位（固定键位标注「固定」），或终端执行 `rstype-config shortcuts`。

### 配置项

配置文件位于 `~/.config/rstype/rstype.conf`，保存后即时生效；布尔值只认 `True`/`False`，未知键与注释会原样保留，非法值回退默认。

| 配置键 | 默认值 | 说明 |
| --- | --- | --- |
| `Scheme` | `full` | 输入方案：`full` 全拼、`natural` 自然码、`flypy` 小鹤、`mspy` 微软、`sogou` 搜狗、`abc` 智能ABC、`ziguang` 紫光、`jiajia` 拼音加加、`wubi86` 五笔 86、`wubi98` 五笔 98 |
| `WubiAutoCommit` | `True` | 五笔四码唯一时自动上屏 |
| `WubiShowRemaining` | `True` | 五笔候选后显示余码/反查编码 |
| `UmodeEnabled` | `True` | `u` 模式（笔画/拆字；字库缺失或损坏时自动禁用） |
| `TraditionalOutput` | `False` | 繁体输出（简→繁；映射表缺失或损坏时回退简体） |
| `PreSegment` | `True` | 预编辑按音节显示分隔符 |
| `SyllableSeparator` | `Apostrophe` | 音节分隔符：`Apostrophe`（`'`）或 `Space`（空格） |
| `CursorMoveMode` | `False` | `←`/`→` 在未完成拼音内移动光标（翻页用 `PgUp`/`PgDn`） |
| `SemicolonSelect` | `False` | `;` 选当前页第 2 候选、`'` 选第 3 候选（候选不足时回退原行为） |
| `AutoSpaceCJKAlpha` | `False` | 汉字与字母间自动加空格 |
| `AutoSpaceCJKDigit` | `False` | 汉字与数字间自动加空格 |
| `ShiftToggle` | `Both` | 短按 Shift 切中英文：`Both`（开启）/ `Off`（关闭）；旧值 `Left` / `Right` 兼容视为开启，不区分左右 Shift |
| `PunctuationStyle` | `Fullwidth` | 中文标点样式：`Fullwidth` / `Halfwidth` |
| `Fuzzy` | `True` | 模糊音总开关 |
| `FuzzyZh` `FuzzyCh` `FuzzySh` | `True` | 平翘舌模糊（zh/z、ch/c、sh/s） |
| `FuzzyAn` `FuzzyEn` `FuzzyIn` `FuzzyIan` `FuzzyUan` | `True` | 前后鼻音/韵母模糊（an/ang、en/eng、in/ing、ian/iang、uan/uang） |
| `FuzzyNL` `FuzzyFH` `FuzzyRL` `FuzzyUn` `FuzzyAnAi` `FuzzyHuangWang` `FuzzyUnIong` `FuzzyEngOng` | `False` | 其余模糊音组（n/l、f/h、r/l、un/ong、an/ai、huang/wang、un/iong、eng/ong） |
| `TypoCorrection` | `True` | 错键还原（如 `nihso → 你好`） |
| `DateTime` | `True` | 日期时间与日期/金额转换（`sj`、`12.19`、数字金额） |
| `Calculator` | `True` | `v` 计算器 |
| `Toolbar` | `True` | `v` 工具栏 |
| `ClipboardHistory` | `True` | 剪贴板历史（需剪贴板服务） |
| `ClipboardRetentionDays` | `7` | 剪贴板历史保留天数（1–90） |
| `EmojiSuggest` | `True` | 表情推荐 |
| `Associate` | `True` | 上屏后 Tab 联想后续词 |
| `ShowStatusBar` | `True` | 状态栏/托盘菜单快捷入口（中英、标点、繁体输出、切换输入法环境） |
| `ThemeMode` | `System` | 候选窗主题：`System` 跟随系统 / `Light` / `Dark` |
| `CheckUpdate` | `True` | 后台每日检查新版本（发现新版本只提示，不自动安装） |
| `UpdateUrl` | （空） | 可选更新清单地址覆盖（仅内部/镜像调试；默认走内置地址） |
| `StatsEnabled` | `False` | 启用打字统计（默认关闭；仅按天聚合计数，不含输入内容） |
| `StatsRetentionDays` | `90` | 统计保留天数（1–365） |
| `DeveloperMode` | `False` | 开发者模式（默认关；开启后仅把上屏事件明文写入本机 `devlog.jsonl`，0600，密码框不记录，不上传；详见设置「高级 → 开发者模式」） |

常用命令：

| 命令 | 作用 |
| --- | --- |
| `rstype-settings` | 打开设置窗口（导出/导入配置可用 `--export-config` / `--import-config`；`--wizard-only` 仅打开首次向导，`--wizard` 启动后显示向导） |
| `rstype-config doctor` | 环境自检（fcitx5、插件、词库、主题、profile、系统发行版与桌面/会话类型等） |
| `rstype-config setup` | 将 RsType 加入 fcitx5 输入法列表并设为默认 |
| `rstype-config reload` / `theme auto` | 重载配置 / 按系统深浅色写入主题配置 |
| `rstype-config stats [summary] [--json]` / `stats clear` | 查看打字统计摘要（今日/连续天数/最近记录）或清空统计文件 |
| `rstype-config env status [--json]` | 查看输入法环境切换状态、快照与系统基准（仅配置与路径，可人工审计） |
| `rstype-config env use-system` / `use-rstype` / `toggle` / `redetect` | 仅当前用户切回系统输入法 / 切回 RsType / 按当前模式取反 / 重新探测环境快照 |
| `rstype-config check-update` | 检查更新（`--auto` 每日一次、`--notify` 桌面提醒、`--json`） |
| `rstype-config update --install` | 下载更新、校验 SHA256 并授权安装后重启 fcitx5 |
| `rstype-config logs` | 导出诊断日志（不含输入内容） |

配置文件位于 `~/.config/rstype/rstype.conf`，常用语位于 `~/.local/share/rstype/phrases.tsv`，用户词库位于 `~/.local/share/rstype/user.tsv`（双拼方案另存为 `user-<方案id>.tsv`）；自动更新机制见 [`docs/自动更新方案.md`](docs/自动更新方案.md)。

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
docs/                       快捷键、自动更新、平台/插件契约、兼容性矩阵、打包发布说明与截图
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
- 评测与回归基线见 [`docs/PhaseR-回归基线与门禁.md`](docs/PhaseR-回归基线与门禁.md)；客户端兼容性与已知问题见 [`docs/兼容性矩阵.md`](docs/兼容性矩阵.md)；多发行版构建与安装见 [`docs/多发行版构建与安装.md`](docs/多发行版构建与安装.md)；扩展与插件接口见 [`docs/插件能力接口与宿主契约-v0.md`](docs/插件能力接口与宿主契约-v0.md)。

## 许可

代码以 **MIT OR Apache-2.0** 双许可发布（见 [`LICENSE`](LICENSE)、[`LICENSE-APACHE`](LICENSE-APACHE)）。
第三方组件与数据来源、许可详见 [`THIRD_PARTY_NOTICES.md`](THIRD_PARTY_NOTICES.md)；随包分发的上游许可全文位于安装目录 `docs/rstype/licenses/`（仓库内 `packaging/deb/licenses/`）：

- 词库快照：rime-ice（GPL-3.0）及公开语料/词表；不随源码仓库分发，由 `scripts/fetch-lexicon.sh` 获取并构建。
- 内置 fcitx5 5.1.12 运行时：LGPL-2.1-or-later（按仓库 `patches/` 打补丁构建）。
- 繁体映射表 `trad.bin`：OpenCC 简繁数据（Apache-2.0），由 `scripts/fetch-opencc.sh` 获取并构建。
- 五笔 86 码表 `wubi86.scheme`：rime-wubi（LGPL-3.0）；五笔 98 码表 `wubi98.scheme`：Lxsbw/wubi98（LGPL-3.0），均由 `scripts/fetch-wubi.sh` 获取并打包。
- 双拼键位方案 `data/schemes/*.txt`：参考公开键位表核对，声明式映射为项目自行整理（MIT OR Apache-2.0）。
- u 模式字库 `glyph.bin`：togscc（MIT）、chinese-character-strokes（ISC）、Conway Stroke Data（CC-BY-4.0 / CC0-1.0）、hanzi_chaizi（Apache-2.0），由 `scripts/fetch-glyph-data.sh` 获取并构建。
- 设置窗口依赖系统 `python3-pyqt5`（GPL-3.0），不随仓库分发。

数据文件均带版本号与 CRC32 校验；缺失或损坏时对应功能置灰并自动回退（全拼不受影响）。
