/*
 * RsType 端到端测试客户端：用 sd-bus 通过 fcitx4 D-Bus 前端
 * (org.fcitx.Fcitx / /inputmethod · /inputcontext_N) 驱动 fcitx5，
 * 验证 RsType 插件从按键到上屏的完整链路。
 *
 * 用法: dbus_client "<按键串>" [--expect "期望1" "期望2" ...]
 *   按键串里普通字符按 ASCII KeySym 发送；\n 发送回车，\b 发送退格，\e 发送 Esc，\t 发送空格。
 * 输出: PREEDIT:<text> / COMMIT:<text> / FOCUS / EXIT:<code>
 */
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

#include <systemd/sd-bus.h>

static const char *kService = "org.freedesktop.portal.Fcitx";
static const char *kIMMethodIface = "org.fcitx.Fcitx.InputMethod1";
static const char *kICInterface = "org.fcitx.Fcitx.InputContext1";

static char g_commits[8192];
static size_t g_commits_len = 0;
static char g_preedits[16384];
static size_t g_preedits_len = 0;

static int on_commit(sd_bus_message *m, void *userdata, sd_bus_error *error) {
    (void)userdata;
    (void)error;
    const char *s = NULL;
    if (sd_bus_message_read(m, "s", &s) >= 0) {
        printf("COMMIT:%s\n", s);
        fflush(stdout);
        size_t n = strlen(s);
        if (g_commits_len + n + 1 < sizeof(g_commits)) {
            memcpy(g_commits + g_commits_len, s, n);
            g_commits_len += n;
            g_commits[g_commits_len] = '\0';
        }
    }
    return 0;
}

static int on_preedit(sd_bus_message *m, void *userdata, sd_bus_error *error) {
    (void)userdata;
    (void)error;
    if (sd_bus_message_enter_container(m, 'a', "(si)") < 0) {
        return 0;
    }
    char buf[1024] = {0};
    size_t used = 0;
    const char *text;
    int32_t attr;
    while (sd_bus_message_read(m, "(si)", &text, &attr) > 0) {
        size_t n = strlen(text);
        if (used + n + 1 < sizeof(buf)) {
            memcpy(buf + used, text, n);
            used += n;
            buf[used] = '\0';
        }
    }
    sd_bus_message_exit_container(m);
    printf("PREEDIT:%s\n", buf);
    fflush(stdout);
    if (buf[0] && g_preedits_len + strlen(buf) + 2 < sizeof(g_preedits)) {
        size_t n = strlen(buf);
        memcpy(g_preedits + g_preedits_len, buf, n);
        g_preedits_len += n;
        g_preedits[g_preedits_len++] = '\n';
        g_preedits[g_preedits_len] = '\0';
    }
    return 0;
}

static int has_preedit_entry(const char *s) {
    size_t n = strlen(s);
    const char *p = g_preedits;
    while ((p = strchr(p, '\n')) != NULL) {
        p++;
        if (strncmp(p, s, n) == 0 && p[n] == '\n') {
            return 1;
        }
    }
    return 0;
}

static uint32_t char_to_keysym(char c) {
    switch (c) {
    case '\n':
        return 0xff0d; /* Return */
    case '\b':
        return 0xff08; /* BackSpace */
    case '\e':
        return 0xff1b; /* Escape */
    case '\t':
        return 0x0020; /* space */
    case '\x01':
        return 0xff54; /* Down */
    case '\x02':
        return 0xff52; /* Up */
    case '\x05':
        return 0xff51; /* Left */
    case '\x06':
        return 0xff53; /* Right */
    case '\x07':
        return 0xff55; /* Page_Up */
    case '\x0b':
        return 0xff56; /* Page_Down */
    default:
        return (uint32_t)(unsigned char)c;
    }
}

int main(int argc, char **argv) {
    if (argc < 2) {
        fprintf(stderr, "用法: %s \"<按键串>\" [--expect 期望1 期望2 ...]\n", argv[0]);
        return 2;
    }
    const char *keys = argv[1];
    const char *expect[16];
    int expect_n = 0;
    const char *expect_preedit[8];
    int expect_preedit_n = 0;
    const char *reject_preedit[8];
    int reject_preedit_n = 0;
    g_preedits[0] = '\n';
    g_preedits[1] = '\0';
    g_preedits_len = 1;
    for (int i = 2; i < argc; i++) {
        if (strcmp(argv[i], "--expect") == 0) {
            while (i + 1 < argc && strncmp(argv[i + 1], "--", 2) != 0) {
                i++;
                if (expect_n < 16) {
                    expect[expect_n++] = argv[i];
                }
            }
        } else if (strcmp(argv[i], "--expect-preedit") == 0) {
            while (i + 1 < argc && strncmp(argv[i + 1], "--", 2) != 0) {
                i++;
                if (expect_preedit_n < 8) {
                    expect_preedit[expect_preedit_n++] = argv[i];
                }
            }
        } else if (strcmp(argv[i], "--reject-preedit") == 0) {
            while (i + 1 < argc && strncmp(argv[i + 1], "--", 2) != 0) {
                i++;
                if (reject_preedit_n < 8) {
                    reject_preedit[reject_preedit_n++] = argv[i];
                }
            }
        }
    }

    sd_bus *bus = NULL;
    int r = sd_bus_open_user(&bus);
    if (r < 0) {
        fprintf(stderr, "sd_bus_open_user: %s\n", strerror(-r));
        return 2;
    }

    /* CreateInputContext(a(ss)) -> (oay) */
    sd_bus_message *m = NULL;
    sd_bus_message *reply = NULL;
    sd_bus_error err = SD_BUS_ERROR_NULL;
    r = sd_bus_message_new_method_call(bus, &m, kService,
                                       "/org/freedesktop/portal/inputmethod",
                                       kIMMethodIface, "CreateInputContext");
    if (r < 0) {
        fprintf(stderr, "new_method_call: %s\n", strerror(-r));
        return 2;
    }
    sd_bus_message_open_container(m, 'a', "(ss)");
    sd_bus_message_append(m, "(ss)", "program", "rstype-e2e");
    sd_bus_message_close_container(m);
    r = sd_bus_call(bus, m, 3000000, &err, &reply);
    sd_bus_message_unref(m);
    if (r < 0) {
        fprintf(stderr, "CreateInputContext: %s (%s / %s)\n", strerror(-r), err.name,
                err.message ? err.message : "");
        return 2;
    }
    char path[128] = {0};
    const char *sig = sd_bus_message_get_signature(reply, true);
    fprintf(stderr, "reply sig=%s\n", sig ? sig : "(null)");
    const char *opath = NULL;
    r = sd_bus_message_read(reply, "o", &opath);
    if (r < 0) {
        /* 若返回值被包在 struct 里，先进入 struct 再读 */
        sd_bus_message_rewind(reply, true);
        r = sd_bus_message_enter_container(reply, 'r', NULL);
        if (r >= 0) {
            r = sd_bus_message_read(reply, "o", &opath);
        }
    }
    if (r < 0 || !opath) {
        fprintf(stderr, "read path failed: %s\n", strerror(-r));
        return 2;
    }
    snprintf(path, sizeof(path), "%s", opath);
    sd_bus_message_unref(reply);
    reply = NULL;
    fprintf(stderr, "IC path: %s\n", path);

    char matchbuf[256];
    snprintf(matchbuf, sizeof(matchbuf),
             "type='signal',interface='%s',member='CommitString'", kICInterface);
    sd_bus_add_match(bus, NULL, matchbuf, on_commit, NULL);
    snprintf(matchbuf, sizeof(matchbuf),
             "type='signal',interface='%s',member='UpdateFormattedPreedit'", kICInterface);
    sd_bus_add_match(bus, NULL, matchbuf, on_preedit, NULL);

    /* 能力：Preedit (1<<1) */
    sd_bus_error e2 = SD_BUS_ERROR_NULL;
    r = sd_bus_call_method(bus, kService, path, kICInterface,
                           "SetCapability", &e2, NULL, "t", (uint64_t)2);
    if (r < 0) {
        fprintf(stderr, "SetCapability failed: %s (%s / %s)\n", strerror(-r), e2.name, e2.message ? e2.message : "");
    }
    sd_bus_error_free(&e2);
    e2 = (sd_bus_error)SD_BUS_ERROR_NULL;
    r = sd_bus_call_method(bus, kService, path, kICInterface,
                           "FocusIn", &e2, NULL, "");
    if (r < 0) {
        fprintf(stderr, "FocusIn failed: %s (%s)\n", strerror(-r), e2.message ? e2.message : "");
    }
    sd_bus_error_free(&e2);
    e2 = (sd_bus_error)SD_BUS_ERROR_NULL;
    /* 切到 RsType 输入法（等价于用户按 Ctrl+Space 切到 rstype；首个输入法项是键盘布局） */
    e2 = (sd_bus_error)SD_BUS_ERROR_NULL;
    r = sd_bus_call_method(bus, "org.fcitx.Fcitx5", "/controller",
                           "org.fcitx.Fcitx.Controller1", "SetCurrentIM", &e2, NULL,
                           "s", "rstype");
    if (r < 0) {
        fprintf(stderr, "SetCurrentIM failed: %s (%s)\n", strerror(-r), e2.message ? e2.message : "");
        sd_bus_error_free(&e2);
    }
    e2 = (sd_bus_error)SD_BUS_ERROR_NULL;
    /* 让焦点/输入法切换生效 */
    for (int i = 0; i < 8; i++) {
        while (sd_bus_process(bus, NULL) > 0) {
        }
        usleep(20 * 1000);
    }

    for (const char *p = keys; *p; p++) {
        uint32_t key_state = 0;
        char key_ch = *p;
        if (key_ch == '~' && p[1]) {
            /* `~x`：以 Shift 状态（KeyState::Shift = 1）发送字母 x 的大写键 */
            p++;
            key_ch = *p;
            key_state = 1u;
            if (key_ch >= 'a' && key_ch <= 'z') {
                key_ch = (char)(key_ch - 'a' + 'A');
            }
        }
        uint32_t kv;
        int is_release = 0;
        if (key_ch == '\x03' || key_ch == '\x04') {
            /* \x03 / \x04：Shift_L 按下 / 松开（测试组合中单按 Shift 上屏原始字母） */
            kv = 0xffe1;
            is_release = (key_ch == '\x04');
        } else {
            kv = char_to_keysym(key_ch);
        }
        sd_bus_message *kr = NULL;
        r = sd_bus_call_method(bus, kService, path, kICInterface,
                               "ProcessKeyEvent", &e2, &kr, "uuubu", kv, 0u, key_state, (uint32_t)is_release, 0u);
        if (r < 0) {
            fprintf(stderr, "ProcessKeyEvent(%u): %s (%s / %s)\n", kv, strerror(-r), e2.name, e2.message ? e2.message : "");
            sd_bus_error_free(&e2);
            break;
        }
        int handled = 0;
        sd_bus_message_read(kr, "b", &handled);
        if (getenv("RSTYPE_E2E_DEBUG")) {
            fprintf(stderr, "key %u r=%d handled=%d\n", kv, r, handled);
        }
        sd_bus_message_unref(kr);
        for (int i = 0; i < 5; i++) {
            while (sd_bus_process(bus, NULL) > 0) {
            }
            usleep(12 * 1000);
        }
    }
    for (int i = 0; i < 40; i++) {
        while (sd_bus_process(bus, NULL) > 0) {
        }
        usleep(25 * 1000);
    }

    sd_bus_call_method(bus, kService, path, kICInterface, "DestroyIC", NULL, NULL, "");
    sd_bus_flush_close_unref(bus);

    /* 期望检查：按顺序出现在提交文本流中 */
    int failed = 0;
    size_t pos = 0;
    for (int i = 0; i < expect_n; i++) {
        char *hit = strstr(g_commits + pos, expect[i]);
        if (!hit) {
            fprintf(stderr, "EXPECT-FAIL: 未找到「%s」（实际提交: %s）\n", expect[i], g_commits);
            failed = 1;
        } else {
            pos = (size_t)(hit - g_commits) + strlen(expect[i]);
        }
    }
    for (int i = 0; i < expect_preedit_n; i++) {
        if (!has_preedit_entry(expect_preedit[i])) {
            fprintf(stderr, "EXPECT-PREEDIT-FAIL: 未观察到预编辑「%s」\n", expect_preedit[i]);
            failed = 1;
        }
    }
    for (int i = 0; i < reject_preedit_n; i++) {
        if (has_preedit_entry(reject_preedit[i])) {
            fprintf(stderr, "REJECT-PREEDIT-FAIL: 不应出现预编辑「%s」\n", reject_preedit[i]);
            failed = 1;
        }
    }
    if (expect_n > 0 && !failed) {
        printf("PASS: %s\n", g_commits);
    }
    return failed;
}
