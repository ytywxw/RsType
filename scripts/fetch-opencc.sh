#!/usr/bin/env bash
# 下载 OpenCC 源码数据（STCharacters.txt / STPhrases.txt，Apache-2.0）到 .cache/opencc，
# 供 `rstype-dict build-trad` 生成 data/trad.bin（繁体输出映射表）。
# 数据不随代码仓库分发；已存在则跳过。可用 OPENCC_URL 指定其他镜像或版本。
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
DEST="$ROOT/.cache/opencc"
URL="${OPENCC_URL:-https://mirrors.tuna.tsinghua.edu.cn/ubuntu/pool/universe/o/opencc/opencc_1.0.5%2Bgit20190530.orig.tar.gz}"
mkdir -p "$DEST"
if [ -s "$DEST/dictionary/STCharacters.txt" ] && [ -s "$DEST/dictionary/STPhrases.txt" ]; then
    echo "已存在: $DEST/dictionary"
    exit 0
fi
if [ ! -s "$DEST/opencc.tar.gz" ]; then
    echo "下载 OpenCC 源码数据: $URL"
    if ! curl -fsSL --retry 3 -m 180 -o "$DEST/opencc.tar.gz.part" "$URL"; then
        rm -f "$DEST/opencc.tar.gz.part"
        echo "下载失败，可设置 OPENCC_URL 后重试" >&2
        exit 1
    fi
    mv "$DEST/opencc.tar.gz.part" "$DEST/opencc.tar.gz"
fi
python3 - "$DEST/opencc.tar.gz" "$DEST" <<'PY'
import pathlib, sys, tarfile
tar_path, dest = sys.argv[1], pathlib.Path(sys.argv[2])
want = {
    "LICENSE": "LICENSE",
    "data/dictionary/STCharacters.txt": "dictionary/STCharacters.txt",
    "data/dictionary/STPhrases.txt": "dictionary/STPhrases.txt",
}
with tarfile.open(tar_path) as tf:
    for m in tf.getmembers():
        if not m.isfile():
            continue
        rel = m.name.split("/", 1)[1] if "/" in m.name else m.name
        if rel in want:
            target = dest / want[rel]
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_bytes(tf.extractfile(m).read())
            print(f"提取: {target.relative_to(dest)}")
PY
echo "OpenCC 数据就绪: $DEST/dictionary"
