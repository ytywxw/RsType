#!/usr/bin/env bash
# 生成 RsType 更新清单（扁平 JSON，供 rstype-config check-update 检查）。
# 发布到 GitHub Releases 时随 Release 上传为 update-<arch>.json（如 update-amd64.json），
# 客户端内置更新地址即 releases/latest/download/update-<arch>.json。
# 用法: scripts/make-update-manifest.sh <version> <package-path> <download-url> [notes] [arch] [distro]
# arch 省略时自动用 dpkg --print-architecture 识别（amd64/arm64）
# distro 可选（如 kylin / ubuntu / debian；省略或 all/any 为通用清单，写入 JSON 的 distro 字段）
# 输出: 默认 update-<arch>.json（给出 distro 时为 update-<distro>-<arch>.json；OUT 环境变量可覆盖）
set -euo pipefail
if [ $# -lt 3 ]; then
    echo "用法: $0 <version> <package-path> <download-url> [notes] [arch] [distro]" >&2
    exit 2
fi
ver="${1#v}"
pkg="$2"
url="$3"
notes="${4:-}"
arch="${5:-$(dpkg --print-architecture 2>/dev/null || echo amd64)}"
distro="${6:-}"
distro="$(printf '%s' "$distro" | tr '[:upper:]' '[:lower:]')"
if [ ! -f "$pkg" ]; then
    echo "安装包不存在: $pkg" >&2
    exit 1
fi
sha="$(sha256sum "$pkg" | awk '{print $1}')"
orig="${RS_TYPE_ORIG_VER:-$ver}"
published="$(date -u +%Y-%m-%dT%H:%M:%SZ)"
if [ -n "$distro" ] && [ "$distro" != "all" ] && [ "$distro" != "any" ]; then
    out="${OUT:-update-${distro}-${arch}.json}"
else
    out="${OUT:-update-${arch}.json}"
fi
/usr/bin/python3 - "$out" "$ver" "$url" "$sha" "$notes" "$published" "$arch" "$distro" <<'PY'
import json, sys
out, ver, url, sha, notes, published, arch, distro = sys.argv[1:9]
data = {
    "version": ver,
    "url": url,
    "sha256": sha,
    "notes": notes,
    "published_at": published,
    "arch": arch,
    "distro": distro,
    "channel": "stable",
}
with open(out, "w", encoding="utf-8") as f:
    json.dump(data, f, ensure_ascii=False, indent=2)
    f.write("\n")
print(f"已生成 {out}（version={ver}, sha256={sha}）")
PY
