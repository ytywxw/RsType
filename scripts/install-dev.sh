#!/usr/bin/env bash
# 开发/用户目录安装：
#   1) 构建 Rust 引擎（ffi + cli）与词库（若缺失）
#   2) 构建并安装 fcitx5 插件、主题、图标到 $PREFIX（默认 ~/.local）
#      同时安装设置窗口 rstype-settings 与桌面入口
#   3) 写入 fcitx5 测试配置（profile 默认输入法=rstype，主题=rstype）
#
# 依赖：fcitx5 已安装到 $PREFIX 且带开发文件（pkg-config 能找到 Fcitx5Core；
#       本机 Kylin V10 的 fcitx5 5.1.12 即安装在 ~/.local，见 docs/M0-验证报告与进展.md）
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
PREFIX="${PREFIX:-$HOME/.local}"
LIBDIR="${LIBDIR:-lib/x86_64-linux-gnu}"
export PATH="$HOME/.cargo/bin:$PATH"
export PKG_CONFIG_PATH="$PREFIX/$LIBDIR/pkgconfig:${PKG_CONFIG_PATH:-}"

echo "==> 1/3 构建 Rust 组件"
cd "$ROOT"
cargo build --release -p rstype-ffi -p rstype-cli -p rstype-dict -p rstype-config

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

# 命令行工具（自检 / 一键配置 / 重载 / 诊断日志 / 打开设置）
install -Dm755 "$ROOT/target/release/rstype-config" "$PREFIX/bin/rstype-config"

# 设置窗口（PyQt5，系统自带；通过 fcitx 的 Qt 输入法模块可正常输入中文）
install -Dm755 "$ROOT/settings/rstype-settings.py" "$PREFIX/bin/rstype-settings"
sed "s|@EXEC@|$PREFIX/bin/rstype-settings|g" "$ROOT/settings/rstype-settings.desktop" \
    > "$PREFIX/share/applications/rstype-settings.desktop" 2>/dev/null || {
    mkdir -p "$PREFIX/share/applications"
    sed "s|@EXEC@|$PREFIX/bin/rstype-settings|g" "$ROOT/settings/rstype-settings.desktop" \
        > "$PREFIX/share/applications/rstype-settings.desktop"
}
chmod 644 "$PREFIX/share/applications/rstype-settings.desktop"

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

echo "==> 3/3 写入 fcitx5 配置"
CFG="${XDG_CONFIG_HOME:-$HOME/.config}/fcitx5"
mkdir -p "$CFG/conf"
# 分组只放 rstype：fcitx5 对新建输入框默认用分组第一项；若把 keyboard-us 放第一项，
# 新窗口会先落到键盘布局、必须按 Ctrl+Space 才切到 RsType（曾经导致「不能正常打字」）。
# 英文输入由 RsType 的单按 Shift 切换中/英。
cat > "$CFG/profile" <<'EOF'
[Groups/0]
Name=Default
Default Layout=us
DefaultIM=rstype

[Groups/0/Items/0]
Name=rstype
Layout=

[GroupOrder]
0=Default
EOF
if [ ! -f "$CFG/conf/classicui.conf" ]; then
cat > "$CFG/conf/classicui.conf" <<'EOF'
Vertical Candidate List=False
PerScreenDPI=False
Font="Noto Sans CJK SC 11"
MenuFont="Noto Sans CJK SC 11"
TrayFont="Noto Sans CJK SC 10"
TrayLabelFont="Noto Sans CJK SC 10"
NotificationFont="Noto Sans CJK SC 10"
TooltipFont="Noto Sans CJK SC 10"
UseDarkTheme=False
UseAccentColor=False
Theme=rstype
EOF
fi

echo "完成。"
echo "  重载 fcitx5: LD_LIBRARY_PATH=$PREFIX/$LIBDIR $PREFIX/bin/fcitx5 -r -d"
echo "  端到端测试:  ./scripts/e2e-dbus-test.sh"
echo "  设置窗口:    $PREFIX/bin/rstype-settings"
echo "  注意: 重启 fcitx5 后 Chromium/Electron 类程序需要完全退出再打开。"
