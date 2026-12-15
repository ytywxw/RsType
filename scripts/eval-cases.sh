#!/usr/bin/env bash
# 排序质量回归评测：按 tools/eval/cases.tsv（期望文本<TAB>拼音）逐条输入，
# 统计首选命中数并列出未命中的候选，方便调参前后对比。
# 用法: scripts/eval-cases.sh [lexicon.bin]
set -uo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
CLI="$ROOT/target/release/rstype-cli"
LEX="${1:-$ROOT/data/lexicon.bin}"
if [ ! -x "$CLI" ]; then echo "请先 cargo build --release -p rstype-cli" >&2; exit 1; fi
if [ ! -s "$LEX" ]; then echo "找不到词库: $LEX" >&2; exit 1; fi
/usr/bin/python3 - "$CLI" "$LEX" "$ROOT/tools/eval/cases.tsv" <<'PY'
import re, subprocess, sys
cli, lex, tsv = sys.argv[1], sys.argv[2], sys.argv[3]
cases = [ln.rstrip('\n').split('\t') for ln in open(tsv, encoding='utf-8') if ln.strip()]
ok = 0
for zh, py in cases:
    out = subprocess.run([cli, '--lexicon', lex, 'type', py], capture_output=True, text=True).stdout
    cands = [m.group(1) for line in out.splitlines()
             if (m := re.match(r'.*?\d+\. \[[A-Z]\] (.+?)  \([-0-9.]+\)', line))]
    top = cands[0] if cands else ''
    # 期望文本可用 | 分隔多个可接受首选（孤立的同音词/简拼缩写存在多种合理展开时）
    accepted = zh.split('|')
    if top in accepted:
        ok += 1
    else:
        print(f"X {zh} [{py}] -> {' / '.join(cands[:3])}")
print(f"== {ok}/{len(cases)} 首选命中 ==")
PY
