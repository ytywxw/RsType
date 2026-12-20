#!/usr/bin/env bash
# RF-05 剪贴板服务 X11 验证脚本（需要 Xvfb 与 xclip；不依赖桌面会话）：
#   - 文本读取与历史列表
#   - PNG 图片读取与落盘（小图 + 大图 INCR）
#   - 服务作为 CLIPBOARD 所有者写回大图（INCR 分块）并与原图逐字节比对
#   - 服务停止/重启后历史保留
# 用法: scripts/clipboardd-test.sh
set -uo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
BIN="${RSTYPE_CLIPBOARDD_BIN:-$ROOT/target/release/rstype-clipboardd}"
WORK="$ROOT/.cache/clipboardd-test"
rm -rf "$WORK"
mkdir -p "$WORK/config" "$WORK/cache" "$WORK/data" "$WORK/state"
[ -x "$BIN" ] || { echo "缺少 $BIN（先 cargo build --release --workspace）"; exit 1; }
command -v Xvfb >/dev/null || { echo "缺少 Xvfb"; exit 1; }
command -v xclip >/dev/null || { echo "缺少 xclip"; exit 1; }

DISP=":${RSTYPE_CLIPBOARDD_TEST_DISPLAY:-97}"
export DISPLAY="$DISP"
export XDG_CONFIG_HOME="$WORK/config" XDG_CACHE_HOME="$WORK/cache"
export XDG_DATA_HOME="$WORK/data" XDG_STATE_HOME="$WORK/state"
export RSTYPE_CLIPBOARDD_SOCK="$WORK/clipboardd.sock"
export RSTYPE_CLIPBOARD_HISTORY="$WORK/clipboard.tsv"

Xvfb "$DISP" -screen 0 1280x800x24 > "$WORK/xvfb.log" 2>&1 &
XVFB_PID=$!
"$BIN" serve > "$WORK/serve.log" 2>&1 &
SVC_PID=$!
cleanup() {
    kill "$SVC_PID" "$XVFB_PID" 2>/dev/null
    wait "$SVC_PID" "$XVFB_PID" 2>/dev/null
}
trap cleanup EXIT
sleep 1
for _ in $(seq 1 30); do "$BIN" status >/dev/null 2>&1 && break; sleep 0.1; done

fail=0
check() {
    local name="$1" got="$2" want="$3"
    if [ "$got" = "$want" ]; then
        echo "  ✓ $name"
    else
        echo "  ✗ $name: got=[$got] want=[$want]"
        fail=$((fail+1))
    fi
}
check_contains() {
    local name="$1" got="$2" want="$3"
    if echo "$got" | grep -qF -- "$want"; then
        echo "  ✓ $name"
    else
        echo "  ✗ $name: [$got] 不含 [$want]"
        fail=$((fail+1))
    fi
}

python3 - "$WORK" <<'PY'
import zlib, struct, os, sys
work = sys.argv[1]
def png(w, h, noise=False):
    data = os.urandom(w * h * 3) if noise else bytes([200, 10, 10]) * (w * h * 3)
    raw = bytearray()
    for y in range(h):
        raw.append(0)
        raw += data[y * w * 3:(y + 1) * w * 3]
    def chunk(t, d):
        return struct.pack('>I', len(d)) + t + d + struct.pack('>I', zlib.crc32(t + d) & 0xffffffff)
    return (b'\x89PNG\r\n\x1a\n'
            + chunk(b'IHDR', struct.pack('>IIBBBBB', w, h, 8, 2, 0, 0, 0))
            + chunk(b'IDAT', zlib.compress(bytes(raw), 1))
            + chunk(b'IEND', b''))
open(os.path.join(work, 'small.png'), 'wb').write(png(32, 24))
open(os.path.join(work, 'big.png'), 'wb').write(png(320, 240, True))
PY

echo "== 1. 文本读取"
printf '中文剪贴板文本\n第二行' | xclip -selection clipboard -i -loops 1
sleep 0.2
check "文本读取" "$("$BIN" read)" "$(printf '中文剪贴板文本\n第二行')"
check_contains "历史包含文本" "$("$BIN" list)" "中文剪贴板文本\\n第二行"

echo "== 2. PNG 读取与落盘（小图）"
xclip -selection clipboard -t image/png -i "$WORK/small.png" -loops 5
sleep 0.2
SMALL_PATH="$("$BIN" read)"
check_contains "小图落盘路径" "$SMALL_PATH" "img-32x24-"
[ -f "$SMALL_PATH" ] && check "小图文件存在" "ok" "ok" || { echo "  ✗ 小图文件不存在"; fail=$((fail+1)); }

echo "== 3. PNG 读取（大图，走 INCR）"
xclip -selection clipboard -t image/png -i "$WORK/big.png" -loops 5
sleep 0.2
BIG_PATH="$("$BIN" read)"
check_contains "大图落盘路径" "$BIG_PATH" "img-320x240-"
if [ -f "$BIG_PATH" ]; then
    cmp -s "$WORK/big.png" "$BIG_PATH" && check "大图字节一致" "ok" "ok" || { echo "  ✗ 大图字节不一致"; fail=$((fail+1)); }
else
    echo "  ✗ 大图文件不存在"; fail=$((fail+1))
fi

echo "== 4. 服务写回图片（大图 INCR 分块）"
"$BIN" copy-image "$BIG_PATH"
sleep 0.3
xclip -selection clipboard -o -t image/png > "$WORK/roundtrip.png"
cmp -s "$BIG_PATH" "$WORK/roundtrip.png" && check "写回大图字节一致" "ok" "ok" || { echo "  ✗ 写回大图字节不一致"; fail=$((fail+1)); }

echo "== 5. 停止与重启后历史保留"
"$BIN" stop
sleep 0.3
"$BIN" status >/dev/null 2>&1
check "停止后 status 失败码" "$?" "1"
"$BIN" serve > "$WORK/serve2.log" 2>&1 &
SVC_PID=$!
for _ in $(seq 1 30); do "$BIN" status >/dev/null 2>&1 && break; sleep 0.1; done
check_contains "重启后历史保留" "$("$BIN" list)" "中文剪贴板文本\\n第二行"
check "服务状态" "$("$BIN" status | sed -n '1p')" "running=true"

echo "== 6. 清空"
"$BIN" clear
check "清空后列表为空" "$("$BIN" list)" ""

echo "== 结果: $((fail == 0 ? 0 : 1)) 失败数 $fail =="
exit "$fail"
