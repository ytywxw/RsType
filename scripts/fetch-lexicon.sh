#!/usr/bin/env bash
# 下载 rime-ice（雾凇拼音）词库文件到 .cache/rime-ice（按需下载，支持断点重试）。
# 这些文件只用于本地构建 lexicon.bin，不随代码仓库分发。
# 可用 RIME_ICE_BASE（或 LEXICON_BASE）环境变量覆盖镜像/源地址（例如内网镜像或本地目录 URL）。
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
DEST="$ROOT/.cache/rime-ice"
BASE="${RIME_ICE_BASE:-${LEXICON_BASE:-https://cdn.jsdelivr.net/gh/iDvel/rime-ice@main}}"
FETCH_TIMEOUT="${RIME_ICE_TIMEOUT:-}"
mkdir -p "$DEST/cn_dicts" "$DEST/en_dicts"
fetch() {
    local rel="$1" timeout="${2:-180}"
    local out="$DEST/$rel"
    if [ -s "$out" ]; then echo "已存在: $rel"; return; fi
    echo "下载: $rel"
    curl -fsSL --connect-timeout 20 --retry 3 -m "${FETCH_TIMEOUT:-$timeout}" -o "$out" "$BASE/$rel" || { rm -f "$out"; echo "失败: ${rel}（可重跑本脚本，或设置 RIME_ICE_BASE 指向可用镜像）"; return 1; }
}
fetch "cn_dicts/8105.dict.yaml" 60
fetch "cn_dicts/base.dict.yaml" 300
fetch "cn_dicts/ext.dict.yaml" 300
fetch "cn_dicts/others.dict.yaml" 60
fetch "cn_dicts/41448.dict.yaml" 120
fetch "en_dicts/en.dict.yaml" 120
fetch "en_dicts/en_ext.dict.yaml" 60
# tencent 词库较大（约 17MB），下载不稳定，默认可选；需要时手动执行：
#   curl -sL -o .cache/rime-ice/cn_dicts/tencent.dict.yaml "$BASE/cn_dicts/tencent.dict.yaml"
echo "词库文件就绪: $DEST"
