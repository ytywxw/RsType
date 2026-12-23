#!/usr/bin/env bash
# 开发/用户目录安装：
#   1) 构建 Rust 引擎（ffi + cli）与词库（若缺失）
#   2) 构建并安装 fcitx5 插件、主题、图标到 $PREFIX（默认 ~/.local）
#      同时安装设置窗口 rstype-settings 与桌面入口
#   3) 写入 fcitx5 测试配置（profile 默认输入法=rstype，主题=rstype）
#
# 依赖：fcitx5 已安装到 $PREFIX 且带开发文件（pkg-config 能找到 Fcitx5Core；
#       可先运行 scripts/build-fcitx5-dev.sh 从源码构建带补丁的 fcitx5 5.1.12 到 ~/.local）
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
PREFIX="${PREFIX:-$HOME/.local}"
LIBDIR="${LIBDIR:-lib/x86_64-linux-gnu}"
export PATH="$HOME/.cargo/bin:$PATH"
export PKG_CONFIG_PATH="$PREFIX/$LIBDIR/pkgconfig:${PKG_CONFIG_PATH:-}"

echo "==> 1/3 构建 Rust 组件"
cd "$ROOT"
cargo build --release -p rstype-ffi -p rstype-cli -p rstype-dict -p rstype-config -p rstype-clipboardd -p rstype-inputd

if [ ! -f "$ROOT/data/lexicon.bin" ]; then
    if [ ! -f "$ROOT/.cache/rime-ice/cn_dicts/base.dict.yaml" ]; then
        "$ROOT/scripts/fetch-lexicon.sh"
    fi
    CORPUS_ARGS=()
    if [ ! -s "$ROOT/.cache/corpus/corpus_all.txt" ]; then
        "$ROOT/scripts/fetch-corpus.sh" || true
    fi
    if [ -s "$ROOT/.cache/corpus/corpus_all.txt" ]; then
        CORPUS_ARGS=(--corpus "$ROOT/.cache/corpus/corpus_all.txt")
    fi
    if [ -s "$ROOT/data/lexicon-overrides.tsv" ]; then
        CORPUS_ARGS+=(--overrides "$ROOT/data/lexicon-overrides.tsv")
    fi
    if [ -f "$ROOT/.cache/rime-ice/cn_dicts/tencent.dict.yaml" ]; then
        if [ ! -s "$ROOT/.cache/tencent.dict.yaml" ]; then
            python3 "$ROOT/scripts/annotate-tencent.py" || true
        fi
        if [ -s "$ROOT/.cache/tencent.dict.yaml" ]; then
            CORPUS_ARGS+=(--tencent-dict "$ROOT/.cache/tencent.dict.yaml")
        fi
    fi
    echo "==> 构建词库快照"
    "$ROOT/target/release/rstype-dict" build --rime-dir "$ROOT/.cache/rime-ice" --out "$ROOT/data/lexicon.bin" "${CORPUS_ARGS[@]}"
fi
# 繁体输出映射表（OpenCC 简→繁，Apache-2.0；缺数据时自动获取并构建）
if [ ! -f "$ROOT/data/trad.bin" ]; then
    "$ROOT/scripts/fetch-opencc.sh"
    "$ROOT/target/release/rstype-dict" build-trad --dict-dir "$ROOT/.cache/opencc/dictionary" --out "$ROOT/data/trad.bin"
fi
# u 模式字库（笔画/拆字/常用度；缺数据时自动获取并构建）
if [ ! -f "$ROOT/data/glyph.bin" ]; then
    "$ROOT/scripts/fetch-glyph-data.sh"
    "$ROOT/target/release/rstype-dict" build-glyph --data-dir "$ROOT/.cache/glyph" --out "$ROOT/data/glyph.bin"
fi
mkdir -p "$PREFIX/share/rstype"
cp -f "$ROOT/data/lexicon.bin" "$PREFIX/share/rstype/lexicon.bin"
cp -f "$ROOT/data/trad.bin" "$PREFIX/share/rstype/trad.bin"
cp -f "$ROOT/data/glyph.bin" "$PREFIX/share/rstype/glyph.bin"
# 输入方案数据（R-32 双拼等；由 data/schemes/*.txt 构建为带校验的 .scheme）
if ! ls "$ROOT"/data/schemes/*.scheme >/dev/null 2>&1; then
    "$ROOT/target/release/rstype-dict" build-scheme --dir "$ROOT/data/schemes" --out "$ROOT/data/schemes"
fi
# 五笔码表（WP-08；缺数据时自动获取 rime-wubi / wubi98 并构建五笔 86 / 98 两套方案）
if [ ! -f "$ROOT/data/schemes/wubi86.scheme" ] || [ ! -f "$ROOT/data/schemes/wubi98.scheme" ]; then
    "$ROOT/scripts/fetch-wubi.sh"
    if [ ! -f "$ROOT/data/schemes/wubi86.scheme" ]; then
        "$ROOT/target/release/rstype-dict" build-wubi \
            --dict "$ROOT/.cache/wubi/wubi86.dict.yaml" --id wubi86 --name 五笔86 \
            --out "$ROOT/data/schemes/wubi86.scheme"
    fi
    if [ ! -f "$ROOT/data/schemes/wubi98.scheme" ]; then
        "$ROOT/target/release/rstype-dict" build-wubi \
            --dict "$ROOT/.cache/wubi98/wubi98.dict.yaml" --id wubi98 --name 五笔98 \
            --out "$ROOT/data/schemes/wubi98.scheme"
    fi
fi
# 托盘图标由 ninja install 安装：多尺寸 PNG（主）+ 无 mask 的兼容 SVG（覆盖旧版同路径文件，兼容已缓存旧路径的面板）
mkdir -p "$PREFIX/share/rstype/schemes"
install -m644 "$ROOT"/data/schemes/*.scheme "$PREFIX/share/rstype/schemes/"
# 许可与数据来源声明（与 deb 的 /usr/share/doc/rstype 对应，便于用户级安装查阅）
mkdir -p "$PREFIX/share/doc/rstype"
install -m644 "$ROOT/LICENSE" "$ROOT/LICENSE-APACHE" "$ROOT/THIRD_PARTY_NOTICES.md" \
    "$ROOT/README.md" "$ROOT/docs/快捷键.md" "$PREFIX/share/doc/rstype/"
install -m644 "$ROOT/packaging/deb/copyright" "$PREFIX/share/doc/rstype/copyright"
mkdir -p "$PREFIX/share/doc/rstype/licenses"
install -m644 "$ROOT"/packaging/deb/licenses/*.txt "$PREFIX/share/doc/rstype/licenses/"
install -m644 "$ROOT/packaging/deb/licenses/README.md" "$PREFIX/share/doc/rstype/licenses/README.md"
# 联想 top_words 旁路缓存（避免首次上屏后按键卡 100ms+）
if [ -f "$ROOT/data/lexicon.bin.topwords" ]; then
    cp -f "$ROOT/data/lexicon.bin.topwords" "$PREFIX/share/rstype/lexicon.bin.topwords"
else
    "$ROOT/target/release/rstype-cli" --lexicon "$PREFIX/share/rstype/lexicon.bin" top-words || true
fi

echo "==> 2/3 构建并安装 fcitx5 插件与主题到 $PREFIX"
if ! pkg-config --exists Fcitx5Core; then
    echo "错误: pkg-config 找不到 Fcitx5Core（请先安装 fcitx5 开发包到 $PREFIX 或系统）" >&2
    exit 1
fi
cmake -S "$ROOT/addon" -B "$ROOT/.cache/build-addon" -G Ninja \
    -DCMAKE_BUILD_TYPE=Release \
    -DCMAKE_INSTALL_PREFIX="$PREFIX" \
    -DCMAKE_INSTALL_LIBDIR="$LIBDIR" \
    -DRSTYPE_FCITX5_ADDON_DIR="$PREFIX/$LIBDIR/fcitx5" \
    -DRSTYPE_CORE_LIB="$ROOT/target/release/librstype_ffi.a" >/dev/null
ninja -C "$ROOT/.cache/build-addon" install >/dev/null

# 命令行工具（输入/演示/基准 / 自检 / 一键配置 / 重载 / 打开设置）
install -Dm755 "$ROOT/target/release/rstype-cli" "$PREFIX/bin/rstype-cli"
install -Dm755 "$ROOT/target/release/rstype-config" "$PREFIX/bin/rstype-config"
# 会话启动器（R-84：按用户模式接管/退出，开发安装放 $PREFIX/bin 以自动发现同目录 rstype-config/fcitx5）
install -Dm755 "$ROOT/packaging/deb/rstype-fcitx5-autostart" "$PREFIX/bin/rstype-session-start"

# 配色表（设置窗口与主题生成的唯一配色来源）
install -Dm644 "$ROOT/themes/palette.json" "$PREFIX/share/rstype/palette.json"

# 应用图标（开始菜单/任务栏托盘/设置窗口共用；svg 由 ninja install 安装，这里补 128px 位图并刷新缓存）
if [ -f "$ROOT/assets/logo/rstype-logo-128.png" ]; then
    install -Dm644 "$ROOT/assets/logo/rstype-logo-128.png" "$PREFIX/share/icons/hicolor/128x128/apps/rstype.png"
fi
if command -v gtk-update-icon-cache >/dev/null 2>&1 && [ -f "$PREFIX/share/icons/hicolor/index.theme" ]; then
    gtk-update-icon-cache -f -t "$PREFIX/share/icons/hicolor" >/dev/null 2>&1 || true
fi
if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database "$PREFIX/share/applications" >/dev/null 2>&1 || true
fi

# 设置窗口（PyQt5，系统自带；通过 fcitx 的 Qt 输入法模块可正常输入中文）
install -Dm755 "$ROOT/settings/rstype-settings.py" "$PREFIX/bin/rstype-settings"
sed "s|@EXEC@|$PREFIX/bin/rstype-settings|g" "$ROOT/settings/rstype-settings.desktop" \
    > "$PREFIX/share/applications/rstype-settings.desktop" 2>/dev/null || {
    mkdir -p "$PREFIX/share/applications"
    sed "s|@EXEC@|$PREFIX/bin/rstype-settings|g" "$ROOT/settings/rstype-settings.desktop" \
        > "$PREFIX/share/applications/rstype-settings.desktop"
}
chmod 644 "$PREFIX/share/applications/rstype-settings.desktop"

# 登录后自动检查更新（XDG autostart；addon 不再内置后台检查线程）
install -Dm755 "$ROOT/packaging/deb/rstype-update-check" "$PREFIX/bin/rstype-update-check"
AUTOSTART_DIR="${XDG_CONFIG_HOME:-$HOME/.config}/autostart"
mkdir -p "$AUTOSTART_DIR"
sed "s|@EXEC@|$PREFIX/bin/rstype-update-check|g" "$ROOT/packaging/deb/rstype-update-check.desktop" \
    > "$AUTOSTART_DIR/rstype-update-check.desktop"
chmod 644 "$AUTOSTART_DIR/rstype-update-check.desktop"

# 独立剪贴板服务（RF-05：X11 读写/图片落盘/历史由服务负责；addon 只做 IPC 客户端）
install -Dm755 "$ROOT/target/release/rstype-clipboardd" "$PREFIX/bin/rstype-clipboardd"
sed "s|@EXEC@|$PREFIX/bin/rstype-clipboardd serve|g" "$ROOT/packaging/deb/rstype-clipboardd.desktop" \
    > "$AUTOSTART_DIR/rstype-clipboardd.desktop"
chmod 644 "$AUTOSTART_DIR/rstype-clipboardd.desktop"
# 立即拉起（未运行时）
if ! "$PREFIX/bin/rstype-clipboardd" status >/dev/null 2>&1; then
    setsid "$PREFIX/bin/rstype-clipboardd" serve >/dev/null 2>&1 < /dev/null &
fi

# 输入服务 org.rstype.Input（RF-07：D-Bus 骨架，经 Unix socket 驱动 addon 适配层）
install -Dm755 "$ROOT/target/release/rstype-inputd" "$PREFIX/bin/rstype-inputd"
sed "s|@EXEC@|$PREFIX/bin/rstype-inputd serve|g" "$ROOT/packaging/deb/rstype-inputd.desktop" \
    > "$AUTOSTART_DIR/rstype-inputd.desktop"
chmod 644 "$AUTOSTART_DIR/rstype-inputd.desktop"
if ! busctl --user status org.rstype.Input >/dev/null 2>&1; then
    setsid "$PREFIX/bin/rstype-inputd" serve >/dev/null 2>&1 < /dev/null &
fi

# 托盘右键「配置」：fcitx5 自带的 fcitx5-configtool 会查找 fcitx5-config-qt，找不到会弹错；
# 这里提供一个同名包装脚本直接打开 RsType 设置窗口。
cat > "$PREFIX/bin/fcitx5-config-qt" <<'WRAP'
#!/bin/sh
# RsType v0.1 用自带设置窗口替代 fcitx5-configtool
exec "$(dirname "$0")/rstype-settings" "$@"
WRAP
chmod 755 "$PREFIX/bin/fcitx5-config-qt"
# classicui 托盘右键实际调用 fcitx5-configtool，也指到设置窗口
cp -f "$PREFIX/bin/fcitx5-config-qt" "$PREFIX/bin/fcitx5-configtool"
chmod 755 "$PREFIX/bin/fcitx5-configtool"

echo "==> 3/3 写入配置（经 platform/ime 适配层）"
# R-84：生成用户级开发安装的系统只读环境基准（仅缺省时生成，不随用户变化；deb 由 postinst 生成）
if [ ! -f "$PREFIX/share/rstype/env-baseline.json" ]; then
    "$PREFIX/bin/rstype-config" env baseline --out "$PREFIX/share/rstype/env-baseline.json" >/dev/null || true
fi
# 全新安装（尚无用户配置且未完成引导）：先记录首次运行 pending，写完配置后仍能弹出首次向导
DATA_HOME="${XDG_DATA_HOME:-$HOME/.local/share}/rstype"
CONF_HOME="${XDG_CONFIG_HOME:-$HOME/.config}"
if [ ! -f "$DATA_HOME/first-run-done" ] && [ ! -f "$DATA_HOME/first-run-pending" ] && \
   [ ! -f "$CONF_HOME/rstype/rstype.conf" ] && [ ! -f "$CONF_HOME/fcitx5/conf/rstype.conf" ]; then
    mkdir -p "$DATA_HOME"
    printf 'pending\n' > "$DATA_HOME/first-run-pending"
fi

# 用户级桌面自启动：使用会话启动器（开发安装沿用 PREFIX；与 deb 的 /usr/libexec 启动器行为一致）
cat > "$AUTOSTART_DIR/rstype-fcitx5.desktop" <<EOF
[Desktop Entry]
Type=Application
Name=RsType (fcitx5)
Comment=Start RsType input method (dev install)
Exec=$PREFIX/bin/rstype-session-start
Terminal=false
NoDisplay=true
Hidden=false
X-GNOME-Autostart-enabled=true
X-GNOME-Autostart-Phase=Applications
X-GNOME-AutoRestart=true
EOF
chmod 644 "$AUTOSTART_DIR/rstype-fcitx5.desktop"
# 统一由 rstype-config setup 完成：新配置 ~/.config/rstype/rstype.conf（旧路径只读迁移）、
# classicui.conf 默认模板、fcitx5 profile（分组只放 rstype，默认输入法=rstype）。
# 首次会在任何 fcitx5 配置改动前生成用户环境快照（0600）。
"$PREFIX/bin/rstype-config" setup --no-restart
# 首次运行向导：图形会话下且未设置 RSTYPE_SKIP_WIZARD=1 时在后台弹出一次
if [ "${RSTYPE_SKIP_WIZARD:-0}" != "1" ] && [ -f "$DATA_HOME/first-run-pending" ] && \
   [ ! -f "$DATA_HOME/first-run-done" ] && \
   { [ -n "${DISPLAY:-}" ] || [ -n "${WAYLAND_DISPLAY:-}" ]; }; then
    if command -v setsid >/dev/null 2>&1; then
        setsid "$PREFIX/bin/rstype-settings" --wizard-only </dev/null >/dev/null 2>&1 &
    else
        "$PREFIX/bin/rstype-settings" --wizard-only </dev/null >/dev/null 2>&1 &
    fi
fi
echo "完成。"
echo "  重载 fcitx5: LD_LIBRARY_PATH=$PREFIX/$LIBDIR $PREFIX/bin/fcitx5 -r -d"
echo "  设置窗口:    $PREFIX/bin/rstype-settings"
echo "  注意: 重启 fcitx5 后 Chromium/Electron 类程序需要完全退出再打开。"
