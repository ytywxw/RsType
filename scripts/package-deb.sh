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
#   1) 已按 M0 流程从源码构建并安装带补丁的 fcitx5 5.1.12 到 ~/.local（提供
#      pkg-config Fcitx5Core 与修改后的 candidatelist.h 等开发文件）；
#   2) 本机已安装 rust/cargo、cmake、ninja、dpkg-deb、patchelf、python3。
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
[ -n "$VERSION" ] || VERSION="0.1.0"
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
JOBS="${JOBS:-$(nproc 2>/dev/null || echo 4)}"

log() { printf '==> %s\n' "$*"; }
die() { printf '错误: %s\n' "$*" >&2; exit 1; }

command -v dpkg-deb >/dev/null || die "缺少 dpkg-deb（请安装 dpkg-dev）"
command -v patchelf >/dev/null || die "缺少 patchelf（用于清理构建期 RPATH，请安装 patchelf）"
command -v python3 >/dev/null || die "缺少 python3"

# ---------------------------------------------------------------------------
# 1) Rust 组件
# ---------------------------------------------------------------------------
log "1/7 构建 Rust 组件（rstype-ffi / rstype-cli / rstype-config）"
cd "$ROOT"
cargo build --release -p rstype-ffi -p rstype-cli -p rstype-config

# ---------------------------------------------------------------------------
# 2) fcitx5 插件（使用带补丁的 Fcitx5Core 头文件）
# ---------------------------------------------------------------------------
log "2/7 构建 fcitx5 插件 librstype.so"
ADDON_BUILD="$ROOT/.cache/build-addon-deb"
PKG_CONFIG_PATH="$HOME/.local/lib/$MULTIARCH/pkgconfig:$ROOT/.cache/sysroot/usr/lib/$MULTIARCH/pkgconfig:${PKG_CONFIG_PATH:-}"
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
    tar xzf "$FCITX5_TARBALL" -C "$ROOT/.cache"
    for p in classicui-grid classicui-menu-grab frontend-commit-flush notificationitem-menu-update; do
        patch -d "$FCITX5_SRC" -p1 --batch < "$ROOT/patches/fcitx5-5.1.12-$p.patch"
    done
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
        export PKG_CONFIG_PATH="$SYSROOT/usr/lib/$MULTIARCH/pkgconfig:$HOME/.local/lib/$MULTIARCH/pkgconfig${PKG_CONFIG_PATH:+:$PKG_CONFIG_PATH}"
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
cp -R "$TMP_INSTALL/usr/share/fcitx5/." "$STAGE/usr/share/fcitx5/"
for extra in dbus-1 metainfo locale icons; do
    if [ -d "$TMP_INSTALL/usr/share/$extra" ]; then
        cp -R "$TMP_INSTALL/usr/share/$extra" "$STAGE/usr/share/"
    fi
done
[ -f "$TMP_INSTALL/usr/share/applications/org.fcitx.Fcitx5.desktop" ] && \
    cp -R "$TMP_INSTALL/usr/share/applications/org.fcitx.Fcitx5.desktop" "$STAGE/usr/share/applications/"

# RsType 本体
install -Dm755 "$ROOT/target/release/rstype-config" "$STAGE/usr/bin/rstype-config"
install -Dm755 "$ROOT/target/release/rstype-cli" "$STAGE/usr/bin/rstype-cli"
install -Dm755 "$ROOT/settings/rstype-settings.py" "$STAGE/usr/bin/rstype-settings"
install -Dm755 "$ROOT/packaging/deb/fcitx5-config-qt" "$STAGE/usr/bin/fcitx5-config-qt"
install -Dm755 "$ADDON_BUILD/librstype.so" "$STAGE/usr/lib/$MULTIARCH/fcitx5/librstype.so"

install -Dm644 "$ROOT/addon/data/rstype-addon.conf" "$STAGE/usr/share/fcitx5/addon/rstype.conf"
install -Dm644 "$ROOT/addon/data/rstype-inputmethod.conf" "$STAGE/usr/share/fcitx5/inputmethod/rstype.conf"
mkdir -p "$STAGE/usr/share/fcitx5/themes"
cp -R "$ROOT/themes/rstype" "$ROOT/themes/rstype-dark" "$STAGE/usr/share/fcitx5/themes/"
install -Dm644 "$ROOT/addon/data/rstype.svg" "$STAGE/usr/share/icons/hicolor/scalable/apps/rstype.svg"
sed "s|@EXEC@|/usr/bin/rstype-settings|g" "$ROOT/settings/rstype-settings.desktop" \
    > "$STAGE/usr/share/applications/rstype-settings.desktop"
chmod 644 "$STAGE/usr/share/applications/rstype-settings.desktop"

install -Dm644 "$ROOT/data/lexicon.bin" "$STAGE/usr/share/rstype/lexicon.bin"
if [ ! -f "$ROOT/data/lexicon.bin.topwords" ]; then
    log "生成联想缓存 lexicon.bin.topwords"
    "$ROOT/target/release/rstype-cli" --lexicon "$ROOT/data/lexicon.bin" top-words
fi
install -Dm644 "$ROOT/data/lexicon.bin.topwords" "$STAGE/usr/share/rstype/lexicon.bin.topwords"

# 系统默认配置与桌面启动器
install -Dm644 "$ROOT/packaging/deb/profile" "$STAGE/etc/xdg/fcitx5/profile"
install -Dm644 "$ROOT/packaging/deb/classicui.conf" "$STAGE/etc/xdg/fcitx5/conf/classicui.conf"
install -Dm755 "$ROOT/packaging/deb/rstype-fcitx5-autostart" \
    "$STAGE/usr/libexec/rstype/rstype-session-start"
install -Dm644 "$ROOT/packaging/deb/rstype-fcitx5.desktop" \
    "$STAGE/etc/xdg/autostart/rstype-fcitx5.desktop"

mkdir -p "$STAGE/usr/share/doc/rstype"
install -m644 "$ROOT/LICENSE" "$STAGE/usr/share/doc/rstype/LICENSE"
install -m644 "$ROOT/packaging/deb/copyright" "$STAGE/usr/share/doc/rstype/copyright"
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
# 检查是否仍有构建目录路径残留（只检查 ELF 的 RUNPATH/RPATH）
leftover=0
find "$STAGE/usr" -type f \( -perm -u+x -o -name '*.so*' \) -print0 | while IFS= read -r -d '' f; do
    magic="$(head -c 4 "$f" 2>/dev/null | od -An -tx1 | tr -d ' \n')"
    [ "$magic" = "7f454c46" ] || continue
    rpath="$(patchelf --print-rpath "$f" 2>/dev/null || true)"
    if [ -n "$rpath" ]; then
        echo "警告: $f 仍带 RPATH: $rpath" >&2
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
EOF

# 根据实际动态依赖计算 Depends（跳过包内自带的 fcitx5 库；一次性查询 dpkg 数据库）
collect_deps() {
    local libs cands=() dep_list
    libs="$(find "$STAGE/usr" -type f | while IFS= read -r f; do
        magic="$(head -c 4 "$f" 2>/dev/null | od -An -tx1 | tr -d ' \n')"
        if [ "$magic" = "7f454c46" ]; then
            LD_LIBRARY_PATH="$STAGE/usr/lib/$MULTIARCH" ldd "$f" 2>/dev/null || true
        fi
    done | awk '/=> \// {print $3} /^\t\// {print $1}' | sort -u)"
    while IFS= read -r lib; do
        [ -n "$lib" ] || continue
        case "$lib" in
            "$STAGE"/*) continue ;;
            /lib/*|/lib64/*) cands+=("/usr$lib") ;;
            *) cands+=("$lib") ;;
        esac
    done <<< "$libs"
    dep_list=""
    if [ "${#cands[@]}" -gt 0 ]; then
        dep_list="$(dpkg-query -S "${cands[@]}" 2>/dev/null | cut -d: -f1 | sort -u || true)"
    fi
    { printf '%s\n' "$dep_list"; printf '%s\n' python3 python3-pyqt5; } \
        | grep -v '^$' | sort -u | paste -sd, - | sed 's/,/, /g'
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
Recommends: fonts-noto-cjk, curl
Conflicts: fcitx5, fcitx5-config-qt, libfcitx5core7, libfcitx5config6, libfcitx5utils2
Provides: fcitx5, fcitx5-config-qt
Description: RsType 中文输入法（fcitx5 + Rust 引擎，内置补丁版 fcitx5 运行时）
 本地优先的拼音输入法：整句解码、简繁/中英混打、模糊音、错键还原、
 候选展开网格、v 工具栏（剪贴板/常用语/表情/符号/计算器）、联想、
 浅色/暗色主题与可选跟随系统。
 .
 本包自带应用了仓库 patches/ 补丁的 fcitx5 5.1.12 运行时与必需 addon，
 安装到系统 /usr 路径；系统默认配置写入 /etc/xdg/fcitx5，用户配置与
 用户词库保留在用户主目录（升级/卸载不覆盖）。
EOF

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
