#!/usr/bin/env bash
# 在任意 amd64 / arm64 机器上远程完整构建 RsType 对应架构 .deb，并把资产取回本机 dist/。
#
# 机器信息（user@host）每次由命令行提供；脚本不内置、不保存任何机器地址或凭据。
# 本机（开发机）负责：准备源码快照/词库/目标架构依赖 .deb/Rust 工具链，
# 上传到目标机预置目录，远端执行 scripts/remote-build.sh，取回 deb 并更新
# dist/update-<arch>.json 与 dist/SHA256SUMS。不会 git push、打标签或创建 Release。
#
# 用法：
#   ./scripts/package-deb-remote.sh <user@host> [选项]
#   ./scripts/package-deb-arm64-remote.sh <user@host> [选项]   # 等价 --arch arm64
#   ./scripts/package-deb-amd64-remote.sh <user@host> [选项]   # 等价 --arch amd64
#
# 选项：
#   --arch auto|amd64|arm64  期望架构（默认 auto：按目标机 uname -m 自动识别；
#                            包装入口分别固定为 arm64 / amd64）
#   --remote-dir DIR         远端构建目录（相对 $HOME，默认 RsType）
#   --prebuilt-dir DIR       远端预置包目录（相对 $HOME，默认 rstype-upload）
#   --jobs N                 远端编译并行度（默认远端 nproc）
#   --repos-file FILE        目标架构 apt 源文件（每行 `URL SUITE [COMP...]`，可带 deb 前缀）。
#                            默认从目标机 /etc/apt/sources.list* 提取；也可用环境变量
#                            RSTYPE_REPOS_FILE 指定（脚本不内置任何镜像地址）
#   --rust-version V         Rust 工具链版本（默认 RSTYPE_RUST_VERSION 或 1.100.1）
#   --rust-mirror URL        Rust 工具链下载前缀（默认 https://rsproxy.cn/dist）
#   --refresh-deps           强制远端重建 .cache/sysroot（默认复用已有 stamp）
#   --force-fcitx5           强制远端重编 fcitx5 开发环境（传给 build-fcitx5-dev.sh --force）
#   -h, --help               显示帮助
#
# 凭据/连接：
#   默认走 SSH 密钥或交互输入密码；也可设置环境变量 RSTYPE_SSH_PASSWORD（通过
#   SSH_ASKPASS 传给 ssh，不写入磁盘）；端口用 RSTYPE_SSH_PORT，额外参数用
#   RSTYPE_SSH_OPTS（如 "-o UserKnownHostsFile=/dev/null"）。
#   目标机需为 x86_64（amd64）或 aarch64（arm64）Linux，普通用户可写 $HOME 与 /tmp；
#   依赖 .deb 按目标架构索引从目标机 apt 源（或 --repos-file 指定源）下载。
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"

log() { printf '==> %s\n' "$*"; }
die() { printf '错误: %s\n' "$*" >&2; exit 1; }

usage() { sed -n '2,/^set -euo pipefail$/{/^set -euo pipefail$/d;p;}' "$0" | sed 's/^# \{0,1\}//'; }

TARGET=""
REMOTE_DIR="RsType"
REMOTE_PRE="rstype-upload"
JOBS=""
REQUEST_ARCH="auto"
REPOS_FILE="${RSTYPE_REPOS_FILE:-${RSTYPE_ARM64_REPOS_FILE:-}}"
RUST_VERSION="${RSTYPE_RUST_VERSION:-1.100.1}"
RUST_MIRROR="${RSTYPE_RUST_MIRROR:-https://rsproxy.cn/dist}"
REFRESH_DEPS=0
FORCE_FCITX5=0

while [ $# -gt 0 ]; do
    case "$1" in
        --arch) [ $# -ge 2 ] || die "--arch 需要参数"; REQUEST_ARCH="$2"; shift ;;
        --remote-dir) [ $# -ge 2 ] || die "--remote-dir 需要参数"; REMOTE_DIR="$2"; shift ;;
        --prebuilt-dir) [ $# -ge 2 ] || die "--prebuilt-dir 需要参数"; REMOTE_PRE="$2"; shift ;;
        --jobs) [ $# -ge 2 ] || die "--jobs 需要参数"; JOBS="$2"; shift ;;
        --repos-file) [ $# -ge 2 ] || die "--repos-file 需要参数"; REPOS_FILE="$2"; shift ;;
        --rust-version) [ $# -ge 2 ] || die "--rust-version 需要参数"; RUST_VERSION="$2"; shift ;;
        --rust-mirror) [ $# -ge 2 ] || die "--rust-mirror 需要参数"; RUST_MIRROR="$2"; shift ;;
        --refresh-deps) REFRESH_DEPS=1 ;;
        --force-fcitx5) FORCE_FCITX5=1 ;;
        -h|--help) usage; exit 0 ;;
        -*) die "未知选项: $1（--help 查看用法）" ;;
        *)
            [ -z "$TARGET" ] || die "多余参数: $1"
            TARGET="$1"
            ;;
    esac
    shift
done
case "$REQUEST_ARCH" in auto|amd64|arm64) ;; *) die "--arch 仅支持 auto/amd64/arm64（当前: $REQUEST_ARCH）" ;; esac
[ -n "$TARGET" ] || { usage >&2; exit 2; }
case "$TARGET" in
    *@*/*|*/*@*|@*) die "TARGET 应为 user@host（不要带路径/URL）" ;;
    *@*) ;;
    *) die "TARGET 应为 user@host（当前: $TARGET）" ;;
esac
REMOTE_DIR="${REMOTE_DIR#\~/}"
REMOTE_PRE="${REMOTE_PRE#\~/}"
case "$REMOTE_DIR" in ""|/*) die "--remote-dir 需为相对 \$HOME 的路径" ;; esac
case "$REMOTE_PRE" in ""|/*) die "--prebuilt-dir 需为相对 \$HOME 的路径" ;; esac
case "$REMOTE_DIR$REMOTE_PRE" in
    *[!A-Za-z0-9._/-]*) die "远端目录名仅支持字母/数字/._/-" ;;
esac
for t in ssh tar curl git python3 sha256sum; do
    command -v "$t" >/dev/null 2>&1 || die "本机缺少命令 $t"
done

# ---------------------------------------------------------------------------
# SSH 封装（可选 RSTYPE_SSH_PASSWORD 经 SSH_ASKPASS，密码不落盘）
# ---------------------------------------------------------------------------
SSH_BASE=(ssh -o StrictHostKeyChecking=accept-new -o ConnectTimeout=15 -o ServerAliveInterval=15)
if [ -n "${RSTYPE_SSH_PORT:-}" ]; then
    SSH_BASE+=(-p "$RSTYPE_SSH_PORT")
fi
if [ -n "${RSTYPE_SSH_OPTS:-}" ]; then
    # shellcheck disable=SC2206
    SSH_BASE+=($RSTYPE_SSH_OPTS)
fi
RUNNER=()
ASKPASS=""
cleanup() { if [ -n "$ASKPASS" ]; then rm -f "$ASKPASS"; fi; }
trap cleanup EXIT
if [ -n "${RSTYPE_SSH_PASSWORD:-}" ]; then
    mkdir -p "$ROOT/.cache"
    ASKPASS="$(mktemp "$ROOT/.cache/.rstype-askpass.XXXXXX")"
    printf '#!/bin/sh\nprintf "%%s\\n" "$RSTYPE_SSH_PASSWORD"\n' > "$ASKPASS"
    chmod 700 "$ASKPASS"
    export RSTYPE_SSH_PASSWORD SSH_ASKPASS="$ASKPASS" SSH_ASKPASS_REQUIRE=force
    export DISPLAY="${DISPLAY:-:0}"
    if command -v setsid >/dev/null 2>&1; then
        RUNNER=(setsid -w)
    fi
fi
rssh() { "${RUNNER[@]}" "${SSH_BASE[@]}" "$TARGET" "$@"; }

VERSION="${VERSION:-$(sed -n 's/^version = "\(.*\)"/\1/p' "$ROOT/Cargo.toml" | head -1)}"
[ -n "$VERSION" ] || die "无法从 Cargo.toml 读取版本号"

# ---------------------------------------------------------------------------
# 1) 探测目标机架构与 apt 源（不记录主机信息）
# ---------------------------------------------------------------------------
log "连接目标机并探测环境"
probe="$(rssh "uname -m; grep -h '^deb ' /etc/apt/sources.list /etc/apt/sources.list.d/* 2>/dev/null || true" 2>/dev/null)" \
    || die "SSH 连接失败：$TARGET（检查地址/账号/网络/凭据）"
REMOTE_ARCH="$(printf '%s\n' "$probe" | sed -n '1p' | tr -d '[:space:]')"
case "$REMOTE_ARCH" in
    x86_64|amd64)
        ARCH="amd64"
        RUST_TRIPLE="x86_64-unknown-linux-gnu"
        ;;
    aarch64|arm64)
        ARCH="arm64"
        RUST_TRIPLE="aarch64-unknown-linux-gnu"
        ;;
    *) die "目标机架构未知（$REMOTE_ARCH）；仅支持 amd64（x86_64）/ arm64（aarch64）" ;;
esac
if [ "$REQUEST_ARCH" != "auto" ] && [ "$REQUEST_ARCH" != "$ARCH" ]; then
    die "目标机架构是 $ARCH（$REMOTE_ARCH），与 --arch $REQUEST_ARCH 不符"
fi

PREP="$ROOT/.cache/remote-${ARCH}"
UPLOAD="$PREP/upload"
mkdir -p "$PREP" "$UPLOAD/debs" "$ROOT/dist"
rm -rf "$UPLOAD/indices"   # 旧版本曾把索引缓存放进上传目录，清理避免重复上传

REPOS_OUT="$PREP/repos.txt"
if [ -n "$REPOS_FILE" ]; then
    [ -f "$REPOS_FILE" ] || die "apt 源文件不存在: $REPOS_FILE"
    cp -f "$REPOS_FILE" "$REPOS_OUT"
else
    printf '%s\n' "$probe" | tail -n +2 > "$PREP/remote-sources.txt"
    python3 - "$PREP/remote-sources.txt" "$REPOS_OUT" "$ARCH" <<'PYSRC'
import re, sys

src, dst, arch = sys.argv[1:4]
out = []
with open(src, encoding="utf-8", errors="replace") as f:
    for raw in f:
        tokens = raw.split("#", 1)[0].split()
        if not tokens or tokens[0] != "deb":
            continue
        tokens = tokens[1:]
        if tokens and tokens[0].startswith("["):
            opt = tokens[0].strip("[]")
            tokens = tokens[1:]
            arches = []
            for part in opt.split(","):
                if part.startswith("arch="):
                    arches = part[5:].split(",")
            if arches and arch not in arches and "any" not in arches:
                continue
        if len(tokens) < 2:
            continue
        url, suite = tokens[0].rstrip("/"), tokens[1]
        comps = tokens[2:] or ["main"]
        if not re.match(r"^https?://", url):
            continue
        line = " ".join([url, suite] + comps)
        if line not in out:
            out.append(line)
with open(dst, "w", encoding="utf-8") as f:
    f.write("\n".join(out) + ("\n" if out else ""))
PYSRC
fi
repo_count="$(grep -cve '^[[:space:]]*$' "$REPOS_OUT" || true)"
[ "$repo_count" -gt 0 ] || die "无法从目标机 sources.list 解析 apt 源；请用 --repos-file FILE 提供 $ARCH apt 源（格式: URL SUITE [COMP...]）"
log "目标机架构 $REMOTE_ARCH（$ARCH）；基于源码版本 $VERSION；$ARCH apt 源 $repo_count 个（$REPOS_OUT）"

# ---------------------------------------------------------------------------
# 2) 本机准备上传预置包（全部缓存在 .cache/remote-<arch>/upload）
# ---------------------------------------------------------------------------

if [ -n "$(git -C "$ROOT" status --porcelain 2>/dev/null || true)" ]; then
    log "提示: 工作区存在未提交改动，源码快照按当前工作区（含未提交改动）打包"
fi
log "生成源码快照（当前工作区，忽略 .gitignore / .git/info/exclude 项）"
(
    cd "$ROOT"
    git ls-files -z -co --exclude-standard \
        | while IFS= read -r -d '' f; do
            if [ -e "$f" ]; then printf '%s\0' "$f"; fi
        done \
        | tar --null -T - -czf "$UPLOAD/rstype-src.tar.gz"
) || die "生成源码快照失败"

[ -f "$ROOT/data/lexicon.bin" ] || die "缺少 data/lexicon.bin（词库快照未生成；见 README 词库构建说明）"
[ -f "$ROOT/data/trad.bin" ] || die "缺少 data/trad.bin（v0.2 繁体映射表；先本机构建或运行 package-deb.sh）"
[ -f "$ROOT/data/glyph.bin" ] || die "缺少 data/glyph.bin（v0.2 u 模式字库；先本机构建）"
shopt -s nullglob
scheme_files=("$ROOT"/data/schemes/*.scheme)
[ "${#scheme_files[@]}" -gt 0 ] || die "缺少 data/schemes/*.scheme（v0.2 输入方案数据；先本机构建）"
# 每次重新打包运行数据（词库 + 繁体映射 + 字库 + 方案），避免升级后仍上传旧版数据 tar
data_files=(data/lexicon.bin data/trad.bin data/glyph.bin)
if [ -f "$ROOT/data/lexicon.bin.topwords" ]; then
    data_files+=(data/lexicon.bin.topwords)
fi
for f in "${scheme_files[@]}"; do
    data_files+=("data/schemes/$(basename "$f")")
done
log "打包运行数据（词库/繁体映射/字库/方案）→ rstype-data.tar.gz"
tar -C "$ROOT" -czf "$UPLOAD/rstype-data.tar.gz" "${data_files[@]}"

ensure_fcitx_sources() {
    if [ ! -f "$ROOT/.cache/fcitx5-5.1.12.tar.gz" ]; then
        log "下载 fcitx5 5.1.12 源码包"
        curl -fsSL --retry 3 --connect-timeout 20 -o "$ROOT/.cache/fcitx5-5.1.12.tar.gz.part" \
            "https://codeload.github.com/fcitx/fcitx5/tar.gz/refs/tags/5.1.12" \
            || die "fcitx5 源码下载失败"
        mv -f "$ROOT/.cache/fcitx5-5.1.12.tar.gz.part" "$ROOT/.cache/fcitx5-5.1.12.tar.gz"
    fi
    if [ ! -f "$ROOT/.cache/xcb-imdkit.tar.gz" ]; then
        log "下载 xcb-imdkit 1.0.9 源码包"
        curl -fsSL --retry 3 --connect-timeout 20 -o "$ROOT/.cache/xcb-imdkit.tar.gz.part" \
            "https://codeload.github.com/fcitx/xcb-imdkit/tar.gz/refs/tags/1.0.9" \
            || die "xcb-imdkit 源码下载失败"
        mv -f "$ROOT/.cache/xcb-imdkit.tar.gz.part" "$ROOT/.cache/xcb-imdkit.tar.gz"
    fi
    cp -f "$ROOT/.cache/fcitx5-5.1.12.tar.gz" "$UPLOAD/fcitx5-5.1.12.tar.gz"
    cp -f "$ROOT/.cache/xcb-imdkit.tar.gz" "$UPLOAD/xcb-imdkit.tar.gz"
}
ensure_fcitx_sources

log "准备 $ARCH 构建依赖 .deb → $UPLOAD/debs"
python3 "$ROOT/scripts/remote-fetch-deps.py" --arch "$ARCH" --repos-file "$REPOS_OUT" \
    --out "$UPLOAD/debs" --index-dir "$PREP/indices"

RUST_TAR="$UPLOAD/rust-${RUST_VERSION}-${RUST_TRIPLE}.tar.xz"
if [ ! -s "$RUST_TAR" ]; then
    log "下载 Rust $RUST_VERSION $RUST_TRIPLE 工具链（$RUST_MIRROR）"
    rm -f "$RUST_TAR.part"
    if ! curl -fL --retry 5 --retry-delay 2 --connect-timeout 20 -sS -o "$RUST_TAR.part" \
        "${RUST_MIRROR%/}/rust-${RUST_VERSION}-${RUST_TRIPLE}.tar.xz"; then
        rm -f "$RUST_TAR.part"
        die "Rust 工具链下载失败（可用 --rust-mirror 指定镜像）"
    fi
    mv -f "$RUST_TAR.part" "$RUST_TAR"
fi

# ---------------------------------------------------------------------------
# 3) 上传预置包（tar 流经 SSH 一次性传输）
# ---------------------------------------------------------------------------
upload_mb="$(du -sm "$UPLOAD" | cut -f1)"
log "上传预置包（约 ${upload_mb}MB）→ $TARGET:~/$REMOTE_PRE"
tar -C "$UPLOAD" -cf - . | \
    rssh "rm -rf \"\$HOME/$REMOTE_PRE\" && mkdir -p \"\$HOME/$REMOTE_PRE\" && tar -xf - -C \"\$HOME/$REMOTE_PRE\" --no-same-owner" \
    || die "上传失败"

# ---------------------------------------------------------------------------
# 4) 解压源码/词库并在目标机执行完整构建
# ---------------------------------------------------------------------------
build_env="RSTYPE_PREBUILT_DIR=\"\$HOME/$REMOTE_PRE\" RSTYPE_TARGET_ARCH=$ARCH"
[ "$REFRESH_DEPS" = 1 ] && build_env="$build_env RSTYPE_REFRESH_DEPS=1"
[ "$FORCE_FCITX5" = 1 ] && build_env="$build_env RSTYPE_FORCE_FCITX5=1"
[ -n "$JOBS" ] && build_env="$build_env JOBS=$JOBS"

remote_cmd="set -e
mkdir -p \"\$HOME/$REMOTE_DIR\"
tar -xzf \"\$HOME/$REMOTE_PRE/rstype-src.tar.gz\" -C \"\$HOME/$REMOTE_DIR\"
tar -xzf \"\$HOME/$REMOTE_PRE/rstype-data.tar.gz\" -C \"\$HOME/$REMOTE_DIR\"
cd \"\$HOME/$REMOTE_DIR\"
$build_env bash ./scripts/remote-build.sh"

log "在目标机构建（日志 $PREP/remote-build.log）"
set +e
rssh "$remote_cmd" 2>&1 | tee "$PREP/remote-build.log"
build_rc=${PIPESTATUS[0]}
set -e
[ "$build_rc" -eq 0 ] || die "目标机构建失败（退出码 $build_rc，完整日志见 $PREP/remote-build.log）"

# ---------------------------------------------------------------------------
# 5) 取回 deb、校验并更新本机 dist 资产
# ---------------------------------------------------------------------------
REMOTE_DEB="$REMOTE_DIR/dist/rstype_${VERSION}_${ARCH}.deb"
remote_sha="$(rssh "sha256sum \"\$HOME/$REMOTE_DEB\" | awk '{print \$1}'" | tail -1 | tr -d '[:space:]')"
[ -n "$remote_sha" ] || die "无法读取远端产物校验和"

part="$ROOT/dist/.rstype_${VERSION}_${ARCH}.deb.part"
rssh "cat \"\$HOME/$REMOTE_DEB\"" > "$part" || { rm -f "$part"; die "下载 $ARCH deb 失败"; }
local_sha="$(sha256sum "$part" | awk '{print $1}')"
if [ "$local_sha" != "$remote_sha" ]; then
    rm -f "$part"
    die "$ARCH deb 传输校验不一致（local=$local_sha remote=$remote_sha）"
fi
mv -f "$part" "$ROOT/dist/rstype_${VERSION}_${ARCH}.deb"
log "已取回 dist/rstype_${VERSION}_${ARCH}.deb（sha256 $local_sha）"

REPO="${RSTYPE_REPO:-ytywxw/RsType}"
URL="https://github.com/${REPO}/releases/download/v${VERSION}/rstype_${VERSION}_${ARCH}.deb"
OUT="$ROOT/dist/update-${ARCH}.json" \
    "$ROOT/scripts/make-update-manifest.sh" "$VERSION" \
    "$ROOT/dist/rstype_${VERSION}_${ARCH}.deb" "$URL" "" "$ARCH"

(
    cd "$ROOT/dist"
    find . -maxdepth 1 \( -name 'rstype_*.deb' -o -name 'update-*.json' \) -printf '%f\n' | sort \
        | xargs -r sha256sum > SHA256SUMS
    sha256sum -c SHA256SUMS >/dev/null
)

log "完成：dist/rstype_${VERSION}_${ARCH}.deb、dist/update-${ARCH}.json、dist/SHA256SUMS 已更新"
log "未执行 git push / 打标签 / GitHub Release；正式发版仍用 scripts/release.sh"
