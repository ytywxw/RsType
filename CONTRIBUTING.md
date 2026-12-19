# 参与贡献

感谢你关注 RsType！提交代码前请先阅读以下约定。

## 分支与提交流程

- `develop`：日常开发分支，所有改动（功能、修复、文档）先提交到这里；
- `main`：正式发布分支，只在发版时由维护者从 `develop` 合并并打 `v<version>` 标签；
- 提 Issue / PR 时请说明复现步骤、系统环境（发行版、桌面/X11 或 Wayland、fcitx5 版本）与期望行为；
- 提交信息建议采用 `type(scope): 简述`（如 `fix(core): ...`、`feat(ui): ...`、`docs: ...`）。

## 开发约定

- **核心用 Rust**：切分、解码、候选排序、标点/配对、配置、统计等业务逻辑放在 `crates/`；
- **`addon/` 保持薄壳**：只做 fcitx5 事件转发、候选窗/状态更新与执行引擎动作，不新增业务分支；
- 新增/修改行为需补充单元测试，并保证 `cargo test --workspace --release` 通过；
- 修改 `patches/` 下 fcitx5 补丁后，请用 `scripts/build-fcitx5-dev.sh` 验证补丁可干净应用并编译通过；
- 文案、注释与文档中不要出现具体第三方产品/品牌名，统一使用中性描述；
- 私有资料（内部规划、工作记忆、草稿素材）不要提交到仓库，详见 [`docs/GitHub协作与发布流程.md`](docs/GitHub协作与发布流程.md)。

## 本地构建与测试

构建步骤见 [README.md](README.md) 的「快速开始」「deb 打包与安装」「调试与评测」章节。最小验证：

```bash
cargo test --workspace --release
for f in scripts/*.sh; do bash -n "$f"; done
python3 -m py_compile settings/rstype-settings.py
```

Linux 桌面集成（fcitx5 插件、候选窗主题、设置窗口、deb 打包）需要本机 fcitx5 5.1.12 开发环境，
可用 `scripts/build-fcitx5-dev.sh` 从源码构建并安装到 `~/.local`；相关 e2e/门禁脚本位于
`scripts/`（`e2e-dbus-test.sh`、`phase-r-gate.sh`、`addon-audit.sh` 等）与 `tools/`。

## 许可

提交贡献即表示同意以 MIT 或 Apache-2.0 双许可发布（见 `LICENSE`、`LICENSE-APACHE`）。
