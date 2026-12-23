#!/usr/bin/env bash
# v0.3 A 轨：N-04 性能与资源门禁（回归守护）。
# 覆盖：隔离 bench 的词库加载/首次联想/整串长句 P50/单键 P50/P99、rstype-cli 引擎峰值 RSS、
#       常驻服务（fcitx5 插件/clipboardd/inputd）VmRSS。
# 说明：发布门禁仍使用 scripts/phase-r-gate.sh --bench 的严格阈值（整串 P50≤150ms、单键 P50≤7.2ms、
#       P99≤20ms）；本脚本以较宽的回归阈值防止明显劣化，避免桌面负载波动造成误报。
# 用法: scripts/v03-perf-memory-test.sh（退出码 0 表示通过）
set -uo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT" || exit 1
export PATH="$HOME/.cargo/bin:$PATH"
CLI="$ROOT/target/release/rstype-cli"
SETTINGS_PY="/usr/bin/python3"
[ -x "$SETTINGS_PY" ] || SETTINGS_PY="python3"

if [ ! -x "$CLI" ]; then
    cargo build --release -p rstype-cli >/dev/null 2>&1 || true
fi
if [ ! -x "$CLI" ]; then
    echo "FAIL: 缺少 rstype-cli 发布构建"
    exit 1
fi
if [ ! -s "$ROOT/data/lexicon.bin" ]; then
    echo "SKIP: 缺少 data/lexicon.bin（先运行 scripts/install-dev.sh 或 fetch/build 词库）"
    exit 0
fi
GLYPH="$ROOT/data/glyph.bin"
[ -s "$GLYPH" ] || GLYPH="$ROOT/.cache/glyph.bin"

TMP="$(mktemp -d /tmp/rstype-v03-perf-XXXXXX)"
trap 'rm -rf "$TMP"' EXIT
fail=0

# 1) 隔离 bench（默认配置、隔离用户目录、带字库，与发布门禁口径一致）
env XDG_CONFIG_HOME="$TMP/cfg" XDG_DATA_HOME="$TMP/data" RSTYPE_GLYPH="$GLYPH" \
    "$CLI" --lexicon "$ROOT/data/lexicon.bin" --config /dev/null bench 10 > "$TMP/bench.txt" 2>&1
bench_rc=$?
if [ "$bench_rc" -ne 0 ]; then
    echo "FAIL: rstype-cli bench 执行失败"
    tail -5 "$TMP/bench.txt"
    exit 1
fi
if $SETTINGS_PY - "$TMP/bench.txt" <<'PY'
import re, sys
text = open(sys.argv[1], encoding="utf-8").read()
def grab(pat, label):
    m = re.search(pat, text)
    if not m:
        raise SystemExit(f"FAIL: bench 输出缺少 {label}")
    return float(m.group(1))
load = grab(r"词库加载:\s*([0-9.]+)\s*ms", "词库加载")
assoc = grab(r"首次联想[^:]*:\s*([0-9.]+)\s*ms", "首次联想")
long_m = re.search(r"整串按键.*?P50=([0-9.]+)ms", text)
key_m = re.search(r"单键.*?P50=([0-9.]+)ms.*?P99=([0-9.]+)ms", text)
if not long_m or not key_m:
    raise SystemExit("FAIL: bench 输出缺少延迟统计")
long_p50, key_p50, key_p99 = float(long_m.group(1)), float(key_m.group(1)), float(key_m.group(2))
limits = [
    ("词库加载 ms", load, 50.0),
    ("首次联想 ms", assoc, 100.0),
    ("整串长句 P50 ms", long_p50, 200.0),
    ("单键 P50 ms", key_p50, 8.5),
    ("单键 P99 ms", key_p99, 25.0),
]
bad = False
for name, val, lim in limits:
    st = "OK" if val <= lim else "FAIL"
    print(f"  {st}: {name} = {val:.2f}（回归上限 {lim:.2f}）")
    if val > lim:
        bad = True
raise SystemExit(1 if bad else 0)
PY
then
    echo "OK: 延迟与词库加载在回归阈值内"
else
    echo "FAIL: 性能回归阈值超标"
    fail=1
fi

# 2) 引擎进程峰值 RSS（rstype-cli bench 全程 maxrss）
rss_out=$($SETTINGS_PY - "$CLI" "$ROOT/data/lexicon.bin" "$GLYPH" "$TMP" <<'PY'
import os, resource, subprocess, sys
cli, lex, glyph, tmp = sys.argv[1:5]
env = os.environ.copy()
env.update({
    "XDG_CONFIG_HOME": os.path.join(tmp, "cfg2"),
    "XDG_DATA_HOME": os.path.join(tmp, "data2"),
    "RSTYPE_GLYPH": glyph,
})
subprocess.run([cli, "--lexicon", lex, "--config", "/dev/null", "bench", "10"],
               stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, env=env, check=True)
print(resource.getrusage(resource.RUSAGE_CHILDREN).ru_maxrss)
PY
)
if [ -z "$rss_out" ] || ! [ "$rss_out" -gt 0 ] 2>/dev/null; then
    echo "FAIL: 无法读取引擎峰值 RSS"
    fail=1
else
    if [ "$rss_out" -le 204800 ]; then
        echo "OK: 引擎峰值 RSS = ${rss_out} kB（$(awk -v k="$rss_out" 'BEGIN{printf "%.1f", k/1024}') MB，上限 200 MB）"
    else
        echo "FAIL: 引擎峰值 RSS 超过 200 MB（${rss_out} kB）"
        fail=1
    fi
fi

# 3) 常驻服务内存（隔离 Xvfb + 私有会话总线）
for b in "$HOME/.local/bin/fcitx5" "$HOME/.local/bin/rstype-clipboardd" "$HOME/.local/bin/rstype-inputd"; do
    if [ ! -x "$b" ]; then
        echo "SKIP: 缺少 $b，跳过常驻内存测量"
        echo "== v03 性能/内存测试结果: $([ $fail -eq 0 ] && echo PASS || echo FAIL) =="
        [ $fail -eq 0 ] || exit 1
        exit 0
    fi
done
mem_out="$(bash "$ROOT/scripts/measure-memory.sh" 2>&1)"
if [ $? -eq 0 ]; then
    f_rss=$(printf '%s' "$mem_out" | sed -n 's/^fcitx5_rss_kb=\([0-9]*\).*/\1/p')
    c_rss=$(printf '%s' "$mem_out" | sed -n 's/^clipboardd_rss_kb=\([0-9]*\).*/\1/p')
    i_rss=$(printf '%s' "$mem_out" | sed -n 's/^inputd_rss_kb=\([0-9]*\).*/\1/p')
    if [ -z "$f_rss" ] || [ -z "$c_rss" ] || [ -z "$i_rss" ]; then
        echo "FAIL: 常驻内存测量输出无法解析"
        fail=1
    else
        for item in "fcitx5_plugin:$f_rss:81920:80" "clipboardd:$c_rss:16384:16" "inputd:$i_rss:16384:16"; do
            name="${item%%:*}"; rest="${item#*:}"; kb="${rest%%:*}"; rest="${rest#*:}"; lim="${rest%%:*}"; mb="${rest#*:}"
            if [ "$kb" -le "$lim" ]; then
                echo "OK: 常驻内存 $name = ${kb} kB（上限 ${mb} MB）"
            else
                echo "FAIL: 常驻内存 $name 超过 ${mb} MB（${kb} kB）"
                fail=1
            fi
        done
    fi
else
    echo "FAIL: measure-memory.sh 执行失败：$(printf '%s' "$mem_out" | tail -2)"
    fail=1
fi

echo "== v03 性能/内存测试结果: $([ $fail -eq 0 ] && echo PASS || echo FAIL) =="
[ $fail -eq 0 ] || exit 1
