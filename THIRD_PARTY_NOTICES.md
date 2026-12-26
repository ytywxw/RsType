# 第三方组件与数据许可声明

RsType 源代码以 MIT 或 Apache-2.0 双许可发布（见 `LICENSE`、`LICENSE-APACHE`）。
以下组件/数据按各自上游许可使用或分发：

| 组件 / 数据 | 用途 | 许可 | 说明 |
| --- | --- | --- | --- |
| 雾凇拼音（rime-ice） | 词库快照 `lexicon.bin` 的词表来源 | GPL-3.0 | 词库快照不随源码仓库分发，由 `scripts/fetch-lexicon.sh` 获取上游词库后经 `rstype-dict` 构建；deb 安装包内置构建好的快照，分发时请遵守 GPL-3.0 |
| Fcitx5 5.1.12 | 输入法框架运行时 | LGPL-2.1-or-later | deb 安装包内置按 `patches/` 打补丁并编译的 fcitx5 运行时；源码仓库本身不包含 fcitx5 源码，由 `scripts/build-fcitx5-dev.sh` 从上游下载 |
| fcitx5-qt 5.1.12（Qt5 platforminputcontext 插件） | deb 安装包内置 Qt5 前端模块，使干净 Ubuntu/Debian 的 Qt5 应用可直接经 fcitx5 输入中文（GTK3 仍走 XIM 回退，不随包 GTK immodule） | BSD-3-Clause（`qt5/dbusaddons` 与 `qt5/platforminputcontext` 源码） | 源码不随仓库分发，由 `scripts/build-fcitx5-qt5.sh` 按固定版本与 SHA256 从上游下载后仅构建 Qt5 插件（`BUILD_ONLY_PLUGIN=ON`，单文件自包含）；许可全文见 `licenses/fcitx5-qt-BSD-3-Clause.txt` |
| json-c（`libjson-c.so.4`） | 在旧版基础库（如 Kylin V10）上构建的 fcitx5 直接依赖该 soname；更新发行版只有 `libjson-c.so.5`，故该情形下随包将 `libjson-c.so.4` 放在 fcitx5 私有插件目录并由 fcitx5 的 RUNPATH 加载 | Expat（MIT 风格） | 仅当 fcitx5 二进制需要 `libjson-c.so.4` 时随 deb 内置（`usr/lib/<multiarch>/fcitx5/libjson-c.so.4`），以兼容 Ubuntu 22.04/24.04、Debian 12/13 等只提供 `libjson-c.so.5` 的发行版；在新发行版上直接构建时链接系统 `libjson-c.so.5`，不内置 |
| PyQt5 | 设置窗口 GUI | GPL-3.0 | 运行时依赖系统的 python3-pyqt5，不随仓库分发 |
| OpenCC 简繁映射数据（`STCharacters.txt` / `STPhrases.txt`） | 繁体输出映射表 `trad.bin` 的构建来源 | Apache-2.0 | 数据不随源码仓库分发，由 `scripts/fetch-opencc.sh` 获取上游 OpenCC 源码数据后经 `rstype-dict build-trad` 生成；deb 安装包与用户级安装内置构建好的 `trad.bin`，分发时遵守 Apache-2.0（版权归 BYVoid 等 OpenCC 贡献者） |
| `rime-double-pinyin` 及公开双拼键位表 | 双拼方案键位映射的核对参考 | GPL-3.0（参考对照） | 仅用于核对各方案的标准键位对应关系；`data/schemes/*.txt` 为自行整理的声明式映射数据，经 `rstype-dict build-scheme` 打包为带校验的 `.scheme` 文件，deb 安装包与用户级安装内置构建好的方案数据 |
| `rime-wubi` 五笔 86 码表（`wubi86.dict.yaml`） | 五笔 86 方案数据 `wubi86.scheme` 的来源 | LGPL-3.0 | 数据不随源码仓库分发，由 `scripts/fetch-wubi.sh` 获取上游码表后经 `rstype-dict build-wubi` 打包（过滤零权重扩展区生僻字，保留原始权重不调频）；deb 安装包与用户级安装内置构建好的方案数据，分发时遵守 LGPL-3.0（版权归 rime-wubi 贡献者） |
| `wubi98` 五笔 98 码表（`Lxsbw/wubi98` 的 `wubi98.dict.yaml`） | 五笔 98 方案数据 `wubi98.scheme` 的来源 | LGPL-3.0 | 数据不随源码仓库分发，由 `scripts/fetch-wubi.sh` 获取上游码表后经 `rstype-dict build-wubi --id wubi98` 打包（过滤零权重扩展区生僻字，保留原始权重不调频）；deb 安装包与用户级安装内置构建好的方案数据，分发时遵守 LGPL-3.0（版权归 wubi98 / superwubi 等上游贡献者） |
| 通用规范汉字表 8105 字（`togscc`） | `glyph.bin` 字表范围 | MIT | 数据不随源码仓库分发，由 `scripts/fetch-glyph-data.sh` 获取 |
| `chinese-character-strokes` | `glyph.bin` 笔顺主数据 | ISC | 数据不随源码仓库分发，由 `scripts/fetch-glyph-data.sh` 获取 |
| Conway Stroke Data（`codepoint-character-sequence.txt` / `ranking-simplified.txt`） | `glyph.bin` 扩展区笔顺补齐与常用度排名 | 笔顺数据 CC-BY-4.0；`ranking-simplified.txt` 公有领域（CC0-1.0） | 数据不随源码仓库分发，由 `scripts/fetch-glyph-data.sh` 获取；笔顺模式中的平铺括号分组由 `rstype-dict build-glyph` 展开为首选写法 |
| `hanzi_chaizi` | `glyph.bin` 拆字部件 | Apache-2.0 | 数据不随源码仓库分发，由 `scripts/fetch-glyph-data.sh` 获取 |
| Ubuntu / Kylin 语料与词表 | 可选 bigram 语料（`scripts/fetch-corpus.sh`） | 各自上游条款 | 不随仓库分发，仅用于本地构建词库 |

`glyph.bin` 由上述数据经 `rstype-dict build-glyph` 生成，不随源码仓库分发；deb 安装包与用户级安装内置构建好的 `glyph.bin`，分发时遵守各上游许可。

随包分发时（deb 安装包与用户级安装）上述上游许可全文安装于 `/usr/share/doc/rstype/licenses/`（用户级为 `$PREFIX/share/doc/rstype/licenses/`），文件清单见该目录 `README.md`；源码仓库中同一份全文位于 `packaging/deb/licenses/`。

如对许可有疑问，请先阅读各上游项目的 LICENSE 文本。
