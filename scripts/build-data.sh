#!/usr/bin/env bash
# 构建 RsType 运行所需数据文件（幂等；已存在则跳过）：
#   data/lexicon.bin、data/trad.bin、data/glyph.bin、data/schemes/*.scheme、
#   data/lexicon.bin.topwords。
# 供 scripts/install-dev.sh 与 scripts/package-deb.sh 共用，使打包不再依赖
# 「先运行 install-dev.sh」的隐式顺序（VM-FIX-05）。
# 前置：已 cargo build --release -p rstype-dict -p rstype-cli。
# 环境变量：RSTYPE_SKIP_CORPUS=1 跳过现场拉取可选语料（可复现构建/离线环境）。
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"
DICT="$ROOT/target/release/rstype-dict"
CLI="$ROOT/target/release/rstype-cli"
[ -x "$DICT" ] || { echo "错误: 缺少 ${DICT}（请先 cargo build --release -p rstype-dict）" >&2; exit 1; }

# --- 词库快照 lexicon.bin ---
if [ ! -f "$ROOT/data/lexicon.bin" ]; then
    if [ ! -f "$ROOT/.cache/rime-ice/cn_dicts/base.dict.yaml" ]; then
        "$ROOT/scripts/fetch-lexicon.sh"
    fi
    CORPUS_ARGS=()
    if [ "${RSTYPE_SKIP_CORPUS:-0}" != "1" ]; then
        if [ ! -s "$ROOT/.cache/corpus/corpus_all.txt" ]; then
            "$ROOT/scripts/fetch-corpus.sh" || true
        fi
        if [ -s "$ROOT/.cache/corpus/corpus_all.txt" ]; then
            CORPUS_ARGS=(--corpus "$ROOT/.cache/corpus/corpus_all.txt")
        fi
    fi
    if [ -s "$ROOT/data/lexicon-overrides.tsv" ]; then
        CORPUS_ARGS+=(--overrides "$ROOT/data/lexicon-overrides.tsv")
    fi
    if [ -f "$ROOT/.cache/rime-ice/cn_dicts/tencent.dict.yaml" ]; then
        if [ ! -s "$ROOT/.cache/tencent.dict.yaml" ]; then
            python3 "$ROOT/scripts/annotate-tencent.py" || true
        fi
        if [ -s "$ROOT/.cache/tencent.dict.yaml" ]; then
            CORPUS_ARGS+=(--tencent-dict "$ROOT/.cache/tencent.dict.yaml")
        fi
    fi
    echo "==> 构建词库快照"
    "$DICT" build --rime-dir "$ROOT/.cache/rime-ice" --out "$ROOT/data/lexicon.bin" "${CORPUS_ARGS[@]}"
fi

# --- 繁体输出映射表 trad.bin（OpenCC 简→繁，Apache-2.0） ---
if [ ! -f "$ROOT/data/trad.bin" ]; then
    "$ROOT/scripts/fetch-opencc.sh"
    "$DICT" build-trad --dict-dir "$ROOT/.cache/opencc/dictionary" --out "$ROOT/data/trad.bin"
fi

# --- u 模式字库 glyph.bin（笔画/拆字/常用度） ---
if [ ! -f "$ROOT/data/glyph.bin" ]; then
    "$ROOT/scripts/fetch-glyph-data.sh"
    "$DICT" build-glyph --data-dir "$ROOT/.cache/glyph" --out "$ROOT/data/glyph.bin"
fi

# --- 输入方案数据（R-32 双拼等；由 data/schemes/*.txt 构建为带校验的 .scheme） ---
mkdir -p "$ROOT/data/schemes"
if ! ls "$ROOT"/data/schemes/*.scheme >/dev/null 2>&1; then
    "$DICT" build-scheme --dir "$ROOT/data/schemes" --out "$ROOT/data/schemes"
fi

# --- 五笔码表（WP-08；缺数据时自动获取 rime-wubi / wubi98 并构建五笔 86 / 98） ---
if [ ! -f "$ROOT/data/schemes/wubi86.scheme" ] || [ ! -f "$ROOT/data/schemes/wubi98.scheme" ]; then
    "$ROOT/scripts/fetch-wubi.sh"
    if [ ! -f "$ROOT/data/schemes/wubi86.scheme" ]; then
        "$DICT" build-wubi \
            --dict "$ROOT/.cache/wubi/wubi86.dict.yaml" --id wubi86 --name 五笔86 \
            --out "$ROOT/data/schemes/wubi86.scheme"
    fi
    if [ ! -f "$ROOT/data/schemes/wubi98.scheme" ]; then
        "$DICT" build-wubi \
            --dict "$ROOT/.cache/wubi98/wubi98.dict.yaml" --id wubi98 --name 五笔98 \
            --out "$ROOT/data/schemes/wubi98.scheme"
    fi
fi

# --- 联想 top_words 旁路缓存（避免首次上屏后按键卡 100ms+） ---
if [ ! -f "$ROOT/data/lexicon.bin.topwords" ] && [ -x "$CLI" ]; then
    "$CLI" --lexicon "$ROOT/data/lexicon.bin" top-words >/dev/null || true
fi
echo "数据文件就绪：$ROOT/data"
