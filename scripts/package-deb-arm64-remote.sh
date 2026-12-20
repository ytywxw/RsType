#!/usr/bin/env bash
# 兼容入口：等价于 ./scripts/package-deb-remote.sh --arch arm64 "$@"。
# 机器信息经命令行临时提供，不写入仓库；通用选项见 scripts/package-deb-remote.sh --help。
set -euo pipefail
DIR="$(cd "$(dirname "$0")" && pwd)"
exec "$DIR/package-deb-remote.sh" --arch arm64 "$@"
