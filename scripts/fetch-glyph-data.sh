#!/usr/bin/env bash
# 获取 u 模式字库（glyph.bin）的源数据并转换为纯文本 TSV/列表，输出到 .cache/glyph。
# 数据来源与许可（详情见 THIRD_PARTY_NOTICES.md）：
#   - 字表：通用规范汉字表 8105 字（togscc，MIT）
#   - 笔顺：chinese-character-strokes（ISC） + Conway Stroke Data（CC-BY-4.0 补齐）
#   - 拆字：hanzi_chaizi（Apache-2.0）
#   - 常用度：Conway ranking-simplified（公有领域）
# 数据不随仓库分发；可用 NPM_MIRROR / PIPI / JSDELIVR 环境变量覆盖镜像。
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
DEST="$ROOT/.cache/glyph"
NPM_MIRROR="${NPM_MIRROR:-https://registry.npmmirror.com}"
PIPI="${PIPI:-https://pypi.tuna.tsinghua.edu.cn}"
JSDELIVR="${JSDELIVR:-https://cdn.jsdelivr.net}"
mkdir -p "$DEST"

fetch() { # $1=url $2=dest
    local url="$1" out="$DEST/$2"
    if [ -s "$out" ]; then return 0; fi
    echo "下载: $2"
    if ! curl -fsSL --retry 3 -m 180 -o "$out.part" "$url"; then
        rm -f "$out.part"
        echo "下载失败: $url" >&2
        return 1
    fi
    mv "$out.part" "$out"
}

fetch "$NPM_MIRROR/togscc/-/togscc-1.3.1.tgz" togscc.tgz
fetch "$NPM_MIRROR/chinese-character-strokes/-/chinese-character-strokes-0.0.3.tgz" ccs.tgz
fetch "$JSDELIVR/gh/stroke-input/stroke-input-data@v1.30.0/codepoint-character-sequence.txt" conway.txt
fetch "$JSDELIVR/gh/stroke-input/stroke-input-data@v1.30.0/ranking-simplified.txt" ranking.txt
if [ ! -s "$DEST/hanzi_chaizi.whl" ]; then
    # 先落盘索引再解析：不能把 curl 管道与 python heredoc 混用（heredoc 会占用 stdin，
    # 管道读端消失导致 curl 报 Failed writing body / 解析为空，VM-FIX-08）。
    INDEX_URL="$PIPI/simple/hanzi-chaizi/"
    INDEX_FILE="$DEST/hanzi_chaizi.index.html"
    if ! curl -fsSL --connect-timeout 20 --retry 3 -m 180 -o "$INDEX_FILE.part" "$INDEX_URL"; then
        rm -f "$INDEX_FILE.part"
        echo "下载 hanzi-chaizi 索引失败: $INDEX_URL" >&2
        exit 1
    fi
    mv -f "$INDEX_FILE.part" "$INDEX_FILE"
    WHEEL_URL=$(python3 - "$INDEX_FILE" "$INDEX_URL" <<'PY'
import re, sys
from urllib.parse import urljoin
index_file, base = sys.argv[1], sys.argv[2]
html = open(index_file, encoding="utf-8", errors="ignore").read()
links = re.findall(r'href="([^"]*hanzi_chaizi-0\.4\.0[^"]*\.whl[^"]*)"', html)
print(urljoin(base, links[-1]) if links else "")
PY
)
    if [ -z "$WHEEL_URL" ]; then echo "无法解析 hanzi_chaizi wheel 地址（索引 $INDEX_FILE 无匹配链接）" >&2; exit 1; fi
    fetch "$WHEEL_URL" hanzi_chaizi.whl
fi

python3 - "$DEST" <<'PY'
import io, json, pathlib, pickle, re, sys, tarfile, zipfile
dest = pathlib.Path(sys.argv[1])

# 1) 官方 8105 字表
with tarfile.open(dest / "togscc.tgz") as tf:
    chars = json.loads(tf.extractfile("package/data/characters.json").read())
(dest / "official.txt").write_text("\n".join(chars) + "\n", encoding="utf-8")

# 2) 大陆笔顺（chinese-character-strokes）
with tarfile.open(dest / "ccs.tgz") as tf:
    js = tf.extractfile("package/笔顺数据.js").read().decode("utf-8")
m = re.search(r"Object\.freeze\((\{.*\})\)", js, re.S)
table = json.loads(re.sub(r",\s*\}", "}", m.group(1)))
with (dest / "strokes_ccs.tsv").open("w", encoding="utf-8") as f:
    for k, v in table.items():
        if len(k) == 1 and v and all(c in "12345" for c in v):
            f.write(f"{k}\t{v}\n")

# 3) Conway 五笔画序列（保留正则，由 rstype-dict 解析）
with (dest / "strokes_conway.tsv").open("w", encoding="utf-8") as f:
    for raw in (dest / "conway.txt").read_text(encoding="utf-8").splitlines():
        s = raw.strip()
        if not s or s.startswith("#"):
            continue
        parts = s.split("\t")
        if len(parts) != 3:
            continue
        ch = parts[1].rstrip("^*")
        if len(ch) == 1:
            f.write(f"{ch}\t{parts[2]}\n")

# 4) 拆字（hanzi_chaizi，受限 Unpickler）
with zipfile.ZipFile(dest / "hanzi_chaizi.whl") as zf:
    data = zf.read("hanzi_chaizi/data/data.pkl")
class SafeUnpickler(pickle.Unpickler):
    def find_class(self, module, name):
        raise RuntimeError("unexpected pickle object")
data_map = SafeUnpickler(io.BytesIO(data)).load()
with (dest / "chaizi.tsv").open("w", encoding="utf-8") as f:
    for ch, decomps in data_map.items():
        if not isinstance(ch, str) or len(ch) != 1 or not isinstance(decomps, list):
            continue
        for parts in decomps:
            if (
                isinstance(parts, list)
                and 2 <= len(parts) <= 4
                and all(isinstance(x, str) and len(x) == 1 for x in parts)
            ):
                f.write(ch + "\t" + "".join(parts) + "\n")
print(f"源数据就绪: {dest}（官方字表 {len(chars)} 字，大陆笔顺 {len(table)} 条）")
PY
