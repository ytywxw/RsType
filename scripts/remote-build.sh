#!/usr/bin/env bash
# 在 amd64 / arm64 目标机（Kylin V11 等）上从预置包完整构建 RsType 对应架构 .deb。
#
# 通常由本机 scripts/package-deb-remote.sh（或其 arm64/amd64 包装入口）通过 SSH 调用；
# 也可在已放入预置包的目标机手工执行。脚本只写当前源码目录、$HOME/.local 与
# $HOME/.cache，不改系统目录。
#
# 预置目录（RSTYPE_PREBUILT_DIR，默认 $HOME/rstype-upload）需包含：
#   debs/*.deb                    目标架构构建依赖与工具（scripts/remote-fetch-deps.py 下载）
#   fcitx5-5.1.12.tar.gz           fcitx5 源码
#   xcb-imdkit.tar.gz              xcb-imdkit 1.0.9 源码
#   rust-*-<rust-triple>.tar.xz    Rust 官方工具链（x86_64-unknown-linux-gnu /
#                                  aarch64-unknown-linux-gnu）
#
# 调用前当前源码树已就绪（解压自工作区快照），且 data/lexicon.bin 存在。
#
# 环境变量：
#   RSTYPE_PREBUILT_DIR        预置目录（默认 $HOME/rstype-upload）
#   RSTYPE_TARGET_ARCH         期望的目标架构（amd64 / arm64；与 uname -m 不符则报错）
#   RSTYPE_REFRESH_DEPS=1      强制重建 .cache/sysroot（默认有 stamp 则复用）
#   RSTYPE_FORCE_FCITX5=1      强制重编 fcitx5 开发环境（传给 build-fcitx5-dev.sh --force）
#   RSTYPE_TOOLS_DIR           Rust 工具链安装根目录（默认 $HOME/.cache/rstype-tools）
#   JOBS                       编译并行度（默认 nproc）
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

log() { printf '==> %s\n' "$*"; }
die() { printf '错误: %s\n' "$*" >&2; exit 1; }

PRE="${RSTYPE_PREBUILT_DIR:-$HOME/rstype-upload}"
[ -d "$PRE" ] || die "缺少预置目录 $PRE"

ARCH_RAW="$(uname -m)"
case "$ARCH_RAW" in
    x86_64|amd64)
        ARCH="amd64"
        RUST_TRIPLE="x86_64-unknown-linux-gnu"
        DEFAULT_MULTIARCH="x86_64-linux-gnu"
        ;;
    aarch64|arm64)
        ARCH="arm64"
        RUST_TRIPLE="aarch64-unknown-linux-gnu"
        DEFAULT_MULTIARCH="aarch64-linux-gnu"
        ;;
    *) die "本脚本需在 amd64 / arm64 机器执行（当前 $ARCH_RAW）；本机开发环境可直接用 scripts/package-deb.sh" ;;
esac
if [ -n "${RSTYPE_TARGET_ARCH:-}" ] && [ "$RSTYPE_TARGET_ARCH" != "$ARCH" ]; then
    die "目标机实际架构 $ARCH 与期望架构 $RSTYPE_TARGET_ARCH 不符"
fi

MULTIARCH="${MULTIARCH:-$(dpkg-architecture -qDEB_HOST_MULTIARCH 2>/dev/null || true)}"
[ -n "$MULTIARCH" ] || MULTIARCH="$DEFAULT_MULTIARCH"

[ -f "$ROOT/data/lexicon.bin" ] || die "缺少 data/lexicon.bin（需先解压 rstype-data.tar.gz 到源码目录）"
[ -d "$PRE/debs" ] || die "缺少 $PRE/debs（$ARCH 构建依赖）"

# ---------------------------------------------------------------------------
# 1) 同步依赖 .deb 与源码包，解压 sysroot
# ---------------------------------------------------------------------------
log "1/4 准备 $ARCH 构建依赖 sysroot（$MULTIARCH）"
rm -rf "$ROOT/.cache/debs"
mkdir -p "$ROOT/.cache/debs"
cp -f "$PRE"/debs/*.deb "$ROOT/.cache/debs/"
deb_count="$(find "$ROOT/.cache/debs" -maxdepth 1 -name '*.deb' | wc -l)"
[ "$deb_count" -gt 0 ] || die "$PRE/debs 为空"
log "  依赖包 $deb_count 个"

for f in fcitx5-5.1.12.tar.gz xcb-imdkit.tar.gz; do
    [ -f "$PRE/$f" ] || die "缺少 $PRE/$f"
    cp -f "$PRE/$f" "$ROOT/.cache/$f"
done

SYSROOT="$ROOT/.cache/sysroot"
STAMP="$SYSROOT/.rstype-${ARCH}-deps.stamp"
if [ "${RSTYPE_REFRESH_DEPS:-0}" = "1" ] || [ "${RSTYPE_ARM64_REFRESH_DEPS:-0}" = "1" ] || [ ! -f "$STAMP" ]; then
    rm -rf "$SYSROOT"
    mkdir -p "$SYSROOT"
    for d in "$ROOT/.cache/debs"/*.deb; do
        dpkg-deb -x "$d" "$SYSROOT"
    done

    # 开发包里的 .so 符号链接指向对应运行时库；目标机已有运行时库时改为指向系统绝对路径，
    # 目标机没有的（如 libxcb-ewmh.so，只有静态 .a）删掉断链，让 CMake 回退到 .a 或跳过。
    for pass in 1 2; do
        while IFS= read -r p; do
            [ -e "$p" ] && continue
            b="$(basename "$(readlink "$p")")"
            for d in "/usr/lib/$MULTIARCH" "/lib/$MULTIARCH" /usr/lib /lib; do
                if [ -e "$d/$b" ]; then
                    ln -sfn "$d/$b" "$p"
                    break
                fi
            done
        done < <(find "$SYSROOT/usr/lib/$MULTIARCH" "$SYSROOT/lib/$MULTIARCH" -type l 2>/dev/null)
    done
    while IFS= read -r p; do
        [ -e "$p" ] && continue
        log "  移除无系统库可指向的断链: ${p#$SYSROOT/} -> $(readlink "$p")"
        rm -f "$p"
    done < <(find "$SYSROOT/usr/lib/$MULTIARCH" "$SYSROOT/lib/$MULTIARCH" -type l 2>/dev/null)

    # 旧版 libxcb-imdkit-dev（0.0 快照）会干扰后续从源码构建的 1.0.9：pkg-config 与头文件
    # 只使用 ~/.local 中 build-fcitx5-dev.sh 安装的版本。
    rm -f "$SYSROOT/usr/lib/$MULTIARCH/pkgconfig/xcb-imdkit.pc"
    rm -rf "$SYSROOT/usr/include/xcb-imdkit"
    rm -f "$SYSROOT/usr/lib/$MULTIARCH"/libxcb-imdkit.so* "$SYSROOT/lib/$MULTIARCH"/libxcb-imdkit.so*
    touch "$STAMP"
else
    log "  复用已有 sysroot（$STAMP；RSTYPE_REFRESH_DEPS=1 可重建）"
fi

# ---------------------------------------------------------------------------
# 2) Rust 工具链（按目标架构按需安装到用户目录）
# ---------------------------------------------------------------------------
TOOLS_DIR="${RSTYPE_TOOLS_DIR:-$HOME/.cache/rstype-tools}"
RUST_PREFIX="$TOOLS_DIR/rust"
if [ ! -x "$RUST_PREFIX/bin/cargo" ]; then
    RUST_TAR="$(ls -1 "$PRE"/rust-*-${RUST_TRIPLE}.tar.xz 2>/dev/null | head -1 || true)"
    [ -n "$RUST_TAR" ] || die "缺少 Rust 工具链包（$PRE/rust-*-${RUST_TRIPLE}.tar.xz）"
    log "2/4 安装 Rust 工具链（$RUST_TRIPLE）→ $RUST_PREFIX"
    mkdir -p "$TOOLS_DIR"
    rm -rf "$TOOLS_DIR/rust-src"
    mkdir -p "$TOOLS_DIR/rust-src"
    tar -xJf "$RUST_TAR" -C "$TOOLS_DIR/rust-src"
    src_dir="$(find "$TOOLS_DIR/rust-src" -mindepth 1 -maxdepth 1 -type d | head -1)"
    [ -n "$src_dir" ] || die "Rust 工具链包解压失败"
    if ! (cd "$src_dir" && ./install.sh --prefix="$RUST_PREFIX" --disable-ldconfig >"$TOOLS_DIR/rust-install.log" 2>&1); then
        tail -20 "$TOOLS_DIR/rust-install.log" >&2 || true
        die "Rust 工具链安装失败（日志 $TOOLS_DIR/rust-install.log）"
    fi
    rm -rf "$TOOLS_DIR/rust-src"
else
    log "2/4 复用 Rust 工具链（$RUST_PREFIX）"
fi

export PATH="$RUST_PREFIX/bin:$SYSROOT/usr/bin:$PATH"
export LD_LIBRARY_PATH="$SYSROOT/usr/lib/$MULTIARCH${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
export LIBRARY_PATH="$SYSROOT/usr/lib/$MULTIARCH${LIBRARY_PATH:+:$LIBRARY_PATH}"
export JOBS="${JOBS:-$(nproc 2>/dev/null || echo 4)}"

for t in cmake ninja pkg-config gcc g++ msgfmt tar dpkg-deb patchelf python3 cargo; do
    command -v "$t" >/dev/null 2>&1 || die "缺少构建命令 $t（预置 debs 未提供且系统未安装）"
done
log "  工具版本: $(cargo -V 2>/dev/null | awk '{print $1,$2}'), cmake $(cmake --version | head -1 | awk '{print $3}'), gcc $(gcc -dumpversion)"

# ---------------------------------------------------------------------------
# 3) 构建 fcitx5 开发环境（~/.local）与 Rust 组件、目标架构 deb
# ---------------------------------------------------------------------------
log "3/4 构建 fcitx5 5.1.12 开发环境与 $ARCH .deb（JOBS=$JOBS）"
build_args=()
if [ "${RSTYPE_FORCE_FCITX5:-0}" = "1" ]; then
    build_args+=(--force)
fi
./scripts/build-fcitx5-dev.sh "${build_args[@]}"
./scripts/package-deb.sh

# ---------------------------------------------------------------------------
# 4) 输出结果
# ---------------------------------------------------------------------------
VERSION="${VERSION:-$(sed -n 's/^version = "\(.*\)"/\1/p' "$ROOT/Cargo.toml" | head -1)}"
DEB="$ROOT/dist/rstype_${VERSION}_${ARCH}.deb"
[ -f "$DEB" ] || die "未生成预期安装包 $DEB"
log "4/4 完成: $DEB"
sha256sum "$DEB"
