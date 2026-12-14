#!/usr/bin/env bash
# 获取用于训练词二元语法（bigram）的中文语料样本到 .cache/corpus。
# 语料本身不随仓库分发，只在本地构建 lexicon.bin 时用于统计词对频率。
#
# 默认下载公开的简体中文维基百科摘要素材（0xDing/wikipedia-cn-20230720-filtered，
# CC-BY-SA-3.0）的前若干 MB；时间有限时 curl 可能被截断，脚本会自动截取到
# 最后一个完整 JSON 对象并抽出正文。
# 如果 .cache/corpus/novels/*.txt 存在（现代小说文本，自行放入），也会一并合并，
# 让口语/对话类的词对（吧/了/吗 等）统计更贴近日常输入。
set -uo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
DEST="$ROOT/.cache/corpus"
mkdir -p "$DEST"
PART="$DEST/wiki_cn_part.json"
WIKI_URL="https://hf-mirror.com/datasets/0xDing/wikipedia-cn-20230720-filtered/resolve/main/wikipedia-cn-20230720-filtered.json"

if [ ! -s "$PART" ] || [ "$(stat -c%s "$PART" 2>/dev/null || echo 0)" -lt 1000000 ]; then
    echo "下载维基语料样本（最多约 12MB，超时后自动截取已下载部分）..."
    curl -sL --noproxy '*' -m 110 -r 0-12000000 -o "$PART" "$WIKI_URL" || true
fi
echo "已下载: $(du -h "$PART" 2>/dev/null | cut -f1)"

/usr/bin/python3 - "$PART" "$DEST/corpus_wiki.txt" <<'PY'
import json, sys
src, out = sys.argv[1], sys.argv[2]
raw = open(src, encoding="utf-8", errors="ignore").read()
idx = raw.rfind("\n  }")
if idx < 0:
    print("语料片段为空或格式异常"); sys.exit(1)
try:
    data = json.loads(raw[: idx + 4] + "\n]")
except Exception as e:
    print("解析语料失败:", e); sys.exit(1)
text = "\n".join(x.get("completion", "") for x in data)
open(out, "w", encoding="utf-8").write(text)
print(f"wiki 语料: {len(data)} 篇，{len(text)} 字符")
PY

# 可选：现代中文指令/对话语料（OysterCoreAI/SFT-General-Simplified.Chinese-10K，CC-BY-SA-4.0）
SFT="$DEST/sft_full.jsonl.gz"
if [ ! -s "$SFT" ] || [ "$(stat -c%s "$SFT" 2>/dev/null || echo 0)" -lt 20000000 ]; then
    echo "下载 SFT 中文语料（约 24MB，可选）..."
    curl -sL --noproxy '*' -m 200 -o "$SFT" \
        "https://hf-mirror.com/datasets/OysterCoreAI/SFT-General-Simplified.Chinese-10K/resolve/main/data/train.jsonl.gz" || true
fi
if [ -s "$SFT" ]; then
    /usr/bin/python3 - "$SFT" "$DEST/corpus_sft.txt" <<'PY'
import gzip, json, sys
src, out = sys.argv[1], sys.argv[2]
texts = []
try:
    with gzip.open(src, "rt", encoding="utf-8", errors="ignore") as f:
        for ln in f:
            try:
                o = json.loads(ln)
            except Exception:
                continue
            for m in o.get("messages", []):
                c = m.get("content", "")
                if isinstance(c, str):
                    texts.append(c)
except Exception as e:
    print("SFT 语料解析失败:", e)
txt = "\n".join(texts)
open(out, "w", encoding="utf-8").write(txt)
print(f"SFT 语料: {len(txt)} 字符")
PY
fi

if [ -d "$DEST/novels" ] && ls "$DEST"/novels/*.txt >/dev/null 2>&1; then
    cat "$DEST"/novels/*.txt > "$DEST/corpus_novels.txt"
fi

# 口语对话语料：LCCC（清华大学 COAI 实验室，微博多轮对话，CC-BY / 研究用途）。
# 只取 base_train 压缩流的前 ~64MB（约 4200 万字的口语对话），解压时允许尾部截断。
LCCC_DIR="$DEST/lccc"
LCCC_GZ="$LCCC_DIR/base_part.gz"
LCCC_TXT="$DEST/corpus_lccc.txt"
mkdir -p "$LCCC_DIR"
if [ ! -s "$LCCC_TXT" ] || [ "$(stat -c%s "$LCCC_TXT" 2>/dev/null || echo 0)" -lt 5000000 ]; then
    if [ ! -s "$LCCC_GZ" ] || [ "$(stat -c%s "$LCCC_GZ" 2>/dev/null || echo 0)" -lt 60000000 ]; then
        echo "下载 LCCC 口语对话语料（前 64MB，约 4200 万字）..."
        curl -sL --noproxy '*' -m 280 -r 0-67108863 -o "$LCCC_GZ" \
            "https://hf-mirror.com/datasets/silver/lccc/resolve/main/lccc_base_train.jsonl.gz" || true
    fi
    if [ -s "$LCCC_GZ" ]; then
        /usr/bin/python3 - "$LCCC_GZ" "$LCCC_TXT" <<'PY'
import sys, zlib, json
src, out = sys.argv[1], sys.argv[2]
d = zlib.decompressobj(16 + zlib.MAX_WBITS)
raw = bytearray()
with open(src, "rb") as f:
    while True:
        chunk = f.read(1 << 20)
        if not chunk:
            break
        try:
            raw += d.decompress(chunk)
        except zlib.error:
            break  # 截断的 gzip 流：保留已解压部分
text = raw.decode("utf-8", "ignore")
lines = text.splitlines()
if lines and not text.endswith("\n"):
    lines = lines[:-1]
kept = chars = 0
with open(out, "w", encoding="utf-8") as w:
    for line in lines:
        try:
            turns = json.loads(line)
        except Exception:
            continue
        if not isinstance(turns, list):
            continue
        for t in turns:
            if not isinstance(t, str):
                continue
            s = t.replace(" ", "").strip()
            if s:
                w.write(s + "\n")
                kept += 1
                chars += len(s)
print(f"LCCC 口语语料: {kept} 句，{chars} 字符")
PY
    fi
fi

: > "$DEST/corpus_all.txt"
for f in "$DEST/corpus_wiki.txt" "$DEST/corpus_novels.txt" "$DEST/corpus_sft.txt" "$DEST/corpus_lccc.txt"; do
    [ -s "$f" ] && cat "$f" >> "$DEST/corpus_all.txt"
done
echo "语料就绪: $DEST/corpus_all.txt ($(du -h "$DEST/corpus_all.txt" | cut -f1))"
