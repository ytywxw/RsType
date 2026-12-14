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

if [ -d "$DEST/novels" ] && ls "$DEST"/novels/*.txt >/dev/null 2>&1; then
    cat "$DEST"/novels/*.txt > "$DEST/corpus_novels.txt"
fi
: > "$DEST/corpus_all.txt"
for f in "$DEST/corpus_wiki.txt" "$DEST/corpus_novels.txt"; do
    [ -s "$f" ] && cat "$f" >> "$DEST/corpus_all.txt"
done
echo "语料就绪: $DEST/corpus_all.txt ($(du -h "$DEST/corpus_all.txt" | cut -f1))"
