# 第三方组件与数据许可声明

RsType 源代码以 MIT 或 Apache-2.0 双许可发布（见 `LICENSE`、`LICENSE-APACHE`）。
以下组件/数据按各自上游许可使用或分发：

| 组件 / 数据 | 用途 | 许可 | 说明 |
| --- | --- | --- | --- |
| 雾凇拼音（rime-ice） | 词库快照 `lexicon.bin` 的词表来源 | GPL-3.0 | 词库快照不随源码仓库分发，由 `scripts/fetch-lexicon.sh` 获取上游词库后经 `rstype-dict` 构建；deb 安装包内置构建好的快照，分发时请遵守 GPL-3.0 |
| Fcitx5 5.1.12 | 输入法框架运行时 | LGPL-2.1-or-later | deb 安装包内置按 `patches/` 打补丁并编译的 fcitx5 运行时；源码仓库本身不包含 fcitx5 源码，由 `scripts/build-fcitx5-dev.sh` 从上游下载 |
| PyQt5 | 设置窗口 GUI | GPL-3.0 | 运行时依赖系统的 python3-pyqt5，不随仓库分发 |
| Ubuntu / Kylin 语料与词表 | 可选 bigram 语料（`scripts/fetch-corpus.sh`） | 各自上游条款 | 不随仓库分发，仅用于本地构建词库 |

如对许可有疑问，请先阅读各上游项目的 LICENSE 文本。
