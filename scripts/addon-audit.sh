#!/usr/bin/env bash
# RF-08 addon 瘦身审计：确认 addon/rstype.cpp 只保留 fcitx5 适配与薄桥接调用。
# 检查项：
#   1) 禁止残留的实现代码（X11/XTest/UKUI 窗口、剪贴板 X11 实现、标点/配对业务、更新检查、配置解析）；
#   2) 行数预算（防止业务回流；新增业务必须进 Rust core/服务/插件）；
#   3) 打印允许保留的适配/桥接符号清单供人工复核。
# 用法: scripts/addon-audit.sh
set -uo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
CPP="$ROOT/addon/rstype.cpp"
HDR="$ROOT/addon/rstype.h"
MAX_CPP="${RSTYPE_ADDON_MAX_CPP:-1600}"
MAX_HDR="${RSTYPE_ADDON_MAX_HDR:-160}"
fail=0

cpp_lines=$(wc -l < "$CPP")
hdr_lines=$(wc -l < "$HDR")
echo "== addon 行数: rstype.cpp=$cpp_lines (预算 <= $MAX_CPP), rstype.h=$hdr_lines (预算 <= $MAX_HDR)"
if [ "$cpp_lines" -gt "$MAX_CPP" ]; then
    echo "  ✗ rstype.cpp 超出预算（新增业务应进 Rust core/服务/插件，而非 addon）"
    fail=1
else
    echo "  ✓ rstype.cpp 行数在预算内"
fi
if [ "$hdr_lines" -gt "$MAX_HDR" ]; then
    echo "  ✗ rstype.h 超出预算"
    fail=1
else
    echo "  ✓ rstype.h 行数在预算内"
fi

# 禁止残留的实现级符号（注释已在源码中清理，直接对全文 grep）
PATTERNS=(
    # X11 / XTest / Xlib / 动态加载 X 库
    'XOpenDisplay|XTestFake|XInternAtom|XGetWindowProperty|XQueryTree|XDestroyWindow|XKeysymToKeycode|XkbKeycodeToKeysym|XNextEvent|XPending'
    'dlopen|dlsym|libX11|libXtst|#include <X11/'
    'isUkuiMenuWindow|findUkuiMenuWindow|clickUkuiMenuSearchBox|xTestFakeKeyEventFn|waitModifiersReleased'
    'x11KeyReady|sendSyntheticKey|scheduleSyntheticKey'
    # 剪贴板 X11/落盘实现
    'fetchX11Selection|readClipboardNative|saveClipboardImagePng|copyImageToClipboard|pasteClipboardShortcutAsync'
    'ClipboardContent|fnv1aHash|clipboardImageDir|gImageClipboardGen|INCR'
    # 标点/配对/全角业务
    'PunctMapping|kPunctMap|mapPunct|mapPunctHalf|isNumericPunct|continuesNumber|fullwidthChar'
    'commitPaired|trySkipClose|commitQuote|handlePairedBracket|commitPunct'
    'pendingClose|syntheticLeft|syntheticRight|lastWasDigit'
    # 更新检查
    'startBackgroundUpdateCheck|check-update|rstype-update|RSTYPE_NO_UPDATE_CHECK'
    # 配置解析 / 平台适配层直连
    'busctl|rstype\.conf|parse_bool|Config::load|classicui|UseDarkTheme|fcitx5/conf|std::ifstream|std::ofstream|fopen\(|getline\('
    # v0.2 业务不得进入 addon：繁简输出 / 自动空格 / 标点选词 / 分音节 / 光标模式
    'OpenCC|opencc|Traditional|traditional|简繁|繁简|繁化|AutoSpace|autoSpace|自动空格'
    'SemicolonSelect|semicolonSelect|CursorMoveMode|cursorMoveMode|SyllableSeparator|syllableSeparator|分音节'
    # v0.2 方案引擎 / 码表 / u 模式数据与逻辑
    'shuangpin|Shuangpin|双拼|wubi|Wubi|五笔|scheme|Scheme|glyph|Glyph|笔顺|拆字|uMode|UMode'
    # v0.2 输入法环境切换与数据文件读取
    'env-snapshot|envSnapshot|im-config|use-system|use-rstype|\.bin|\.json|/usr/share/rstype'
)
echo "== 禁止残留实现审计"
for pat in "${PATTERNS[@]}"; do
    hits=$(grep -nE -- "$pat" "$CPP" "$HDR" || true)
    if [ -n "$hits" ]; then
        echo "  ✗ 命中禁止模式 /$pat/:"
        echo "$hits" | sed 's/^/      /'
        fail=1
    else
        echo "  ✓ 无 /$pat/"
    fi
done

echo "== 允许保留的适配层/薄桥接符号（人工复核）"
for sym in \
    'isUkuiMenuProgram' 'punctCode' 'statsKeyCode' 'displayCandidateText' 'clipboardImageLabel' \
    'clipboarddRequest' 'clipboarddTrySpawn' 'syncClipboardFromService' 'currentClipboardKey' \
    'InputdBridge' 'inputdBridgeStart' 'inputdBridgeReportMode' 'applyAction' 'applyPunctActions' \
    'updateUI' 'class RsTypeEngine' 'class RsTypeCandidateList' 'class RsTypeCandidateWord' \
    'AddonFactory' 'reloadConfig' 'syncStatusAction' 'RsTypeEngineFactory' 'envSwitchSpawn'; do
    if grep -qE -- "$sym" "$CPP" "$HDR"; then
        echo "  · $sym"
    fi
done

# fcitx5 适配层必须仍存在的骨架符号
REQUIRED=(
    'class RsTypeEngine : public InputMethodEngine'
    'public AddonFactory'
    'FCITX_ADDON_FACTORY_V2'
    'void keyEvent('
    'void reloadConfig()'
    'void updateUI(InputContext'
    'RSTYPE_ACTION_COMMIT'
)
for sym in "${REQUIRED[@]}"; do
    if ! grep -qF -- "$sym" "$CPP"; then
        echo "  ✗ 缺少适配层骨架符号: $sym"
        fail=1
    fi
done
echo "== 适配层骨架符号检查完成"

if [ "$fail" = 0 ]; then
    echo "== addon 审计通过 =="
else
    echo "== addon 审计失败 =="
fi
exit "$fail"
