#!/usr/bin/env bash
# 将 RsType 正式版本发布到 GitHub Releases（仅发版时手动执行）。
#
# 发布内容（都在同一个 Release v<version> 下）：
#   - rstype_<version>_<arch>.deb   安装包（来自 dist/，由 scripts/package-deb.sh 生成）
#   - update-<arch>.json            自动更新清单（由 scripts/make-update-manifest.sh 生成；
#                                   客户端内置更新地址固定读取 releases/latest/download/update-<arch>.json）
#   - SHA256SUMS                    所有资产的校验和
#
# 前置条件：
#   1) 已在 main 分支且工作区干净（先 `git checkout main && git merge --no-ff develop`）；
#   2) 已执行 ./scripts/package-deb.sh 生成 dist/rstype_<version>_<arch>.deb；
#   3) 具备 GitHub 写权限凭据：环境变量 GITHUB_TOKEN，或 ~/.git-credentials 中 github.com 的 PAT
#      （git credential helper store）。
#
# 用法：
#   ./scripts/release.sh <version> [notes] [arch...]
#   ./scripts/release.sh 0.1.0 "首个公开版本" amd64
#   ./scripts/release.sh 0.1.0 "说明" amd64 arm64
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

REPO="${RSTYPE_REPO:-ytywxw/RsType}"
ARCHES=()
VER=""
NOTES=""
if [ $# -lt 1 ]; then
    echo "用法: $0 <version> [notes] [arch...]" >&2
    exit 2
fi
VER="${1#v}"
NOTES="${2:-}"
shift
if [ $# -gt 1 ]; then
    shift
    ARCHES=("$@")
elif [ $# -eq 1 ]; then
    if [[ "$1" =~ ^(amd64|arm64|all)$ ]]; then
        ARCHES=("$1")
        shift
    else
        shift
    fi
fi
if [ ${#ARCHES[@]} -eq 0 ]; then
    ARCHES=("$(dpkg --print-architecture 2>/dev/null || echo amd64)")
fi

log() { printf '==> %s\n' "$*"; }
die() { printf '错误: %s\n' "$*" >&2; exit 1; }

# 本机直连 github.com（默认代理环境变量会拦截，导致 502/超时）
unset http_proxy https_proxy all_proxy HTTP_PROXY HTTPS_PROXY ALL_PROXY

# ---------------------------------------------------------------------------
# 1) 分支与版本前置检查
# ---------------------------------------------------------------------------
branch="$(git rev-parse --abbrev-ref HEAD)"
[ "$branch" = "main" ] || die "发版必须在 main 分支执行（当前: $branch）；请先 git checkout main && git merge --no-ff develop"
[ -z "$(git status --porcelain)" ] || die "工作区不干净，请先提交/清理后再发版"
TAG="v$VER"
if git rev-parse -q --verify "refs/tags/$TAG" >/dev/null; then
    die "标签 $TAG 已存在"
fi

# ---------------------------------------------------------------------------
# 2) 安装包与更新清单
# ---------------------------------------------------------------------------
STAGE="$(mktemp -d)"
trap 'rm -rf "$STAGE"' EXIT
ASSETS=()
SUMS=()
for arch in "${ARCHES[@]}"; do
    deb="dist/rstype_${VER}_${arch}.deb"
    [ -f "$deb" ] || die "缺少安装包 $deb，请先执行 ./scripts/package-deb.sh"
    url="https://github.com/${REPO}/releases/download/${TAG}/rstype_${VER}_${arch}.deb"
    manifest="$STAGE/update-${arch}.json"
    OUT="$manifest" ./scripts/make-update-manifest.sh "$VER" "$deb" "$url" "$NOTES" "$arch"
    cp "$deb" "$STAGE/rstype_${VER}_${arch}.deb"
    ASSETS+=("$STAGE/rstype_${VER}_${arch}.deb" "$manifest")
    (cd "$STAGE" && sha256sum "rstype_${VER}_${arch}.deb" "update-${arch}.json" >> SHA256SUMS)
done
ASSETS+=("$STAGE/SHA256SUMS")

# ---------------------------------------------------------------------------
# 3) 凭据
# ---------------------------------------------------------------------------
TOKEN="${GITHUB_TOKEN:-}"
if [ -z "$TOKEN" ]; then
    TOKEN="$(printf 'protocol=https\nhost=github.com\n\n' | git credential fill 2>/dev/null | sed -n 's/^password=//p' || true)"
fi
[ -n "$TOKEN" ] || die "未找到 GitHub 凭据：请设置 GITHUB_TOKEN，或将 PAT 写入 ~/.git-credentials（https://<user>:<token>@github.com）"

# ---------------------------------------------------------------------------
# 4) 打标签并推送 main + tag
# ---------------------------------------------------------------------------
log "打标签 $TAG 并推送 main 到 origin"
git tag -a "$TAG" -m "RsType $TAG${NOTES:+ - $NOTES}"
GIT_TERMINAL_PROMPT=0 git push origin main
GIT_TERMINAL_PROMPT=0 git push origin "$TAG"

# ---------------------------------------------------------------------------
# 5) 创建 GitHub Release 并上传资产
# ---------------------------------------------------------------------------
CURL=(curl -fsSL --noproxy '*' -H "Authorization: Bearer $TOKEN" -H "Accept: application/vnd.github+json" -H "X-GitHub-Api-Version: 2022-11-28")
if [ -z "$NOTES" ]; then
    NOTES="RsType $TAG"
fi
payload="$(/usr/bin/python3 - "$TAG" "$TAG" "$NOTES" <<'PY'
import json, sys
tag, name, body = sys.argv[1:4]
print(json.dumps({"tag_name": tag, "name": name, "body": body, "draft": False, "prerelease": False}, ensure_ascii=False))
PY
)"
log "创建 Release $TAG"
resp="$("${CURL[@]}" -X POST "https://api.github.com/repos/${REPO}/releases" -d "$payload")" \
    || die "创建 Release 失败（检查 token 是否有 repo 写权限、标签是否已推送）"
upload_url="$(printf '%s' "$resp" | /usr/bin/python3 -c 'import json,sys; print(json.load(sys.stdin)["upload_url"].split("{")[0])')"

for asset in "${ASSETS[@]}"; do
    name="$(basename "$asset")"
    log "上传 $name ($(du -h "$asset" | cut -f1))"
    "${CURL[@]}" -X POST "${upload_url}?name=${name}" \
        -H "Content-Type: application/octet-stream" \
        --data-binary "@$asset" >/dev/null \
        || die "上传 $name 失败（可到 Releases 页面手动补传）"
done

log "发布完成: https://github.com/${REPO}/releases/tag/${TAG}"
log "自动更新清单地址: https://github.com/${REPO}/releases/latest/download/update-<arch>.json"
