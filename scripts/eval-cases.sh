#!/usr/bin/env bash
# 排序质量回归评测：按 tools/eval/cases.tsv（期望文本<TAB>拼音）逐条输入，
# 统计首选命中数并列出未命中的候选，方便调参前后对比。
# 隔离运行：使用空的 XDG 配置/数据目录（默认配置、无用户词库/常用语），
# 保证结果不受当前用户的打字学习与设置影响，可重复对比。
# 用法: scripts/eval-cases.sh [lexicon.bin] [cases.tsv]
set -uo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
CLI="$ROOT/target/release/rstype-cli"
LEX="${1:-$ROOT/data/lexicon.bin}"
CASES="${2:-$ROOT/tools/eval/cases.tsv}"
if [ ! -x "$CLI" ]; then echo "请先 cargo build --release -p rstype-cli" >&2; exit 1; fi
if [ ! -s "$LEX" ]; then echo "找不到词库: $LEX" >&2; exit 1; fi
ISO="$ROOT/.cache/eval-isolated"
python3 - "$ISO" <<'PY'
import os, shutil, sys
iso = sys.argv[1]
shutil.rmtree(iso, ignore_errors=True)
for d in ("config", "data", "cache"):
    os.makedirs(os.path.join(iso, d), exist_ok=True)
PY
GLYPH="$ROOT/data/glyph.bin"
[ -s "$GLYPH" ] || GLYPH="$ROOT/.cache/glyph.bin"
env XDG_CONFIG_HOME="$ISO/config" XDG_DATA_HOME="$ISO/data" XDG_CACHE_HOME="$ISO/cache" \
    RSTYPE_USER_MODEL="$ISO/data/user.tsv" RSTYPE_PHRASES="$ISO/data/phrases.tsv" \
    RSTYPE_GLYPH="$GLYPH" \
    "$CLI" --lexicon "$LEX" --config /dev/null eval "$CASES"
rc=$?
python3 - "$ISO" <<'PY'
import shutil, sys
shutil.rmtree(sys.argv[1], ignore_errors=True)
PY
exit $rc
