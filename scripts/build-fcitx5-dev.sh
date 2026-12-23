#!/usr/bin/env bash
# 从源码构建并安装带补丁的 fcitx5 5.1.12 开发环境到 ~/.local（无需 root）。
#
# 用途：在 Kylin V10 SP1 等 apt 源 fcitx5 过旧（4.99 快照、缺 5.x 模块）的系统上，
# 为 scripts/install-dev.sh（用户级开发安装）与 scripts/package-deb.sh（自带运行时打包）
# 提供 fcitx5 5.1.12 的头文件、pkg-config 与已应用仓库 patches/ 补丁的模块。
#
# 做四件事：
#   1) 依赖：用 apt-get download 把所需 dev 包下载到 .cache/debs 并解包到 .cache/sysroot
#      （不调用 sudo、不改系统目录）；已有 .cache/sysroot 时复用。
#   2) 源码：下载 fcitx5 5.1.12 与 xcb-imdkit 1.0.9（codeload.github.com）到 .cache/，
#      给 fcitx5 应用仓库 patches/ 下的补丁（与 package-deb.sh 同一套；
#      classicui-inputwindow-freeze 与 classicui-ukui-menu-position 已合并进 classicui-grid）。
#   3) 构建安装 xcb-imdkit 1.0.9 到 $PREFIX，再构建安装 fcitx5 到 $PREFIX。
#   4) 校验 $PREFIX/bin/fcitx5 与 libFcitx5Core 可运行。
#
# 前置命令：curl、tar、cmake(≥3.16)、ninja、gcc/g++、pkg-config、dpkg-deb、msgfmt(gettext)。
# 其它发行版若已提供 fcitx5 5.1.x 开发包，可直接用系统包，无需运行本脚本。
#
# 用法：
#   ./scripts/build-fcitx5-dev.sh                 # 已安装（带补丁）则跳过；否则构建
#   ./scripts/build-fcitx5-dev.sh --force         # 强制重新配置、编译、安装
#   ./scripts/build-fcitx5-dev.sh --prefix DIR    # 安装到其它前缀（默认 ~/.local）
# 环境变量：JOBS（编译并行度）、RSTYPE_REFRESH_DEPS=1（重新解包 sysroot 依赖）。
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
PREFIX="${PREFIX:-$HOME/.local}"
FCITX_VERSION="5.1.12"
XCB_IMDKIT_VERSION="1.0.9"
MULTIARCH="${MULTIARCH:-$(dpkg-architecture -qDEB_HOST_MULTIARCH 2>/dev/null || true)}"
if [ -z "$MULTIARCH" ]; then
    case "$(uname -m)" in
        x86_64) MULTIARCH="x86_64-linux-gnu" ;;
        aarch64|arm64) MULTIARCH="aarch64-linux-gnu" ;;
        *) MULTIARCH="$(uname -m)-linux-gnu" ;;
    esac
fi
CACHE="$ROOT/.cache"
SYSROOT="$CACHE/sysroot"
DEBS="$CACHE/debs"
FCITX_TARBALL="$CACHE/fcitx5-$FCITX_VERSION.tar.gz"
FCITX_SRC="$CACHE/fcitx5-$FCITX_VERSION"
FCITX_BUILD="$CACHE/build-fcitx5"
XCB_TARBALL="$CACHE/xcb-imdkit-$XCB_IMDKIT_VERSION.tar.gz"
XCB_SRC="$CACHE/xcb-imdkit-$XCB_IMDKIT_VERSION"
XCB_BUILD="$CACHE/build-imdkit"
JOBS="${JOBS:-$(nproc 2>/dev/null || echo 4)}"
FORCE=0

log() { printf '==> %s\n' "$*"; }
die() { printf '错误: %s\n' "$*" >&2; exit 1; }

usage() {
    sed -n '2,28p' "$0" | sed 's/^# \{0,1\}//'
}

while [ $# -gt 0 ]; do
    case "$1" in
        --force) FORCE=1 ;;
        --prefix)
            [ $# -ge 2 ] || die "--prefix 需要目录参数"
            PREFIX="$2"
            shift
            ;;
        -h|--help) usage; exit 0 ;;
        *) die "未知参数: $1（--help 查看用法）" ;;
    esac
    shift
done
PREFIX="${PREFIX%/}"

# 与 package-deb.sh 保持一致的补丁列表及顺序。
PATCH_LIST=(classicui-grid classicui-menu-grab frontend-commit-flush \
    notificationitem-menu-update classicui-dpi-dark tray-menu-clean \
    tray-status-fallback fcitx4-handover-queue)
PATCH_STAMP="$PREFIX/lib/$MULTIARCH/fcitx5/.rstype-fcitx4-handover"

# ---------------------------------------------------------------------------
# 0) 已安装则跳过
# ---------------------------------------------------------------------------
if [ "$FORCE" = 0 ] && [ -x "$PREFIX/bin/fcitx5" ] && \
   [ -f "$PREFIX/lib/$MULTIARCH/pkgconfig/Fcitx5Core.pc" ] && \
   grep -q 'gridColumns' "$PREFIX/include/Fcitx5/Core/fcitx/candidatelist.h" 2>/dev/null && \
   [ -f "$PATCH_STAMP" ] && \
   "$PREFIX/bin/fcitx5" --version 2>/dev/null | grep -q "$FCITX_VERSION"; then
    log "已安装带补丁的 fcitx5 $FCITX_VERSION 到 $PREFIX（跳过；--force 可重编）"
    exit 0
fi

# ---------------------------------------------------------------------------
# 1) 依赖 sysroot（apt-get download 解包，无需 root）
# ---------------------------------------------------------------------------
need_deps=0
if [ ! -f "$SYSROOT/usr/lib/$MULTIARCH/pkgconfig/fmt.pc" ]; then
    need_deps=1
fi
if [ "${RSTYPE_REFRESH_DEPS:-0}" = 1 ]; then
    need_deps=1
fi

if [ "$need_deps" = 1 ]; then
    for t in apt-get dpkg-deb; do
        command -v "$t" >/dev/null 2>&1 || die "缺少 $t（Debian/Kylin 系统需要 apt-get 与 dpkg-deb）"
    done
    log "1/4 准备 fcitx5 构建依赖（apt-get download → $SYSROOT）"
    mkdir -p "$DEBS" "$SYSROOT"
    # Kylin V10 SP1 上验证过的 dev 包集合；个别包可能仅被可选特性使用，保留以保持构建参数一致。
    DEB_PACKAGES=(
        extra-cmake-modules libcairo2-dev libdatrie-dev libdbus-1-dev libenchant-2-dev
        libexpat1-dev libfmt-dev libfontconfig1-dev libfreetype6-dev libfribidi-dev
        libgdk-pixbuf2.0-dev libgraphite2-dev libharfbuzz-dev libjson-c-dev
        libpango1.0-dev libpixman-1-dev libpthread-stubs0-dev libsystemd-dev libthai-dev
        libuv1-dev libx11-dev libxau-dev libxcb1-dev libxcb-cursor-dev libxcb-ewmh-dev
        libxcb-icccm4-dev libxcb-image0-dev libxcb-imdkit-dev libxcb-keysyms1-dev
        libxcb-randr0-dev libxcb-render0-dev libxcb-shape0-dev libxcb-shm0-dev
        libxcb-util-dev libxcb-xfixes0-dev libxcb-xinerama0-dev libxcb-xkb-dev
        libxdmcp-dev libxext-dev libxkbcommon-dev libxkbcommon-x11-dev libxkbfile-dev
        libxrender-dev zlib1g-dev
    )
    # 跨发行版包名差异（Ubuntu 24.04 / Debian 13 起）：按备选名重试下载
    alt_name() {
        case "$1" in
            libfreetype6-dev) echo "libfreetype-dev" ;;
            libgdk-pixbuf2.0-dev) echo "libgdk-pixbuf-2.0-dev" ;;
        esac
    }
    missing=()
    for pkg in "${DEB_PACKAGES[@]}"; do
        found=0
        alt="$(alt_name "$pkg")"
        for cand in "$pkg" $alt; do
            existing="$(ls -1 "$DEBS/${cand}_"*.deb 2>/dev/null | head -1 || true)"
            if [ -n "$existing" ]; then
                found=1
                break
            fi
            if (cd "$DEBS" && apt-get download "$cand" >/dev/null 2>>"$CACHE/build-fcitx5-deps.log"); then
                found=1
                break
            fi
        done
        [ "$found" = 1 ] || missing+=("$pkg")
    done
    if [ "${#missing[@]}" -gt 0 ]; then
        printf '错误: 以下 dev 包下载失败（日志 %s）：\n  %s\n' \
            "$CACHE/build-fcitx5-deps.log" "${missing[*]}" >&2
        die "请确认 apt 源可用，或手动把对应 .deb 放入 $DEBS 后重试"
    fi
    for deb in "$DEBS"/*.deb; do
        [ -f "$deb" ] || continue
        dpkg-deb -x "$deb" "$SYSROOT"
    done
    # sysroot 中可能缺少部分由系统已有包提供的头文件（glib/uuid/libpng 等），链接系统目录补齐
    if [ -d "$SYSROOT/usr/include" ]; then
        mkdir -p "$SYSROOT/usr/lib/$MULTIARCH"
        for d in glib-2.0 uuid libpng12 freetype2 libmount blkid gio-unix-2.0; do
            if [ -d "/usr/include/$d" ] && [ ! -e "$SYSROOT/usr/include/$d" ]; then
                ln -s "/usr/include/$d" "$SYSROOT/usr/include/$d"
            fi
        done
        if [ -d "/usr/lib/$MULTIARCH/glib-2.0" ] && [ ! -e "$SYSROOT/usr/lib/$MULTIARCH/glib-2.0" ]; then
            ln -s "/usr/lib/$MULTIARCH/glib-2.0" "$SYSROOT/usr/lib/$MULTIARCH/glib-2.0"
        fi
    fi
else
    log "1/4 复用已有依赖 sysroot（$SYSROOT）"
fi

for t in cmake ninja gcc g++ pkg-config curl tar msgfmt; do
    command -v "$t" >/dev/null 2>&1 || die "缺少构建命令 $t"
done

# ---------------------------------------------------------------------------
# 2) 源码与补丁
# ---------------------------------------------------------------------------
log "2/4 准备 fcitx5 $FCITX_VERSION 与 xcb-imdkit $XCB_IMDKIT_VERSION 源码"
if [ ! -f "$XCB_SRC/CMakeLists.txt" ]; then
    if [ ! -f "$XCB_TARBALL" ] && [ -f "$CACHE/xcb-imdkit.tar.gz" ]; then
        cp -f "$CACHE/xcb-imdkit.tar.gz" "$XCB_TARBALL"
    fi
    if [ ! -f "$XCB_TARBALL" ]; then
        log "下载 xcb-imdkit $XCB_IMDKIT_VERSION"
        curl -fL --retry 3 --connect-timeout 20 -o "$XCB_TARBALL.part" \
            "https://codeload.github.com/fcitx/xcb-imdkit/tar.gz/refs/tags/$XCB_IMDKIT_VERSION" || \
            die "xcb-imdkit 下载失败（可手动放入 $XCB_TARBALL）"
        mv -f "$XCB_TARBALL.part" "$XCB_TARBALL"
    fi
    tar xzf "$XCB_TARBALL" -C "$CACHE" || die "解压失败（可删除 $XCB_TARBALL 后重试）"
    [ -f "$XCB_SRC/CMakeLists.txt" ] || die "xcb-imdkit 源码解压后缺少 $XCB_SRC/CMakeLists.txt"
fi

if [ ! -f "$FCITX_SRC/src/lib/fcitx/instance.h" ]; then
    if [ ! -f "$FCITX_TARBALL" ]; then
        log "下载 fcitx5 $FCITX_VERSION 源码"
        curl -fL --retry 3 --connect-timeout 20 -o "$FCITX_TARBALL.part" \
            "https://codeload.github.com/fcitx/fcitx5/tar.gz/refs/tags/$FCITX_VERSION" || \
            die "fcitx5 源码下载失败（可手动放入 $FCITX_TARBALL）"
        mv -f "$FCITX_TARBALL.part" "$FCITX_TARBALL"
    fi
    tar xzf "$FCITX_TARBALL" -C "$CACHE" || die "解压失败（可删除 $FCITX_TARBALL 后重试）"
    [ -f "$FCITX_SRC/CMakeLists.txt" ] || die "fcitx5 源码解压后缺少 $FCITX_SRC/CMakeLists.txt"
fi

if ! grep -q 'gridColumns' "$FCITX_SRC/src/lib/fcitx/candidatelist.h" 2>/dev/null; then
    log "应用 patches/ 补丁"
    for p in "${PATCH_LIST[@]}"; do
        pf="$ROOT/patches/fcitx5-$FCITX_VERSION-$p.patch"
        [ -f "$pf" ] || die "缺少补丁文件 $pf"
        patch -d "$FCITX_SRC" -p1 --batch < "$pf" || \
            die "补丁 $p 应用失败（源码目录可能已被改动，删除 $FCITX_SRC 后重跑）"
    done
else
    log "fcitx5 源码已包含补丁（复用 $FCITX_SRC）"
fi
if ! grep -q '常驻的 dummy 上下文' \
        "$FCITX_SRC/src/modules/notificationitem/dbusmenu.cpp" 2>/dev/null; then
    log "应用补丁 tray-status-fallback"
    patch -d "$FCITX_SRC" -p1 --batch \
        < "$ROOT/patches/fcitx5-$FCITX_VERSION-tray-status-fallback.patch" || \
        die "补丁 tray-status-fallback 应用失败（源码目录可能已被改动，删除 $FCITX_SRC 后重跑）"
fi
if ! grep -q 'RequestNameFlag::Queue' \
        "$FCITX_SRC/src/frontend/fcitx4frontend/fcitx4frontend.cpp" 2>/dev/null; then
    log "应用补丁 fcitx4-handover-queue"
    patch -d "$FCITX_SRC" -p1 --batch \
        < "$ROOT/patches/fcitx5-$FCITX_VERSION-fcitx4-handover-queue.patch" || \
        die "补丁 fcitx4-handover-queue 应用失败（源码目录可能已被改动，删除 $FCITX_SRC 后重跑）"
fi

# gettext 0.19.8 的 appdata ITS 规则只匹配 *.appdata.xml，不匹配 *.metainfo.xml.in，
# 会让 fcitx5 构建中的 msgfmt --xml 失败；改为直接复制桌面/元数据模板（不做 XML 翻译）。
if grep -q 'fcitx5_translate_desktop_file(org.fcitx.Fcitx5.metainfo.xml.in' \
        "$FCITX_SRC/data/CMakeLists.txt" 2>/dev/null; then
    pf="$ROOT/patches/fcitx5-$FCITX_VERSION-skip-msgfmt-xml.patch"
    [ -f "$pf" ] || die "缺少补丁文件 $pf"
    log "应用补丁 skip-msgfmt-xml"
    patch -d "$FCITX_SRC" -p1 --batch < "$pf" || \
        die "补丁 skip-msgfmt-xml 应用失败（请检查 $FCITX_SRC/data/CMakeLists.txt）"
fi

# 构建 xcb-imdkit / fcitx5 时统一：sysroot 的 .pc 配合 PKG_CONFIG_SYSROOT_DIR 解析，
# xcb-imdkit 1.0.9 通过 XCBImdkit_DIR 指向 $PREFIX 的 CMake 配置（不受 sysroot 影响）。
export PKG_CONFIG_SYSROOT_DIR="$SYSROOT"
export PKG_CONFIG_PATH="$SYSROOT/usr/lib/$MULTIARCH/pkgconfig:$SYSROOT/usr/share/pkgconfig${PKG_CONFIG_PATH:+:$PKG_CONFIG_PATH}"

# ---------------------------------------------------------------------------
# 3) 构建安装 xcb-imdkit 与 fcitx5
# ---------------------------------------------------------------------------
if [ "$FORCE" = 1 ] || [ ! -f "$PREFIX/lib/$MULTIARCH/pkgconfig/xcb-imdkit.pc" ]; then
    log "3/4 构建 xcb-imdkit $XCB_IMDKIT_VERSION → $PREFIX"
    if [ "$FORCE" = 1 ] && [ -f "$XCB_BUILD/CMakeCache.txt" ]; then
        rm -f "$XCB_BUILD/CMakeCache.txt"   # 仅清缓存重新配置，避免整目录删除
    fi
    cmake -S "$XCB_SRC" -B "$XCB_BUILD" -G Ninja \
        -DCMAKE_BUILD_TYPE=Release \
        -DCMAKE_INSTALL_PREFIX="$PREFIX" \
        -DCMAKE_INSTALL_LIBDIR="lib/$MULTIARCH" \
        -DCMAKE_PREFIX_PATH="$SYSROOT/usr;$PREFIX" \
        -DCMAKE_LIBRARY_PATH="$SYSROOT/usr/lib/$MULTIARCH" \
        -DCMAKE_INCLUDE_PATH="$SYSROOT/usr/include" >/dev/null
    ninja -C "$XCB_BUILD" -j"$JOBS"
    ninja -C "$XCB_BUILD" install >/dev/null
else
    log "3/4 复用已安装的 xcb-imdkit（$PREFIX）"
fi

log "4/4 构建 fcitx5 $FCITX_VERSION → $PREFIX"
if [ "$FORCE" = 1 ] && [ -f "$FCITX_BUILD/CMakeCache.txt" ]; then
    rm -f "$FCITX_BUILD/CMakeCache.txt"
fi
cmake -S "$FCITX_SRC" -B "$FCITX_BUILD" -G Ninja \
    -DCMAKE_BUILD_TYPE=Release \
    -DCMAKE_INSTALL_PREFIX="$PREFIX" \
    -DCMAKE_INSTALL_LIBDIR="lib/$MULTIARCH" \
    -DCMAKE_PREFIX_PATH="$SYSROOT/usr;$PREFIX" \
    -DCMAKE_LIBRARY_PATH="$SYSROOT/usr/lib/$MULTIARCH" \
    -DCMAKE_INCLUDE_PATH="$SYSROOT/usr/include" \
    -DECM_DIR="$SYSROOT/usr/share/ECM/cmake" \
    -DXCBImdkit_DIR="$PREFIX/lib/$MULTIARCH/cmake/XCBImdkit" \
    -DENABLE_X11=ON -DENABLE_WAYLAND=OFF -DENABLE_DBUS=ON -DENABLE_EMOJI=ON \
    -DENABLE_KEYBOARD=ON -DENABLE_XDGAUTOSTART=ON -DENABLE_DOC=OFF \
    -DENABLE_ENCHANT=OFF -DENABLE_TEST=OFF -DENABLE_TESTING_ADDONS=OFF \
    -DENABLE_LIBUUID=OFF -DBUILD_SPELL_DICT=OFF >/dev/null

# 离线/无网络时跳过 spell 英文词典包的解压规则（en_dict.txt 若已存在可直接作为 stamp）
SPELL_DIR="$FCITX_BUILD/src/modules/spell"
if [ -d "$SPELL_DIR" ] && [ ! -f "$SPELL_DIR/.spell-en-extract.stamp" ] && [ -f "$SPELL_DIR/en_dict.txt" ]; then
    : > "$SPELL_DIR/.spell-en-extract.stamp"
fi

ninja -C "$FCITX_BUILD" -j"$JOBS"
ninja -C "$FCITX_BUILD" install >/dev/null
mkdir -p "$(dirname "$PATCH_STAMP")"
: > "$PATCH_STAMP"

# ---------------------------------------------------------------------------
# 校验
# ---------------------------------------------------------------------------
[ -x "$PREFIX/bin/fcitx5" ] || die "安装后缺少 $PREFIX/bin/fcitx5"
[ -f "$PREFIX/lib/$MULTIARCH/libFcitx5Core.so.7" ] || die "安装后缺少 libFcitx5Core.so.7"
[ -f "$PREFIX/lib/$MULTIARCH/fcitx5/libclassicui.so" ] || die "安装后缺少 classicui 模块"
"$PREFIX/bin/fcitx5" --version 2>&1 | grep -q "$FCITX_VERSION" || die "fcitx5 版本校验失败"
grep -q 'gridColumns' "$PREFIX/include/Fcitx5/Core/fcitx/candidatelist.h" 2>/dev/null || \
    die "安装的头文件未包含补丁（candidatelist.h 缺少 gridColumns）"

log "完成：fcitx5 $FCITX_VERSION（含 patches/ 补丁）与 xcb-imdkit $XCB_IMDKIT_VERSION 已安装到 $PREFIX"
echo "  下一步："
echo "    用户级开发安装： ./scripts/install-dev.sh"
echo "    构建自包含 deb： ./scripts/package-deb.sh"
echo "    若当前终端 PATH 未含 $PREFIX/bin，请先: export PATH=\"$PREFIX/bin:\$PATH\""
echo "    运行 fcitx5 可能需要: export LD_LIBRARY_PATH=\"$PREFIX/lib/$MULTIARCH\${LD_LIBRARY_PATH:+:\$LD_LIBRARY_PATH}\""
