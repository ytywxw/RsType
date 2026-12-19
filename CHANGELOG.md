# 更新记录

本项目遵循 [Keep a Changelog](https://keepachangelog.com/zh-CN/1.1.0/) 风格，
版本号遵循语义化版本。

## [Unreleased]

### 新增（v0.1 首个公开版本开发中）

- Rust 输入引擎 `rstype-core`：全拼/简拼/半成品/隔音符切分，词网格束搜索整句解码，词二元语法与跳词 bigram，
  语料校准词频，候选组织与分页，用户词频学习（含整句分词学习），错键还原，16 组模糊音，中英混打，
  标点/配对动作，剪贴板历史，按天聚合的打字统计内核。
- fcitx5 薄适配层 `addon/` 与 8 个 fcitx5 5.1.12 补丁（候选网格、深色/1x 主题跟随、托盘菜单、输入窗定位等）。
- 候选窗主题：浅色/暗色及 1x 版本（`themes/`）；PyQt5 设置窗口（输入/快捷键/外观/常用语/高级/关于）。
- 独立服务：`rstype-clipboardd`（X11 剪贴板历史）、`rstype-inputd`（D-Bus `org.rstype.Input`）、
  `rstype-stats`（统计存储）、`rstype-platform-x11`（XTest 注入、UKUI 菜单辅助）。
- 自包含 deb 打包（内置补丁版 fcitx5 运行时）与自动更新（GitHub Releases 清单、SHA256 校验、系统授权安装）。
- 评测集（196 条）、e2e 脚本、Phase R 回归门禁与公开契约文档。

### 已知限制

- 仅支持 Linux（fcitx5 + X11；Wayland 仅基础可用，跨屏/注入等能力待后续版本）；
- 词库快照与 fcitx5 运行时不由仓库直接提供，需要按 README 的脚本获取并构建。
