#!/usr/bin/env bash
# 生成 RsType 更新清单 update.json（扁平 JSON，供 rstype-config check-update 检查）。
# 用法: scripts/make-update-manifest.sh <version> <package-path> <download-url> [notes] [arch]
# 输出: 当前目录下 update.json（若给出 OUT 环境变量则写到该文件）
set -euo pipefail
if [ $# -lt 3 ]; then
    echo "用法: $0 <version> <package-path> <download-url> [notes] [arch]" >&2
    exit 2
fi
ver="${1#v}"
pkg="$2"
url="$3"
notes="${4:-}"
arch="${5:-amd64}"
if [ ! -f "$pkg" ]; then
    echo "安装包不存在: $pkg" >&2
    exit 1
fi
sha="$(sha256sum "$pkg" | awk '{print $1}')"
orig="${RS_TYPE_ORIG_VER:-$ver}"
published="$(date -u +%Y-%m-%dT%H:%M:%SZ)"
out="${OUT:-update.json}"
/usr/bin/python3 - "$out" "$ver" "$url" "$sha" "$notes" "$published" "$arch" <<'PY'
import json, sys
out, ver, url, sha, notes, published, arch = sys.argv[1:8]
data = {
    "version": ver,
    "url": url,
    "sha256": sha,
    "notes": notes,
    "published_at": published,
    "arch": arch,
    "channel": "stable",
}
with open(out, "w", encoding="utf-8") as f:
    json.dump(data, f, ensure_ascii=False, indent=2)
    f.write("\n")
print(f"已生成 {out}（version={ver}, sha256={sha}）")
PY
