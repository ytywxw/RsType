#!/usr/bin/env bash
# WP-10 扩展测试：R-84 输入法环境快照与仅用户级一键切换。
# 覆盖：系统基准探测（实机 fcitx4 + 模拟系统 fcitx5 / ibus / 无框架）、
#       用户快照 0600 且仅配置与路径可审计、切换循环「接管→切回原输入法→再接管」、
#       用户级 autostart override 与恢复、环境变量恢复、原配置无损、
#       第二用户独立、无图形会话仅改配置、基准缺失降级、无 pkexec/sudo、
#       会话启动器按模式决定是否接管、rstype-config env CLI（含 toggle）与设置窗口入口、
#       托盘菜单动作（rstype-env-toggle）注册静态校验。
# 用法: scripts/v02-env-switch-test.sh（退出码 0 表示通过）
set -uo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT" || exit 1
export PATH="$HOME/.cargo/bin:$PATH"
pass=0
fail=0

run_group() {
    local label="$1" pkg="$2" filter="$3"
    if cargo test --release -p "$pkg" "$filter" -- --nocapture > "$ROOT/.cache/v02env-unit-$pass.log" 2>&1; then
        local n
        n=$(grep -o 'test result: ok\. [0-9]* passed' "$ROOT/.cache/v02env-unit-$pass.log" | grep -o '[0-9]*' | head -1)
        if [ "${n:-0}" -gt 0 ]; then
            echo "OK: $label（${n} 个用例）"
            pass=$((pass + 1))
        else
            echo "FAIL: $label（过滤后 0 个用例）"
            tail -10 "$ROOT/.cache/v02env-unit-$pass.log"
            fail=$((fail + 1))
        fi
    else
        echo "FAIL: $label"
        tail -25 "$ROOT/.cache/v02env-unit-$pass.log"
        fail=$((fail + 1))
    fi
    rm -f "$ROOT/.cache/v02env-unit-$pass.log"
}

run_group "R-84 环境基准/快照 JSON/字段审计（rstype-config 单测）" rstype-config "env_switch"

CONFIG_BIN="$ROOT/target/release/rstype-config"
if [ ! -x "$CONFIG_BIN" ]; then
    cargo build --release -p rstype-config >/dev/null 2>&1 || true
fi
TMP="$(mktemp -d /tmp/rstype-wp10-XXXXXX)"
trap 'rm -rf "$TMP"' EXIT

if [ ! -x "$CONFIG_BIN" ]; then
    echo "FAIL: 缺少 rstype-config 构建产物"
    echo "== $pass 通过, $fail 失败 =="
    exit 1
fi

make_fake_bin() {
    local fb="$1"
    rm -rf "$fb"
    mkdir -p "$fb"
    for n in pkill pgrep rstype-clipboardd rstype-inputd rstype-session-start fcitx5 pkexec sudo; do
        printf '#!/bin/sh\necho "%s $*" >> "${FAKE_ENV_LOG:-/dev/null}"\n' "$n" > "$fb/$n"
        chmod +x "$fb/$n"
    done
    # pgrep 默认表示未找到目标进程（触发 ensure-services 启动）
    printf '#!/bin/sh\necho "pgrep $*" >> "${FAKE_ENV_LOG:-/dev/null}"\nexit 1\n' > "$fb/pgrep"
    chmod +x "$fb/pgrep"
}

make_sysroot() {
    local sr="$1" fw="$2"
    rm -rf "$sr"
    mkdir -p "$sr/etc/xdg/autostart" "$sr/etc/X11/xinit/xinput.d" "$sr/etc/default" "$sr/usr/bin"
    printf 'IM_CONFIG_DEFAULT_MODE=auto\nIM_CONFIG_PREFERRED_RULE="zh_CN,%s"\n' "$fw" > "$sr/etc/default/im-config"
    case "$fw" in
        fcitx4)
            cat > "$sr/etc/xdg/autostart/fcitx-autostart.desktop" <<'EOF'
[Desktop Entry]
Type=Application
Name=Fcitx
Exec=fcitx-autostart
NoDisplay=true
EOF
            cat > "$sr/etc/X11/xinit/xinput.d/zh_CN" <<'EOF'
XIM=fcitx
XIM_PROGRAM=/usr/bin/fcitx
GTK_IM_MODULE=fcitx
QT_IM_MODULE=fcitx
EOF
            cat > "$sr/usr/bin/fcitx-autostart" <<'EOF'
#!/bin/sh
echo "fcitx-autostart $*" >> "${FAKE_ENV_LOG:-/dev/null}"
EOF
            chmod +x "$sr/usr/bin/fcitx-autostart"
            ;;
        fcitx5)
            cat > "$sr/etc/xdg/autostart/org.fcitx.Fcitx5.desktop" <<'EOF'
[Desktop Entry]
Type=Application
Name=Fcitx 5
Exec=fcitx5 -d
NoDisplay=true
EOF
            cat > "$sr/etc/X11/xinit/xinput.d/zh_CN" <<'EOF'
XIM=fcitx5
XIM_PROGRAM=/usr/bin/fcitx5
GTK_IM_MODULE=fcitx5
QT_IM_MODULE=fcitx5
EOF
            cat > "$sr/usr/bin/fcitx5" <<'EOF'
#!/bin/sh
echo "fcitx5 $*" >> "${FAKE_ENV_LOG:-/dev/null}"
EOF
            chmod +x "$sr/usr/bin/fcitx5"
            ;;
        ibus)
            cat > "$sr/etc/xdg/autostart/im-launch.desktop" <<'EOF'
[Desktop Entry]
Type=Application
Name=im-launch
Exec=im-launch true
NoDisplay=true
EOF
            cat > "$sr/etc/X11/xinit/xinput.d/zh_CN" <<'EOF'
XIM=ibus
GTK_IM_MODULE=ibus
QT_IM_MODULE=ibus
EOF
            cat > "$sr/usr/bin/ibus-daemon" <<'EOF'
#!/bin/sh
echo "ibus-daemon $*" >> "${FAKE_ENV_LOG:-/dev/null}"
EOF
            chmod +x "$sr/usr/bin/ibus-daemon"
            ;;
        none)
            rm -f "$sr/etc/default/im-config"
            ;;
    esac
}

setup_user() {
    local u="$1"
    mkdir -p "$u/home" "$u/cfg/autostart" "$u/cfg/fcitx5/conf" "$u/data"
    for n in fcitx5 clipboardd inputd update-check; do
        printf '[Desktop Entry]\nType=Application\nName=RsType %s\nExec=/bin/true\n' "$n" > "$u/cfg/autostart/rstype-$n.desktop"
    done
    # 原用户配置（用于验证原输入法配置/用户级 xinputrc 不被破坏，切回系统时原样恢复）
    printf '# original user xinputrc (do not lose)\nINPUT_METHOD=orig-user\n' > "$u/home/.xinputrc"
    printf '[Groups/0]\nName=Original\nDefaultIM=fcitx-keyboard\n' > "$u/cfg/fcitx5/profile"
    printf 'Theme=original-original\n' > "$u/cfg/fcitx5/conf/classicui.conf"
    cp "$u/home/.xinputrc" "$u/orig.xinputrc"
    cp "$u/cfg/fcitx5/profile" "$u/orig.profile"
    cp "$u/cfg/fcitx5/conf/classicui.conf" "$u/orig.classicui"
}

# 以隔离用户环境运行 rstype-config / 会话启动器
run_user() {
    local u="$1"
    shift
    env HOME="$u/home" \
        XDG_CONFIG_HOME="$u/cfg" \
        XDG_DATA_HOME="$u/data" \
        XDG_CACHE_HOME="$u/cache" \
        RSTYPE_ENV_SYSROOT="$u/sys" \
        RSTYPE_ENV_BASELINE="$u/baseline.json" \
        PATH="$u/bin:$PATH" \
        DISPLAY="${RSTYPE_TEST_DISPLAY-:99}" \
        RSTYPE_CLIPBOARDD_BIN="$u/bin/rstype-clipboardd" \
        RSTYPE_INPUTD_BIN="$u/bin/rstype-inputd" \
        RSTYPE_SESSION_START="$u/bin/rstype-session-start" \
        RSTYPE_FCITX5_BIN="$u/bin/fcitx5" \
        RSTYPE_CONFIG_BIN="$CONFIG_BIN" \
        RSTYPE_KEEP_FCITX4=1 \
        RSTYPE_SKIP_WIZARD=1 \
        FAKE_ENV_LOG="$u/log" \
        "$@"
}

rcfg() {
    local u="$1"
    shift
    run_user "$u" "$CONFIG_BIN" "$@"
}

# 校验快照字段与权限（python 审计）
check_snapshot() {
    local u="$1" fw="$2"
    /usr/bin/python3 - "$u" "$fw" <<'PY'
import json, os, pathlib, stat, sys
u = pathlib.Path(sys.argv[1])
fw = sys.argv[2]
snap_path = u / "cfg" / "rstype" / "env-snapshot.json"
st = snap_path.stat()
assert stat.S_IMODE(st.st_mode) == 0o600, oct(stat.S_IMODE(st.st_mode))
d = json.loads(snap_path.read_text(encoding="utf-8"))
expected_keys = {
    "version", "kind", "created_at", "updated_at", "baseline_path", "baseline_found",
    "baseline_error", "framework", "framework_bin", "autostart", "env", "im_config",
    "user_xinputrc", "user_xinputrc_existed", "fcitx5_profile_existed", "classicui_conf_existed",
}
assert set(d.keys()) == expected_keys, set(d.keys()) ^ expected_keys
assert d["version"] == 1 and d["kind"] == "user-snapshot"
assert d["baseline_found"] is True, d
assert d["framework"] == fw, (d["framework"], fw)
expect_bin = {
    "fcitx4": "/usr/bin/fcitx-autostart",
    "fcitx5": "/usr/bin/fcitx5",
    "ibus": "/usr/bin/ibus-daemon",
    "none": "",
}[fw]
assert d["framework_bin"] == expect_bin, d["framework_bin"]
expect_env = {
    "fcitx4": {"GTK_IM_MODULE": "fcitx", "QT_IM_MODULE": "fcitx", "XMODIFIERS": "@im=fcitx"},
    "fcitx5": {"GTK_IM_MODULE": "fcitx5", "QT_IM_MODULE": "fcitx5", "XMODIFIERS": "@im=fcitx"},
    "ibus": {"GTK_IM_MODULE": "ibus", "QT_IM_MODULE": "ibus", "XMODIFIERS": "@im=ibus"},
    "none": {},
}[fw]
for k in ["GTK_IM_MODULE", "QT_IM_MODULE", "XMODIFIERS", "SDL_IM_MODULE", "INPUT_METHOD"]:
    assert k in d["env"], k
for k, v in expect_env.items():
    assert d["env"][k] == v, (fw, k, d["env"][k], v)
assert d["env"]["INPUT_METHOD"] == "orig-user", d["env"]["INPUT_METHOD"]
assert d["env"]["SDL_IM_MODULE"] == "", d["env"]["SDL_IM_MODULE"]
if fw != "none":
    names = [e["name"] for e in d["autostart"]]
    assert any(e["scope"] == "system" and e["path"].startswith("/etc/xdg/autostart/") for e in d["autostart"]), d["autostart"]
    assert all(not n.startswith("rstype-") for n in names), names
else:
    assert d["autostart"] == [], d["autostart"]
assert d["im_config"]["xinput_zh_cn"] == "/etc/X11/xinit/xinput.d/zh_CN"
assert d["user_xinputrc_existed"] is True
assert d["fcitx5_profile_existed"] is True and d["classicui_conf_existed"] is True
# 快照仅配置与路径：不得出现输入内容/候选/按键序列字段
raw = snap_path.read_text(encoding="utf-8")
for bad in ["input_text", "candidates", "keystrokes", "app_name", "committed_text", "你好"]:
    assert bad not in raw, bad
print("snapshot-ok", fw)
PY
}

# 1) 四类框架循环测试（fcitx4 / 系统 fcitx5 / ibus / 无框架）
cycle_fail=0
for fw in fcitx4 fcitx5 ibus none; do
    u="$TMP/u-$fw"
    mkdir -p "$u"
    make_fake_bin "$u/bin"
    make_sysroot "$u/sys" "$fw"
    setup_user "$u"
    : > "$u/log"
    if ! env HOME="$u/home" XDG_CONFIG_HOME="$u/cfg" XDG_DATA_HOME="$u/data" \
        RSTYPE_ENV_SYSROOT="$u/sys" "$CONFIG_BIN" env baseline --out "$u/baseline.json" >/dev/null 2>&1; then
        echo "FAIL: [$fw] env baseline 失败"; cycle_fail=1; continue
    fi
    if ! rcfg "$u" env status --json > "$u/status.json" 2>"$u/err.log"; then
        echo "FAIL: [$fw] env status 失败: $(cat "$u/err.log")"; cycle_fail=1; continue
    fi
    if ! check_snapshot "$u" "$fw" >/dev/null 2>"$u/check.log"; then
        echo "FAIL: [$fw] 快照审计失败: $(cat "$u/check.log")"; cycle_fail=1; continue
    fi
    snap_before=$(sha256sum "$u/cfg/rstype/env-snapshot.json" | awk '{print $1}')

    # --- 切回系统输入法 ---
    : > "$u/log"
    if ! rcfg "$u" env use-system > "$u/use-system.out" 2>&1; then
        echo "FAIL: [$fw] env use-system 失败: $(head -3 "$u/use-system.out")"; cycle_fail=1; continue
    fi
    if ! grep -q "请重开" "$u/use-system.out" || ! grep -q "注销" "$u/use-system.out"; then
        echo "FAIL: [$fw] use-system 未提示重开应用/注销重登"; cycle_fail=1
    fi
    if [ "$(cat "$u/cfg/rstype/env-mode" 2>/dev/null)" != "system" ]; then
        echo "FAIL: [$fw] 模式文件不是 system"; cycle_fail=1
    fi
    for n in fcitx5 clipboardd inputd update-check; do
        if ! grep -q "Hidden=true" "$u/cfg/autostart/rstype-$n.desktop" 2>/dev/null || \
           ! grep -q "X-RsType-Managed=true" "$u/cfg/autostart/rstype-$n.desktop" 2>/dev/null; then
            echo "FAIL: [$fw] RsType 自启动未以用户级 override 停用: rstype-$n.desktop"; cycle_fail=1
        fi
    done
    if [ -f "$u/cfg/autostart/fcitx-autostart.desktop" ] && grep -q "X-RsType-Managed=true" "$u/cfg/autostart/fcitx-autostart.desktop"; then
        echo "FAIL: [$fw] 切回系统后原框架自启动仍被 RsType override 隐藏"; cycle_fail=1
    fi
    for pair in "home/.xinputrc:orig.xinputrc" "cfg/fcitx5/profile:orig.profile" "cfg/fcitx5/conf/classicui.conf:orig.classicui"; do
        got="${pair%%:*}"; want="${pair#*:}"
        if ! diff -u "$u/$want" "$u/$got" >/dev/null 2>&1; then
            echo "FAIL: [$fw] 切回系统后原配置未恢复: $got"; cycle_fail=1
        fi
    done
    if ! grep -q "mode=system" "$u/cfg/rstype/env-active.sh"; then
        echo "FAIL: [$fw] env-active.sh 未记录 system 模式"; cycle_fail=1
    fi
    if ! grep -q "export INPUT_METHOD='orig-user'" "$u/cfg/rstype/env-active.sh"; then
        echo "FAIL: [$fw] env-active.sh 未恢复用户原环境变量 INPUT_METHOD"; cycle_fail=1
    fi
    case "$fw" in
        fcitx4)
            grep -q "export GTK_IM_MODULE='fcitx'" "$u/cfg/rstype/env-active.sh" || { echo "FAIL: [fcitx4] env-active 缺 fcitx 环境"; cycle_fail=1; }
            grep -qE "^fcitx-autostart[[:space:]]*$" "$u/log" || { echo "FAIL: [fcitx4] 未拉起原 fcitx-autostart（log: $(tr '\n' '|' < "$u/log")）"; cycle_fail=1; }
            ;;
        fcitx5)
            grep -q "export GTK_IM_MODULE='fcitx5'" "$u/cfg/rstype/env-active.sh" || { echo "FAIL: [fcitx5] env-active 缺 fcitx5 环境"; cycle_fail=1; }
            grep -qx "fcitx5 -r -d" "$u/log" || { echo "FAIL: [fcitx5] 未拉起原系统 fcitx5"; cycle_fail=1; }
            ;;
        ibus)
            grep -q "export GTK_IM_MODULE='ibus'" "$u/cfg/rstype/env-active.sh" || { echo "FAIL: [ibus] env-active 缺 ibus 环境"; cycle_fail=1; }
            grep -qx "ibus-daemon -drx" "$u/log" || { echo "FAIL: [ibus] 未拉起原 ibus-daemon"; cycle_fail=1; }
            ;;
        none)
            if grep -q "export GTK_IM_MODULE" "$u/cfg/rstype/env-active.sh"; then
                echo "FAIL: [none] 无框架环境不应导出 GTK_IM_MODULE"; cycle_fail=1
            fi
            if grep -qE "^(fcitx-autostart|ibus-daemon|fcitx5 -r -d)" "$u/log"; then
                echo "FAIL: [none] 无框架环境不应拉起进程"; cycle_fail=1
            fi
            ;;
    esac
    for pat in "rstype-clipboardd stop" "pkill -x rstype-inputd" "pkill -x fcitx5"; do
        grep -qF "$pat" "$u/log" || { echo "FAIL: [$fw] 切回系统未停止 RsType 服务: $pat"; cycle_fail=1; }
    done
    if grep -qE "^(pkexec|sudo)" "$u/log"; then
        echo "FAIL: [$fw] 切换过程调用了 pkexec/sudo"; cycle_fail=1
    fi

    # --- 系统模式下的会话启动器：不接管，不启动 fcitx5 ---
    : > "$u/log"
    if ! run_user "$u" sh "$ROOT/packaging/deb/rstype-fcitx5-autostart" >/dev/null 2>&1; then
        echo "FAIL: [$fw] system 模式启动器返回非 0"; cycle_fail=1
    fi
    if grep -q "^fcitx5 -r -d" "$u/log"; then
        echo "FAIL: [$fw] system 模式启动器仍启动 fcitx5"; cycle_fail=1
    fi
    if [ "$(cat "$u/cfg/rstype/env-mode")" != "system" ]; then
        echo "FAIL: [$fw] system 模式启动器改动了模式文件"; cycle_fail=1
    fi

    # --- 再切回 RsType ---
    : > "$u/log"
    if ! rcfg "$u" env use-rstype > "$u/use-rstype.out" 2>&1; then
        echo "FAIL: [$fw] env use-rstype 失败: $(head -3 "$u/use-rstype.out")"; cycle_fail=1; continue
    fi
    if [ "$(cat "$u/cfg/rstype/env-mode" 2>/dev/null)" != "rstype" ]; then
        echo "FAIL: [$fw] 模式文件不是 rstype"; cycle_fail=1
    fi
    for n in fcitx5 clipboardd inputd update-check; do
        if grep -q "Hidden=true" "$u/cfg/autostart/rstype-$n.desktop" 2>/dev/null; then
            echo "FAIL: [$fw] 切回 RsType 后 RsType 自启动仍被隐藏: rstype-$n.desktop"; cycle_fail=1
        fi
        if ! grep -q "Exec=/bin/true" "$u/cfg/autostart/rstype-$n.desktop" 2>/dev/null; then
            echo "FAIL: [$fw] 切回 RsType 后原用户自启动文件未恢复: rstype-$n.desktop"; cycle_fail=1
        fi
    done
    if [ "$fw" != "none" ]; then
        orig_name="fcitx-autostart.desktop"
        [ "$fw" = "fcitx5" ] && orig_name="org.fcitx.Fcitx5.desktop"
        [ "$fw" = "ibus" ] && orig_name="im-launch.desktop"
        if ! grep -q "Hidden=true" "$u/cfg/autostart/$orig_name" 2>/dev/null || \
           ! grep -q "X-RsType-Managed=true" "$u/cfg/autostart/$orig_name" 2>/dev/null; then
            echo "FAIL: [$fw] 切回 RsType 后原框架自启动未停用: $orig_name"; cycle_fail=1
        fi
    fi
    if ! grep -q "mode=rstype" "$u/home/.xinputrc" || ! grep -q "export XMODIFIERS='@im=fcitx'" "$u/home/.xinputrc"; then
        echo "FAIL: [$fw] 切回 RsType 后 ~/.xinputrc 未写入 fcitx 环境"; cycle_fail=1
    fi
    if ! grep -q "mode=rstype" "$u/cfg/rstype/env-active.sh" || ! grep -q "export SDL_IM_MODULE='fcitx'" "$u/cfg/rstype/env-active.sh"; then
        echo "FAIL: [$fw] 切回 RsType 后 env-active.sh 未切到 fcitx 环境"; cycle_fail=1
    fi
    for pat in "rstype-session-start" "rstype-clipboardd serve" "rstype-inputd serve"; do
        grep -qF "$pat" "$u/log" || { echo "FAIL: [$fw] 切回 RsType 缺少动作: $pat"; cycle_fail=1; }
    done
    # 切回 RsType 不再由配置层预先杀掉旧框架（交给会话启动器预热+原子交接）
    if grep -qE "^pkill -x (fcitx|ibus-daemon|fcitx5)" "$u/log"; then
        echo "FAIL: [$fw] use-rstype 在会话启动前提前结束了旧输入法进程"; cycle_fail=1
    fi
    if grep -qE "^(pkexec|sudo)" "$u/log"; then
        echo "FAIL: [$fw] use-rstype 调用了 pkexec/sudo"; cycle_fail=1
    fi
    snap_after=$(sha256sum "$u/cfg/rstype/env-snapshot.json" | awk '{print $1}')
    if [ "$snap_before" != "$snap_after" ]; then
        echo "FAIL: [$fw] 切换循环不应改写同一用户快照"; cycle_fail=1
    fi

    # --- rstype 模式下的会话启动器：确保服务并启动内置 fcitx5 ---
    : > "$u/log"
    if ! run_user "$u" sh "$ROOT/packaging/deb/rstype-fcitx5-autostart" >/dev/null 2>&1; then
        echo "FAIL: [$fw] rstype 模式启动器返回非 0"; cycle_fail=1
    fi
    sleep 0.2
    grep -q "^fcitx5 -r -d" "$u/log" || { echo "FAIL: [$fw] rstype 模式启动器未启动 fcitx5"; cycle_fail=1; }
    grep -qF "rstype-clipboardd serve" "$u/log" || { echo "FAIL: [$fw] rstype 模式启动器未确保 clipboardd"; cycle_fail=1; }

    # --- 第二次切回系统：再次按快照恢复原配置并拉起原框架 ---
    : > "$u/log"
    if ! rcfg "$u" env use-system >/dev/null 2>&1; then
        echo "FAIL: [$fw] 第二次 use-system 失败"; cycle_fail=1
    fi
    for pair in "home/.xinputrc:orig.xinputrc" "cfg/fcitx5/profile:orig.profile" "cfg/fcitx5/conf/classicui.conf:orig.classicui"; do
        got="${pair%%:*}"; want="${pair#*:}"
        diff -u "$u/$want" "$u/$got" >/dev/null 2>&1 || { echo "FAIL: [$fw] 第二次切回系统原配置未恢复: $got"; cycle_fail=1; }
    done
    case "$fw" in
        fcitx4) grep -qE "^fcitx-autostart[[:space:]]*$" "$u/log" || { echo "FAIL: [fcitx4] 第二次未拉起原框架"; cycle_fail=1; } ;;
        fcitx5) grep -qx "fcitx5 -r -d" "$u/log" || { echo "FAIL: [fcitx5] 第二次未拉起原框架"; cycle_fail=1; } ;;
        ibus) grep -qx "ibus-daemon -drx" "$u/log" || { echo "FAIL: [ibus] 第二次未拉起原框架"; cycle_fail=1; } ;;
    esac

    # --- 重新探测/重置快照：保留当前模式（system），重建快照 0600 并重新应用 ---
    if ! rcfg "$u" env redetect > "$u/redetect.out" 2>&1; then
        echo "FAIL: [$fw] env redetect 失败: $(head -3 "$u/redetect.out")"; cycle_fail=1
    fi
    if ! grep -q "重新探测" "$u/redetect.out"; then
        echo "FAIL: [$fw] redetect 输出异常"; cycle_fail=1
    fi
    if [ "$(cat "$u/cfg/rstype/env-mode")" != "system" ]; then
        echo "FAIL: [$fw] redetect 不应改变当前模式"; cycle_fail=1
    fi
    if ! check_snapshot "$u" "$fw" >/dev/null 2>"$u/check2.log"; then
        echo "FAIL: [$fw] redetect 后快照审计失败: $(cat "$u/check2.log")"; cycle_fail=1
    fi
    if ! rcfg "$u" env use-rstype >/dev/null 2>&1; then
        echo "FAIL: [$fw] redetect 后切回 RsType 失败"; cycle_fail=1
    fi
done
if [ "$cycle_fail" = 0 ]; then
    echo "OK: 四类框架（fcitx4/系统 fcitx5/ibus/无框架）接管→切回→再接管循环、原配置无损、启动器按模式启停"
    pass=$((pass + 1))
else
    echo "FAIL: 四类框架环境切换循环存在失败"
    fail=$((fail + 1))
fi

# 2) 实机 fcitx4 系统基准探测（只读、不改 /etc）
real_fail=0
REAL_B="$TMP/real-baseline.json"
if [ -x /usr/bin/fcitx-autostart ] || [ -e /etc/xdg/autostart/fcitx-autostart.desktop ]; then
    before_hash=$(sha256sum /etc/xdg/autostart/fcitx-autostart.desktop 2>/dev/null | awk '{print $1}')
    : > "$TMP/real.log"
    if ! env -u RSTYPE_ENV_SYSROOT -u RSTYPE_ENV_BASELINE -u RSTYPE_ENV_IGNORE_SELF_FCITX5 \
        HOME="$TMP/real-home" XDG_CONFIG_HOME="$TMP/real-cfg" XDG_DATA_HOME="$TMP/real-data" \
        "$CONFIG_BIN" env baseline --out "$REAL_B" >"$TMP/real-baseline.out" 2>&1; then
        echo "FAIL: 实机 fcitx4 基准生成失败: $(head -3 "$TMP/real-baseline.out")"; real_fail=1
    else
        if ! /usr/bin/python3 - "$REAL_B" <<'PY'
import json, sys
d = json.load(open(sys.argv[1], encoding="utf-8"))
assert d["version"] == 1 and d["kind"] == "system-baseline"
assert d["framework"] == "fcitx4", d["framework"]
assert d["framework_bin"] == "/usr/bin/fcitx-autostart", d["framework_bin"]
names = {e["name"]: e for e in d["autostart"]}
assert "fcitx-autostart.desktop" in names, names
assert names["fcitx-autostart.desktop"]["path"] == "/etc/xdg/autostart/fcitx-autostart.desktop"
assert d["env"]["GTK_IM_MODULE"] == "fcitx"
assert d["env"]["QT_IM_MODULE"] == "fcitx"
assert d["env"]["XMODIFIERS"] == "@im=fcitx"
assert len(d["env"]) == 5, d["env"]
assert d["im_config"]["default_mode"], d["im_config"]
assert d["im_config"]["xinput_zh_cn"].endswith("xinput.d/zh_CN")
assert all(not n.startswith("rstype-") for n in names)
PY
        then
            echo "FAIL: 实机 fcitx4 基准字段审计失败"; real_fail=1
        fi
        # 基准只读保护：已存在时默认拒绝覆盖，--force 才覆盖
        if env -u RSTYPE_ENV_SYSROOT -u RSTYPE_ENV_BASELINE "$CONFIG_BIN" env baseline --out "$REAL_B" >/dev/null 2>&1; then
            echo "FAIL: 系统基准已存在时未拒绝覆盖（应只读保护）"; real_fail=1
        fi
        env -u RSTYPE_ENV_SYSROOT -u RSTYPE_ENV_BASELINE "$CONFIG_BIN" env baseline --out "$REAL_B" --force >/dev/null 2>&1 || {
            echo "FAIL: --force 重新生成系统基准失败"; real_fail=1; }
        after_hash=$(sha256sum /etc/xdg/autostart/fcitx-autostart.desktop 2>/dev/null | awk '{print $1}')
        if [ "$before_hash" != "$after_hash" ]; then
            echo "FAIL: 基准探测修改了系统全局自启动文件"; real_fail=1
        fi
        if [ -e "$TMP/real-home/.config/rstype/env-snapshot.json" ] || [ -e "$TMP/real-cfg/rstype/env-snapshot.json" ]; then
            echo "FAIL: 基准探测不应生成用户快照"; real_fail=1
        fi
    fi
fi
if [ "$real_fail" = 0 ]; then
    echo "OK: 实机 fcitx4 系统基准探测（只读、仅配置与路径、不改全局自启动）"
    pass=$((pass + 1))
else
    echo "FAIL: 实机 fcitx4 系统基准探测"
    fail=$((fail + 1))
fi

# 3) 第二用户独立 & 新用户首次登录默认进入 RsType
multi_fail=0
make_fake_bin "$TMP/mbinA"; make_fake_bin "$TMP/mbinB"
mk_multi_user() {
    local u="$1" fb="$2"
    mkdir -p "$u"
    cp -r "$TMP/u-fcitx4/sys" "$u/sys"
    cp "$TMP/u-fcitx4/baseline.json" "$u/baseline.json"
    ln -s "$fb" "$u/bin"
    setup_user "$u"
    : > "$u/log"
}
mk_multi_user "$TMP/uA" "$TMP/mbinA"
mk_multi_user "$TMP/uB" "$TMP/mbinB"
# 共享 fakebin 需要各自 log：把 fakebin 放进用户目录并写独立 log
for who in uA uB; do
    rm -f "$TMP/$who/bin"
    make_fake_bin "$TMP/$who/bin"
done
# 新用户 B 首次登录（全新 HOME，无模式文件、无快照）：默认 rstype，启动器接管并生成 0600 快照
if ! run_user "$TMP/uB" sh "$ROOT/packaging/deb/rstype-fcitx5-autostart" >/dev/null 2>&1; then
    echo "FAIL: 第二用户首次登录启动器失败"; multi_fail=1
fi
if [ "$(rcfg "$TMP/uB" env mode)" != "rstype" ]; then
    echo "FAIL: 第二用户默认模式不是 rstype"; multi_fail=1
fi
if ! check_snapshot "$TMP/uB" fcitx4 >/dev/null 2>"$TMP/uB/check.log"; then
    echo "FAIL: 第二用户首次登录快照审计失败: $(cat "$TMP/uB/check.log")"; multi_fail=1
fi
grep -q "^fcitx5 -r -d" "$TMP/uB/log" || { echo "FAIL: 第二用户首次登录未按系统默认进入 RsType"; multi_fail=1; }
# 用户 A 切到系统模式
rcfg "$TMP/uA" env ensure-snapshot >/dev/null 2>&1
rcfg "$TMP/uA" env use-system >/dev/null 2>&1 || { echo "FAIL: 用户 A 切系统失败"; multi_fail=1; }
# 用户 B 不受影响：仍 rstype，可独立切回系统
if [ "$(rcfg "$TMP/uB" env mode)" != "rstype" ]; then
    echo "FAIL: 用户 A 切换影响了用户 B 的模式"; multi_fail=1
fi
snapA=$(sha256sum "$TMP/uA/cfg/rstype/env-snapshot.json" | awk '{print $1}')
rcfg "$TMP/uB" env use-system >/dev/null 2>&1 || { echo "FAIL: 用户 B 切系统失败"; multi_fail=1; }
if [ "$(cat "$TMP/uB/cfg/rstype/env-mode")" != "system" ]; then
    echo "FAIL: 用户 B 未独立切到系统模式"; multi_fail=1
fi
if [ "$(cat "$TMP/uA/cfg/rstype/env-mode")" != "system" ]; then
    echo "FAIL: 用户 B 切换影响了用户 A 的模式"; multi_fail=1
fi
# 用户 B 再切回 RsType；用户 A 仍保持系统模式、快照与文件不受影响
rcfg "$TMP/uB" env use-rstype >/dev/null 2>&1 || { echo "FAIL: 用户 B 再切回 RsType 失败"; multi_fail=1; }
if [ "$(rcfg "$TMP/uA" env mode)" != "system" ]; then
    echo "FAIL: 用户 B 切回 RsType 影响了用户 A 的模式"; multi_fail=1
fi
if [ "$(sha256sum "$TMP/uA/cfg/rstype/env-snapshot.json" | awk '{print $1}')" != "$snapA" ]; then
    echo "FAIL: 用户 A 快照被用户 B 的操作改写"; multi_fail=1
fi
if ! diff -u "$TMP/uA/orig.xinputrc" "$TMP/uA/home/.xinputrc" >/dev/null 2>&1; then
    echo "FAIL: 用户 A 的 xinputrc 被跨用户修改"; multi_fail=1
fi
if [ ! -f "$TMP/uA/cfg/rstype/env-snapshot.json" ] || [ ! -f "$TMP/uB/cfg/rstype/env-snapshot.json" ]; then
    echo "FAIL: 两用户应各自拥有独立快照"; multi_fail=1
fi
if grep -qE "^(pkexec|sudo)" "$TMP/uA/log" "$TMP/uB/log"; then
    echo "FAIL: 多用户切换调用了 pkexec/sudo"; multi_fail=1
fi
if [ "$multi_fail" = 0 ]; then
    echo "OK: 第二用户首次登录默认进入 RsType 且各用户独立切换（互不影响、无 root/pkexec）"
    pass=$((pass + 1))
else
    echo "FAIL: 第二用户独立性校验失败"
    fail=$((fail + 1))
fi

# 4) 无图形会话：仅更新自启动与环境配置（不启停进程）
nox_fail=0
u="$TMP/uNX"
mkdir -p "$u"
make_fake_bin "$u/bin"; make_sysroot "$u/sys" fcitx4; setup_user "$u"
env HOME="$u/home" XDG_CONFIG_HOME="$u/cfg" XDG_DATA_HOME="$u/data" \
    RSTYPE_ENV_SYSROOT="$u/sys" "$CONFIG_BIN" env baseline --out "$u/baseline.json" >/dev/null 2>&1
rcfg "$u" env ensure-snapshot >/dev/null 2>&1
: > "$u/log"
if ! env -u DISPLAY -u WAYLAND_DISPLAY -u RSTYPE_ENV_FORCE_SESSION -u RSTYPE_ENV_FORCE_NO_SESSION \
    HOME="$u/home" XDG_CONFIG_HOME="$u/cfg" XDG_DATA_HOME="$u/data" XDG_CACHE_HOME="$u/cache" \
    RSTYPE_ENV_SYSROOT="$u/sys" RSTYPE_ENV_BASELINE="$u/baseline.json" PATH="$u/bin:$PATH" \
    FAKE_ENV_LOG="$u/log" "$CONFIG_BIN" env use-system > "$u/nox-system.out" 2>&1; then
    echo "FAIL: 无图形会话 use-system 失败"; nox_fail=1
fi
if ! grep -q "未检测到图形会话" "$u/nox-system.out"; then
    echo "FAIL: 无图形会话未提示降级为仅改配置"; nox_fail=1
fi
if [ -s "$u/log" ]; then
    echo "FAIL: 无图形会话不应调用进程启停/启动命令: $(tr '\n' '|' < "$u/log")"; nox_fail=1
fi
if [ "$(cat "$u/cfg/rstype/env-mode")" != "system" ]; then
    echo "FAIL: 无图形会话 use-system 未更新模式文件"; nox_fail=1
fi
grep -q "Hidden=true" "$u/cfg/autostart/rstype-fcitx5.desktop" || { echo "FAIL: 无图形会话未更新自启动 override"; nox_fail=1; }
grep -q "mode=system" "$u/cfg/rstype/env-active.sh" || { echo "FAIL: 无图形会话未写入环境文件"; nox_fail=1; }
if ! env -u DISPLAY -u WAYLAND_DISPLAY -u RSTYPE_ENV_FORCE_SESSION -u RSTYPE_ENV_FORCE_NO_SESSION \
    HOME="$u/home" XDG_CONFIG_HOME="$u/cfg" XDG_DATA_HOME="$u/data" XDG_CACHE_HOME="$u/cache" \
    RSTYPE_ENV_SYSROOT="$u/sys" RSTYPE_ENV_BASELINE="$u/baseline.json" PATH="$u/bin:$PATH" \
    FAKE_ENV_LOG="$u/log" "$CONFIG_BIN" env use-rstype > "$u/nox-rstype.out" 2>&1; then
    echo "FAIL: 无图形会话 use-rstype 失败"; nox_fail=1
fi
if [ "$(cat "$u/cfg/rstype/env-mode")" != "rstype" ]; then
    echo "FAIL: 无图形会话 use-rstype 未恢复模式文件"; nox_fail=1
fi
if [ -s "$u/log" ]; then
    echo "FAIL: 无图形会话 use-rstype 不应调用进程命令"; nox_fail=1
fi
if [ "$nox_fail" = 0 ]; then
    echo "OK: 无图形会话降级为仅修改自启动/环境配置（模式与环境文件已更新，不启停进程）"
    pass=$((pass + 1))
else
    echo "FAIL: 无图形会话降级校验失败"
    fail=$((fail + 1))
fi

# 5) 系统基准缺失：快照仍按用户级安全生成并回退（不运行期误探为 RsType）
miss_fail=0
u="$TMP/uMiss"
mkdir -p "$u"
make_fake_bin "$u/bin"; setup_user "$u"
mkdir -p "$u/empty-sys"
if ! rcfg "$u" env status --json > "$u/status.json" 2>"$u/err.log"; then
    echo "FAIL: 基准缺失时 env status 失败: $(cat "$u/err.log")"; miss_fail=1
else
    if ! /usr/bin/python3 - "$u" <<'PY'
import json, pathlib, stat, sys
u = pathlib.Path(sys.argv[1])
d = json.loads((u / "status.json").read_text(encoding="utf-8"))
assert d["baseline_found"] is False, d
assert d["framework"] == "unknown", d["framework"]
snap = u / "cfg" / "rstype" / "env-snapshot.json"
assert snap.exists() and stat.S_IMODE(snap.stat().st_mode) == 0o600
sd = json.loads(snap.read_text(encoding="utf-8"))
assert sd["baseline_found"] is False and sd["framework"] == "unknown"
assert sd["env"] == {"GTK_IM_MODULE": "", "QT_IM_MODULE": "", "XMODIFIERS": "", "SDL_IM_MODULE": "", "INPUT_METHOD": "orig-user"}, sd["env"]
PY
    then
        echo "FAIL: 基准缺失快照字段异常"; miss_fail=1
    fi
fi
: > "$u/log"
if ! rcfg "$u" env use-system > "$u/out" 2>&1; then
    echo "FAIL: 基准缺失 use-system 失败"; miss_fail=1
fi
grep -q "无法自动拉起" "$u/out" || { echo "FAIL: 基准缺失未提示无法拉起原框架"; miss_fail=1; }
if grep -qE "^(fcitx-autostart|ibus-daemon|fcitx5 -r -d)" "$u/log"; then
    echo "FAIL: 基准缺失不应误拉起任何框架"; miss_fail=1
fi
if [ "$(cat "$u/cfg/rstype/env-mode")" != "system" ]; then
    echo "FAIL: 基准缺失 use-system 未切换模式"; miss_fail=1
fi
rcfg "$u" env use-rstype >/dev/null 2>&1 || { echo "FAIL: 基准缺失 use-rstype 失败"; miss_fail=1; }
if [ "$miss_fail" = 0 ]; then
    echo "OK: 系统基准缺失时生成未知框架快照并安全降级（不误探/不误拉起，仍可切回用户级配置）"
    pass=$((pass + 1))
else
    echo "FAIL: 基准缺失降级校验失败"
    fail=$((fail + 1))
fi

# 6) 设置窗口入口（Qt offscreen + 隔离目录）：状态显示、切换按钮、确认提示、重新探测
SETTINGS_PY="/usr/bin/python3"
[ -x "$SETTINGS_PY" ] || SETTINGS_PY="python3"
ui_fail=0
if "$SETTINGS_PY" -m py_compile "$ROOT/settings/rstype-settings.py" >/dev/null 2>&1; then
    u="$TMP/uUI"
    mkdir -p "$u"
    make_fake_bin "$u/bin"; make_sysroot "$u/sys" fcitx4; setup_user "$u"
    env HOME="$u/home" XDG_CONFIG_HOME="$u/cfg" XDG_DATA_HOME="$u/data" \
        RSTYPE_ENV_SYSROOT="$u/sys" "$CONFIG_BIN" env baseline --out "$u/baseline.json" >/dev/null 2>&1
    if QT_QPA_PLATFORM=offscreen \
        HOME="$u/home" XDG_CONFIG_HOME="$u/cfg" XDG_DATA_HOME="$u/data" XDG_CACHE_HOME="$u/cache" \
        RSTYPE_ENV_SYSROOT="$u/sys" RSTYPE_ENV_BASELINE="$u/baseline.json" \
        RSTYPE_CONFIG_BIN="$CONFIG_BIN" RSTYPE_ENV_FORCE_NO_SESSION=1 RSTYPE_SKIP_AUTO_UPDATE=1 \
        "$SETTINGS_PY" - "$ROOT/settings/rstype-settings.py" "$u" <<'PY' >"$u/ui.log" 2>&1
import importlib.util, json, os, pathlib, stat, sys
path, u = sys.argv[1], pathlib.Path(sys.argv[2])
try:
    from PyQt5 import QtWidgets
except Exception:
    sys.exit(3)
spec = importlib.util.spec_from_file_location("rstype_settings", path)
mod = importlib.util.module_from_spec(spec)
spec.loader.exec_module(mod)

asked = []
msgs = []
mod.ConfirmDialog.ask = staticmethod(lambda *a, **k: (asked.append(a[1] if len(a) > 1 else ""), True)[1])
mod.ConfirmDialog.alert = staticmethod(lambda *a, **k: msgs.append((a[1] if len(a) > 1 else "", a[2] if len(a) > 2 else "")))
app = QtWidgets.QApplication([])
w = mod.SettingsWindow()
assert hasattr(w, "btn_env_swap") and hasattr(w, "btn_env_redetect")
assert hasattr(w, "lbl_env_status")
assert "当前模式：RsType" in w.lbl_env_status.text(), w.lbl_env_status.text()
assert "fcitx4" in w.lbl_env_status.text(), w.lbl_env_status.text()
# 两个互斥按钮合并为一个：按当前模式显示对应动作并点击切换
assert not hasattr(w, "btn_env_system") and not hasattr(w, "btn_env_rstype")
assert w.btn_env_swap.text() == "切换到系统输入法", w.btn_env_swap.text()
assert w.btn_env_swap.isEnabled()
snap = u / "cfg" / "rstype" / "env-snapshot.json"
assert snap.exists() and stat.S_IMODE(snap.stat().st_mode) == 0o600
# 隐私说明补充环境快照仅配置与路径
texts = [lbl.text() for lbl in w.findChildren(QtWidgets.QLabel)]
assert any("环境快照" in t and "不含输入内容" in t for t in texts)
# 切换到系统输入法（单按钮按当前模式触发）
w._on_env_swap()
assert asked and asked[-1] == "切换到系统输入法", asked
assert (u / "cfg" / "rstype" / "env-mode").read_text().strip() == "system"
assert "当前模式：系统输入法" in w.lbl_env_status.text(), w.lbl_env_status.text()
assert w.btn_env_swap.text() == "切换回 RsType", w.btn_env_swap.text()
assert w.btn_env_swap.isEnabled()
assert msgs and ("重开" in msgs[-1][1] or "注销" in msgs[-1][1]), msgs
assert "Hidden=true" in (u / "cfg" / "autostart" / "rstype-fcitx5.desktop").read_text()
# 切换回 RsType
w._on_env_swap()
assert (u / "cfg" / "rstype" / "env-mode").read_text().strip() == "rstype"
assert "当前模式：RsType" in w.lbl_env_status.text()
assert w.btn_env_swap.text() == "切换到系统输入法", w.btn_env_swap.text()
assert "Exec=/bin/true" in (u / "cfg" / "autostart" / "rstype-fcitx5.desktop").read_text()
# 重新探测快照
w._on_env_redetect()
assert "重新探测" in asked[-1], asked
assert snap.exists() and stat.S_IMODE(snap.stat().st_mode) == 0o600
sd = json.loads(snap.read_text(encoding="utf-8"))
assert sd["framework"] == "fcitx4" and sd["baseline_found"] is True
assert (u / "cfg" / "rstype" / "env-mode").read_text().strip() == "rstype"
# 统一自绘：设置界面不调用原生下拉框/弹窗/文件选择对话框
src = pathlib.Path(path).read_text(encoding="utf-8")
for native in ("QtWidgets.QComboBox", "QtWidgets.QMessageBox", "QtWidgets.QFileDialog"):
    assert native not in src, f"设置界面残留原生控件调用: {native}"
PY
    then
        echo "OK: 设置窗口输入法环境入口（状态/切换确认/重开提示/重新探测/隐私说明）"
        pass=$((pass + 1))
    else
        rc=$?
        if [ "$rc" = 3 ]; then
            echo "OK: 设置窗口语法检查通过（宿主无 PyQt5，跳过 UI 校验）"
            pass=$((pass + 1))
        else
            echo "FAIL: 设置窗口输入法环境入口校验失败（rc=$rc）"
            tail -25 "$u/ui.log" | sed 's/^/    /'
            fail=$((fail + 1))
        fi
    fi
else
    echo "FAIL: settings/rstype-settings.py 语法检查失败"
    fail=$((fail + 1))
fi

# 7) 不调用 pkexec/sudo 的代码审计（仅用户级切换）
audit_fail=0
if grep -nE 'Command::new\("(pkexec|sudo|apt-get|dpkg)"\)' crates/rstype-config/src/env_switch.rs >/dev/null 2>&1; then
    echo "FAIL: env 切换实现中存在 root/包管理器调用"; audit_fail=1
fi
if grep -nE '^[[:space:]]*(sudo|pkexec)[[:space:]]' packaging/deb/rstype-fcitx5-autostart scripts/v02-env-switch-test.sh >/dev/null 2>&1; then
    echo "FAIL: 启动器/测试脚本存在 sudo/pkexec 调用"; audit_fail=1
fi
if [ "$audit_fail" = 0 ]; then
    echo "OK: 仅用户级切换（无 pkexec/sudo/系统级写入实现）"
    pass=$((pass + 1))
else
    echo "FAIL: 仅用户级切换审计失败"
    fail=$((fail + 1))
fi

# 8) 托盘入口：rstype-config env toggle 模式取反 + addon 动作注册/审计
toggle_fail=0
u="$TMP/uToggle"
mkdir -p "$u"
make_fake_bin "$u/bin"; make_sysroot "$u/sys" fcitx4; setup_user "$u"
: > "$u/log"
env HOME="$u/home" XDG_CONFIG_HOME="$u/cfg" XDG_DATA_HOME="$u/data" \
    RSTYPE_ENV_SYSROOT="$u/sys" "$CONFIG_BIN" env baseline --out "$u/baseline.json" >/dev/null 2>&1 || {
    echo "FAIL: toggle 用户基准生成失败"; toggle_fail=1; }
rcfg "$u" env ensure-snapshot >/dev/null 2>&1 || { echo "FAIL: toggle 用户快照生成失败"; toggle_fail=1; }
if [ "$(rcfg "$u" env mode)" != "rstype" ]; then
    echo "FAIL: toggle 初始模式不是 rstype"; toggle_fail=1
fi
if ! rcfg "$u" env toggle --json > "$u/toggle1.json" 2>"$u/toggle1.err"; then
    echo "FAIL: env toggle（rstype→system）失败: $(head -3 "$u/toggle1.err")"; toggle_fail=1
fi
if [ "$(cat "$u/cfg/rstype/env-mode" 2>/dev/null)" != "system" ]; then
    echo "FAIL: env toggle 未从 rstype 切到 system"; toggle_fail=1
fi
if ! /usr/bin/python3 -c 'import json,sys; d=json.load(open(sys.argv[1])); assert d["mode"]=="system", d' "$u/toggle1.json" 2>/dev/null; then
    echo "FAIL: env toggle --json 输出 mode!=system"; toggle_fail=1
fi
grep -q "Hidden=true" "$u/cfg/autostart/rstype-fcitx5.desktop" || { echo "FAIL: toggle 切系统后未 hide RsType 自启动"; toggle_fail=1; }
if ! rcfg "$u" env toggle > "$u/toggle2.out" 2>&1; then
    echo "FAIL: env toggle（system→rstype）失败: $(head -3 "$u/toggle2.out")"; toggle_fail=1
fi
if [ "$(cat "$u/cfg/rstype/env-mode" 2>/dev/null)" != "rstype" ]; then
    echo "FAIL: env toggle 未从 system 切回 rstype"; toggle_fail=1
fi
if grep -q "Exec=/bin/true" "$u/cfg/autostart/rstype-fcitx5.desktop" && grep -q "Hidden=true" "$u/cfg/autostart/rstype-fcitx5.desktop"; then
    echo "FAIL: toggle 切回后 RsType 自启动仍被隐藏"; toggle_fail=1
fi
# 静态：addon 只在托盘菜单注册动作（繁体/环境切换与分隔线）并异步调用 toggle，不含环境/方案业务实现；
# 剪贴板/常用语已收敛到 v 工具栏，不再占用托盘菜单入口
for pat in 'rstype-env-toggle' '切换输入法环境' 'envSwitchSpawn' 'StatusGroup::InputMethod' 'envAction_' 'rstype-toggle-trad' 'setSeparator(true)'; do
    grep -qF "$pat" "$ROOT/addon/rstype.cpp" || { echo "FAIL: addon 缺少托盘入口要素: $pat"; toggle_fail=1; }
done
# 首次运行向导：会话启动器在首次写配置前放置 pending 标记，并在图形会话中自动弹独立向导
for pat in 'first-run-pending' '--wizard-only' 'RSTYPE_SKIP_WIZARD' 'setsid'; do
    grep -qF -- "$pat" "$ROOT/packaging/deb/rstype-fcitx5-autostart" || { echo "FAIL: 会话启动器缺少首次向导触发要素: $pat"; toggle_fail=1; }
done
for pat in 'rstype-open-clipboard' 'rstype-open-phrases'; do
    if grep -qF "$pat" "$ROOT/addon/rstype.cpp"; then
        echo "FAIL: 托盘菜单不应再包含 $pat（剪贴板/常用语只保留 v 工具栏入口）"; toggle_fail=1
    fi
done
if ! bash "$ROOT/scripts/addon-audit.sh" >/dev/null 2>&1; then
    echo "FAIL: addon 瘦身审计未通过（托盘入口应保持薄适配）"; toggle_fail=1
fi
if [ "$toggle_fail" = 0 ]; then
    echo "OK: 托盘菜单「切换输入法环境」入口（env toggle 双向切换、addon 仅注册动作并异步调用、审计通过）"
    pass=$((pass + 1))
else
    echo "FAIL: 托盘入口校验失败"
    fail=$((fail + 1))
fi

echo "== $pass 通过, $fail 失败 =="
[ "$fail" = 0 ]
