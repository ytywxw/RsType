#!/usr/bin/env bash
# v0.3 A 轨：N-02 发行版/桌面探测（doctor）与 N-05 更新清单按架构/发行版选择与回退。
# 用法: scripts/v03-multi-distro-update-test.sh（退出码 0 表示通过）
set -uo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT" || exit 1
export PATH="$HOME/.cargo/bin:$PATH"
CONFIG_BIN="$ROOT/target/release/rstype-config"
ARCH="$(dpkg --print-architecture 2>/dev/null || echo amd64)"
OTHER_ARCH="arm64"
[ "$ARCH" = "arm64" ] && OTHER_ARCH="amd64"

fail=0
ok() { echo "OK: $1"; }
bad() { echo "FAIL: $1"; fail=1; }

if [ ! -x "$CONFIG_BIN" ]; then
    cargo build --release -p rstype-config >/dev/null 2>&1 || true
fi
if [ ! -x "$CONFIG_BIN" ]; then
    bad "缺少 rstype-config 发布构建"
    exit 1
fi

# 1) Rust 单测
if cargo test --release -p rstype-config --lib system_info > "$ROOT/.cache/v03-distro-core.log" 2>&1 \
    && cargo test --release -p rstype-config --lib update >> "$ROOT/.cache/v03-distro-core.log" 2>&1; then
    ok "Rust 单测：发行版/桌面探测解析 + 更新清单匹配/候选地址"
else
    bad "Rust 单测失败（见 .cache/v03-distro-core.log）"
    tail -15 "$ROOT/.cache/v03-distro-core.log"
fi

TMP="$(mktemp -d /tmp/rstype-v03-distro-XXXXXX)"
trap 'rm -rf "$TMP"' EXIT
mkdir -p "$TMP/os" "$TMP/cfg" "$TMP/cache" "$TMP/data" "$TMP/repo" "$TMP/bin"
cat > "$TMP/os/kylin" <<'EOF'
NAME="Kylin"
VERSION="银河麒麟桌面操作系统V10 SP1"
ID=kylin
ID_LIKE=debian
PRETTY_NAME="Kylin V10 SP1"
VERSION_ID="v10"
EOF
cat > "$TMP/os/ubuntu" <<'EOF'
NAME="Ubuntu"
VERSION="24.04 LTS (Noble Numbat)"
ID=ubuntu
ID_LIKE=debian
PRETTY_NAME="Ubuntu 24.04 LTS"
VERSION_ID="24.04"
EOF
cat > "$TMP/os/fedora" <<'EOF'
NAME="Fedora Linux"
VERSION="41 (Workstation Edition)"
ID=fedora
PRETTY_NAME="Fedora Linux 41 (Workstation Edition)"
VERSION_ID=41
EOF

run_doctor() { # $1=os_file -> stdout
    env -u XDG_CONFIG_HOME XDG_CONFIG_HOME="$TMP/cfg" XDG_CACHE_HOME="$TMP/cache" \
        XDG_DATA_HOME="$TMP/data" RSTYPE_OS_RELEASE="$1" \
        XDG_CURRENT_DESKTOP="UKUI" XDG_SESSION_TYPE="x11" DISPLAY=":0" \
        "$CONFIG_BIN" doctor 2>&1 || true
}

# 2) doctor 发行版/桌面检测
dout="$(run_doctor "$TMP/os/kylin")"
if printf '%s' "$dout" | grep -q "系统发行版: Kylin V10 SP1（kylin v10） · deb 系"; then
    ok "doctor 识别 Kylin V10 SP1（kylin v10，deb 系）"
else
    bad "doctor 未正确识别 Kylin 发行版"
fi
if printf '%s' "$dout" | grep -q "桌面=UKUI，类型=x11"; then
    ok "doctor 显示桌面环境（UKUI / x11）"
else
    bad "doctor 未显示桌面环境"
fi
if run_doctor "$TMP/os/ubuntu" | grep -q "系统发行版: Ubuntu 24.04 LTS（ubuntu 24.04） · deb 系"; then
    ok "doctor 识别 Ubuntu 24.04"
else
    bad "doctor 未识别 Ubuntu 24.04"
fi
if run_doctor "$TMP/os/fedora" | grep -q "rpm 系"; then
    ok "doctor 识别 Fedora（rpm 系）"
else
    bad "doctor 未识别 Fedora rpm 系"
fi
if run_doctor "$TMP/os/not-exist" | grep -q "系统发行版: 未知"; then
    ok "doctor 在 os-release 缺失时降级为未知发行版"
else
    bad "doctor 未知发行版降级失败"
fi

# 3) 更新清单：按发行版优先、通用回退、失败提示
mk_manifest() { # $1=file $2=version $3=distro $4=arch
    $SETTINGS_PY - "$1" "$2" "$3" "$4" <<'PY'
import json, sys
path, ver, distro, arch = sys.argv[1:5]
data = {
    "version": ver,
    "url": f"https://example.com/rstype_{ver}_{arch}.deb",
    "sha256": "a" * 64,
    "notes": "test notes",
    "published_at": "2026-12-22T00:00:00Z",
    "arch": arch,
    "distro": distro,
    "channel": "stable",
}
open(path, "w", encoding="utf-8").write(json.dumps(data, ensure_ascii=False, indent=2) + "\n")
PY
}
SETTINGS_PY="/usr/bin/python3"
[ -x "$SETTINGS_PY" ] || SETTINGS_PY="python3"
run_check() { # args: --json or "" ; os file
    local jsonflag="$1" osfile="$2"
    env XDG_CONFIG_HOME="$TMP/cfg" XDG_CACHE_HOME="$TMP/cache" XDG_DATA_HOME="$TMP/data" \
        RSTYPE_OS_RELEASE="$osfile" "$CONFIG_BIN" check-update $jsonflag --url "file://$TMP/repo/" 2>&1
}
json_field() { $SETTINGS_PY -c 'import json,sys; d=json.loads(sys.stdin.read()); print(d.get(sys.argv[1],""))' "$1"; }

# 3a) 只有通用清单 → 专用 404 后回退通用，并提示回退
mk_manifest "$TMP/repo/update-${ARCH}.json" 9.9.9 "" "$ARCH"
out="$(run_check "" "$TMP/os/kylin")"
if printf '%s' "$out" | grep -q "已回退到通用更新清单" && printf '%s' "$out" | grep -q "最新版本：v9.9.9"; then
    ok "无发行版专用清单时回退通用清单并提示（kylin → update-${ARCH}.json）"
else
    bad "通用清单回退/提示失败：$out"
fi
jout="$(run_check --json "$TMP/os/kylin")"
if [ "$(printf '%s' "$jout" | json_field status)" = "update_available" ] \
    && [ "$(printf '%s' "$jout" | json_field version)" = "9.9.9" ]; then
    ok "回退后 JSON 结果 update_available / 9.9.9"
else
    bad "回退后 JSON 结果异常：$jout"
fi

# 3b) 存在且匹配的发行版专用清单 → 优先使用（不走通用）
mk_manifest "$TMP/repo/update-kylin-${ARCH}.json" 9.9.8 "kylin" "$ARCH"
out="$(run_check --json "$TMP/os/kylin")"
if [ "$(printf '%s' "$out" | json_field version)" = "9.9.8" ] \
    && printf '%s' "$out" | grep -q '"status":"update_available"'; then
    ok "发行版专用清单优先（kylin → update-kylin-${ARCH}.json = 9.9.8）"
else
    bad "发行版专用清单未优先：$out"
fi
# 非 kylin 发行版（ubuntu）没有专用清单 → 回退通用 9.9.9
out="$(run_check --json "$TMP/os/ubuntu")"
if [ "$(printf '%s' "$out" | json_field version)" = "9.9.9" ]; then
    ok "ubuntu 无专用清单时回退通用清单（9.9.9）"
else
    bad "ubuntu 回退通用失败：$out"
fi

# 3c) 专用清单存在但 distro 不匹配 → 跳过并回退通用，文本提示回退
mk_manifest "$TMP/repo/update-kylin-${ARCH}.json" 9.9.7 "ubuntu" "$ARCH"
out="$(run_check "" "$TMP/os/kylin")"
if printf '%s' "$out" | grep -q "已回退到通用更新清单" && printf '%s' "$out" | grep -q "最新版本：v9.9.9"; then
    ok "专用清单发行版不匹配时跳过并回退通用（v9.9.7 被忽略）"
else
    bad "不匹配专用清单处理失败：$out"
fi

# 3d) 全部候选不可用（通用 arch 不匹配）→ 错误含已尝试地址数与原因
mk_manifest "$TMP/repo/update-${ARCH}.json" 9.9.9 "" "$OTHER_ARCH"
jout="$(run_check --json "$TMP/os/kylin")"
status="$(printf '%s' "$jout" | json_field status)"
err="$(printf '%s' "$jout" | json_field error)"
if [ "$status" = "error" ] && printf '%s' "$err" | grep -q "已尝试 2 个地址" \
    && printf '%s' "$err" | grep -q "arch=${OTHER_ARCH}"; then
    ok "全部清单不适用时返回明确错误（已尝试 2 个地址 + 架构不匹配原因）"
else
    bad "全部失败时错误信息不明确：$jout"
fi
out="$(run_check "" "$TMP/os/kylin")"
if printf '%s' "$out" | grep -q "已尝试 2 个地址"; then
    ok "命令行文本模式同样提示已尝试地址与原因"
else
    bad "命令行错误提示缺少回退信息：$out"
fi

# 4) make-update-manifest.sh 可选 distro 参数（默认输出 update-<distro>-<arch>.json，JSON 含 distro 字段）
pkg="$TMP/bin/rstype_0.3.0_${ARCH}.deb"
head -c 64 /dev/zero > "$pkg"
manifest_out="$TMP/repo/update-kylin-${ARCH}.json"
out="$(OUT="$manifest_out" bash "$ROOT/scripts/make-update-manifest.sh" 0.3.0 "$pkg" "https://example.com/rstype_0.3.0_${ARCH}.deb" "notes" "$ARCH" "Kylin")"
if $SETTINGS_PY - "$manifest_out" "$ARCH" "$pkg" <<'PY'
import hashlib, json, pathlib, sys
p, arch, pkg = pathlib.Path(sys.argv[1]), sys.argv[2], pathlib.Path(sys.argv[3])
d = json.loads(p.read_text(encoding="utf-8"))
assert d["version"] == "0.3.0", d
assert d["arch"] == arch, d
assert d["distro"] == "kylin", d
assert d["channel"] == "stable", d
assert d["sha256"] == hashlib.sha256(pkg.read_bytes()).hexdigest(), d
PY
then
    ok "make-update-manifest.sh 支持 distro 参数并写入清单"
else
    bad "make-update-manifest.sh distro 参数输出异常"
fi

echo "== v03 多发行版/更新测试结果: $([ $fail -eq 0 ] && echo PASS || echo FAIL) =="
[ $fail -eq 0 ] || exit 1
