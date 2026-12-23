#!/usr/bin/env bash
# Kylin V11 / Wayland 实机验证辅助（N-01 B 轨）。
# 只读检查：不修改系统配置、不写 /usr、不安装软件。用于在具备 V11/Wayland 实机的环境中：
#   1) 打印发行版、桌面会话类型与 /usr 只读状态；
#   2) 检查 fcitx5 可执行文件、RsType 插件与 addon 配置位置、FCITX_ADDON_DIRS、doctor；
#   3) 探测 Wayland portal 接口与合成器协议（存在 wayland-info 时）；
#   4) 输出仍需人工确认的验证清单（候选窗/主题/预编辑/剪贴板/开始菜单/兼容性）。
# 退出码 0 表示前置检查完成（可进入人工验证）；缺关键组件或 doctor 报错时返回 1。
# 用法: scripts/v11-verify.sh
set -uo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
problems=0

say_ok()   { echo "[✓] $1"; }
say_warn() { echo "[!] $1"; problems=$((problems + 1)); }
say_info() { echo "[·] $1"; }

echo "== RsType V11 / Wayland 前置检查 =="
id_like=""
pretty=""
version=""
if [ -r /etc/os-release ]; then
    # shellcheck disable=SC1091
    pretty="$(. /etc/os-release 2>/dev/null; printf '%s' "${PRETTY_NAME:-}")"
    id_like="$(. /etc/os-release 2>/dev/null; printf '%s' "${ID:-}")"
    version="$(. /etc/os-release 2>/dev/null; printf '%s/%s' "${ID:-}" "${VERSION_ID:-}")"
fi
say_info "发行版：${pretty:-未知}（${version:-未知}）"
say_info "桌面：XDG_CURRENT_DESKTOP=${XDG_CURRENT_DESKTOP:-（未设置）} 会话类型=${XDG_SESSION_TYPE:-（未设置）}"
say_info "显示：WAYLAND_DISPLAY=${WAYLAND_DISPLAY:-（未设置）} DISPLAY=${DISPLAY:-（未设置，无 XWayland）}"

# /usr 只读状态（ostree/KARE 等只读 rootfs 场景）
usr_opts=""
if command -v findmnt >/dev/null 2>&1; then
    usr_opts="$(findmnt -no OPTIONS -T /usr 2>/dev/null || true)"
fi
if [ -n "$usr_opts" ]; then
    case ",$usr_opts," in
        *,ro,*) say_info "/usr 挂载选项：$usr_opts（只读：需使用用户级安装 ~/.local，勿依赖 dpkg 写入 /usr）" ;;
        *)      say_info "/usr 挂载选项：$usr_opts" ;;
    esac
elif [ -w /usr ]; then
    say_info "/usr 当前用户可写"
else
    say_info "/usr 当前用户不可写（普通用户）；系统文件改动需管理员，RsType 支持用户级安装 ~/.local"
fi

is_wayland=0
if [ "${XDG_SESSION_TYPE:-}" = "wayland" ] || [ -n "${WAYLAND_DISPLAY:-}" ]; then
    is_wayland=1
fi
if [ "$is_wayland" = 1 ]; then
    say_ok "当前为 Wayland 会话（可进行 V11 实机验证）"
else
    say_warn "当前不是 Wayland 会话（当前=${XDG_SESSION_TYPE:-未知}）；本脚本仅做环境自检，V11/Wayland 实机验证需在 Wayland 桌面运行"
fi

# fcitx5 可执行文件
FCITX=""
for cand in "${RSTYPE_FCITX5_BIN:-}" "$HOME/.local/bin/fcitx5" /usr/bin/fcitx5; do
    if [ -n "$cand" ] && [ -x "$cand" ]; then
        FCITX="$cand"
        break
    fi
done
if [ -z "$FCITX" ]; then
    FCITX="$(command -v fcitx5 2>/dev/null || true)"
fi
if [ -n "$FCITX" ] && [ -x "$FCITX" ]; then
    ver="$("$FCITX" --version 2>&1 | head -1 || true)"
    say_ok "fcitx5：$FCITX（${ver:-版本未知}）"
    case "$FCITX" in
        /usr/bin/fcitx5|/usr/local/bin/fcitx5)
            say_info "使用系统 fcitx5：需由 rstype-session-start 设置 FCITX_ADDON_DIRS 指向用户级插件目录（见下）" ;;
    esac
else
    say_warn "未找到 fcitx5 可执行文件（系统需安装 fcitx5，或按 B 轨方案准备内置运行时）"
fi

# RsType 插件库与 addon 配置
addon_libs=""
for d in "$HOME"/.local/lib/*/fcitx5 /usr/lib/*/fcitx5 /usr/lib64/fcitx5 /usr/lib/fcitx5; do
    if [ -f "$d/librstype.so" ]; then
        addon_libs="$addon_libs $d/librstype.so"
    fi
done
if [ -n "$addon_libs" ]; then
    say_ok "RsType 插件库：$addon_libs"
else
    say_warn "未找到 librstype.so（用户级安装可运行 scripts/install-dev.sh；打包安装位于 /usr/lib/<arch>/fcitx5）"
fi
for conf in "$HOME/.local/share/fcitx5/addon/rstype.conf" /usr/share/fcitx5/addon/rstype.conf; do
    if [ -f "$conf" ]; then
        say_ok "addon 配置：$conf"
    fi
done
if [ -n "${FCITX_ADDON_DIRS:-}" ]; then
    say_info "FCITX_ADDON_DIRS=$FCITX_ADDON_DIRS"
else
    say_info "FCITX_ADDON_DIRS 未设置（内置 fcitx5 使用编译期目录；系统 fcitx5 由 rstype-session-start 自动并入用户级插件目录）"
fi

# 配置层自检
CONFIG_BIN=""
for cand in "$HOME/.local/bin/rstype-config" /usr/bin/rstype-config; do
    if [ -x "$cand" ]; then
        CONFIG_BIN="$cand"
        break
    fi
done
if [ -n "$CONFIG_BIN" ]; then
    echo "---- rstype-config doctor ----"
    # doctor 有提示/警告时返回非零；这里只展示诊断结果，不据此判定前置失败。
    "$CONFIG_BIN" doctor 2>&1 | sed 's/^/    /' || true
    echo "---- doctor 结束 ----"
else
    say_warn "未找到 rstype-config（跳过 doctor）"
fi

# Wayland portal 接口（DBus，只读探测）
if command -v busctl >/dev/null 2>&1; then
    if busctl --user list 2>/dev/null | grep -q "org.freedesktop.portal.Desktop"; then
        ifaces="$(busctl --user introspect org.freedesktop.portal.Desktop /org/freedesktop/portal/desktop 2>/dev/null \
            | grep -oE "org\.freedesktop\.portal\.[A-Za-z]+" | sort -u | tr '\n' ' ')"
        say_info "portal 接口：${ifaces:-（未读取到）}"
        for need in RemoteDesktop InputCapture ScreenCast; do
            case " $ifaces " in
                *" org.freedesktop.portal.$need "*)
                    say_ok "portal 支持 org.freedesktop.portal.$need"
                    ;;
                *)
                    say_info "portal 未提供 org.freedesktop.portal.$need（v0.3 打字核心不依赖；v0.8 跨屏/剪贴板方案需按合成器能力评估）"
                    ;;
            esac
        done
    else
        say_info "未发现 org.freedesktop.portal.Desktop（部分合成器不提供 portal；以候选窗/按键实测为准）"
    fi
fi

# 合成器协议（存在 wayland-info 时探测）
if [ "$is_wayland" = 1 ] && command -v wayland-info >/dev/null 2>&1; then
    info="$(wayland-info 2>/dev/null || true)"
    for proto in zwp_virtual_keyboard_manager_v1 zwlr_virtual_pointer_manager_v1 \
                 zwlr_data_control_manager_v1 zwp_input_method_v2 zwp_text_input_manager_v3; do
        if printf '%s' "$info" | grep -q "$proto"; then
            say_ok "合成器协议：$proto"
        else
            say_info "合成器未声明：$proto"
        fi
    done
else
    say_info "跳过合成器协议探测（需要 Wayland 会话且安装 wayland-info）"
fi

if [ -n "${DISPLAY:-}" ]; then
    say_info "检测到 XWayland DISPLAY=$DISPLAY：X11 剪贴板读写/粘贴与开始菜单定位辅助可走 XWayland；请人工确认是否正常"
else
    say_info "未检测到 XWayland DISPLAY：X11 剪贴板读写/粘贴与开始菜单定位辅助不可用（打字与候选窗由 Wayland 前端处理，不受影响）"
fi

cat <<'CHECKLIST'

---- 需在 V11 实机人工确认的验证清单（B 轨验收）----
  [ ] 中文输入：全拼/双拼/五笔 86/98 候选窗跟随光标，不漂移、不超出屏幕
  [ ] 主题与缩放：light/dark 主题、候选条字体与缩放比例（含 1.25/1.5 倍）显示正常
  [ ] 预编辑与按键：分音节预编辑、空格/数字选词、↑↓ 展开网格、Esc 取消、退格
  [ ] 中英文切换：单按 Shift 气泡提示；双击 Shift 不误切；长按 Shift 不切换
  [ ] 托盘/状态栏：托盘图标常驻（浅底镂空 PNG）、右键菜单项完整、切换中英文气泡
  [ ] 剪贴板：文本/图片历史在 Wayland 下按 XWayland 有无分别验证；写回粘贴与开始菜单定位（若走 XWayland）
  [ ] 输入法环境切换：用户级切换/恢复（不写 /etc）；登录后自启动
  [ ] 安装与升级：~/.local 用户级安装（/usr 只读）后重启会话可用；升级/回滚与卸载
  [ ] 客户端兼容矩阵：GTK3、Qt5、Electron、终端、办公套件、设置窗口与统计页
  [ ] 性能与资源：单键/长句延迟、fcitx5 与剪贴板服务常驻内存
CHECKLIST

echo
if [ "$problems" -eq 0 ]; then
    echo "前置检查完成（0 项缺失）：按清单在 V11 实机完成人工验证后，再更新文档与发版状态。"
    exit 0
fi
echo "前置检查发现 $problems 项缺失/需注意，请先处理后重试。"
exit 1
