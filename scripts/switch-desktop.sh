#!/usr/bin/env bash
# 把当前桌面会话从 fcitx4（Kylin 默认）切到 ~/.local 的 fcitx5 5.1.12 + RsType，
# 全部是用户级改动（不碰 /usr、不需要 sudo），可用 disable 回滚。
#
# 用法：
#   scripts/switch-desktop.sh enable   切换并立即在当前会话生效
#   scripts/switch-desktop.sh disable  回滚到 fcitx4
#   scripts/switch-desktop.sh status   查看当前状态
#
# 说明：
#   - 系统里已经装好的 fcitx4 输入法模块（GTK/Qt）继续复用：fcitx5 的 fcitx4frontend
#     兼容层会以 org.fcitx.Fcitx-0 名称提供服务；环境变量 GTK_IM_MODULE/QT_IM_MODULE=fcitx、
#     XMODIFIERS=@im=fcitx 保持不变即可。
#   - 切换后任意输入框直接打中文（分组只有 rstype，新窗口默认就是 RsType）；Shift 切中/英。
#   - 重启 fcitx5 后 Chromium / Electron / VS Code 等需要完全退出再打开。
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
PREFIX="${PREFIX:-$HOME/.local}"
LIBDIR="$PREFIX/lib/x86_64-linux-gnu"
FCITX5_BIN="$PREFIX/bin/fcitx5"
LAUNCHER="$PREFIX/bin/rstype-fcitx5"
CONFIG_HOME="${XDG_CONFIG_HOME:-$HOME/.config}"
AUTOSTART_DIR="$CONFIG_HOME/autostart"
FCITX4_AUTOSTART_SRC="/etc/xdg/autostart/fcitx-autostart.desktop"
FCITX4_AUTOSTART_OVERRIDE="$AUTOSTART_DIR/fcitx-autostart.desktop"
FCITX5_AUTOSTART="$AUTOSTART_DIR/rstype-fcitx5.desktop"
DBUS_SERVICES_DIR="${XDG_DATA_HOME:-$HOME/.local/share}/dbus-1/services"
FCITX4_DBUS_SERVICE="$DBUS_SERVICES_DIR/org.fcitx.Fcitx.service"

write_launcher() {
    cat > "$LAUNCHER" <<EOF
#!/usr/bin/env bash
# RsType 的 fcitx5 启动器（由 scripts/switch-desktop.sh 生成）
export LD_LIBRARY_PATH="$LIBDIR\${LD_LIBRARY_PATH:+:\$LD_LIBRARY_PATH}"
export GTK_IM_MODULE="\${GTK_IM_MODULE:-fcitx}"
export QT_IM_MODULE="\${QT_IM_MODULE:-fcitx}"
export XMODIFIERS="\${XMODIFIERS:-@im=fcitx}"
export SDL_IM_MODULE="\${SDL_IM_MODULE:-fcitx}"
exec "$FCITX5_BIN" "\$@"
EOF
    chmod +x "$LAUNCHER"
}

write_autostart() {
    mkdir -p "$AUTOSTART_DIR"
    cat > "$FCITX5_AUTOSTART" <<EOF
[Desktop Entry]
Type=Application
Name=RsType (fcitx5)
Comment=Start RsType input method (fcitx5 5.1.12 in ~/.local)
Exec=$LAUNCHER -d
Terminal=false
NoDisplay=true
Hidden=false
X-GNOME-Autostart-enabled=true
X-GNOME-Autostart-Phase=Applications
X-GNOME-AutoRestart=true
EOF
    # 用户级覆盖：禁用 fcitx4 自启
    if [ -f "$FCITX4_AUTOSTART_SRC" ]; then
        cp -f "$FCITX4_AUTOSTART_SRC" "$FCITX4_AUTOSTART_OVERRIDE"
        if ! grep -q '^Hidden=' "$FCITX4_AUTOSTART_OVERRIDE"; then
            echo 'Hidden=true' >> "$FCITX4_AUTOSTART_OVERRIDE"
        else
            sed -i 's/^Hidden=.*/Hidden=true/' "$FCITX4_AUTOSTART_OVERRIDE"
        fi
    fi
    # 用户级覆盖：禁止 D-Bus 自动激活 fcitx4（否则调用 org.fcitx.Fcitx 会把 fcitx4 拉起来，
    # 任务栏重新出现第二个输入法图标，并与 fcitx5 抢 org.fcitx.Fcitx-0）
    mkdir -p "$DBUS_SERVICES_DIR"
    cat > "$FCITX4_DBUS_SERVICE" <<'EOF'
[D-BUS Service]
Name=org.fcitx.Fcitx
Exec=/bin/false
EOF
}

write_profile() {
    mkdir -p "$CONFIG_HOME/fcitx5"
    # 分组只保留 rstype：fcitx5 对新建输入框默认使用分组第一项；
    # 若 keyboard-us 排第一，新窗口会先进入英文键盘，必须按 Ctrl+Space 才切到 RsType。
    # 英文输入由 RsType 的单按 Shift 切换中/英。
    cat > "$CONFIG_HOME/fcitx5/profile" <<'EOF'
[Groups/0]
Name=Default
Default Layout=us
DefaultIM=rstype

[Groups/0/Items/0]
Name=rstype
Layout=

[GroupOrder]
0=Default
EOF
}

start_rstype() {
    # 停掉 fcitx4（进程名 fcitx）与本项目之前启动的 fcitx5 测试实例
    pkill -x fcitx 2>/dev/null || true
    pkill -x fcitx5 2>/dev/null || true
    sleep 0.6
    write_profile
    "$LAUNCHER" -r -d >/dev/null 2>&1 || true
    sleep 0.8
    # 让正在运行的实例立即采用「仅 rstype」分组（幂等）
    busctl --user call org.fcitx.Fcitx5 /controller org.fcitx.Fcitx.Controller1 \
        SetInputMethodGroupInfo ssa\(ss\) Default us 1 rstype "" >/dev/null 2>&1 || true
    sleep 0.3
    if pgrep -x fcitx5 >/dev/null 2>&1; then
        echo "✓ fcitx5 已启动:"
        pgrep -a -x fcitx5 | sed 's/^/    /'
        echo "  提示：现在任意输入框可直接打中文（不用按 Ctrl+Space）；按 Shift 切中/英。"
        echo "  ⚠ 切换前就已打开的图形应用（WPS / 蓝信 / 浏览器 / Electron 应用 / 终端等）"
        echo "    仍持有旧 fcitx4 会话状态，可能打不出中文或直接把拼音上屏；请把它们彻底退出再重开。"
        echo "    尤其是 WorkBuddy 本身：关闭后从桌面图标重新打开（聊天记录不会丢）。"
    else
        echo "✗ fcitx5 没有启动，请直接运行 $LAUNCHER -r -d 查看报错" >&2
        return 1
    fi
}

cmd_enable() {
    [ -x "$FCITX5_BIN" ] || { echo "找不到 $FCITX5_BIN（先在仓库根执行 ./scripts/install-dev.sh）" >&2; exit 1; }
    if dpkg -s fcitx5 >/dev/null 2>&1; then
        echo "⚠ 检测到 apt 安装的旧版 fcitx5（$(dpkg-query -W -f='${Version}' fcitx5) ，2020 年的 4.99.0 快照，不能加载 RsType）。"
        echo "  建议先卸载旧包，避免启动器/自动激活串台："
        echo "    sudo apt remove --purge fcitx5 fcitx5-data fcitx5-modules libfcitx5core5 libfcitx5config5 libfcitx5utils1"
    fi
    echo "== 先清掉之前可能残留的 fcitx5 实例 …"
    write_launcher
    write_autostart
    echo "== 已写入："
    echo "  启动器   $LAUNCHER"
    echo "  自启项   $FCITX5_AUTOSTART"
    echo "  禁用 fcitx4 自启的覆盖文件  $FCITX4_AUTOSTART_OVERRIDE"
    start_rstype
}

cmd_disable() {
    pkill -x fcitx5 2>/dev/null || true
    sleep 0.4
    rm -f "$FCITX5_AUTOSTART" "$FCITX4_AUTOSTART_OVERRIDE" "$FCITX4_DBUS_SERVICE"
    echo "已移除 RsType 自启并恢复 fcitx4 自启覆盖。"
    if command -v fcitx-autostart >/dev/null 2>&1; then
        fcitx-autostart >/dev/null 2>&1 || true
        sleep 0.6
    fi
    pgrep -a -x fcitx | sed 's/^/  fcitx4: /' || true
}

cmd_status() {
    echo "== 二进制 =="
    echo "  ~/.local fcitx5: $([ -x "$FCITX5_BIN" ] && "$FCITX5_BIN" --version 2>/dev/null | head -1 || echo '未安装')"
    if [ -x /usr/bin/fcitx5 ]; then
        echo "  /usr/bin/fcitx5: $(/usr/bin/fcitx5 --version 2>/dev/null | head -1)  (apt 包: $(dpkg-query -W -f='${Version}' fcitx5 2>/dev/null || echo 无))"
    fi
    echo "== 运行中的输入法进程 =="
    pgrep -a -x fcitx5 | sed 's/^/  /' || echo "  (没有 fcitx5)"
    pgrep -a -x fcitx | sed 's/^/  /' || echo "  (没有 fcitx4)"
    echo "== 自启配置 =="
    echo "  RsType 自启: $([ -f "$FCITX5_AUTOSTART" ] && echo 已启用 || echo 未启用)"
    echo "  fcitx4 自启覆盖: $([ -f "$FCITX4_AUTOSTART_OVERRIDE" ] && echo 已禁用 || echo 未禁用)"
    echo "  fcitx4 D-Bus 激活: $([ -f "$FCITX4_DBUS_SERVICE" ] && echo 已禁用 || echo 未禁用)"
    echo "== 环境变量 =="
    echo "  GTK_IM_MODULE=${GTK_IM_MODULE:-<unset>} QT_IM_MODULE=${QT_IM_MODULE:-<unset>} XMODIFIERS=${XMODIFIERS:-<unset>}"
    echo "== RsType 插件与词库 =="
    ls -l "$LIBDIR/fcitx5/librstype.so" 2>/dev/null | sed 's/^/  /' || echo "  插件未安装"
    ls -l "$PREFIX/share/rstype/lexicon.bin" 2>/dev/null | sed 's/^/  /' || echo "  词库未安装"
}

case "${1:-status}" in
    enable)  cmd_enable ;;
    disable) cmd_disable ;;
    status)  cmd_status ;;
    *) echo "用法: $0 {enable|disable|status}"; exit 2 ;;
esac
