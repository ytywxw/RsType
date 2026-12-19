#!/usr/bin/env bash
# RF-07 `org.rstype.Input` 服务骨架验证（隔离会话总线 + 假适配层客户端）：
#   - Version / Mode 初始查询
#   - 无适配层时 SetMode 返回 false
#   - 适配层连接（HELLO/MODE）后 Mode 同步、SetMode 下发 SET_MODE 并返回 true
#   - 中文别名与非法模式错误码
#   - 适配层断开后 SetMode 回到 false
# 用法: scripts/inputd-test.sh
set -uo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
BIN="${RSTYPE_INPUTD_BIN:-$ROOT/target/release/rstype-inputd}"
WORK="$ROOT/.cache/inputd-test"
rm -rf "$WORK"; mkdir -p "$WORK"
[ -x "$BIN" ] || { echo "缺少 $BIN（先 cargo build --release --workspace）"; exit 1; }
command -v dbus-daemon >/dev/null || { echo "缺少 dbus-daemon"; exit 1; }
command -v busctl >/dev/null || { echo "缺少 busctl"; exit 1; }
command -v python3 >/dev/null || { echo "缺少 python3"; exit 1; }

BUS_SOCK="$WORK/bus.sock"
cat > "$WORK/bus.conf" <<CONF
<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-BUS Bus Configuration 1.0//EN"
 "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">
<busconfig>
  <type>session</type>
  <listen>unix:path=$BUS_SOCK</listen>
  <auth>EXTERNAL</auth>
  <policy context="default">
    <allow send_destination="*" eavesdrop="true"/>
    <allow eavesdrop="true"/>
    <allow own="*"/>
  </policy>
</busconfig>
CONF
BUS_INFO="$(dbus-daemon --config-file="$WORK/bus.conf" --fork --print-address=1 --print-pid=1)"
export DBUS_SESSION_BUS_ADDRESS="$(echo "$BUS_INFO" | sed -n 1p)"
BUS_PID="$(echo "$BUS_INFO" | sed -n 2p)"
unset DBUS_SESSION_BUS_PID 2>/dev/null || true

export RSTYPE_INPUTD_SOCK="$WORK/inputd.sock"
"$BIN" serve > "$WORK/inputd.log" 2>&1 &
SVC_PID=$!
ADAPTER_PID=""
cleanup() {
    [ -n "$ADAPTER_PID" ] && kill "$ADAPTER_PID" 2>/dev/null
    kill "$SVC_PID" "$BUS_PID" 2>/dev/null
    wait "$SVC_PID" "$BUS_PID" 2>/dev/null
    rm -f "$BUS_SOCK"
}
trap cleanup EXIT

fail=0
call() { busctl --user call org.rstype.Input /org/rstype/Input org.rstype.Input "$@"; }
check() {
    local name="$1" got="$2" want="$3"
    if [ "$got" = "$want" ]; then echo "  ✓ $name"; else echo "  ✗ $name: got=[$got] want=[$want]"; fail=$((fail+1)); fi
}
contains() {
    local name="$1" got="$2" want="$3"
    if echo "$got" | grep -qF -- "$want"; then echo "  ✓ $name"; else echo "  ✗ $name: [$got] 不含 [$want]"; fail=$((fail+1)); fi
}

for _ in $(seq 1 50); do call Version >/dev/null 2>&1 && break; sleep 0.1; done
echo "== 服务日志: $(head -n 1 "$WORK/inputd.log")"
echo "== 1. 基础查询"
contains "Version" "$(call Version)" 's "'
check "初始 Mode" "$(call Mode)" 's "unknown"'
check "无适配层 SetMode=false" "$(call SetMode s english)" 'b false'

echo "== 2. 适配层握手"
cat > "$WORK/adapter.py" <<'PY'
import os, socket, sys, time
sock_path, recv_path, ready_path = sys.argv[1], sys.argv[2], sys.argv[3]
s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
for _ in range(100):
    try:
        s.connect(sock_path); break
    except OSError:
        time.sleep(0.05)
else:
    sys.exit("connect failed")
s.sendall(b"HELLO\t111\tcn\n")
f = s.makefile("rwb", buffering=0)
first = f.readline().decode()
if first.strip() != "OK\tcn":
    sys.exit("bad handshake: " + first)
open(ready_path, "w").write("ready\n")
while True:
    line = f.readline()
    if not line:
        break
    line = line.decode().strip()
    if line.startswith("SET_MODE\t"):
        wire = line.split("\t", 1)[1]
        with open(recv_path, "a") as fp:
            fp.write(wire + "\n")
        s.sendall(("OK\t" + wire + "\n").encode())
PY
python3 "$WORK/adapter.py" "$RSTYPE_INPUTD_SOCK" "$WORK/adapter-received.txt" "$WORK/adapter-ready" &
ADAPTER_PID=$!
for _ in $(seq 1 50); do [ -f "$WORK/adapter-ready" ] && break; sleep 0.05; done
[ -f "$WORK/adapter-ready" ] || { echo "  ✗ 适配层未就绪"; fail=$((fail+1)); }
sleep 0.1
check "适配层上线后 Mode" "$(call Mode)" 's "chinese"'

echo "== 3. 模式下发"
check "SetMode english -> true" "$(call SetMode s english)" 'b true'
for _ in $(seq 1 30); do grep -qx "en" "$WORK/adapter-received.txt" 2>/dev/null && break; sleep 0.05; done
contains "适配层收到 SET_MODE en" "$(cat "$WORK/adapter-received.txt" 2>/dev/null)" "en"
check "Mode=english" "$(call Mode)" 's "english"'
check "SetMode 中文别名 -> true" "$(call SetMode s 中文)" 'b true'
for _ in $(seq 1 30); do grep -qx "cn" "$WORK/adapter-received.txt" 2>/dev/null && break; sleep 0.05; done
contains "适配层收到 SET_MODE cn" "$(cat "$WORK/adapter-received.txt" 2>/dev/null)" "cn"
check "Mode=chinese" "$(call Mode)" 's "chinese"'
contains "Status 含客户端数" "$(call Status)" 'clients=1'

echo "== 4. 非法参数"
ERR="$(call SetMode s klingon 2>&1)"; RC=$?
if [ "$RC" -ne 0 ]; then echo "  ✓ 非法模式返回错误"; else echo "  ✗ 非法模式应失败"; fail=$((fail+1)); fi
contains "错误说明 unsupported mode" "$ERR" "unsupported mode"

echo "== 5. 适配层断开"
kill "$ADAPTER_PID" 2>/dev/null; wait "$ADAPTER_PID" 2>/dev/null; ADAPTER_PID=""
for _ in $(seq 1 50); do [ "$(call Status | grep -o 'clients=[0-9]*')" = "clients=0" ] && break; sleep 0.05; done
contains "Status 客户端归零" "$(call Status)" "clients=0"
check "断开后 SetMode=false" "$(call SetMode s english)" 'b false'

echo "== 结果: $([ "$fail" -eq 0 ] && echo 全部通过 || echo "失败 $fail 项") =="
exit "$fail"
