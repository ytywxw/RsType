#!/usr/bin/env bash
# N-02 多发行版打包兼容性（离线检查）：
#   - scripts/package-deb.sh 依赖收集改为只统计包内 ELF 的直接 NEEDED（去掉构建机传递依赖），
#     随包内置旧 soname（libjson-c.so.4）并用 $ORIGIN RUNPATH 加载，跨发行版改名包加备选；
#   - scripts/deb-deps.py 自检与跨发行版映射回归（Ubuntu 22.04/24.04、Debian 12/13 官方索引
#     核对过的依赖清单）；
#   - 随包 libjson-c 许可/版权条目与维护脚本语法；
#   - 多发行版兼容说明文档存在。
# 用法: scripts/v03-multi-distro-pkg-test.sh（退出码 0 表示通过）
set -uo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT" || exit 1
pass=0
fail=0
ok()  { echo "OK: $1"; pass=$((pass + 1)); }
bad() { echo "FAIL: $1"; fail=$((fail + 1)); }

# 1) 语法
for f in scripts/package-deb.sh; do
    bash -n "$f" 2>/dev/null && ok "$f 语法" || bad "$f 语法错误"
done
for f in packaging/deb/postinst packaging/deb/prerm packaging/deb/postrm packaging/deb/rstype-fcitx5-autostart; do
    sh -n "$f" 2>/dev/null && ok "$f 语法" || bad "$f 语法错误"
done
if python3 -m py_compile scripts/deb-deps.py 2>/dev/null; then
    ok "scripts/deb-deps.py 语法"
else
    bad "scripts/deb-deps.py 语法错误"
fi

# 2) deb-deps.py 自检与跨发行版映射
if out="$(python3 scripts/deb-deps.py --self-test 2>&1)" && printf '%s' "$out" | grep -q "self-test ok"; then
    ok "deb-deps.py --self-test"
else
    bad "deb-deps.py --self-test 失败：$out"
fi
mapped="$(python3 scripts/deb-deps.py libc6 libjson-c4 libgdk-pixbuf2.0-0 libglib2.0-0 libuv1 2>&1)"
want="libc6, libgdk-pixbuf-2.0-0 | libgdk-pixbuf2.0-0, libglib2.0-0t64 | libglib2.0-0, libuv1t64 | libuv1, python3, python3-pyqt5"
if [ "$mapped" = "$want" ]; then
    ok "跨发行版备选映射与随包包名排除"
else
    bad "跨发行版映射异常：$mapped"
fi

# 3) 打包脚本静态检查
PD="$ROOT/scripts/package-deb.sh"
require() {
    if grep -qF -- "$2" "$1"; then ok "$3"; else bad "$3"; fi
}
require "$PD" "LC_ALL=C readelf -d" "依赖收集使用 readelf 直接 NEEDED"
require "$PD" "libjson-c.so.4" "打包脚本内置 libjson-c.so.4 处理"
require "$PD" "patchelf --set-rpath" "为随包库设置 RUNPATH"
require "$PD" '\$ORIGIN' "RUNPATH 仅使用 \$ORIGIN 相对路径"
require "$PD" "scripts/deb-deps.py" "调用跨发行版依赖整理脚本"
require "$PD" "command -v readelf" "打包前置检查 readelf"
# fcitx5 构建依赖在新发行版的包名备选
BF="$ROOT/scripts/build-fcitx5-dev.sh"
require "$BF" "libfreetype-dev" "构建脚本兼容 libfreetype-dev 新包名"
require "$BF" "libgdk-pixbuf-2.0-dev" "构建脚本兼容 libgdk-pixbuf-2.0-dev 新包名"

# 4) 许可与版权
for f in packaging/deb/licenses/libjson-c-Expat.txt; do
    [ -s "$f" ] && ok "许可全文 $f 存在" || bad "缺少许可全文 $f"
done
require "$ROOT/packaging/deb/licenses/README.md" "libjson-c-Expat.txt" "licenses/README 列出 json-c"
require "$ROOT/THIRD_PARTY_NOTICES.md" "json-c" "THIRD_PARTY_NOTICES 列出 json-c"
require "$ROOT/packaging/deb/copyright" "usr/lib/*/fcitx5/libjson-c.so.4" "copyright 覆盖随包 libjson-c"
require "$ROOT/packaging/deb/copyright" "licenses/libjson-c-Expat.txt" "copyright 指向 json-c 许可全文"

# 4b) VM-FIX-01/02/03/05/06/07/08/09 回归断言
require "$BF" "deb_runtime_alts" "构建脚本递归解析运行库依赖（VM-FIX-01）"
require "$BF" ".rstype-deps-v2" "构建脚本 sysroot 依赖版本标记"
require "$BF" "required_pc" "构建脚本校验开发包 .pc（防过渡空包，VM-FIX-02）"
require "$BF" "libxft-dev" "构建脚本包含 libxft-dev（VM-FIX-02）"
require "$BF" "libglib2.0-dev" "构建脚本包含 libglib2.0-dev（VM-FIX-02）"
require "$BF" "xorgproto|x11proto-dev" "构建脚本兼容 xorgproto/x11proto-dev（VM-FIX-02）"
require "$BF" "shared-mime-info" "构建脚本包含 shared-mime-info"
QT5="$ROOT/scripts/build-fcitx5-qt5.sh"
if [ -s "$QT5" ] && bash -n "$QT5" 2>/dev/null; then
    ok "scripts/build-fcitx5-qt5.sh 语法"
else
    bad "scripts/build-fcitx5-qt5.sh 缺失或语法错误"
fi
require "$QT5" 'FCITX5_QT_VERSION="5.1.12"' "fcitx5-qt 固定版本 5.1.12"
require "$QT5" 'FCITX5_QT_SHA256="1852a15635961a6b1d109f401fddf96d5cee0c8d45fe4ee73c585c6c53115c5a"' "fcitx5-qt 源码固定 SHA256"
require "$QT5" "BUILD_ONLY_PLUGIN=ON" "fcitx5-qt 仅构建 Qt5 插件"
require "$PD" "scripts/build-fcitx5-qt5.sh" "打包脚本调用 fcitx5-qt 构建（VM-FIX-03）"
require "$PD" "libfcitx5platforminputcontextplugin.so" "打包脚本安装 Qt5 platforminputcontext 插件"
require "$PD" "fcitx5-frontend-qt5" "control Conflicts/Provides 包含 fcitx5-frontend-qt5"
require "$PD" "scripts/build-data.sh" "打包脚本自动补齐数据（VM-FIX-05）"
DEBDATA="$ROOT/scripts/build-data.sh"
[ -s "$DEBDATA" ] && bash -n "$DEBDATA" 2>/dev/null && ok "scripts/build-data.sh 存在且语法正确" || bad "scripts/build-data.sh 缺失或语法错误"
IDEV="$ROOT/scripts/install-dev.sh"
require "$IDEV" "-p rstype-platform-x11" "install-dev 构建 platform-x11 probe（VM-FIX-06）"
require "$ROOT/scripts/fetch-lexicon.sh" "RIME_ICE_BASE" "fetch-lexicon 支持镜像覆盖（VM-FIX-07）"
require "$ROOT/scripts/fetch-glyph-data.sh" "INDEX_FILE" "fetch-glyph 索引先落盘再解析（VM-FIX-08）"
require "$ROOT/scripts/deb-deps.py" "SONAME_PACKAGES" "deb-deps 提供 soname 兜底映射（VM-FIX-09）"
require "$ROOT/scripts/deb-deps.py" "libxcb-ewmh.so.2" "deb-deps 映射 libxcb-ewmh.so.2"
GATE="$ROOT/scripts/phase-r-gate.sh"
require "$GATE" "baseline.json" "门禁绑定词库快照基线（VM-FIX-04）"
require "$GATE" "failures.txt" "门禁输出失败明细文件（VM-FIX-04）"
[ -s "$ROOT/tools/eval/baseline.json" ] && ok "tools/eval/baseline.json 存在" || bad "缺少 tools/eval/baseline.json"
for lf in packaging/deb/licenses/fcitx5-qt-BSD-3-Clause.txt; do
    [ -s "$ROOT/$lf" ] && ok "许可全文 $lf 存在" || bad "缺少许可全文 $lf"
done
require "$ROOT/packaging/deb/licenses/README.md" "fcitx5-qt-BSD-3-Clause.txt" "licenses/README 列出 fcitx5-qt"
require "$ROOT/THIRD_PARTY_NOTICES.md" "fcitx5-qt" "THIRD_PARTY_NOTICES 列出 fcitx5-qt"
require "$ROOT/packaging/deb/copyright" "libfcitx5platforminputcontextplugin.so" "copyright 覆盖 Qt5 插件"
require "$ROOT/packaging/deb/copyright" "licenses/fcitx5-qt-BSD-3-Clause.txt" "copyright 指向 fcitx5-qt 许可全文"
# 额外：Qt5 依赖备选映射可输出
qtmapped="$(python3 scripts/deb-deps.py libqt5core5a libqt5gui5 libqt5dbus5 libqt5widgets5 2>&1)"
if printf '%s' "$qtmapped" | grep -q "libqt5core5t64 | libqt5core5a" && \
   printf '%s' "$qtmapped" | grep -q "libqt5gui5t64 | libqt5gui5" && \
   printf '%s' "$qtmapped" | grep -q "libqt5widgets5t64 | libqt5widgets5"; then
    ok "Qt5 库跨发行版备选映射（t64/旧名）"
else
    bad "Qt5 库映射异常：$qtmapped"
fi

# 5) 多发行版兼容说明文档
DOC="docs/多发行版构建与安装.md"
if [ -s "$DOC" ]; then
    ok "多发行版构建与安装文档存在"
    require "$DOC" "Ubuntu 22.04" "文档含 Ubuntu 22.04"
    require "$DOC" "Debian 13" "文档含 Debian 13"
else
    bad "缺少多发行版构建与安装文档 $DOC"
fi

echo "== 多发行版打包兼容性：$pass 通过, $fail 失败 =="
[ "$fail" -eq 0 ]
