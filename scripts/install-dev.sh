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
mkdir -p "$PREFIX/share/rstype"
cp -f "$ROOT/data/lexicon.bin" "$PREFIX/share/rstype/lexicon.bin"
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
# 统一由 rstype-config setup 完成：新配置 ~/.config/rstype/rstype.conf（旧路径只读迁移）、
# classicui.conf 默认模板、fcitx5 profile（分组只放 rstype，默认输入法=rstype）。
"$PREFIX/bin/rstype-config" setup --no-restart
echo "完成。"
echo "  重载 fcitx5: LD_LIBRARY_PATH=$PREFIX/$LIBDIR $PREFIX/bin/fcitx5 -r -d"
echo "  设置窗口:    $PREFIX/bin/rstype-settings"
echo "  注意: 重启 fcitx5 后 Chromium/Electron 类程序需要完全退出再打开。"
