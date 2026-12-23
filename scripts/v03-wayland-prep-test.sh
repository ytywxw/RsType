#!/usr/bin/env bash
# N-01（B 轨）代码侧准备验证：
#   1) 会话启动器在使用系统 fcitx5 时自动设置 FCITX_ADDON_DIRS（用户级插件目录并入），
#      内置 fcitx5 分支保持不设置；/usr 只读场景仅写用户级目录。
#   2) 无 X11/DISPLAY 时的降级：平台辅助层探针返回 0、剪贴板服务可启动且 READ 返回
#      「X11 不可用」、历史列表接口仍可用。
#   3) doctor 在 Wayland 会话环境输出提示；v11-verify.sh 只读自检可运行。
# 用法: scripts/v03-wayland-prep-test.sh（退出码 0 表示通过）
set -uo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT" || exit 1
WORK="$ROOT/.cache/v03-wayland-prep"
python3 -c "import shutil; shutil.rmtree('$WORK', ignore_errors=True)"
mkdir -p "$WORK" || exit 1
pass=0
fail=0
ok()  { echo "OK: $1"; pass=$((pass + 1)); }
bad() { echo "FAIL: $1"; fail=$((fail + 1)); }

MA="$(gcc -dumpmachine 2>/dev/null || true)"
[ -n "$MA" ] || MA="$(uname -m)-linux-gnu"

# ---- 1) 会话启动器：FCITX_ADDON_DIRS ----
STARTUP="$ROOT/packaging/deb/rstype-fcitx5-autostart"
if sh -n "$STARTUP" 2>/dev/null; then
    ok "rstype-session-start 语法"
else
    bad "rstype-session-start 语法错误"
fi
grep -q "FCITX_ADDON_DIRS" "$STARTUP" && ok "启动器包含系统 fcitx5 的 FCITX_ADDON_DIRS 处理" \
    || bad "启动器缺少 FCITX_ADDON_DIRS 处理"

mkdir -p "$WORK/bin" "$WORK/run" "$WORK/home/.local/lib/$MA/fcitx5" \
         "$WORK/cfg" "$WORK/data" "$WORK/state"
: > "$WORK/home/.local/lib/$MA/fcitx5/librstype.so"
cat > "$WORK/bin/pkill" <<'SH'
#!/bin/sh
exit 0
SH
cat > "$WORK/bin/pgrep" <<'SH'
#!/bin/sh
exit 1
SH
cat > "$WORK/bin/sleep" <<'SH'
#!/bin/sh
exit 0
SH
chmod +x "$WORK/bin/pkill" "$WORK/bin/pgrep" "$WORK/bin/sleep"
cat > "$WORK/fake-fcitx5" <<'SH'
#!/bin/sh
printf 'FCITX_ADDON_DIRS=%s\n' "${FCITX_ADDON_DIRS:-__unset__}"
exit 0
SH
chmod +x "$WORK/fake-fcitx5"
cp "$STARTUP" "$WORK/run/rstype-session-start"
chmod +x "$WORK/run/rstype-session-start"

out="$(env -i \
    HOME="$WORK/home" PATH="$WORK/bin:/usr/local/bin:/usr/bin:/bin" \
    XDG_CONFIG_HOME="$WORK/cfg" XDG_DATA_HOME="$WORK/data" XDG_STATE_HOME="$WORK/state" \
    RSTYPE_FCITX5_BIN="$WORK/fake-fcitx5" RSTYPE_CONFIG_BIN=/bin/true \
    RSTYPE_SKIP_WIZARD=1 RSTYPE_KEEP_FCITX4=1 \
    sh "$WORK/run/rstype-session-start" 2>&1)" || true
want="FCITX_ADDON_DIRS=$WORK/home/.local/lib/$MA/fcitx5"
if printf '%s\n' "$out" | grep -qF "$want"; then
    ok "系统 fcitx5 分支设置 FCITX_ADDON_DIRS 含用户级插件目录"
else
    bad "系统 fcitx5 分支 FCITX_ADDON_DIRS 未包含用户级插件目录：$(printf '%s' "$out" | tail -2)"
fi

# 内置 fcitx5 分支：不设置 FCITX_ADDON_DIRS（保持原有行为）
mkdir -p "$WORK/bundle"
cp "$STARTUP" "$WORK/bundle/rstype-session-start"
cat > "$WORK/bundle/fcitx5" <<'SH'
#!/bin/sh
printf 'FCITX_ADDON_DIRS=%s\n' "${FCITX_ADDON_DIRS:-__unset__}"
exit 0
SH
chmod +x "$WORK/bundle/rstype-session-start" "$WORK/bundle/fcitx5"
out2="$(env -i \
    HOME="$WORK/home" PATH="$WORK/bin:/usr/local/bin:/usr/bin:/bin" \
    XDG_CONFIG_HOME="$WORK/cfg" XDG_DATA_HOME="$WORK/data" XDG_STATE_HOME="$WORK/state" \
    RSTYPE_CONFIG_BIN=/bin/true RSTYPE_SKIP_WIZARD=1 RSTYPE_KEEP_FCITX4=1 \
    sh "$WORK/bundle/rstype-session-start" 2>&1)" || true
if printf '%s\n' "$out2" | grep -qF "FCITX_ADDON_DIRS=__unset__"; then
    ok "内置 fcitx5 分支保持不设置 FCITX_ADDON_DIRS"
else
    bad "内置 fcitx5 分支不应设置 FCITX_ADDON_DIRS：$(printf '%s' "$out2" | tail -2)"
fi

# ---- 2) 无 X11/DISPLAY 降级 ----
PROBE="$ROOT/target/release/rstype-platform-x11-probe"
if [ -x "$PROBE" ]; then
    r="$(env -u DISPLAY "$PROBE" ready 2>/dev/null || true)"
    [ "$r" = "0" ] && ok "无 DISPLAY 时平台探针 ready=0（调用方退回 forwardKey）" \
        || bad "无 DISPLAY 时平台探针 ready 期望 0，实际 '$r'"
    r="$(env -u DISPLAY "$PROBE" click-ukui 2>/dev/null || true)"
    [ "$r" = "0" ] && ok "无 DISPLAY 时 ukui 点击辅助返回 0（不崩溃）" \
        || bad "无 DISPLAY 时 click-ukui 期望 0，实际 '$r'"
else
    bad "缺少 $PROBE（先构建 workspace）"
fi

CLIP="$ROOT/target/release/rstype-clipboardd"
if [ -x "$CLIP" ]; then
    mkdir -p "$WORK/clip/cfg" "$WORK/clip/cache" "$WORK/clip/data" "$WORK/clip/state"
    clip_env() {
        env -u DISPLAY \
            XDG_CONFIG_HOME="$WORK/clip/cfg" XDG_CACHE_HOME="$WORK/clip/cache" \
            XDG_DATA_HOME="$WORK/clip/data" XDG_STATE_HOME="$WORK/clip/state" \
            RSTYPE_CLIPBOARDD_SOCK="$WORK/clip/clipboardd.sock" \
            RSTYPE_CLIPBOARD_HISTORY="$WORK/clip/clipboard.tsv" "$@"
    }
    clip_env "$CLIP" serve > "$WORK/clip/serve.log" 2>&1 &
    CPID=$!
    for _i in $(seq 1 40); do
        clip_env "$CLIP" status >/dev/null 2>&1 && break
        sleep 0.1
    done
    st="$(clip_env "$CLIP" status 2>&1 || true)"
    if printf '%s' "$st" | grep -q "running=true"; then
        ok "无 DISPLAY 时剪贴板服务可启动"
    else
        bad "无 DISPLAY 时剪贴板服务未启动：$(printf '%s' "$st" | head -2)"
    fi
    read_err="$(clip_env "$CLIP" read 2>&1 >/dev/null || true)"
    read_rc=0
    clip_env "$CLIP" read >/dev/null 2>&1 || read_rc=$?
    if [ "$read_rc" -ne 0 ] && printf '%s' "$read_err" | grep -q "X11"; then
        ok "无 DISPLAY 时剪贴板 READ 明确报错（X11 不可用/无法连接 X11 显示）"
    else
        bad "无 DISPLAY 时剪贴板 READ 降级异常：rc=$read_rc err='$read_err'"
    fi
    if clip_env "$CLIP" list >/dev/null 2>&1; then
        ok "无 DISPLAY 时剪贴板历史列表接口仍可用"
    else
        bad "无 DISPLAY 时剪贴板 list 失败"
    fi
    clip_env "$CLIP" stop >/dev/null 2>&1 || true
    kill "$CPID" 2>/dev/null || true
    wait "$CPID" 2>/dev/null || true
else
    bad "缺少 $CLIP（先构建 workspace）"
fi

# ---- 3) doctor Wayland 提示与 v11-verify ----
DOCTOR="$ROOT/target/release/rstype-config"
if [ -x "$DOCTOR" ]; then
    mkdir -p "$WORK/dr/cfg" "$WORK/dr/data" "$WORK/dr/cache"
    dout="$(env -u DISPLAY XDG_SESSION_TYPE=wayland WAYLAND_DISPLAY=wayland-0 \
        XDG_CONFIG_HOME="$WORK/dr/cfg" XDG_DATA_HOME="$WORK/dr/data" XDG_CACHE_HOME="$WORK/dr/cache" \
        "$DOCTOR" doctor 2>&1 || true)"
    if printf '%s' "$dout" | grep -q "fcitx5 Wayland 前端" && \
       printf '%s' "$dout" | grep -q "XWayland"; then
        ok "doctor 在 Wayland 会话提示候选窗/按键与 XWayland 依赖说明"
    else
        bad "doctor 缺少 Wayland 会话提示"
    fi
else
    bad "缺少 $DOCTOR（先构建 workspace）"
fi

if [ -x "$ROOT/scripts/v11-verify.sh" ] || [ -f "$ROOT/scripts/v11-verify.sh" ]; then
    mkdir -p "$WORK/pre/cfg" "$WORK/pre/data" "$WORK/pre/cache"
    vout="$(env -u DISPLAY XDG_SESSION_TYPE=wayland WAYLAND_DISPLAY=wayland-0 \
        XDG_CONFIG_HOME="$WORK/pre/cfg" XDG_DATA_HOME="$WORK/pre/data" XDG_CACHE_HOME="$WORK/pre/cache" \
        bash "$ROOT/scripts/v11-verify.sh" 2>&1)"
    vrc=$?
    if [ "$vrc" -eq 0 ] && printf '%s' "$vout" | grep -q "前置检查完成"; then
        ok "v11-verify 在模拟 Wayland 环境只读自检完成"
    else
        bad "v11-verify 自检异常（rc=$vrc）：$(printf '%s' "$vout" | tail -4 | tr '\n' ' ')"
    fi
    xout="$(env -u DISPLAY XDG_SESSION_TYPE=x11 \
        XDG_CONFIG_HOME="$WORK/pre/cfg" XDG_DATA_HOME="$WORK/pre/data" XDG_CACHE_HOME="$WORK/pre/cache" \
        bash "$ROOT/scripts/v11-verify.sh" 2>&1 || true)"
    if printf '%s' "$xout" | grep -q "不是 Wayland 会话"; then
        ok "v11-verify 在非 Wayland 会话明确提示仅做环境自检"
    else
        bad "v11-verify 非 Wayland 提示缺失"
    fi
else
    bad "缺少 scripts/v11-verify.sh"
fi

echo "== Wayland 代码侧准备：$pass 通过, $fail 失败 =="
[ "$fail" -eq 0 ]
