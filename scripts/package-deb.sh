#!/usr/bin/env bash
# 构建 RsType 的 .deb 安装包（系统级 /usr 安装）。
#
# 特点：
#   - 自包含：打包 RsType 插件、设置窗口、CLI、浅/暗主题、完整词库，并内置
#     应用了仓库 patches/ 补丁的 fcitx5 5.1.12 运行时（libFcitx5Core / classicui /
#     notificationitem / dbusfrontend / 其他必需 addon 与数据），适配 Kylin V10
#     这类只有 fcitx4、没有可用 fcitx5 apt 包的系统；
#   - 系统级布局：/usr/bin、/usr/lib/<multiarch>/fcitx5、/usr/share/fcitx5、
#     /usr/share/rstype、/usr/share/applications；
#   - 系统默认配置：/etc/xdg/fcitx5/profile（默认输入法 rstype）、
#     /etc/xdg/fcitx5/conf/classicui.conf（rstype / rstype-dark 跟随系统）、
#     /etc/xdg/autostart/rstype-fcitx5.desktop（登录后接管桌面输入法）；
#   - 升级/卸载不触碰 ~/.config/fcitx5 与 ~/.local/share/rstype 中的用户配置、词库、
#     常用语、剪贴板历史与学习记录。
#
# 前置条件（与 scripts/install-dev.sh 相同）：
#   1) 已运行 scripts/build-fcitx5-dev.sh 从源码构建并安装带补丁的 fcitx5 5.1.12 到 ~/.local
#      （提供 pkg-config Fcitx5Core、依赖 sysroot 与修改后的 candidatelist.h 等开发文件）；
#   2) 本机已安装 rust/cargo、cmake、ninja、dpkg-deb、patchelf、python3；
#   3) 构建 fcitx5-qt Qt5 前端插件（VM-FIX-03 方案 A）需要 Qt5 开发包：
#      qtbase5-dev qtbase5-private-dev qtbase5-dev-tools（Debian/Ubuntu）。
#      arm64 包请在 arm64 机器上执行本脚本（Architecture 自动取本机架构）。
#
# 用法：
#   ./scripts/package-deb.sh                 # 构建 dist/rstype_<version>_<arch>.deb
#   ARCH=amd64 OUT_DIR=dist ./scripts/package-deb.sh
#   RSTYPE_DEB_REUSE_FCITX5=1 ./scripts/package-deb.sh  # 复用已构建的 .cache/build-fcitx5-pkg
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
export PATH="$HOME/.cargo/bin:$PATH"

VERSION="${VERSION:-$(sed -n 's/^version = "\(.*\)"/\1/p' "$ROOT/Cargo.toml" | head -1)}"
[ -n "$VERSION" ] || VERSION="0.3.0"
ARCH="${ARCH:-$(dpkg --print-architecture)}"
MULTIARCH="${MULTIARCH:-$(dpkg-architecture -a"$ARCH" -qDEB_HOST_MULTIARCH 2>/dev/null || true)}"
if [ -z "$MULTIARCH" ]; then
    case "$ARCH" in
        amd64) MULTIARCH="x86_64-linux-gnu" ;;
        arm64) MULTIARCH="aarch64-linux-gnu" ;;
        *) MULTIARCH="${ARCH}-linux-gnu" ;;
    esac
fi
OUT_DIR="${OUT_DIR:-$ROOT/dist}"
BUILD_DIR="$ROOT/.cache/deb-build"
FCITX5_SRC="${FCITX5_SRC:-$ROOT/.cache/fcitx5-5.1.12}"
FCITX5_BUILD="${FCITX5_BUILD:-$ROOT/.cache/build-fcitx5-pkg}"
FCITX5_TARBALL="${FCITX5_TARBALL:-$ROOT/.cache/fcitx5-5.1.12.tar.gz}"
SYSROOT="${SYSROOT:-$ROOT/.cache/sysroot}"
JOBS="${JOBS:-$(nproc 2>/dev/null || echo 4)}"

log() { printf '==> %s\n' "$*"; }
die() { printf '错误: %s\n' "$*" >&2; exit 1; }

command -v dpkg-deb >/dev/null || die "缺少 dpkg-deb（请安装 dpkg-dev）"
command -v patchelf >/dev/null || die "缺少 patchelf（用于清理构建期 RPATH，请安装 patchelf）"
command -v readelf >/dev/null || die "缺少 readelf（用于计算 ELF 直接依赖，请安装 binutils）"
command -v python3 >/dev/null || die "缺少 python3"
if ! PKG_CONFIG_PATH="$HOME/.local/lib/$MULTIARCH/pkgconfig${PKG_CONFIG_PATH:+:$PKG_CONFIG_PATH}" \
    pkg-config --exists Fcitx5Core; then
    die "pkg-config 找不到 Fcitx5Core：请先运行 scripts/build-fcitx5-dev.sh（默认安装到 ~/.local）"
fi

# ---------------------------------------------------------------------------
# 1) Rust 组件
# ---------------------------------------------------------------------------
log "1/7 构建 Rust 组件（rstype-ffi / rstype-cli / rstype-config / rstype-clipboardd）"
cd "$ROOT"
cargo build --release -p rstype-ffi -p rstype-cli -p rstype-dict -p rstype-config -p rstype-clipboardd -p rstype-inputd -p rstype-assist
# 数据自检/补齐（VM-FIX-05）：缺少 lexicon/trad/glyph/schemes 时自动构建，不再隐式依赖先跑 install-dev.sh
bash "$ROOT/scripts/build-data.sh"

# ---------------------------------------------------------------------------
# 2) fcitx5 插件（使用带补丁的 Fcitx5Core 头文件）
# ---------------------------------------------------------------------------
log "2/7 构建 fcitx5 插件 librstype.so"
ADDON_BUILD="$ROOT/.cache/build-addon-deb"
ORIG_PKG_CONFIG_PATH="${PKG_CONFIG_PATH:-}"
# addon 用 pkg-config 取 fcitx5（~/.local）与 GIO（sysroot）。目标机可能没有系统级
# glib/libmount 开发头文件，直接使用 sysroot 的 .pc 会得到不存在的 /usr/include/...
# 路径；这里为 sysroot .pc 生成一份把 /usr 映射到 $SYSROOT/usr 的临时副本。
ADDON_PC="$ROOT/.cache/addon-pkgconfig"
SYSROOT="${SYSROOT:-$ROOT/.cache/sysroot}"
rm -rf "$ADDON_PC"
mkdir -p "$ADDON_PC"
for pc in "$SYSROOT/usr/lib/$MULTIARCH/pkgconfig"/*.pc "$SYSROOT/usr/share/pkgconfig"/*.pc; do
    [ -f "$pc" ] || continue
    sed "s|/usr|$SYSROOT/usr|g" "$pc" > "$ADDON_PC/$(basename "$pc")"
done
PKG_CONFIG_PATH="$HOME/.local/lib/$MULTIARCH/pkgconfig:$ADDON_PC${ORIG_PKG_CONFIG_PATH:+:$ORIG_PKG_CONFIG_PATH}"
export PKG_CONFIG_PATH
cmake -S "$ROOT/addon" -B "$ADDON_BUILD" -G Ninja \
    -DCMAKE_BUILD_TYPE=Release \
    -DCMAKE_INSTALL_PREFIX=/usr \
    -DCMAKE_INSTALL_LIBDIR="lib/$MULTIARCH" \
    -DRSTYPE_FCITX5_ADDON_DIR="/usr/lib/$MULTIARCH/fcitx5" \
    -DRSTYPE_CORE_LIB="$ROOT/target/release/librstype_ffi.a" >/dev/null
ninja -C "$ADDON_BUILD" -j"$JOBS"

# ---------------------------------------------------------------------------
# 3) 带补丁的 fcitx5 5.1.12 运行时（/usr 前缀）
# ---------------------------------------------------------------------------
log "3/7 构建 fcitx5 5.1.12 运行时（/usr 前缀，仅 X11/D-Bus/classicui）"
if [ ! -d "$FCITX5_SRC/src/lib/fcitx" ]; then
    [ -f "$FCITX5_TARBALL" ] || die "找不到 fcitx5 源码 $FCITX5_SRC 与 $FCITX5_TARBALL"
    log "解压 $FCITX5_TARBALL 并应用补丁"
    tar --touch -xzf "$FCITX5_TARBALL" -C "$ROOT/.cache"
    for p in classicui-grid classicui-menu-grab frontend-commit-flush notificationitem-menu-update classicui-dpi-dark tray-menu-clean tray-status-fallback fcitx4-handover-queue; do
        patch -d "$FCITX5_SRC" -p1 --batch < "$ROOT/patches/fcitx5-5.1.12-$p.patch"
    done
fi

# 复用旧源码缓存时补齐托盘状态动作回退补丁（无焦点上下文时仍显示完整托盘菜单）。
if ! grep -q '常驻的 dummy 上下文' \
        "$FCITX5_SRC/src/modules/notificationitem/dbusmenu.cpp" 2>/dev/null; then
    pf="$ROOT/patches/fcitx5-5.1.12-tray-status-fallback.patch"
    [ -f "$pf" ] || die "缺少补丁文件 $pf"
    log "应用补丁 tray-status-fallback"
    patch -d "$FCITX5_SRC" -p1 --batch < "$pf" || die "补丁 tray-status-fallback 应用失败"
fi

# 复用旧源码缓存时补齐后续新增补丁（fcitx4 兼容前端排队交接 + 地址文件重写）。
if ! grep -q 'RequestNameFlag::Queue' \
        "$FCITX5_SRC/src/frontend/fcitx4frontend/fcitx4frontend.cpp" 2>/dev/null; then
    pf="$ROOT/patches/fcitx5-5.1.12-fcitx4-handover-queue.patch"
    [ -f "$pf" ] || die "缺少补丁文件 $pf"
    log "应用补丁 fcitx4-handover-queue"
    patch -d "$FCITX5_SRC" -p1 --batch < "$pf" || die "补丁 fcitx4-handover-queue 应用失败"
fi

# gettext 0.19.8 的 appdata ITS 规则只匹配 *.appdata.xml，不匹配 *.metainfo.xml.in；
# 改为直接复制桌面/元数据模板，避免构建期 msgfmt --xml 失败（与 build-fcitx5-dev.sh 一致）。
if grep -q 'fcitx5_translate_desktop_file(org.fcitx.Fcitx5.metainfo.xml.in' \
        "$FCITX5_SRC/data/CMakeLists.txt" 2>/dev/null; then
    pf="$ROOT/patches/fcitx5-5.1.12-skip-msgfmt-xml.patch"
    [ -f "$pf" ] || die "缺少补丁文件 $pf"
    log "应用补丁 skip-msgfmt-xml"
    patch -d "$FCITX5_SRC" -p1 --batch < "$pf" || die "补丁 skip-msgfmt-xml 应用失败"
fi

if [ ! -f "$FCITX5_BUILD/build.ninja" ] || [ "${RSTYPE_DEB_RECONFIGURE_FCITX5:-0}" = "1" ]; then
    SYSROOT="$ROOT/.cache/sysroot"
    # 本机开发镜像中部分头文件在 .cache/sysroot/usr/include，而 glib/uuid 等由系统提供
    if [ -d "$SYSROOT/usr/include" ]; then
        for d in glib-2.0 uuid libpng12 freetype2 libmount blkid gio-unix-2.0; do
            if [ -d "/usr/include/$d" ] && [ ! -e "$SYSROOT/usr/include/$d" ]; then
                ln -s "/usr/include/$d" "$SYSROOT/usr/include/$d"
            fi
        done
        if [ -d "/usr/lib/$MULTIARCH/glib-2.0" ] && [ ! -e "$SYSROOT/usr/lib/$MULTIARCH/glib-2.0" ]; then
            ln -s "/usr/lib/$MULTIARCH/glib-2.0" "$SYSROOT/usr/lib/$MULTIARCH/glib-2.0"
        fi
    fi
    if [ -d "$SYSROOT/usr/include" ]; then
        export PKG_CONFIG_SYSROOT_DIR="$SYSROOT"
        export PKG_CONFIG_PATH="$SYSROOT/usr/lib/$MULTIARCH/pkgconfig:$HOME/.local/lib/$MULTIARCH/pkgconfig${ORIG_PKG_CONFIG_PATH:+:$ORIG_PKG_CONFIG_PATH}"
    fi
    cmake -S "$FCITX5_SRC" -B "$FCITX5_BUILD" -G Ninja \
        -DCMAKE_BUILD_TYPE=Release \
        -DCMAKE_INSTALL_PREFIX=/usr \
        -DCMAKE_INSTALL_LIBDIR="lib/$MULTIARCH" \
        -DCMAKE_PREFIX_PATH="$SYSROOT/usr;$HOME/.local" \
        -DCMAKE_LIBRARY_PATH="$SYSROOT/usr/lib/$MULTIARCH" \
        -DCMAKE_INCLUDE_PATH="$SYSROOT/usr/include" \
        -DXCBImdkit_DIR="$HOME/.local/lib/$MULTIARCH/cmake/XCBImdkit" \
        -DECM_DIR="$SYSROOT/usr/share/ECM/cmake" \
        -DENABLE_X11=ON -DENABLE_WAYLAND=OFF -DENABLE_DBUS=ON -DENABLE_EMOJI=ON \
        -DENABLE_KEYBOARD=ON -DENABLE_XDGAUTOSTART=ON -DENABLE_DOC=OFF \
        -DENABLE_ENCHANT=OFF -DENABLE_TEST=OFF -DENABLE_TESTING_ADDONS=OFF \
        -DENABLE_LIBUUID=OFF -DBUILD_SPELL_DICT=OFF >/dev/null
    # 离线环境：跳过 spell 英文词典包解压（en_dict.txt 若已存在可直接作为 stamp）
    SPELL_DIR="$FCITX5_BUILD/src/modules/spell"
    if [ -d "$SPELL_DIR" ] && [ ! -f "$SPELL_DIR/.spell-en-extract.stamp" ] && [ -f "$SPELL_DIR/en_dict.txt" ]; then
        : > "$SPELL_DIR/.spell-en-extract.stamp"
    fi
fi
ninja -C "$FCITX5_BUILD" -j"$JOBS"

# fcitx5-qt Qt5 platforminputcontext 插件（VM-FIX-03 方案 A：随包携带，GTK3 仍走 XIM）
log "3b/7 构建 fcitx5-qt 5.1.12 Qt5 前端插件（随包携带）"
RSTYPE_CACHE="$ROOT/.cache" bash "$ROOT/scripts/build-fcitx5-qt5.sh"

# ---------------------------------------------------------------------------
# 4) 组装安装根目录（先装到临时目录，只拷贝运行时文件，不打包开发文件）
# ---------------------------------------------------------------------------
log "4/7 组装安装目录"
STAGE="$(mktemp -d "${TMPDIR:-/tmp}/rstype-deb.XXXXXX")"
TMP_INSTALL="$(mktemp -d "${TMPDIR:-/tmp}/rstype-fcitx5.XXXXXX")"
DESTDIR="$TMP_INSTALL" ninja -C "$FCITX5_BUILD" install >/dev/null

mkdir -p "$STAGE/usr/bin" "$STAGE/usr/lib/$MULTIARCH/fcitx5" \
         "$STAGE/usr/share/applications" "$STAGE/usr/share/icons/hicolor/scalable/apps" \
         "$STAGE/usr/share/fcitx5" "$STAGE/usr/share/rstype" \
         "$STAGE/etc/xdg/fcitx5/conf" "$STAGE/etc/xdg/autostart" \
         "$STAGE/usr/libexec/rstype" "$STAGE/usr/share/doc/rstype" "$STAGE/DEBIAN"

# fcitx5 运行时二进制与共享库（跳过开发用头文件 / cmake / pkgconfig / 未版本化 .so / .a）
cp -R "$TMP_INSTALL/usr/bin/fcitx5" "$TMP_INSTALL/usr/bin/fcitx5-remote" "$STAGE/usr/bin/"
for f in "$TMP_INSTALL/usr/lib/$MULTIARCH"/libFcitx5*.so*; do
    [ -e "$f" ] || continue
    b="$(basename "$f")"
    case "$b" in
        *.so) continue ;; # 未版本化 .so 是开发用链接
    esac
    cp -R "$f" "$STAGE/usr/lib/$MULTIARCH/"
done
cp -R "$TMP_INSTALL/usr/lib/$MULTIARCH/fcitx5/." "$STAGE/usr/lib/$MULTIARCH/fcitx5/"

# 若 fcitx5 二进制直接依赖 libjson-c.so.4（在只提供 libjson-c4 的旧发行版如 Kylin V10 上构建），
# 而 Ubuntu 22.04+/Debian 12+ 只提供 libjson-c.so.5，则把 libjson-c.so.4 随包放入 fcitx5 私有目录，
# 由第 5 步为相关 ELF 设置 $ORIGIN RUNPATH 加载；在直接链接 libjson-c.so.5 的新发行版上构建时不内置。
if readelf -d "$STAGE/usr/bin/fcitx5" 2>/dev/null | grep -q 'libjson-c\.so\.4'; then
    JSONC_SO="${JSONC_SO:-}"
    if [ -z "$JSONC_SO" ] || [ ! -f "$JSONC_SO" ]; then
        for cand in "/lib/$MULTIARCH/libjson-c.so.4" "/usr/lib/$MULTIARCH/libjson-c.so.4" \
                    "$SYSROOT/lib/$MULTIARCH/libjson-c.so.4" "$SYSROOT/usr/lib/$MULTIARCH/libjson-c.so.4"; do
            if [ -f "$cand" ]; then JSONC_SO="$cand"; break; fi
        done
    fi
    [ -n "$JSONC_SO" ] && [ -f "$JSONC_SO" ] || die "fcitx5 需要 libjson-c.so.4 但未找到该库（可用 JSONC_SO 指定路径）"
    log "随包内置 libjson-c.so.4（来源: ${JSONC_SO}），兼容只提供 libjson-c.so.5 的发行版"
    cp -L "$JSONC_SO" "$STAGE/usr/lib/$MULTIARCH/fcitx5/libjson-c.so.4"
    chmod 644 "$STAGE/usr/lib/$MULTIARCH/fcitx5/libjson-c.so.4"
fi
cp -R "$TMP_INSTALL/usr/share/fcitx5/." "$STAGE/usr/share/fcitx5/"
for extra in dbus-1 metainfo locale icons; do
    if [ -d "$TMP_INSTALL/usr/share/$extra" ]; then
        cp -R "$TMP_INSTALL/usr/share/$extra" "$STAGE/usr/share/"
    fi
done
[ -f "$TMP_INSTALL/usr/share/applications/org.fcitx.Fcitx5.desktop" ] && \
    cp -R "$TMP_INSTALL/usr/share/applications/org.fcitx.Fcitx5.desktop" "$STAGE/usr/share/applications/"

# fcitx5 安装树里的 fcitx.png / fcitx.svg 是指向 org.fcitx.Fcitx5 图标的兼容符号链接，
# 但 Kylin V10 的 fcitx-data 包已拥有同名文件（fcitx4 图标），直接打包会导致
# dpkg 报「试图覆盖 ... 同时被包含于软件包 fcitx-data」而安装失败；这些只是旧名别名，
# 删掉即可（fcitx5 自身与我们的 desktop 都用 org.fcitx.Fcitx5 / rstype 图标）。
find "$STAGE/usr/share/icons" -type l \( -name 'fcitx.png' -o -name 'fcitx.svg' \) -delete 2>/dev/null || true

# libxim.so（XIM 前端，供 Java/xterm 等老式 XIM 客户端使用）依赖 libxcb-imdkit.so.1。
# 开发机把它装在 ~/.local 里（不在系统 dpkg 库中），若不随包带上，目标机会报
# 「failed to load addon xim ... libxcb-imdkit.so.1: 无法打开共享对象文件」。
if [ ! -e "$STAGE/usr/lib/$MULTIARCH/libxcb-imdkit.so.1" ]; then
    imdkit_src=""
    for d in "$HOME/.local/lib/$MULTIARCH" "$SYSROOT/usr/lib/$MULTIARCH" "/usr/lib/$MULTIARCH" "$ROOT/.cache/sysroot/usr/lib/$MULTIARCH"; do
        [ -d "$d" ] || continue
        cand="$(ls -1 "$d"/libxcb-imdkit.so.1.* 2>/dev/null | head -1 || true)"
        if [ -n "$cand" ] && [ -f "$cand" ]; then
            imdkit_src="$cand"
            break
        fi
    done
    [ -n "$imdkit_src" ] || die "找不到 libxcb-imdkit.so.1（libxim.so 运行依赖），请确认开发环境 ~/.local/lib/$MULTIARCH 已安装"
    install -Dm644 "$imdkit_src" "$STAGE/usr/lib/$MULTIARCH/$(basename "$imdkit_src")"
    ln -sf "$(basename "$imdkit_src")" "$STAGE/usr/lib/$MULTIARCH/libxcb-imdkit.so.1"
fi

# RsType 本体
install -Dm755 "$ROOT/target/release/rstype-config" "$STAGE/usr/bin/rstype-config"
install -Dm755 "$ROOT/target/release/rstype-cli" "$STAGE/usr/bin/rstype-cli"
install -Dm755 "$ROOT/target/release/rstype-clipboardd" "$STAGE/usr/bin/rstype-clipboardd"
install -Dm755 "$ROOT/target/release/rstype-inputd" "$STAGE/usr/bin/rstype-inputd"
install -Dm755 "$ROOT/target/release/rstype-assist" "$STAGE/usr/bin/rstype-assist"
install -Dm755 "$ROOT/settings/rstype-settings.py" "$STAGE/usr/bin/rstype-settings"
install -Dm755 "$ROOT/packaging/deb/fcitx5-config-qt" "$STAGE/usr/bin/fcitx5-config-qt"
# fcitx5 classicui 托盘菜单实际调用 fcitx5-configtool（不是 fcitx5-config-qt），
# 两个名字都提供包装脚本，右键「配置」才能打开 RsType 设置窗口。
install -Dm755 "$ROOT/packaging/deb/fcitx5-config-qt" "$STAGE/usr/bin/fcitx5-configtool"
install -Dm755 "$ADDON_BUILD/librstype.so" "$STAGE/usr/lib/$MULTIARCH/fcitx5/librstype.so"
# Qt5 前端插件（fcitx5-qt 5.1.12；与系统 fcitx5-frontend-qt5 互斥，替代其提供）
QT5_PLUGIN_SRC="$ROOT/.cache/fcitx5-qt5/root/usr/lib/$MULTIARCH/qt5/plugins/platforminputcontexts/libfcitx5platforminputcontextplugin.so"
[ -f "$QT5_PLUGIN_SRC" ] || die "缺少 fcitx5-qt Qt5 插件：${QT5_PLUGIN_SRC}（请检查 scripts/build-fcitx5-qt5.sh）"
install -Dm644 "$QT5_PLUGIN_SRC" "$STAGE/usr/lib/$MULTIARCH/qt5/plugins/platforminputcontexts/libfcitx5platforminputcontextplugin.so"

install -Dm644 "$ROOT/addon/data/rstype-addon.conf" "$STAGE/usr/share/fcitx5/addon/rstype.conf"
install -Dm644 "$ROOT/addon/data/rstype-inputmethod.conf" "$STAGE/usr/share/fcitx5/inputmethod/rstype.conf"
mkdir -p "$STAGE/usr/share/fcitx5/themes"
cp -R "$ROOT/themes/rstype" "$ROOT/themes/rstype-dark" \
    "$ROOT/themes/rstype-1x" "$ROOT/themes/rstype-dark-1x" \
    "$STAGE/usr/share/fcitx5/themes/"
install -Dm644 "$ROOT/addon/data/rstype.svg" "$STAGE/usr/share/icons/hicolor/scalable/apps/rstype.svg"
for sz in 16 22 24 32 48 64 128 256; do
    install -Dm644 "$ROOT/addon/data/tray-icons/${sz}x${sz}/rstype-tray-light.png" \
        "$STAGE/usr/share/icons/hicolor/${sz}x${sz}/apps/rstype-tray-light.png"
    install -Dm644 "$ROOT/addon/data/tray-icons/${sz}x${sz}/rstype-tray-dark.png" \
        "$STAGE/usr/share/icons/hicolor/${sz}x${sz}/apps/rstype-tray-dark.png"
done
# 兼容回退：无 mask 的 evenodd 镂空 SVG（旧面板缓存 scalable/apps 路径或缺少 PNG 时也能正确显示）
for n in light dark; do
    install -Dm644 "$ROOT/addon/data/tray-src/rstype-tray-${n}.svg" \
        "$STAGE/usr/share/icons/hicolor/scalable/apps/rstype-tray-${n}.svg"
done
if [ -f "$ROOT/assets/logo/rstype-logo-128.png" ]; then
    install -Dm644 "$ROOT/assets/logo/rstype-logo-128.png" "$STAGE/usr/share/icons/hicolor/128x128/apps/rstype.png"
fi
sed "s|@EXEC@|/usr/bin/rstype-settings|g" "$ROOT/settings/rstype-settings.desktop" \
    > "$STAGE/usr/share/applications/rstype-settings.desktop"
chmod 644 "$STAGE/usr/share/applications/rstype-settings.desktop"

install -Dm644 "$ROOT/themes/palette.json" "$STAGE/usr/share/rstype/palette.json"
install -Dm644 "$ROOT/data/lexicon.bin" "$STAGE/usr/share/rstype/lexicon.bin"
install -Dm644 "$ROOT/data/model-catalog.json" "$STAGE/usr/share/rstype/model-catalog.json"
if [ ! -f "$ROOT/data/lexicon.bin.topwords" ]; then
    log "生成联想缓存 lexicon.bin.topwords"
    "$ROOT/target/release/rstype-cli" --lexicon "$ROOT/data/lexicon.bin" top-words
fi
install -Dm644 "$ROOT/data/lexicon.bin.topwords" "$STAGE/usr/share/rstype/lexicon.bin.topwords"
if [ ! -f "$ROOT/data/trad.bin" ]; then
    log "构建繁体映射表 trad.bin"
    "$ROOT/scripts/fetch-opencc.sh"
    "$ROOT/target/release/rstype-dict" build-trad --dict-dir "$ROOT/.cache/opencc/dictionary" --out "$ROOT/data/trad.bin"
fi
install -Dm644 "$ROOT/data/trad.bin" "$STAGE/usr/share/rstype/trad.bin"
if [ ! -f "$ROOT/data/glyph.bin" ]; then
    log "构建 u 模式字库 glyph.bin"
    "$ROOT/scripts/fetch-glyph-data.sh"
    "$ROOT/target/release/rstype-dict" build-glyph --data-dir "$ROOT/.cache/glyph" --out "$ROOT/data/glyph.bin"
fi
install -Dm644 "$ROOT/data/glyph.bin" "$STAGE/usr/share/rstype/glyph.bin"
if ! ls "$ROOT"/data/schemes/*.scheme >/dev/null 2>&1; then
    log "构建输入方案数据 schemes/*.scheme"
    "$ROOT/target/release/rstype-dict" build-scheme --dir "$ROOT/data/schemes" --out "$ROOT/data/schemes"
fi
if [ ! -f "$ROOT/data/schemes/wubi86.scheme" ] || [ ! -f "$ROOT/data/schemes/wubi98.scheme" ]; then
    log "获取并构建五笔 86 / 98 码表方案"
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
for f in "$ROOT"/data/schemes/*.scheme; do
    install -Dm644 "$f" "$STAGE/usr/share/rstype/schemes/$(basename "$f")"
done

# 系统默认配置与桌面启动器
install -Dm644 "$ROOT/packaging/deb/profile" "$STAGE/etc/xdg/fcitx5/profile"
install -Dm644 "$ROOT/packaging/deb/classicui.conf" "$STAGE/etc/xdg/fcitx5/conf/classicui.conf"
install -Dm755 "$ROOT/packaging/deb/rstype-fcitx5-autostart" \
    "$STAGE/usr/libexec/rstype/rstype-session-start"
install -Dm644 "$ROOT/packaging/deb/rstype-fcitx5.desktop" \
    "$STAGE/etc/xdg/autostart/rstype-fcitx5.desktop"
install -Dm755 "$ROOT/packaging/deb/rstype-update-check" \
    "$STAGE/usr/bin/rstype-update-check"
sed "s|@EXEC@|/usr/bin/rstype-update-check|g" "$ROOT/packaging/deb/rstype-update-check.desktop" \
    > "$STAGE/etc/xdg/autostart/rstype-update-check.desktop"
chmod 644 "$STAGE/etc/xdg/autostart/rstype-update-check.desktop"
sed "s|@EXEC@|/usr/bin/rstype-clipboardd serve|g" "$ROOT/packaging/deb/rstype-clipboardd.desktop" \
    > "$STAGE/etc/xdg/autostart/rstype-clipboardd.desktop"
chmod 644 "$STAGE/etc/xdg/autostart/rstype-clipboardd.desktop"
sed "s|@EXEC@|/usr/bin/rstype-inputd serve|g" "$ROOT/packaging/deb/rstype-inputd.desktop" \
    > "$STAGE/etc/xdg/autostart/rstype-inputd.desktop"
chmod 644 "$STAGE/etc/xdg/autostart/rstype-inputd.desktop"

mkdir -p "$STAGE/usr/share/doc/rstype"
install -m644 "$ROOT/LICENSE" "$STAGE/usr/share/doc/rstype/LICENSE"
install -m644 "$ROOT/LICENSE-APACHE" "$STAGE/usr/share/doc/rstype/LICENSE-APACHE"
install -m644 "$ROOT/THIRD_PARTY_NOTICES.md" "$STAGE/usr/share/doc/rstype/THIRD_PARTY_NOTICES.md"
install -m644 "$ROOT/packaging/deb/copyright" "$STAGE/usr/share/doc/rstype/copyright"
mkdir -p "$STAGE/usr/share/doc/rstype/licenses"
install -m644 "$ROOT"/packaging/deb/licenses/*.txt "$STAGE/usr/share/doc/rstype/licenses/"
install -m644 "$ROOT/packaging/deb/licenses/README.md" "$STAGE/usr/share/doc/rstype/licenses/README.md"
install -m644 "$ROOT/README.md" "$STAGE/usr/share/doc/rstype/README.md"
install -m644 "$ROOT/docs/快捷键.md" "$STAGE/usr/share/doc/rstype/快捷键.md"

# ---------------------------------------------------------------------------
# 5) 清理构建期 RPATH（去掉 /home/... 与 .cache 路径，依赖系统 ldconfig）
# ---------------------------------------------------------------------------
log "5/7 清理 ELF RPATH"
find "$STAGE/usr" -type f \( -perm -u+x -o -name '*.so*' \) -print0 | while IFS= read -r -d '' f; do
    magic="$(head -c 4 "$f" 2>/dev/null | od -An -tx1 | tr -d ' \n')"
    [ "$magic" = "7f454c46" ] || continue
    rpath="$(patchelf --print-rpath "$f" 2>/dev/null || true)"
    if [ -n "$rpath" ]; then
        patchelf --remove-rpath "$f"
    fi
done
# 对直接依赖随包 libjson-c.so.4 的 ELF 设置 $ORIGIN 相对 RUNPATH（定位 fcitx5 私有目录下的随包库）
if [ -f "$STAGE/usr/lib/$MULTIARCH/fcitx5/libjson-c.so.4" ]; then
    find "$STAGE/usr" -type f \( -perm -u+x -o -name '*.so*' \) -print0 | while IFS= read -r -d '' f; do
        magic="$(head -c 4 "$f" 2>/dev/null | od -An -tx1 | tr -d ' \n')"
        [ "$magic" = "7f454c46" ] || continue
        if readelf -d "$f" 2>/dev/null | grep -q 'libjson-c\.so\.4'; then
            patchelf --set-rpath "\$ORIGIN:\$ORIGIN/../lib/$MULTIARCH/fcitx5:\$ORIGIN/fcitx5" "$f"
        fi
    done
fi
# 检查是否仍有构建目录路径残留（只检查 ELF 的 RUNPATH/RPATH）
leftover=0
find "$STAGE/usr" -type f \( -perm -u+x -o -name '*.so*' \) -print0 | while IFS= read -r -d '' f; do
    magic="$(head -c 4 "$f" 2>/dev/null | od -An -tx1 | tr -d ' \n')"
    [ "$magic" = "7f454c46" ] || continue
    rpath="$(patchelf --print-rpath "$f" 2>/dev/null || true)"
    if [ -n "$rpath" ]; then
        case "$rpath" in
            *'$ORIGIN'*)
                case "$rpath" in
                    *'/home/'*|*'/.cache/'*|*'/build/'*)
                        echo "警告: $f 带构建期 RPATH 残留: $rpath" >&2 ;;
                esac
                ;;
            *)
                echo "警告: $f 仍带 RPATH: $rpath" >&2 ;;
        esac
    fi
done

# ---------------------------------------------------------------------------
# 6) 生成 DEBIAN 元数据与维护脚本
# ---------------------------------------------------------------------------
log "6/7 生成 DEBIAN 元数据"
mkdir -p "$STAGE/DEBIAN"
install -m755 "$ROOT/packaging/deb/postinst" "$STAGE/DEBIAN/postinst"
install -m755 "$ROOT/packaging/deb/prerm" "$STAGE/DEBIAN/prerm"
install -m755 "$ROOT/packaging/deb/postrm" "$STAGE/DEBIAN/postrm"

cat > "$STAGE/DEBIAN/conffiles" <<'EOF'
/etc/xdg/fcitx5/profile
/etc/xdg/fcitx5/conf/classicui.conf
/etc/xdg/autostart/rstype-fcitx5.desktop
/etc/xdg/autostart/rstype-update-check.desktop
/etc/xdg/autostart/rstype-clipboardd.desktop
/etc/xdg/autostart/rstype-inputd.desktop
EOF

# 依赖完整性检查：包内每个 ELF 的共享库依赖必须在包内或系统库路径中解析到，
# 不能依赖构建机 ~/.local（开发安装）或未打包的 .cache 目录，否则目标机启动时
# 会报「libxxx.so.N: 无法打开共享对象文件」（如 libxim.so → libxcb-imdkit.so.1）。
log "检查 ELF 动态依赖完整性"
# 构建机未安装某些系统运行库（如 libxcb-ewmh2）时 ldd 会报 not found，但 deb-deps.py 的
# soname 表已知对应系统包名：放行并在 collect_deps 中补进 Depends（VM-FIX-09）。
KNOWN_SONAMES="$(python3 "$ROOT/scripts/deb-deps.py" --list-sonames | tr '\n' ' ')"
dep_problems="$(find "$STAGE/usr" -type f | sort | while IFS= read -r f; do
    magic="$(head -c 4 "$f" 2>/dev/null | od -An -tx1 | tr -d ' \n')"
    [ "$magic" = "7f454c46" ] || continue
    deps="$(LD_LIBRARY_PATH="$STAGE/usr/lib/$MULTIARCH" ldd "$f" 2>/dev/null || true)"
    printf '%s\n' "$deps" | awk -v rel="${f#$STAGE}" -v stage="$STAGE" -v known=" $KNOWN_SONAMES " '
        /=> not found/ { if (index(known, " " $1 " ")) next; print rel ": 缺少 " $1; next }
        /=> \// {
            if ($3 ~ /^\/(usr\/)?lib/ || index($3, stage) == 1) next
            print rel ": " $1 " 解析到包外路径 " $3
        }
        /^\t\// {
            if ($1 ~ /^\/(usr\/)?lib/ || index($1, stage) == 1) next
            print rel ": " $1 " 解析到包外路径 " $1
        }'
done || true)"
if [ -n "$dep_problems" ]; then
    printf '错误: 包内 ELF 存在无法在目标机解析的共享库依赖:\n%s\n' "$dep_problems" >&2
    die "请把缺失的库打进包（参考 libxcb-imdkit 的处理），或在构建机安装对应开发/运行库（见 docs/多发行版构建与安装.md §2）"
fi

# 根据实际动态依赖计算 Depends（跳过包内自带的 fcitx5 库；一次性查询 dpkg 数据库）
collect_deps() {
    # 只统计包内 ELF 的直接 NEEDED 依赖：避免把构建机系统库的传递依赖（如仅在某发行版
    # 存在的 libffi7）写进 Depends；包内自带的库（如随包 libjson-c.so.4）不写系统依赖；
    # 跨发行版改名的包由 scripts/deb-deps.py 加备选（如 libgdk-pixbuf-2.0-0 | libgdk-pixbuf2.0-0）。
    local bundle_dir="$STAGE/usr/lib/$MULTIARCH/fcitx5"
    local elf_list need_file map_file f soname path resolved pkg
    local -a pkgs=()
    elf_list="$(mktemp)"; need_file="$(mktemp)"; map_file="$(mktemp)"
    find "$STAGE/usr" -type f | while IFS= read -r f; do
        magic="$(head -c 4 "$f" 2>/dev/null | od -An -tx1 | tr -d ' \n')"
        [ "$magic" = "7f454c46" ] && printf '%s\n' "$f"
    done > "$elf_list"
    while IFS= read -r f; do
        LC_ALL=C readelf -d "$f" 2>/dev/null | awk -F'[][]' '/NEEDED/ {print $2}'
    done < "$elf_list" | sort -u > "$need_file"
    while IFS= read -r f; do
        LD_LIBRARY_PATH="$STAGE/usr/lib/$MULTIARCH:$bundle_dir${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}" \
            ldd "$f" 2>/dev/null || true
    done < "$elf_list" | awk '/=> \// {print $1, $3}' | sort -u > "$map_file"
    while IFS= read -r soname; do
        [ -n "$soname" ] || continue
        case "$soname" in ld-linux*|ld64.so*) continue ;; esac  # 动态加载器由 libc6 提供
        if [ -f "$bundle_dir/$soname" ] || [ -f "$STAGE/usr/lib/$MULTIARCH/$soname" ]; then
            continue
        fi
        path="$(awk -v s="$soname" '$1 == s {print $2; exit}' "$map_file")"
        pkg=""
        if [ -n "$path" ]; then
            case "$path" in
                "$STAGE"/*) continue ;;
            esac
            resolved="$(readlink -f "$path" 2>/dev/null || echo "$path")"
            pkg="$(dpkg-query -S "$resolved" 2>/dev/null | head -1 | cut -d: -f1 || true)"
            [ -n "$pkg" ] || pkg="$(dpkg-query -S "$path" 2>/dev/null | head -1 | cut -d: -f1 || true)"
        fi
        if [ -z "$pkg" ]; then
            # 构建机未安装该运行库/查询不到时，用 soname 映射兜底（VM-FIX-09）
            pkg="$(python3 "$ROOT/scripts/deb-deps.py" --soname "$soname" 2>/dev/null || true)"
        fi
        if [ -n "$pkg" ]; then
            pkgs+=("$pkg")
        else
            echo "警告: 无法解析直接依赖 ${soname}（按系统库处理；可在 scripts/deb-deps.py 补 soname 映射）" >&2
        fi
    done < "$need_file"
    rm -f "$elf_list" "$need_file" "$map_file"
    python3 "$ROOT/scripts/deb-deps.py" "${pkgs[@]}"
}
DEPS="$(collect_deps)"
[ -n "$DEPS" ] || DEPS="libc6, python3, python3-pyqt5"
INSTALLED_SIZE="$(du -sk "$STAGE" | cut -f1)"
MAINTAINER="${MAINTAINER:-RsType Contributors <rstype@localhost>}"

cat > "$STAGE/DEBIAN/control" <<EOF
Package: rstype
Version: $VERSION
Section: utils
Priority: optional
Architecture: $ARCH
Maintainer: $MAINTAINER
Installed-Size: $INSTALLED_SIZE
Depends: $DEPS
Recommends: fonts-noto-cjk, curl, alsa-utils | pulseaudio-utils
Conflicts: fcitx5, fcitx5-config-qt, fcitx5-frontend-qt5, libfcitx5core7, libfcitx5config6, libfcitx5utils2
Provides: fcitx5, fcitx5-config-qt, fcitx5-frontend-qt5
Description: RsType 中文输入法（fcitx5 + Rust 引擎，内置补丁版 fcitx5 运行时）
 本地优先的拼音输入法：整句解码、简繁/中英混打、模糊音、错键还原、
 候选展开网格、v 工具栏（剪贴板/常用语/表情/符号/计算器）、联想、
 浅色/暗色主题与可选跟随系统。
 .
 本包自带应用了仓库 patches/ 补丁的 fcitx5 5.1.12 运行时与必需 addon，
 安装到系统 /usr 路径；系统默认配置写入 /etc/xdg/fcitx5，用户配置与
 用户词库保留在用户主目录（升级/卸载不覆盖）。
EOF

# 冲突守卫：包内文件不得被系统里其它已装包拥有，否则在用户机器上 dpkg 解包会报
# 「试图覆盖 … 同时被包含于软件包 xxx」导致安装失败（本机出现过 fcitx-data 冲突）。
# 例外：自身（升级）以及 control 里声明了 Conflicts/Provides 的包。
if [ "${RSTYPE_SKIP_CONFLICT_CHECK:-0}" != "1" ] && command -v dpkg-query >/dev/null; then
    log "检查与系统已装包的文件冲突"
    owned_paths="$(cd "$STAGE" && find etc usr \( -type f -o -type l \) | sort | while IFS= read -r p; do printf '/%s\n' "$p"; done)"
    conflicts="$(printf '%s\n' "$owned_paths" | xargs -r dpkg-query -S 2>/dev/null | awk '
        /^diversion / { next }
        {
            idx = index($0, ": ")
            if (idx == 0) next
            owners = substr($0, 1, idx - 1)
            path = substr($0, idx + 2)
            n = split(owners, arr, ", ")
            hit = ""
            for (i = 1; i <= n; i++) {
                p = arr[i]
                if (p == "rstype" || p == "fcitx5" || p == "fcitx5-config-qt" ||
                    p == "fcitx5-frontend-qt5" || p ~ /^libfcitx5(core|config|utils)/) continue
                hit = (hit == "" ? p : hit ", " p)
            }
            if (hit != "") print hit ": " path
        }' | sort -u || true)"
    if [ -n "$conflicts" ]; then
        printf '错误: 以下文件与系统已安装软件包冲突（用户机器上 dpkg 解包会失败）:\n%s\n' "$conflicts" >&2
        die "请从包中剔除这些文件，或在 DEBIAN/control 中声明对应包的 Replaces/Conflicts"
    fi
fi

(cd "$STAGE" && find etc usr -type f | sort | xargs -r md5sum > "$STAGE/DEBIAN/md5sums")
chmod 644 "$STAGE/DEBIAN/control" "$STAGE/DEBIAN/md5sums" "$STAGE/DEBIAN/conffiles"
[ -f "$STAGE/DEBIAN/md5sums" ] || : > "$STAGE/DEBIAN/md5sums"

# ---------------------------------------------------------------------------
# 7) 生成 .deb
# ---------------------------------------------------------------------------
log "7/7 打包 .deb"
mkdir -p "$OUT_DIR"
chmod 755 "$STAGE"
chmod -R go-w "$STAGE"
DEB="$OUT_DIR/rstype_${VERSION}_${ARCH}.deb"
DEB_COMPRESS="${DEB_COMPRESS:-gzip}"
if dpkg-deb --help 2>&1 | grep -q -- '--root-owner-group'; then
    dpkg-deb --root-owner-group -Z"$DEB_COMPRESS" --build "$STAGE" "$DEB" >/dev/null
else
    fakeroot dpkg-deb -Z"$DEB_COMPRESS" --build "$STAGE" "$DEB" >/dev/null
fi
log "已生成 $DEB ($(du -h "$DEB" | cut -f1))"
dpkg-deb --info "$DEB" | sed -n '1,20p' || true
