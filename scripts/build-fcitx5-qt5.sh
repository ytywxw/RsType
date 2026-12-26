#!/usr/bin/env bash
# 构建并暂存 fcitx5-qt 的 Qt5 platforminputcontext 插件（VM-FIX-03 方案 A）。
#
# 用途：随 deb 携带 fcitx5-qt 的 Qt5 前端模块（GTK3 继续 XIM 回退，不随包 GTK immodule），
# 使干净 Ubuntu/Debian 上 Qt5 应用默认可经 fcitx5 输入中文。
# 仅构建 Qt5 插件（BUILD_ONLY_PLUGIN=ON，单文件自包含，不安装 gui-wrapper 等其它组件）。
#
# 版本与校验：上游 fcitx5-qt 固定 5.1.12（与内置 fcitx5 5.1.12 同期），源码 tar.gz 固定 SHA256。
# 前置（Debian/Ubuntu）：
#   - 已运行 scripts/build-fcitx5-dev.sh 准备 sysroot（XKBCommon/XCB/X11/ECM 开发文件）；
#   - 已安装 Qt5 开发包：sudo apt-get install -y qtbase5-dev qtbase5-private-dev qtbase5-dev-tools
# 用法：
#   ./scripts/build-fcitx5-qt5.sh            # 已构建则跳过
#   ./scripts/build-fcitx5-qt5.sh --force    # 强制重新配置、编译、安装
# 环境变量：JOBS、RSTYPE_CACHE、FCITX5_QT_URL（镜像，SHA256 仍按固定值校验）。
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
FCITX5_QT_VERSION="5.1.12"
FCITX5_QT_SHA256="1852a15635961a6b1d109f401fddf96d5cee0c8d45fe4ee73c585c6c53115c5a"
FCITX5_QT_URL="${FCITX5_QT_URL:-https://codeload.github.com/fcitx/fcitx5-qt/tar.gz/refs/tags/$FCITX5_QT_VERSION}"
MULTIARCH="${MULTIARCH:-$(dpkg-architecture -qDEB_HOST_MULTIARCH 2>/dev/null || true)}"
if [ -z "$MULTIARCH" ]; then
    case "$(uname -m)" in
        x86_64) MULTIARCH="x86_64-linux-gnu" ;;
        aarch64|arm64) MULTIARCH="aarch64-linux-gnu" ;;
        *) MULTIARCH="$(uname -m)-linux-gnu" ;;
    esac
fi
CACHE="${RSTYPE_CACHE:-$ROOT/.cache}"
SYSROOT="$CACHE/sysroot"
TARBALL="$CACHE/fcitx5-qt-$FCITX5_QT_VERSION.tar.gz"
SRC="$CACHE/fcitx5-qt-$FCITX5_QT_VERSION"
BUILD="$CACHE/build-fcitx5-qt5"
OUT="$CACHE/fcitx5-qt5"
PLUGIN_REL="usr/lib/$MULTIARCH/qt5/plugins/platforminputcontexts/libfcitx5platforminputcontextplugin.so"
PLUGIN="$OUT/root/$PLUGIN_REL"
JOBS="${JOBS:-$(nproc 2>/dev/null || echo 4)}"
FORCE=0

log() { printf '==> %s\n' "$*"; }
die() { printf '错误: %s\n' "$*" >&2; exit 1; }

while [ $# -gt 0 ]; do
    case "$1" in
        --force) FORCE=1 ;;
        -h|--help) sed -n '2,15p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
        *) die "未知参数: $1（--help 查看用法）" ;;
    esac
    shift
done

if [ "$FORCE" = 0 ] && [ -f "$PLUGIN" ]; then
    log "已构建 fcitx5-qt $FCITX5_QT_VERSION Qt5 插件（跳过；--force 可重编）：$PLUGIN"
    exit 0
fi

for t in curl tar cmake ninja gcc g++ pkg-config sha256sum; do
    command -v "$t" >/dev/null 2>&1 || die "缺少构建命令 $t"
done

# ---------------------------------------------------------------------------
# 1) 源码（固定版本 + SHA256）
# ---------------------------------------------------------------------------
if [ -f "$TARBALL" ]; then
    got_sha="$(sha256sum "$TARBALL" | awk '{print $1}')"
    if [ "$got_sha" != "$FCITX5_QT_SHA256" ]; then
        log "已有源码包 SHA256 不匹配（${got_sha}），重新下载"
        rm -f "$TARBALL"
    fi
fi
if [ ! -f "$TARBALL" ]; then
    log "下载 fcitx5-qt $FCITX5_QT_VERSION 源码"
    curl -fL --retry 3 --connect-timeout 20 -o "$TARBALL.part" "$FCITX5_QT_URL" || \
        die "fcitx5-qt 源码下载失败（可手动放入 ${TARBALL}；或设置 FCITX5_QT_URL 指向镜像）"
    got_sha="$(sha256sum "$TARBALL.part" | awk '{print $1}')"
    if [ "$got_sha" != "$FCITX5_QT_SHA256" ]; then
        rm -f "$TARBALL.part"
        die "fcitx5-qt 源码 SHA256 不符（期望 ${FCITX5_QT_SHA256}，实际 ${got_sha}）"
    fi
    mv -f "$TARBALL.part" "$TARBALL"
fi
if [ ! -f "$SRC/CMakeLists.txt" ]; then
    log "解压 fcitx5-qt $FCITX5_QT_VERSION"
    tar --touch -xzf "$TARBALL" -C "$CACHE" || die "解压失败（可删除 $TARBALL 后重试）"
    [ -f "$SRC/CMakeLists.txt" ] || die "源码解压后缺少 $SRC/CMakeLists.txt"
fi

# ---------------------------------------------------------------------------
# 2) 配置与构建（Qt5 插件，仅依赖 Qt5 / ECM / XCB / XKBCommon / X11）
# ---------------------------------------------------------------------------
if [ "$FORCE" = 1 ] && [ -d "$BUILD" ]; then
    rm -f "$BUILD/CMakeCache.txt"
fi
CMAKE_PREFIX_ARGS="$SYSROOT/usr;$HOME/.local"
if [ -n "${CMAKE_PREFIX_PATH:-}" ]; then
    CMAKE_PREFIX_ARGS="$CMAKE_PREFIX_ARGS;$CMAKE_PREFIX_PATH"
fi
CMAKE_ARGS=(
    -S "$SRC" -B "$BUILD" -G Ninja
    -DCMAKE_BUILD_TYPE=Release
    -DCMAKE_INSTALL_PREFIX=/
    -DCMAKE_INSTALL_LIBDIR="lib/$MULTIARCH"
    -DCMAKE_INSTALL_QT5PLUGINDIR="/usr/lib/$MULTIARCH/qt5/plugins"
    -DCMAKE_PREFIX_PATH="$CMAKE_PREFIX_ARGS"
    -DCMAKE_INCLUDE_PATH="$SYSROOT/usr/include"
    -DCMAKE_LIBRARY_PATH="$SYSROOT/usr/lib/$MULTIARCH"
    -DENABLE_QT4=OFF -DENABLE_QT5=ON -DENABLE_QT6=OFF
    -DBUILD_ONLY_PLUGIN=ON -DWITH_FCITX_PLUGIN_NAME=ON -DENABLE_X11=ON
)
if [ -f "$SYSROOT/usr/share/ECM/cmake/ECMConfig.cmake" ]; then
    CMAKE_ARGS+=(-DECM_DIR="$SYSROOT/usr/share/ECM/cmake")
fi
if [ -d "$SYSROOT/usr/lib/$MULTIARCH/pkgconfig" ]; then
    export PKG_CONFIG_SYSROOT_DIR="$SYSROOT"
    export PKG_CONFIG_PATH="$SYSROOT/usr/lib/$MULTIARCH/pkgconfig:$SYSROOT/usr/share/pkgconfig${PKG_CONFIG_PATH:+:$PKG_CONFIG_PATH}"
fi
log "配置 fcitx5-qt $FCITX5_QT_VERSION Qt5 插件"
if ! cmake "${CMAKE_ARGS[@]}" > "$CACHE/build-fcitx5-qt5-configure.log" 2>&1; then
    tail -20 "$CACHE/build-fcitx5-qt5-configure.log" >&2 || true
    die "配置失败（日志 $CACHE/build-fcitx5-qt5-configure.log）。请确认已安装 Qt5 开发包：apt-get install -y qtbase5-dev qtbase5-private-dev qtbase5-dev-tools；并已运行 scripts/build-fcitx5-dev.sh 准备 sysroot（XKBCommon/XCB/X11/ECM）"
fi
log "编译 fcitx5-qt Qt5 插件"
ninja -C "$BUILD" -j"$JOBS" > "$CACHE/build-fcitx5-qt5-build.log" 2>&1 || {
    tail -20 "$CACHE/build-fcitx5-qt5-build.log" >&2 || true
    die "编译失败（日志 $CACHE/build-fcitx5-qt5-build.log）"
}

# ---------------------------------------------------------------------------
# 3) 暂存安装并校验
# ---------------------------------------------------------------------------
rm -rf "$OUT"
mkdir -p "$OUT/root"
DESTDIR="$OUT/root" ninja -C "$BUILD" install >/dev/null
[ -f "$PLUGIN" ] || die "安装后缺少插件 $PLUGIN"
if command -v patchelf >/dev/null 2>&1; then
    if [ -n "$(patchelf --print-rpath "$PLUGIN" 2>/dev/null || true)" ]; then
        patchelf --remove-rpath "$PLUGIN"
    fi
fi
if readelf -d "$PLUGIN" 2>/dev/null | grep -q 'Qt5Core\|libQt5Core\.so\.5'; then
    :
else
    die "插件未链接 Qt5Core：$PLUGIN"
fi
if readelf -d "$PLUGIN" 2>/dev/null | grep -q '\((RPATH|RUNPATH)\)'; then
    if [ -n "$(patchelf --print-rpath "$PLUGIN" 2>/dev/null || true)" ]; then
        die "插件仍带构建期 RPATH/RUNPATH：$PLUGIN"
    fi
fi
log "完成：$PLUGIN"
echo "  由 scripts/package-deb.sh 安装到 /usr/lib/$MULTIARCH/qt5/plugins/platforminputcontexts/"
