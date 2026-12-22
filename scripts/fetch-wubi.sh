#!/usr/bin/env bash
# 下载开源五笔码表到 .cache：
#   - rime-wubi（LGPL-3.0）wubi86.dict.yaml → .cache/wubi/（五笔 86 方案）
#   - Lxsbw/wubi98（LGPL-3.0）wubi98.dict.yaml → .cache/wubi98/（五笔 98 方案）
# 供 `rstype-dict build-wubi` 生成 data/schemes/wubi86.scheme / wubi98.scheme。
# 数据不随代码仓库分发；已存在则跳过。可用 WUBI_BASE / WUBI98_BASE 指定镜像或固定版本。
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
WUBI86_DEST="$ROOT/.cache/wubi"
WUBI98_DEST="$ROOT/.cache/wubi98"
BASE="${WUBI_BASE:-https://cdn.jsdelivr.net/gh/rime/rime-wubi@master}"
BASE98="${WUBI98_BASE:-https://cdn.jsdelivr.net/gh/Lxsbw/wubi98@master}"

fetch() { # $1=url $2=out
    local url="$1" out="$2"
    if [ -s "$out" ]; then echo "已存在: $out"; return; fi
    echo "下载五笔码表: $url"
    if ! curl -fsSL --retry 3 --max-time 180 -o "$out.part" "$url"; then
        rm -f "$out.part"
        echo "下载失败: $url（可设置 WUBI_BASE / WUBI98_BASE 后重试）" >&2
        exit 1
    fi
    mv "$out.part" "$out"
}

mkdir -p "$WUBI86_DEST" "$WUBI98_DEST"
fetch "$BASE/LICENSE" "$WUBI86_DEST/LICENSE"
fetch "$BASE/wubi86.dict.yaml" "$WUBI86_DEST/wubi86.dict.yaml"
fetch "$BASE98/LICENSE" "$WUBI98_DEST/LICENSE"
fetch "$BASE98/wubi98.dict.yaml" "$WUBI98_DEST/wubi98.dict.yaml"
echo "五笔 86 / 98 码表就绪: $WUBI86_DEST, $WUBI98_DEST"
