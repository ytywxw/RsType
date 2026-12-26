# 随包第三方许可全文

本目录随仓库分发（纯文本，无额外构建依赖），由 `scripts/package-deb.sh` 与
`scripts/install-dev.sh` 安装到 `/usr/share/doc/rstype/licenses/`
（用户级安装为 `$PREFIX/share/doc/rstype/licenses/`）。各文件对应的组件与用途见
仓库根目录 `THIRD_PARTY_NOTICES.md` 与 `packaging/deb/copyright`。

| 文件 | 对应上游 / 内容 |
| --- | --- |
| `OpenCC-Apache-2.0.txt` | OpenCC 简繁映射数据（Apache-2.0） |
| `rime-wubi-LGPL-3.0.txt` | rime-wubi 五笔 86 码表（LGPL-3.0） |
| `wubi98-LGPL-3.0.txt` | Lxsbw/wubi98 五笔 98 码表（LGPL-3.0） |
| `rime-ice-GPL-3.0.txt` | rime-ice 词库快照（GPL-3.0） |
| `fcitx5-LGPL-2.1-or-later.txt` | 内置 fcitx5 运行时（LGPL-2.1-or-later） |
| `togscc-MIT.txt` | 通用规范汉字表字表数据（MIT） |
| `chinese-character-strokes-ISC.txt` | 笔顺主数据（ISC） |
| `Conway-stroke-data-CC-BY-4.0.txt` | Conway Stroke Data 笔顺补齐（CC-BY-4.0） |
| `Conway-ranking-CC0-1.0.txt` | Conway 常用度排名（CC0-1.0） |
| `hanzi_chaizi-Apache-2.0.txt` | hanzi_chaizi 拆字数据（Apache-2.0） |
| `libjson-c-Expat.txt` | 随包 libjson-c.so.4（仅 V10 构建的 fcitx5 需要时内置；Expat/MIT 风格许可） |
| `fcitx5-qt-BSD-3-Clause.txt` | fcitx5-qt 5.1.12 Qt5 platforminputcontext 插件（BSD-3-Clause；随包内置，见 `scripts/build-fcitx5-qt5.sh`） |
