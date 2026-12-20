#!/usr/bin/env bash
# RF-06 平台辅助层验证（Xvfb + 一个模拟窗体的 C 接收端）：
#   - click-ukui：找到标题为 ukui-menu 的窗口并向搜索框位置发送 ButtonPress/Release
#   - send-key：XTest 向当前焦点窗口注入 Left 方向键，接收端应收到 KeyPress(XK_Left)
# 用法: scripts/platform-x11-test.sh
set -uo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
PROBE="${RSTYPE_PLATFORM_PROBE:-$ROOT/target/release/rstype-platform-x11-probe}"
WORK="$ROOT/.cache/platform-x11-test"
rm -rf "$WORK"; mkdir -p "$WORK"
[ -x "$PROBE" ] || { echo "缺少 $PROBE（先 cargo build --release --workspace）"; exit 1; }
command -v Xvfb >/dev/null || { echo "缺少 Xvfb"; exit 1; }
command -v gcc >/dev/null || { echo "缺少 gcc"; exit 1; }

cat > "$WORK/recv.c" <<'CEOF'
#include <X11/Xlib.h>
#include <X11/Xutil.h>
#include <stdio.h>
#include <stdlib.h>
#include <unistd.h>

int main(int argc, char **argv) {
    if (argc < 3) return 2;
    Display *d = XOpenDisplay(NULL);
    if (!d) { printf("NO_DISPLAY\n"); return 3; }
    Window root = DefaultRootWindow(d);
    Window w = XCreateSimpleWindow(d, root, 10, 10, 300, 200, 0, 0, 0);
    XStoreName(d, w, "ukui-menu");
    XSelectInput(d, w, ButtonPressMask | ButtonReleaseMask | KeyPressMask | KeyReleaseMask |
                        ExposureMask | StructureNotifyMask);
    XMapWindow(d, w);
    XEvent ev;
    for (;;) {
        XNextEvent(d, &ev);
        if (ev.type == MapNotify) break;
    }
    XSetInputFocus(d, w, RevertToParent, CurrentTime);
    XSync(d, False);
    printf("READY\n");
    fflush(stdout);

    int rc = system(argv[1]); (void)rc;
    int press = 0, click_x = -1, click_y = -1;
    for (int i = 0; i < 50; ++i) {
        while (XPending(d)) {
            XNextEvent(d, &ev);
            if (ev.type == ButtonPress) {
                press++;
                click_x = ev.xbutton.x;
                click_y = ev.xbutton.y;
            }
        }
        usleep(10000);
    }
    rc = system(argv[2]);
    int key_left = 0;
    for (int i = 0; i < 50; ++i) {
        while (XPending(d)) {
            XNextEvent(d, &ev);
            if (ev.type == KeyPress && XLookupKeysym(&ev.xkey, 0) == XK_Left) {
                key_left = 1;
            }
        }
        usleep(10000);
    }
    printf("click_press=%d click_pos=%d,%d key_left=%d\n", press, click_x, click_y, key_left);
    XCloseDisplay(d);
    return 0;
}
CEOF
gcc -O2 -Wall "$WORK/recv.c" -o "$WORK/recv" -l:libX11.so.6 || exit 1

DISP=":${RSTYPE_PLATFORM_TEST_DISPLAY:-96}"
export DISPLAY="$DISP"
Xvfb "$DISP" -screen 0 1024x768x24 > "$WORK/xvfb.log" 2>&1 &
XVFB_PID=$!
cleanup() { kill "$XVFB_PID" 2>/dev/null; wait "$XVFB_PID" 2>/dev/null; }
trap cleanup EXIT
sleep 1

echo "== probe ready: $("$PROBE" ready)"
OUT="$("$WORK/recv" "$PROBE click-ukui" "$PROBE send-key 0xff51 0")"
echo "== recv: $OUT"
fail=0
echo "$OUT" | grep -q '^READY$' || { echo "  ✗ 接收端未就绪"; fail=$((fail+1)); }
echo "$OUT" | grep -q 'click_press=1 click_pos=150,8' || { echo "  ✗ UKUI 搜索框点击位置/事件不符"; fail=$((fail+1)); }
echo "$OUT" | grep -q 'key_left=1' || { echo "  ✗ XTest 方向键注入未到达焦点窗口"; fail=$((fail+1)); }
[ "$fail" -eq 0 ] && echo "== 平台辅助层测试通过 ==" || echo "== 失败 $fail 项 =="
exit "$fail"
