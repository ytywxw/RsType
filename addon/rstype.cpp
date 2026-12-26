/*
 * RsType fcitx5 插件（薄壳）：把 fcitx5 的按键/输入框事件转给 Rust 引擎（C ABI），
 * 并把候选、预编辑、状态栏更新到 fcitx5 的 InputPanel。
 *
 * 设计约定见 docs/平台适配契约-platform-ime.md 与 docs/插件能力接口与宿主契约-v0.md：
 *  - 本文件不写业务逻辑（切分、解码、候选组织、学习都在 Rust 侧）；
 *  - 只做：按键映射、中/英切换、UI 更新、生命周期管理，以及执行引擎返回的动作
 *    （标点/配对/全角决策在 rstype-core，经 FFI 返回结构化动作，addon 不写业务分支）。
 */
#include <algorithm>
#include <atomic>
#include <cctype>
#include <chrono>
#include <sys/socket.h>
#include <sys/un.h>
#include <sys/wait.h>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <cstdint>
#include <fcntl.h>
#include <cerrno>
#include <memory>
#include <mutex>
#include <thread>
#include <string>
#include <unordered_map>
#include <unistd.h>
#include <vector>
#include <fcitx/addonfactory.h>
#include <fcitx/addoninstance.h>
#include <fcitx/action.h>
#include <fcitx/addonmanager.h>
#include <fcitx/candidatelist.h>
#include <fcitx/event.h>
#include <fcitx/inputcontext.h>
#include <fcitx/inputcontextmanager.h>
#include <fcitx/inputmethodengine.h>
#include <fcitx/inputmethodentry.h>
#include <fcitx/inputpanel.h>
#include <fcitx/instance.h>
#include <fcitx/statusarea.h>
#include <fcitx/userinterface.h>
#include <fcitx/userinterfacemanager.h>
#include <ctime>
#include <fcitx-utils/capabilityflags.h>
#include <fcitx-utils/event.h>
#include <fcitx-utils/key.h>
#include <fcitx-utils/keysym.h>
#include <fcitx-utils/log.h>
#include <fcitx-utils/textformatflags.h>
#include <gio/gio.h>
#include "rstype.h"
namespace fcitx {
namespace {
// 把 fcitx5 KeySym 归一成与平台无关的 ASCII 码（标点决策在 rstype-core::punct）；
// 这些标点/括号键的 KeySym 值与 ASCII 码一致，返回 0 表示非此类键（引号由 rstype_punct_quote 处理）。
uint32_t punctCode(KeySym sym) {
    switch (sym) {
    case ',': case '.': case '?': case '!': case ':': case ';': case '(': case ')':
    case '[': case ']': case '{': case '}': case '<': case '>': case '~': case '`':
    case '_': case '$': case '\\':
        return static_cast<uint32_t>(sym);
    default: return 0;
    }
}
bool isPunctKeySym(KeySym sym) { return punctCode(sym) != 0; }
// 把 fcitx5 KeySym 翻译成平台无关的统计键码（可见 ASCII 原样，其余映射到固定功能键码；
// 具体计数与落盘都在 Rust 侧，addon 只做转发）。
uint32_t statsKeyCode(KeySym sym) {
    if (sym >= 0x20 && sym <= 0x7e) {
        return static_cast<uint32_t>(sym);
    }
    switch (sym) {
    case FcitxKey_Return: case FcitxKey_KP_Enter: return RSTYPE_STAT_KEY_ENTER;
    case FcitxKey_BackSpace:
        return RSTYPE_STAT_KEY_BACKSPACE;
    case FcitxKey_Delete:
        return RSTYPE_STAT_KEY_DELETE;
    case FcitxKey_Tab: case FcitxKey_ISO_Left_Tab: return RSTYPE_STAT_KEY_TAB;
    case FcitxKey_Escape:
        return RSTYPE_STAT_KEY_ESC;
    case FcitxKey_Left:
        return RSTYPE_STAT_KEY_LEFT;
    case FcitxKey_Right:
        return RSTYPE_STAT_KEY_RIGHT;
    case FcitxKey_Up:
        return RSTYPE_STAT_KEY_UP;
    case FcitxKey_Down:
        return RSTYPE_STAT_KEY_DOWN;
    // 修饰键不区分左右（左右 Shift 合并到 shift，左右 Ctrl/Alt/Win 各自合并）
    case FcitxKey_Shift_L: case FcitxKey_Shift_R: return RSTYPE_STAT_KEY_SHIFT;
    case FcitxKey_Caps_Lock: return RSTYPE_STAT_KEY_CAPSLOCK;
    case FcitxKey_Control_L: case FcitxKey_Control_R: return RSTYPE_STAT_KEY_CTRL;
    case FcitxKey_Alt_L: case FcitxKey_Alt_R: return RSTYPE_STAT_KEY_ALT;
    case FcitxKey_Super_L: case FcitxKey_Super_R: case FcitxKey_Meta_L: case FcitxKey_Meta_R: return RSTYPE_STAT_KEY_WIN;
    case FcitxKey_Menu: return RSTYPE_STAT_KEY_MENU;
    default:
        return 0xffffffffu;
    }
}
// ---- 剪贴板服务 IPC 客户端（RF-05）----
//
// X11 剪贴板读取、PNG 落盘、图片写回/粘贴与历史持久化已外移到独立进程
// rstype-clipboardd；addon 只通过 Unix socket 请求它（短连接、u32 大端长度前缀帧）。
// 服务不可用时引擎显示降级提示「剪贴板历史不可用」，不影响正常打字；
// 并按 30 秒节流尝试异步拉起服务（autostart 之外的兜底）。
static long long steadyNowMs() {
    return std::chrono::duration_cast<std::chrono::milliseconds>(
               std::chrono::steady_clock::now().time_since_epoch())
        .count();
}
static std::string clipboarddSocketPath() {
    const char *env = std::getenv("RSTYPE_CLIPBOARDD_SOCK");
    if (env && *env) return env;
    const char *cache = std::getenv("XDG_CACHE_HOME");
    const char *home = std::getenv("HOME");
    std::string base = (cache && *cache) ? cache : ((home && *home) ? std::string(home) + "/.cache" : "/tmp");
    return base + "/rstype/clipboardd.sock";
}
static std::string hexEncode(const std::string &s) {
    static const char *kHex = "0123456789abcdef";
    std::string out;
    out.reserve(s.size() * 2);
    for (unsigned char c : s) {
        out.push_back(kHex[c >> 4]);
        out.push_back(kHex[c & 0x0f]);
    }
    return out;
}
static bool hexDecode(const std::string &s, std::string &out) {
    if (s.size() % 2 != 0) {
        return false;
    }
    auto val = [](char c) -> int {
        if (c >= '0' && c <= '9') return c - '0';
        if (c >= 'a' && c <= 'f') return c - 'a' + 10;
        if (c >= 'A' && c <= 'F') return c - 'A' + 10;
        return -1;
    };
    out.clear();
    out.reserve(s.size() / 2);
    for (size_t i = 0; i < s.size(); i += 2) {
        int hi = val(s[i]);
        int lo = val(s[i + 1]);
        if (hi < 0 || lo < 0) {
            return false;
        }
        out.push_back(static_cast<char>((hi << 4) | lo));
    }
    return true;
}
static void clipboarddTrySpawn() {
    static std::atomic<long long> lastAttemptMs{0};
    const long long now = steadyNowMs();
    long long prev = lastAttemptMs.load();
    if (now - prev < 30000) {
        return;
    }
    if (!lastAttemptMs.compare_exchange_strong(prev, now)) {
        return;
    }
    const pid_t pid = fork();
    if (pid == 0) {
        setsid();
        if (fork() != 0) _exit(0);
        const int devnull = open("/dev/null", O_RDWR);
        if (devnull >= 0) {
            dup2(devnull, 0); dup2(devnull, 1); dup2(devnull, 2);
            if (devnull > 2) close(devnull);
        }
        const char *envBin = std::getenv("RSTYPE_CLIPBOARDD_BIN");
        if (envBin && *envBin) {
            execl(envBin, "rstype-clipboardd", "serve", static_cast<char *>(nullptr));
        }
        const char *home = std::getenv("HOME");
        if (home && *home) {
            const std::string p = std::string(home) + "/.local/bin/rstype-clipboardd";
            execl(p.c_str(), "rstype-clipboardd", "serve", static_cast<char *>(nullptr));
        }
        execl("/usr/bin/rstype-clipboardd", "rstype-clipboardd", "serve",
              static_cast<char *>(nullptr));
        execlp("rstype-clipboardd", "rstype-clipboardd", "serve", static_cast<char *>(nullptr));
        _exit(127);
    }
    if (pid > 0) {
        int status = 0;
        waitpid(pid, &status, 0);
    }
}
// 托盘菜单「切换输入法环境」：异步拉起 rstype-config 切换当前用户模式（不阻塞按键/UI）。
static void envSwitchSpawn() {
    const pid_t pid = fork();
    if (pid == 0) {
        setsid();
        if (fork() != 0) _exit(0);
        const int devnull = open("/dev/null", O_RDWR);
        if (devnull >= 0) {
            dup2(devnull, 0); dup2(devnull, 1); dup2(devnull, 2);
            if (devnull > 2) close(devnull);
        }
        const char *envBin = std::getenv("RSTYPE_CONFIG_BIN");
        if (envBin && *envBin) execl(envBin, "rstype-config", "env", "toggle", static_cast<char *>(nullptr));
        execl("/usr/bin/rstype-config", "rstype-config", "env", "toggle", static_cast<char *>(nullptr));
        const char *home = std::getenv("HOME");
        if (home && *home) {
            const std::string p = std::string(home) + "/.local/bin/rstype-config";
            execl(p.c_str(), "rstype-config", "env", "toggle", static_cast<char *>(nullptr));
        }
        execlp("rstype-config", "rstype-config", "env", "toggle", static_cast<char *>(nullptr));
        _exit(127);
    }
    if (pid > 0) {
        int status = 0;
        waitpid(pid, &status, 0);
    }
}
static bool clipboarddRequest(const std::string &cmd, std::string &reply, int timeoutMs = 600) {
    const std::string sockPath = clipboarddSocketPath();
    const int fd = socket(AF_UNIX, SOCK_STREAM | SOCK_CLOEXEC, 0);
    if (fd < 0) {
        return false;
    }
    struct timeval tv;
    tv.tv_sec = timeoutMs / 1000;
    tv.tv_usec = (timeoutMs % 1000) * 1000;
    setsockopt(fd, SOL_SOCKET, SO_RCVTIMEO, &tv, sizeof(tv));
    setsockopt(fd, SOL_SOCKET, SO_SNDTIMEO, &tv, sizeof(tv));
    struct sockaddr_un addr;
    std::memset(&addr, 0, sizeof(addr));
    addr.sun_family = AF_UNIX;
    if (sockPath.size() >= sizeof(addr.sun_path)) {
        close(fd);
        return false;
    }
    std::strncpy(addr.sun_path, sockPath.c_str(), sizeof(addr.sun_path) - 1);
    if (connect(fd, reinterpret_cast<struct sockaddr *>(&addr), sizeof(addr)) != 0) {
        close(fd);
        clipboarddTrySpawn();
        return false;
    }
    auto writeAll = [&](const char *buf, size_t n) {
        size_t off = 0;
        while (off < n) {
            const ssize_t w = ::send(fd, buf + off, n - off, MSG_NOSIGNAL);
            if (w <= 0) {
                return false;
            }
            off += static_cast<size_t>(w);
        }
        return true;
    };
    auto readAll = [&](char *buf, size_t n) {
        size_t off = 0;
        while (off < n) {
            const ssize_t r = ::recv(fd, buf + off, n - off, 0);
            if (r <= 0) {
                return false;
            }
            off += static_cast<size_t>(r);
        }
        return true;
    };
    const uint32_t len = static_cast<uint32_t>(cmd.size());
    const unsigned char hdr[4] = {static_cast<unsigned char>(len >> 24), static_cast<unsigned char>(len >> 16),
                                  static_cast<unsigned char>(len >> 8), static_cast<unsigned char>(len)};
    bool ok = writeAll(reinterpret_cast<const char *>(hdr), 4) &&
              writeAll(cmd.data(), cmd.size());
    std::string out;
    unsigned char rh[4];
    if (ok && readAll(reinterpret_cast<char *>(rh), 4)) {
        const uint32_t rlen = (static_cast<uint32_t>(rh[0]) << 24) |
                              (static_cast<uint32_t>(rh[1]) << 16) |
                              (static_cast<uint32_t>(rh[2]) << 8) |
                              static_cast<uint32_t>(rh[3]);
        if (rlen <= 8u * 1024 * 1024) {
            out.resize(rlen);
            if (rlen == 0 || readAll(&out[0], rlen)) {
                reply = std::move(out);
            } else {
                ok = false;
            }
        } else {
            ok = false;
        }
    } else {
        ok = false;
    }
    close(fd);
    return ok;
}
static void clipboarddNotify(const std::string &cmd) {
    std::string reply;
    clipboarddRequest(cmd, reply, 120);
}
// 当前剪贴板面板选中的条目 key（文本内容或图片路径）；不在面板中返回 false。
static bool currentClipboardKey(RsEngine *engine, std::string &key) {
    if (!engine || !rstype_is_clipboard_panel(engine)) {
        return false;
    }
    const char *t = rstype_candidate_text(engine, rstype_cursor(engine));
    if (!t || !*t) {
        return false;
    }
    key = t;
    return true;
}
// 打开 v 面板前向服务发一次 SYNC（读取系统剪贴板 + 取回完整历史）。
// 返回 false 表示服务不可达（调用方设置降级提示）。
static bool syncClipboardFromService(RsEngine *engine) {
    std::string reply;
    if (!clipboarddRequest("SYNC", reply, 700)) {
        return false;
    }
    if (reply.compare(0, 4, "LIST") != 0 || (reply.size() > 4 && reply[4] != '\n')) {
        return false;
    }
    rstype_clipboard_sync_begin(engine);
    size_t pos = reply.find('\n');
    if (pos != std::string::npos) {
        pos += 1;
        while (pos <= reply.size()) {
            const size_t nl = reply.find('\n', pos);
            const std::string line = (nl == std::string::npos) ? reply.substr(pos) : reply.substr(pos, nl - pos);
            pos = (nl == std::string::npos) ? reply.size() + 1 : nl + 1;
            if (line.empty()) continue;
            const size_t t1 = line.find('\t');
            if (t1 == std::string::npos) continue;
            const size_t t2 = line.find('\t', t1 + 1);
            if (t2 == std::string::npos) continue;
            const size_t t3 = line.find('\t', t2 + 1);
            if (t3 == std::string::npos) continue;
            const std::string kind = line.substr(0, t1);
            std::string key;
            if (!hexDecode(line.substr(t1 + 1, t2 - t1 - 1), key)) continue;
            const bool pinned = line.substr(t2 + 1, t3 - t2 - 1) == "1";
            const unsigned long long ts = std::strtoull(line.substr(t3 + 1).c_str(), nullptr, 10);
            const uint32_t flags =
                (pinned ? 1u : 0u) | (kind == "IMAGE" ? 2u : 0u);
            rstype_clipboard_sync_entry(engine, key.c_str(), static_cast<uint64_t>(ts), flags);
        }
    }
    rstype_clipboard_sync_commit(engine);
    return true;
}
// ---- 输入服务 org.rstype.Input 适配层客户端（RF-07）----
//
// rstype-inputd 监听 Unix socket 并对外提供 D-Bus org.rstype.Input（SetMode/Mode/Version）。
// addon 作为客户端保持一条长连接：收到 SET_MODE 时只写入原子 pendingMode，
// 由主线程在下一次 keyEvent 开头应用并刷新状态栏（不跨线程碰引擎/UI）；
// 用户单按 Shift 或点击状态栏切换模式后通过 MODE 行上报。
struct InputdBridge {
    std::atomic<int> pendingMode{-1};  // -1 无，0 中文，1 英文
    std::atomic<int> reportedMode{0};  // 主线程维护：0 中文，1 英文（HELLO 上报用）
    std::atomic<int> fd{-1};
    std::mutex writeMu;
    std::atomic<bool> stop{false};
};
static std::string inputdSocketPath() {
    const char *env = std::getenv("RSTYPE_INPUTD_SOCK");
    if (env && *env) return env;
    const char *cache = std::getenv("XDG_CACHE_HOME");
    const char *home = std::getenv("HOME");
    std::string base = (cache && *cache) ? cache : ((home && *home) ? std::string(home) + "/.cache" : "/tmp");
    return base + "/rstype/inputd.sock";
}
static void inputdBridgeStart(const std::shared_ptr<InputdBridge> &b) {
    std::thread([b]() {
        while (!b->stop.load()) {
            const std::string path = inputdSocketPath();
            const int fd = socket(AF_UNIX, SOCK_STREAM | SOCK_CLOEXEC, 0);
            if (fd < 0) {
                std::this_thread::sleep_for(std::chrono::milliseconds(1000));
                continue;
            }
            sockaddr_un addr{};
            addr.sun_family = AF_UNIX;
            bool ok = path.size() < sizeof(addr.sun_path);
            if (ok) {
                std::strncpy(addr.sun_path, path.c_str(), sizeof(addr.sun_path) - 1);
                ok = connect(fd, reinterpret_cast<sockaddr *>(&addr), sizeof(addr)) == 0;
            }
            if (!ok) {
                close(fd);
                std::this_thread::sleep_for(std::chrono::milliseconds(1000));
                continue;
            }
            char hello[64];
            const int hlen = std::snprintf(hello, sizeof(hello), "HELLO\t%d\t%s\n",
                                           static_cast<int>(getpid()),
                                           b->reportedMode.load() == 1 ? "en" : "cn");
            if (hlen > 0) {
                (void)::send(fd, hello, static_cast<size_t>(hlen), MSG_NOSIGNAL);
            }
            b->fd.store(fd);
            std::string buf;
            char tmp[256];
            while (!b->stop.load()) {
                const ssize_t n = ::recv(fd, tmp, sizeof(tmp), 0);
                if (n <= 0) {
                    break;
                }
                buf.append(tmp, static_cast<size_t>(n));
                size_t nl;
                while ((nl = buf.find('\n')) != std::string::npos) {
                    const std::string line = buf.substr(0, nl);
                    buf.erase(0, nl + 1);
                    if (line.rfind("SET_MODE\t", 0) == 0) {
                        const std::string mode = line.substr(9);
                        b->pendingMode.store(mode == "en" ? 1 : 0);
                    }
                }
            }
            b->fd.store(-1);
            close(fd);
            if (b->stop.load()) {
                break;
            }
            std::this_thread::sleep_for(std::chrono::milliseconds(800));
        }
    }).detach();
}
static void inputdBridgeStop(const std::shared_ptr<InputdBridge> &b) {
    b->stop.store(true);
    const int fd = b->fd.load();
    if (fd >= 0) {
        ::shutdown(fd, SHUT_RDWR);
    }
}
static void inputdBridgeReportMode(const std::shared_ptr<InputdBridge> &b, bool english) {
    const int cur = english ? 1 : 0;
    const int prev = b->reportedMode.exchange(cur);
    if (prev == cur) {
        return;
    }
    const int fd = b->fd.load();
    if (fd < 0) {
        return;
    }
    const char *msg = english ? "MODE\ten\n" : "MODE\tcn\n";
    std::lock_guard<std::mutex> lk(b->writeMu);
    (void)::send(fd, msg, std::strlen(msg), MSG_NOSIGNAL);
}
// 剪贴板面板候选预览宽度（汉字宽），与 core 的 CLIPBOARD_PREVIEW_UNITS 一致。
constexpr double kClipboardPreviewUnits = 8.0;
// 候选条显示截断：按显示宽度估算（中文/全角=1，ASCII≈0.55）限制在约 24 个汉字宽，
// 避免剪贴板等长文本撑爆候选窗；换行/制表符转为空格，超出加 …。
// 只影响显示文本，选中上屏仍使用引擎里的完整文本。
std::string displayCandidateText(const std::string &text, double maxUnits = 20.0) {
    std::string out;
    out.reserve(std::min<size_t>(text.size(), 100));
    double units = 0.0;
    bool truncated = false;
    for (size_t i = 0; i < text.size();) {
        unsigned char c = static_cast<unsigned char>(text[i]);
        size_t len = 1;
        if ((c & 0xE0) == 0xC0) {
            len = 2;
        } else if ((c & 0xF0) == 0xE0) {
            len = 3;
        } else if ((c & 0xF8) == 0xF0) {
            len = 4;
        }
        if (i + len > text.size()) {
            break;
        }
        if (len == 1 && (text[i] == '\n' || text[i] == '\r' || text[i] == '\t')) {
            if (!out.empty() && out.back() != ' ') {
                out.push_back(' ');
                units += 0.3;
            }
            i += len;
            continue;
        }
        const double w = len == 1 ? (text[i] == ' ' ? 0.3 : 0.55) : 1.0;
        if (units + w > maxUnits + 1e-6) {
            truncated = true;
            break;
        }
        out.append(text, i, len);
        units += w;
        i += len;
    }
    if (truncated) {
        while (!out.empty() && out.back() == ' ') {
            out.pop_back();
        }
        out += "…";
    }
    return out;
}
// 从图片历史路径（img-1920x1080-hash.png）生成候选显示文本：「图片 1920×1080」。
std::string clipboardImageLabel(const std::string &path) {
    const size_t slash = path.find_last_of('/');
    const std::string name = slash == std::string::npos ? path : path.substr(slash + 1);
    if (name.rfind("img-", 0) == 0) {
        const size_t dash = name.find('-', 4);
        if (dash != std::string::npos) {
            const std::string wh = name.substr(4, dash - 4);
            const size_t xpos = wh.find('x');
            if (xpos != std::string::npos) {
                return "图片 " + wh.substr(0, xpos) + "×" + wh.substr(xpos + 1);
            }
        }
    }
    return "图片";
}
std::string lowerAscii(std::string s) {
    for (auto &c : s) {
        c = static_cast<char>(std::tolower(static_cast<unsigned char>(c)));
    }
    return s;
}
bool isUkuiMenuProgram(InputContext *ic) {
    if (!ic) {
        return false;
    }
    const std::string p = lowerAscii(ic->program());
    return p.find("ukui-menu") != std::string::npos ||
           p.find("ukui_menu") != std::string::npos ||
           p.find("ukuimenu") != std::string::npos;
}
bool isTextKeySym(KeySym sym) {
    // 字母、数字与可见 ASCII 符号（不含空格/控制键）；用于判断是否开始键入
    return sym >= 0x21 && sym <= 0x7e;
}
} // namespace
class RsTypeEngine;

class RsTypeState {
public:
    RsTypeState() : engine(rstype_engine_new(nullptr, nullptr)) {}
    ~RsTypeState() { if (engine) rstype_engine_free(engine); }
    RsEngine *engine = nullptr;
    ICUUID uuid{};
    bool shiftPressed = false;
    bool shiftUsed = false;
    long long shiftPressMs = 0;
    // ukui-menu 开始菜单：第一次键入前是否需要自动点击聚焦搜索框（失焦/重新打开后复位）
    bool ukuiMenuFocused = false;
    // 自动补全的右半字符栈（括号/引号的右半）；再次按对应右半键时跳过已有右字符，
    // 光标移动/焦点切换后清空。
    // 上一个直接输出的字符是否为数字（数字内 . , : 等保持半角）
};

class RsTypeCandidateWord : public CandidateWord {
public:
    RsTypeCandidateWord(RsTypeEngine *owner, uint32_t index, std::string text)
        : CandidateWord(Text(text)), owner_(owner), index_(index) {}
    void select(InputContext *inputContext) const override;
private:
    RsTypeEngine *owner_;
    uint32_t index_;
};

class RsTypeCandidateList : public CommonCandidateList {
public:
    RsTypeCandidateList(RsTypeEngine *owner, InputContext *ic, bool expanded = false,
                        int gridPage = 0, int gridPageCount = 1)
        : owner_(owner), ic_(ic), expanded_(expanded), gridPage_(gridPage),
          gridPageCount_(gridPageCount) {}
    void setPage(int page) override;
    int gridColumns() const override { return 6; }
    int gridSpan(int idx) const override {
        return idx >= 0 && static_cast<size_t>(idx) < gridSpans_.size()
                   ? gridSpans_[static_cast<size_t>(idx)]
                   : 1;
    }
    void setGridSpans(std::vector<int> spans) { gridSpans_ = std::move(spans); }
    bool hasPrev() const override { return gridPage_ > 0; }
    bool hasNext() const override { return gridPage_ + 1 < gridPageCount_; }
    void prev() override;
    void next() override;
private:
    RsTypeEngine *owner_;
    InputContext *ic_;
    bool expanded_ = false;
    int gridPage_ = 0;
    int gridPageCount_ = 1;
    std::vector<int> gridSpans_;
};
// 托盘图标按 UKUI「窗口外观」选择：仅「浅色」(ukui-light) 任务栏为浅色，用深底镂空 rstype-tray-dark；
// 「深浅」(ukui-default，任务栏深色) 与「深色」(ukui-dark) 用浅底镂空 rstype-tray-light；自动跟随生效样式。
std::string trayIconName() {
    static GSettings *style = [] {
        auto *src = g_settings_schema_source_get_default();
        auto *sc = src ? g_settings_schema_source_lookup(src, "org.ukui.style", TRUE) : nullptr;
        const bool ok = sc && g_settings_schema_has_key(sc, "style-name");
        if (sc) g_settings_schema_unref(sc);
        return ok ? g_settings_new("org.ukui.style") : nullptr;
    }();
    if (style) {
        gchar *raw = g_settings_get_string(style, "style-name");
        const std::string n = raw ? raw : "";
        g_free(raw);
        return n == "ukui-light" ? "rstype-tray-dark" : "rstype-tray-light";
    }
    const char *gtk = std::getenv("GTK_THEME");
    return gtk && std::strstr(gtk, "dark") ? "rstype-tray-light" : "rstype-tray-dark";
}
// fcitx5 薄适配层：只处理按键/输入框事件转发、动作执行、候选窗/预编辑/auxDown 呈现、
// 状态栏动作与生命周期；业务判定全部在 Rust 侧（见 docs/平台适配契约-platform-ime.md）。
class RsTypeEngine : public InputMethodEngineV2 {
public:
    // 托盘图标固定为品牌圆形镂空徽标（不随中/英切换）：按 UKUI 窗口外观选深浅底（见 trayIconName）；
    // 状态提示由输入框附近的气泡承担。
    std::string subModeIconImpl(const InputMethodEntry &, InputContext &) override
    { return trayIconName(); }
    explicit RsTypeEngine(Instance *instance) : instance_(instance) {
        bridge_ = std::make_shared<InputdBridge>();
        inputdBridgeStart(bridge_);
        langAction_.setShortText("中"); langAction_.setLongText("切换中/英文");
        langAction_.connect<SimpleAction::Activated>([this](InputContext *ic) {
            english_ = !english_;
            if (ic) {
                auto it = states_.find(ic);
                if (it != states_.end() && it->second && it->second->engine &&
                    rstype_is_composing(it->second->engine)) {
                    rstype_reset(it->second->engine);
                    updateUI(ic);
                }
            }
            syncStatusAction(ic); notifyMode(ic);
        });
        punctAction_.setShortText("全角标点"); punctAction_.setLongText("切换全角/半角标点");
        punctAction_.setCheckable(true);
        punctAction_.connect<SimpleAction::Activated>([this](InputContext *ic) {
            punctOverrideSet_ = true;
            punctHalf_ = !punctHalf_;
            if (ic) {
                auto it = states_.find(ic);
                if (it != states_.end() && it->second && it->second->engine) {
                    rstype_set_punctuation_style(it->second->engine, punctHalf_ ? 1 : 0);
                }
            }
            syncStatusAction(ic);
        });
        envAction_.setShortText("切换输入法环境"); envAction_.setLongText("切换到系统输入法或切回 RsType（仅当前用户，切换后需重开应用）");
        envAction_.connect<SimpleAction::Activated>([](InputContext *) { envSwitchSpawn(); });
        tradAction_.setShortText("繁体输出"); tradAction_.setLongText("切换简体/繁体输出"); tradAction_.setCheckable(true);
        tradAction_.connect<SimpleAction::Activated>([this](InputContext *ic) { toggleTrad(ic); });
        sepInput_.setSeparator(true); sepTools_.setSeparator(true);
        SimpleAction *regs[] = {&langAction_, &punctAction_, &envAction_, &tradAction_, &sepInput_, &sepTools_};
        const char *regIds[] = {"rstype-toggle-language", "rstype-toggle-punct", "rstype-env-toggle", "rstype-toggle-trad", "rstype-sep-input", "rstype-sep-tools"};
        for (size_t i = 0; i < 6; ++i) instance_->userInterfaceManager().registerAction(regIds[i], regs[i]);
        // 托盘/状态栏菜单也常驻一份动作：无焦点输入框或当前上下文非 RsType 时仍可操作
        if (auto *d = instance_->inputContextManager().dummyInputContext()) for (auto *a : regs) d->statusArea().addAction(StatusGroup::InputMethod, a);
        (void)instance_->watchEvent(
            EventType::InputContextDestroyed, EventWatcherPhase::Default,
            [this](Event &event) {
                auto &icEvent = static_cast<InputContextEvent &>(event);
                states_.erase(icEvent.inputContext());
            });
        // 失焦后光标位置不可知，清空自动配对状态
        (void)instance_->watchEvent(
            EventType::InputContextFocusOut, EventWatcherPhase::Default,
            [this](Event &event) {
                auto &icEvent = static_cast<InputContextEvent &>(event);
                auto it = states_.find(icEvent.inputContext());
                if (it != states_.end() && it->second) {
                    if (it->second->engine) {
                        rstype_punct_clear_pending(it->second->engine);
                        if (rstype_translate_active(it->second->engine)) rstype_translate_abort(it->second->engine);
                        if (rstype_voice_active(it->second->engine)) rstype_voice_abort(it->second->engine);
                    }
                    it->second->ukuiMenuFocused = false;
                }
            });
    }
    ~RsTypeEngine() override {
        translateTimer_.reset();
        if (bridge_) inputdBridgeStop(bridge_);
        states_.clear(); rstype_stats_flush();
        if (auto *d = instance_->inputContextManager().dummyInputContext())
            for (auto *a : {&langAction_, &punctAction_, &envAction_, &tradAction_, &sepInput_, &sepTools_}) d->statusArea().removeAction(a);
        for (auto *a : {&langAction_, &punctAction_, &envAction_, &tradAction_, &sepInput_, &sepTools_}) instance_->userInterfaceManager().unregisterAction(a);
    }
    // fcitx5 的 ReloadAddonConfig("rstype") 会调用这里：设置窗口保存后立即重载配置/常用语/用户词库
    void reloadConfig() override {
        for (auto &kv : states_) {
            if (kv.second && kv.second->engine) {
                rstype_engine_reload(kv.second->engine, nullptr);
                rstype_reset(kv.second->engine);
            }
        }
        // 注意：不要在这里遍历 states_ 去操作 statusArea。部分输入上下文可能已被销毁/切换，
        // 对其调用 statusArea()/addAction 会在设置窗口保存配置（ReloadAddonConfig）时触发段错误，
        // 导致 fcitx5 崩溃、已打开的 WorkBuddy 等 Electron 应用输入法连接失效。
        punctOverrideSet_ = false;
        syncStatusAction(nullptr);
    }
    void syncStatusAction(InputContext *ic) {
        FCITX_UNUSED(ic);
        // 只更新动作文本；不要在菜单点击回调里触发 StatusArea 刷新/重建，
        // 否则托盘菜单在下次右键时会立即被收起。
        langAction_.setShortText(english_ ? "英" : "中");
        punctAction_.setShortText(punctHalf_ ? "半角标点" : "全角标点");
        punctAction_.setChecked(punctHalf_);
        bool tradOn = false, showBar = true;
        for (auto &kv : states_) if (kv.second && kv.second->engine) { tradOn = rstype_trad_enabled(kv.second->engine) != 0; showBar = rstype_show_status_bar(kv.second->engine) != 0; break; }
        tradAction_.setChecked(tradOn);
        if (auto *da = instance_->inputContextManager().dummyInputContext())
            for (auto *a : {&langAction_, &punctAction_, &envAction_, &tradAction_, &sepInput_, &sepTools_})
                if (showBar) da->statusArea().addAction(StatusGroup::InputMethod, a); else da->statusArea().removeAction(a);
    }
    // 托盘菜单：繁体输出一键开关（写回配置，同一进程内其他输入框引擎同步重载）
    void toggleTrad(InputContext *ic) {
        auto *st = ic ? stateFor(ic, true) : nullptr; if (!st || !st->engine) return;
        rstype_toggle_trad(st->engine);
        for (auto &kv : states_) if (kv.second && kv.second->engine && kv.second.get() != st) rstype_engine_reload(kv.second->engine, nullptr);
        syncStatusAction(ic); updateUI(ic);
    }
    // 把主线程切换后的中/英模式上报给 rstype-inputd（org.rstype.Input 的 Mode() 同步用）
    void notifyMode(InputContext *ic = nullptr) {
        if (bridge_) inputdBridgeReportMode(bridge_, english_);
        auto *dummy = instance_->inputContextManager().dummyInputContext();
        auto *target = (ic && ic != dummy) ? ic : instance_->lastFocusedInputContext();
        if (target && target != dummy && target->hasFocus())
            instance_->showCustomInputMethodInformation(target, english_ ? "英文" : "中文");
    }
    void keyEvent(const InputMethodEntry &entry, KeyEvent &keyEvent) override {
        FCITX_UNUSED(entry);
        auto *ic = keyEvent.inputContext();
        if (!ic) {
            return;
        }
        auto *st = stateFor(ic, true);
        if (!st || !st->engine) {
            return;
        }
        const bool trActive = rstype_translate_active(st->engine) != 0;
        if (trActive || rstype_voice_active(st->engine)) armTranslateTimer();
        // RF-07：应用 org.rstype.Input SetMode 下发的模式（主线程在按键前统一生效）
        if (bridge_) {
            const int pm = bridge_->pendingMode.exchange(-1);
            if (pm >= 0) {
                const bool wantEnglish = (pm == 1);
                if (wantEnglish != english_) { english_ = wantEnglish; syncStatusAction(ic); notifyMode(ic); }
            }
        }
        const Key key = keyEvent.key();
        const KeySym sym = key.sym();
        const KeyStates states = key.states();
        const bool ctrl = states.test(KeyState::Ctrl);
        const bool alt = states.test(KeyState::Alt);
        const bool super = states.test(KeyState::Super);
        const bool shift = states.test(KeyState::Shift);
        const bool release = keyEvent.isRelease();
        // RF-07：按键统计只做计数转发（默认关闭；Rust 侧判定并聚合，不记录内容/序列）
        rstype_set_context_info(st->engine, ic->program().c_str(),
                                ic->capabilityFlags().test(CapabilityFlag::Password) ? 1u : 0u);
        if (!release) {
            rstype_stats_note_key(st->engine, statsKeyCode(sym));
        }
        // ---- 单按 Shift 切中/英（0.35s 双击由上层热键处理，这里只区分「单独按下」）----
        if (sym == FcitxKey_Shift_L || sym == FcitxKey_Shift_R) {
            // 不区分左右 Shift：ShiftToggle 非 Off(3) 时左右 Shift 短按均可切换
            if (rstype_shift_toggle(st->engine) == 3) {
                return;
            }
            if (release) {
                // 短按 Shift：互译可用时 中→英→译→中 循环；不可用时仅 中↔英。
                if (st->shiftPressed && !st->shiftUsed &&
                    steadyNowMs() - st->shiftPressMs <= 400) {
                    if (rstype_translate_shift_enabled(st->engine) && rstype_translate_active(st->engine)) {
                        applyAction(ic, st, rstype_translate_leave(st->engine));
                        english_ = false;
                    } else if (rstype_translate_shift_enabled(st->engine) && english_ && rstype_translate_ready(st->engine)) {
                        const uint32_t ta = rstype_translate_enter(st->engine);
                        if (ta != RSTYPE_ACTION_NOT_HANDLED) { english_ = false; applyAction(ic, st, ta); armTranslateTimer(); }
                        else english_ = !english_;
                    } else {
                        if (rstype_is_composing(st->engine)) applyAction(ic, st, rstype_enter(st->engine));
                        english_ = !english_;
                    }
                    syncStatusAction(ic); notifyMode(ic);
                }
                st->shiftPressed = false; st->shiftUsed = false;
            } else {
                st->shiftPressed = true; st->shiftUsed = false; st->shiftPressMs = steadyNowMs();
            }
            return;
        }
        if (st->shiftPressed) {
            st->shiftUsed = true;
        }
        if (rstype_voice_active(st->engine) || rstype_voice_ready(st->engine)) {
            const uint32_t va = rstype_voice_key_mods(st->engine, static_cast<uint32_t>(sym), release ? 1u : 0u, (ctrl ? 1u : 0u) | (alt ? 2u : 0u) | (shift ? 4u : 0u) | (super ? 8u : 0u));
            if (va != RSTYPE_ACTION_NOT_HANDLED) { applyAction(ic, st, va); armTranslateTimer(); keyEvent.accept(); return; } }
        const uint32_t th = rstype_translate_hotkey(st->engine, static_cast<uint32_t>(sym), release ? 1u : 0u, (ctrl ? 1u : 0u) | (alt ? 2u : 0u) | (shift ? 4u : 0u) | (super ? 8u : 0u));
        if (th != RSTYPE_ACTION_NOT_HANDLED) { if (!release) { english_ = false; applyAction(ic, st, th); armTranslateTimer(); syncStatusAction(ic); notifyMode(ic); } keyEvent.accept(); return; }
        if (release) {
            return;
        }
        const bool composing = rstype_is_composing(st->engine) != 0;
        if (trActive && !ctrl && !alt && !super) {
            const uint32_t ta = rstype_translate_key(st->engine, static_cast<uint32_t>(sym), shift ? 1u : 0u);
            if (ta != RSTYPE_ACTION_NOT_HANDLED) { applyAction(ic, st, ta); keyEvent.accept(); return; }
        }
        static const bool trace = std::getenv("RSTYPE_TRACE") != nullptr;
        if (trace) {
            std::fprintf(stderr, "[rstype-trace] key sym=0x%x composing=%d english=%d fullwidth=%d input=%s\n",
                         (unsigned)sym, composing ? 1 : 0, english_ ? 1 : 0, fullwidth_ ? 1 : 0,
                         rstype_preedit(st->engine));
        }
        // 剪贴板面板：Ctrl+P 切换当前条目的置顶状态
        if (ctrl && !alt && !super && sym == FcitxKey_p && composing) {
            std::string pinKey;
            const bool haveKey = currentClipboardKey(st->engine, pinKey);
            uint32_t a = rstype_toggle_pin_current(st->engine);
            if (a != RSTYPE_ACTION_NOT_HANDLED) {
                applyAction(ic, st, a);
                if (haveKey) {
                    clipboarddNotify("TOGGLE_PIN\t" + hexEncode(pinKey));
                }
                keyEvent.accept();
                return;
            }
        }
        // 忘词：组合中 Ctrl+Delete 删除当前候选的学习记录
        if (ctrl && !alt && !super && sym == FcitxKey_Delete && composing) {
            uint32_t a = rstype_forget_current(st->engine);
            if (a != RSTYPE_ACTION_NOT_HANDLED) {
                applyAction(ic, st, a);
            }
            keyEvent.accept();
            return;
        }
        // 剪贴板面板：Delete 删除当前条目，Shift+Delete 清空全部（同步通知剪贴板服务）
        if (composing && !ctrl && !alt && !super && sym == FcitxKey_Delete &&
            rstype_is_clipboard_panel(st->engine)) {
            if (shift) {
                uint32_t a = rstype_clear_clipboard_history(st->engine);
                if (a != RSTYPE_ACTION_NOT_HANDLED) {
                    applyAction(ic, st, a);
                    clipboarddNotify("CLEAR");
                }
            } else {
                std::string delKey;
                const bool haveKey = currentClipboardKey(st->engine, delKey);
                uint32_t a = rstype_delete_clipboard_current(st->engine);
                if (a != RSTYPE_ACTION_NOT_HANDLED) {
                    applyAction(ic, st, a);
                    if (haveKey) {
                        clipboarddNotify("DELETE\t" + hexEncode(delKey));
                    }
                }
            }
            keyEvent.accept();
            return;
        }
        // Super+. 打开表情面板
        if (super && !ctrl && !alt && sym == FcitxKey_period) {
            if (rstype_open_v_panel(st->engine, 1) != RSTYPE_ACTION_NOT_HANDLED) {
                updateUI(ic);
                keyEvent.accept();
                return;
            }
        }
        // 带 Ctrl/Alt/Super 的组合键交给应用与 fcitx 热键
        if (ctrl || alt || super) {
            return;
        }
        // ---- ukui-menu 开始菜单：首次键入前自动聚焦搜索框，规避 ukui-menu 3.26.0
        // 在搜索框未聚焦时收到 QInputMethodEvent 导致 setLineEditFocus 递归崩溃的 bug ----
        if (isUkuiMenuProgram(ic)) {
            static const bool traceMenu = std::getenv("RSTYPE_TRACE") != nullptr;
            if (traceMenu) {
                std::fprintf(stderr, "[rstype-trace] ukui-menu key sym=0x%x focused=%d program=%s\n",
                             (unsigned)sym, st->ukuiMenuFocused ? 1 : 0, ic->program().c_str());
            }
            if (!st->ukuiMenuFocused && isTextKeySym(sym)) {
                if (traceMenu) {
                    std::fprintf(stderr, "[rstype-trace] ukui-menu auto-click search box\n");
                }
                if (rstype_platform_ukui_click_search()) {
                    st->ukuiMenuFocused = true;
                }
            }
        }
        // ---- 未组合：Shift+Space 切换全角/半角（全角字符模式，默认半角）----
        if (!composing && sym == FcitxKey_space && shift) {
            fullwidth_ = !fullwidth_;
            if (trace) {
                std::fprintf(stderr, "[rstype-trace] fullwidth toggled -> %d\n", fullwidth_ ? 1 : 0);
            }
            keyEvent.accept();
            return;
        }
        // ---- 字母 ----
        if ((sym >= FcitxKey_a && sym <= FcitxKey_z) ||
            (sym >= FcitxKey_A && sym <= FcitxKey_Z)) {
            // fcitx5 的 KeyEvent 会把 Shift + 字母归一化为大写 keysym（并清掉 Shift 状态位），
            // 所以用「keysym 是大写字母」判断用户按住 Shift（CapsLock 也会得到大写 keysym）。
            const bool upper = (sym >= FcitxKey_A && sym <= FcitxKey_Z) || shift;
            // 中文模式组合中按住 Shift + 字母（Shift 直出大写）：
            // 先把当前候选上屏（若有），再直接输出大写字母，不再折进拼音缓冲；
            // 例如输入 ni 后按 Shift+H 得到「你H」，接着打 hao 仍可继续组词。
            // v 工具栏（计算器 / 各面板）保持原有搜索与输入行为，不抢 Shift 字母。
            // 全拼中文模式：Shift+字母进入组合并保留大小写（候选中给出原样词，如 RsType），不再直接上屏
            if (upper && !english_ && !rstype_upper_v_mode(st->engine) && !rstype_is_v_mode(st->engine)) {
                rstype_punct_note_digit(st->engine, 0);
                applyAction(ic, st, rstype_process_char(st->engine, static_cast<uint32_t>(std::toupper(static_cast<unsigned char>(sym & 0xff)))));
                keyEvent.accept(); return;
            }
            if (composing && upper && !english_ && !rstype_is_v_mode(st->engine)) {
                applyAction(ic, st, rstype_space(st->engine));
                char buf[2] = {static_cast<char>(std::toupper(static_cast<unsigned char>(sym & 0xff))), '\0'};
                const std::string out = fullwidth_ ? std::string(rstype_fullwidth_char(
                                                   st->engine, static_cast<unsigned char>(buf[0])))
                                            : std::string(buf);
                commitDirectText(ic, st, out, static_cast<uint32_t>(static_cast<unsigned char>(buf[0])));
                rstype_punct_note_digit(st->engine, 0);
                keyEvent.accept();
                return;
            }
            // 方案下大写 V 进 v 工具栏/计算器；大写 U 进 u 模式（核心判定，不可用时回退直出大写）
            const int lowerSym = std::tolower(static_cast<int>(sym));
            if (!composing && upper && !english_ && rstype_upper_v_mode(st->engine) &&
                (lowerSym == 'v' || lowerSym == 'u')) {
                const uint32_t a = rstype_process_char(
                    st->engine, static_cast<uint32_t>(lowerSym == 'v' ? 'V' : 'U'));
                if (a != RSTYPE_ACTION_NOT_HANDLED) {
                    rstype_punct_note_digit(st->engine, 0);
                    applyAction(ic, st, a);
                    keyEvent.accept();
                    return;
                }
            }
            if (!composing && (english_ || upper)) {
                // 英文模式或按住 Shift（含 CapsLock 大写）：直接上屏大小写字母
                char buf[2] = {static_cast<char>(sym & 0xff), '\0'};
                if (upper) {
                    buf[0] = static_cast<char>(std::toupper(static_cast<unsigned char>(buf[0])));
                }
                const std::string out = fullwidth_ ? std::string(rstype_fullwidth_char(
                                                   st->engine, static_cast<unsigned char>(buf[0])))
                                            : std::string(buf);
                commitDirectText(ic, st, out, static_cast<uint32_t>(static_cast<unsigned char>(buf[0])));
                rstype_punct_note_digit(st->engine, 0);
                keyEvent.accept();
                return;
            }
            uint32_t ch = static_cast<uint32_t>(std::tolower(static_cast<int>(sym)));
            if (!composing && ch == 'v' && rstype_clipboard_history(st->engine)) {
                const bool svcOk = syncClipboardFromService(st->engine);
                rstype_set_clipboard_unavailable(st->engine, svcOk ? 0 : 1);
            }
            rstype_punct_note_digit(st->engine, 0);
            applyAction(ic, st, rstype_process_char(st->engine, ch));
            keyEvent.accept();
            return;
        }
        // ---- 组合中的功能键 ----
        if (composing) {
            // v 计算器模式：数字与运算符作为表达式字符送进引擎
            if (rstype_is_calc_mode(st->engine)) {
                int ch = calcInputChar(sym, shift);
                if (ch > 0) {
                    applyAction(ic, st, rstype_process_char(st->engine, static_cast<uint32_t>(ch)));
                    keyEvent.accept();
                    return;
                }
            } else if (rstype_is_v_toolbar_menu(st->engine)) {
                // v 工具栏主菜单：数字键用于选择「符号/表情/常用语/剪贴板」分类；
                // 只有运算符 / = / . / ( 等进入计算器表达式（= 可让表达式以数字开头：v=1+2*3）。
                int ch = calcInputChar(sym, shift);
                const bool isDigit = sym >= FcitxKey_0 && sym <= FcitxKey_9;
                if (ch > 0 && !isDigit && sym != FcitxKey_minus) {
                    applyAction(ic, st, rstype_process_char(st->engine, static_cast<uint32_t>(ch)));
                    keyEvent.accept();
                    return;
                }
            }
            // 候选展开面板：↓ 第一次展开为 6 列网格；展开状态下 Esc 收起而不清空输入
            if (sym == FcitxKey_Down && !shift && !ctrl && !alt && !super &&
                !rstype_is_expanded(st->engine)) {
                applyAction(ic, st, rstype_set_expanded(st->engine, 1));
                keyEvent.accept();
                return;
            }
            if (sym == FcitxKey_Escape && !shift && !ctrl && !alt && !super &&
                rstype_is_expanded(st->engine)) {
                // 展开网格时按 Esc 直接关闭候选框并取消本次组合
                applyAction(ic, st, rstype_escape(st->engine));
                keyEvent.accept();
                return;
            }
            uint32_t action = RSTYPE_ACTION_NOT_HANDLED;
            bool handled = true;
            if (sym == FcitxKey_BackSpace) {
                action = rstype_backspace(st->engine);
            } else if (sym == FcitxKey_space) {
                action = rstype_space(st->engine);
            } else if (sym == FcitxKey_Return || sym == FcitxKey_KP_Enter) {
                action = rstype_enter(st->engine);
            } else if (sym == FcitxKey_Escape) {
                action = rstype_escape(st->engine);
            } else if (sym >= FcitxKey_1 && sym <= FcitxKey_9) {
                if (rstype_is_expanded(st->engine)) {
                    // 展开网格：数字键选择当前选中行的第 N 个候选（按行内实际位置）
                    const uint32_t keyIdx = static_cast<uint32_t>(sym - FcitxKey_1);
                    const int32_t local = rstype_grid_row_item(st->engine, keyIdx);
                    if (local >= 0) {
                        action = rstype_select(st->engine, static_cast<uint32_t>(local));
                    } else {
                        action = RSTYPE_ACTION_NOT_HANDLED;
                    }
                } else {
                    action = rstype_select(st->engine, static_cast<uint32_t>(sym - FcitxKey_1));
                }
            } else if (sym == FcitxKey_Left) {
                action = rstype_arrow_move(st->engine, -1);
            } else if (sym == FcitxKey_Right) {
                action = rstype_arrow_move(st->engine, 1);
            } else if (sym == FcitxKey_Up) {
                if (rstype_is_expanded(st->engine)) {
                    // 网格第一行按上箭头收起网格，其余行正常上移
                    action = rstype_grid_first_row(st->engine)
                                 ? rstype_set_expanded(st->engine, 0)
                                 : rstype_grid_move(st->engine, 0, -1);
                } else {
                    action = rstype_turn_page(st->engine, -1);
                }
            } else if (sym == FcitxKey_Page_Up || sym == FcitxKey_minus ||
                       ((sym == FcitxKey_Tab || sym == FcitxKey_ISO_Left_Tab) && shift)) {
                action = rstype_turn_page(st->engine, -1);
            } else if (sym == FcitxKey_Down) {
                action = rstype_is_expanded(st->engine)
                             ? rstype_grid_move(st->engine, 0, 1)
                             : rstype_turn_page(st->engine, 1);
            } else if (sym == FcitxKey_Page_Down || sym == FcitxKey_equal ||
                       ((sym == FcitxKey_Tab || sym == FcitxKey_ISO_Left_Tab) && !shift)) {
                action = rstype_turn_page(st->engine, 1);
            } else if (sym == FcitxKey_bracketleft) {
                // 以词定字：取当前候选首字
                action = rstype_word_char(st->engine, 0);
            } else if (sym == FcitxKey_bracketright) {
                // 以词定字：取当前候选尾字
                action = rstype_word_char(st->engine, 1);
            } else if (sym == FcitxKey_apostrophe) {
                action = rstype_process_char(st->engine, '\'');
            } else if (sym == FcitxKey_semicolon) {
                // 先交由引擎决定是否作为编码键（如韵母键）；未处理时再走选词/标点回退
                uint32_t a = RSTYPE_ACTION_NOT_HANDLED;
                if (rstype_upper_v_mode(st->engine)) {
                    a = rstype_process_char(st->engine, ';');
                }
                if (a == RSTYPE_ACTION_NOT_HANDLED) {
                    a = rstype_shortcut_action(st->engine, 0);
                }
                if (a != RSTYPE_ACTION_NOT_HANDLED) {
                    action = a;
                } else {
                    applyAction(ic, st, rstype_space(st->engine));
                    if (!english_) {
                        applyPunctKey(ic, st, punctCode(sym));
                    }
                    action = RSTYPE_ACTION_NOT_HANDLED;
                }
            } else if (sym == FcitxKey_quotedbl) {
                // 组合中按英文双引号键：先上屏当前候选，再输入中文引号（自动配对、光标居中）
                applyAction(ic, st, rstype_space(st->engine));
                applyPunctQuote(ic, st, true);
                action = RSTYPE_ACTION_NOT_HANDLED;
            } else if (sym == FcitxKey_asterisk) {
                action = rstype_process_char(st->engine, '*');
            } else if (isPunctKeySym(sym)) {
                // 标点：先上屏当前候选，再上屏中文标点（全角/半角按配置）
                applyAction(ic, st, rstype_space(st->engine));
                if (!english_) {
                    applyPunctKey(ic, st, punctCode(sym));
                }
                action = RSTYPE_ACTION_NOT_HANDLED;
            } else {
                handled = false;
            }
            if (handled) {
                applyAction(ic, st, action);
                keyEvent.accept();
            }
            return;
        }
        // ---- 未组合：标点/引号/全半角/数字上下文 ----
        if (!composing) {
            // 联想：刚上屏后按 Tab 显示关联词
            if (!english_ && !shift && (sym == FcitxKey_Tab || sym == FcitxKey_ISO_Left_Tab)) {
                uint32_t a = rstype_start_associations(st->engine);
                if (a != RSTYPE_ACTION_NOT_HANDLED) {
                    applyAction(ic, st, a);
                    keyEvent.accept();
                    return;
                }
            }
            if (sym == FcitxKey_quotedbl) {
                applyPunctQuote(ic, st, true);
                keyEvent.accept();
                return;
            }
            if (sym == FcitxKey_apostrophe) {
                applyPunctQuote(ic, st, false);
                keyEvent.accept();
                return;
            }
            if (isPunctKeySym(sym)) {
                // 标点/括号决策由引擎给出；英文模式下非括号标点返回 0，放行给应用
                const uint32_t handled = applyPunctKey(ic, st, punctCode(sym));
                if (!english_ || handled > 0) {
                    keyEvent.accept();
                    return;
                }
            }
            // 全角字符模式：直接输出的可见 ASCII 字符 / 空格转全角
            if (fullwidth_ && (sym == FcitxKey_space || (sym >= 0x21 && sym <= 0x7e))) {
                const std::string out = std::string(rstype_fullwidth_char(
                    st->engine, static_cast<unsigned char>(sym & 0x7f)));
                commitDirectText(ic, st, out, static_cast<uint32_t>(sym & 0x7f));
                rstype_punct_note_digit(st->engine, (sym >= FcitxKey_0 && sym <= FcitxKey_9) ? 1 : 0);
                keyEvent.accept();
                return;
            }
            // 光标移动/换行/删除等按键：自动补全的右半可能不再紧邻光标，清空配对状态；
            // 但插件自己注入的 Left/Right 是为了把光标移入括号中间/跳过右括号，不能清。
            if (sym == FcitxKey_Left || sym == FcitxKey_Right) {
                rstype_punct_note_move(st->engine, sym == FcitxKey_Left ? 0 : 1);
            } else if (sym == FcitxKey_Home || sym == FcitxKey_End || sym == FcitxKey_Up ||
                       sym == FcitxKey_Down || sym == FcitxKey_Page_Up ||
                       sym == FcitxKey_Page_Down || sym == FcitxKey_Return ||
                       sym == FcitxKey_KP_Enter || sym == FcitxKey_Tab ||
                       sym == FcitxKey_Delete) {
                rstype_punct_note_move(st->engine, 2);
            }
            // 数字键放行给应用前，按 core 边界状态补空格（对应开关默认关时为空，不改变数字输入）
            if (sym >= FcitxKey_0 && sym <= FcitxKey_9) {
                const char *prefix = rstype_text_prefix(st->engine, static_cast<uint32_t>(sym));
                if (prefix && *prefix) {
                    ic->commitString(std::string(prefix));
                }
            }
            // 数字上下文跟踪：数字键放行给应用并标记，紧随其后的 . , : 等保持半角
            rstype_punct_note_digit(st->engine, (sym >= FcitxKey_0 && sym <= FcitxKey_9) ? 1 : 0);
        }
    }
    void activate(const InputMethodEntry &entry, InputContextEvent &event) override {
        FCITX_UNUSED(entry);
        auto *ic = event.inputContext();
        auto *st = stateFor(ic, true);
        if (st) {
            st->ukuiMenuFocused = false;
            if (st->engine) {
                rstype_engine_reload(st->engine, nullptr);
                SimpleAction *acts[] = {&langAction_, &punctAction_, &sepInput_, &tradAction_, &sepTools_, &envAction_};
                const bool showBar = rstype_show_status_bar(st->engine) != 0;
                for (auto *a : acts) { if (showBar) ic->statusArea().addAction(StatusGroup::InputMethod, a); else ic->statusArea().removeAction(a); }
                syncStatusAction(ic);
            }
        }
    }
    void deactivate(const InputMethodEntry &entry, InputContextEvent &event) override {
        FCITX_UNUSED(entry);
        auto it = states_.find(event.inputContext());
        if (it != states_.end() && it->second) {
            if (it->second->engine) {
                rstype_punct_clear_pending(it->second->engine);
            }
            it->second->ukuiMenuFocused = false;
        }
        reset(entry, event);
    }
    void reset(const InputMethodEntry &entry, InputContextEvent &event) override {
        FCITX_UNUSED(entry);
        auto *ic = event.inputContext();
        auto it = states_.find(ic);
        if (it != states_.end()) {
            auto *st = it->second.get();
            // 注意：客户端每次提交文本/移动光标后都会发 Reset(Client)，这里不能清空
            // 自动配对状态（否则自动补全的右括号永远无法跳过），改由 deactivate/focusOut
            // 与光标移动键负责清理。
            if (st->engine) {
                rstype_punct_reset(st->engine);
            }
            if (st->engine && (rstype_is_composing(st->engine) || rstype_translate_active(st->engine))) {
                rstype_reset(st->engine);
                updateUI(ic);
            }
        }
    }
    std::vector<InputMethodEntry> listInputMethods() override {
        std::vector<InputMethodEntry> result;
        InputMethodEntry entry("rstype", "RsType", "zh_CN", "rstype");
        entry.setNativeName("RsType");
        entry.setLabel("Rs");
        entry.setConfigurable(false);
        result.push_back(std::move(entry));
        return result;
    }
    // 展开网格鼠标滚轮翻页：更新引擎页并重建当前页候选列表
    void gridTurnPage(InputContext *ic, uint32_t page) {
        auto *st = stateFor(ic, false);
        if (!st || !st->engine) {
            return;
        }
        if (rstype_page(st->engine) != page) {
            rstype_goto_page(st->engine, page);
        }
        updateUI(ic);
    }
    // 候选条翻页箭头被点击后，把引擎当前页同步过去
    void syncPage(InputContext *ic, uint32_t page) {
        auto *st = stateFor(ic, false);
        if (!st || !st->engine) {
            return;
        }
        if (rstype_page(st->engine) == page) {
            return;
        }
        rstype_goto_page(st->engine, page);
    }
    // 由候选词回调
    void selectGlobal(InputContext *ic, uint32_t index) {
        auto *st = stateFor(ic, false);
        if (!st || !st->engine) {
            return;
        }
        applyAction(ic, st, rstype_select_global(st->engine, index));
    }
    void updateUI(InputContext *ic);
private:
    RsTypeState *stateFor(InputContext *ic, bool create) {
        auto it = states_.find(ic);
        if (it != states_.end()) {
            // 销毁事件可能延后投递；地址被新输入上下文复用时按 uuid 识别并重建
            if (it->second && it->second->uuid == ic->uuid()) {
                return it->second.get();
            }
            states_.erase(it);
        }
        if (!create) {
            return nullptr;
        }
        auto st = std::make_unique<RsTypeState>();
        if (!st->engine) {
            FCITX_ERROR() << "rstype: 引擎创建失败";
            return nullptr;
        }
        st->uuid = ic->uuid();
        // 同一应用重建输入上下文时恢复上一次上文（Electron/Chromium 等会在部分场景重建 IC）
        const std::string prog = ic->program();
        auto hit = lastContextByProgram_.find(prog);
        if (hit != lastContextByProgram_.end() && !hit->second.empty()) {
            rstype_set_context_word(st->engine, hit->second.c_str());
        }
        auto *ptr = st.get();
        states_.emplace(ic, std::move(st));
        return ptr;
    }
    // 发送光标移动键：优先由平台层注入真实方向键（GTK / Qt / Electron / 终端通用），
    // 平台层不可用时退回 fcitx 的 forwardKey。
    void moveCursorKey(InputContext *ic, RsTypeState *st, KeySym sym) {
        (void)st;
        if (rstype_platform_x11_ready()) {
            // 等前端把前面的 CommitString 处理完（本地 D-Bus 往返通常几毫秒）
            rstype_platform_schedule_key(static_cast<uint64_t>(sym), 35);
        } else {
            ic->forwardKey(Key(sym));
        }
    }
    // 当前标点标志：英文模式 / 半角标点（状态栏覆盖优先于配置）。
    uint32_t punctFlags(RsTypeState *st) const {
        const bool half =
            punctOverrideSet_ ? punctHalf_ : (rstype_punctuation_style(st->engine) != 0);
        return (english_ ? RSTYPE_PUNCT_FLAG_ENGLISH : 0u) | (half ? RSTYPE_PUNCT_FLAG_HALF : 0u);
    }
    // 直出文本（英文模式字母 / Shift 大写 / 全角字符）：先向 core 取边界前缀再提交，默认关时无前缀。
    void commitDirectText(InputContext *ic, RsTypeState *st, const std::string &out, uint32_t code) {
        if (rstype_translate_active(st->engine)) { applyAction(ic, st, rstype_translate_emit(st->engine, out.c_str())); return; }
        const char *prefix = rstype_text_prefix(st->engine, code);
        if (prefix && *prefix) {
            ic->commitString(std::string(prefix));
        }
        ic->commitString(out);
        rstype_stats_note_commit(st->engine, out.c_str());
    }
    // 执行 core 返回的标点动作序列：只做 commitString 与方向键注入。
    void applyPunctActions(InputContext *ic, RsTypeState *st, const RsPunctResult &res) {
        for (uint32_t i = 0; i < res.count && i < RSTYPE_PUNCT_ACTIONS_MAX; ++i) {
            const RsPunctAction &a = res.actions[i];
            if (a.kind == RSTYPE_PUNCT_COMMIT) {
                if (a.text[0]) {
                    if (rstype_translate_active(st->engine)) {
                        applyAction(ic, st, rstype_translate_emit(st->engine, a.text));
                    } else {
                        ic->commitString(std::string(a.text));
                        rstype_stats_note_commit(st->engine, a.text);
                    }
                }
            } else if (a.kind == RSTYPE_PUNCT_LEFT) {
                if (!rstype_translate_active(st->engine)) moveCursorKey(ic, st, FcitxKey_Left);
            } else if (a.kind == RSTYPE_PUNCT_RIGHT) {
                if (!rstype_translate_active(st->engine)) moveCursorKey(ic, st, FcitxKey_Right);
            }
        }
    }
    uint32_t applyPunctKey(InputContext *ic, RsTypeState *st, uint32_t code) {
        RsPunctResult res{};
        const uint32_t n = rstype_punct_handle(st->engine, code, punctFlags(st), &res);
        if (n > 0) {
            applyPunctActions(ic, st, res);
        }
        return n;
    }
    void applyPunctQuote(InputContext *ic, RsTypeState *st, bool doubleQ) {
        RsPunctResult res{};
        rstype_punct_quote(st->engine, doubleQ ? 1u : 0u, punctFlags(st), &res);
        applyPunctActions(ic, st, res);
    }
    static int calcInputChar(KeySym sym, bool shift = false) {
        if (sym >= FcitxKey_0 && sym <= FcitxKey_9) {
            return '0' + static_cast<int>(sym - FcitxKey_0);
        }
        switch (sym) {
        case FcitxKey_plus:
        case FcitxKey_KP_Add: return '+';
        case FcitxKey_minus:
        case FcitxKey_KP_Subtract: return '-';
        case FcitxKey_asterisk:
        case FcitxKey_KP_Multiply: return '*';
        case FcitxKey_slash:
        case FcitxKey_KP_Divide: return '/';
        case FcitxKey_parenleft: return '(';
        case FcitxKey_parenright: return ')';
        case FcitxKey_period:
        case FcitxKey_KP_Decimal: return '.';
        case FcitxKey_percent: return '%';
        case FcitxKey_asciicircum: return '^';
        // 主键盘 Shift+= 在不同布局/输入法下可能上报 equal+Shift 或 plus；
        // 计算模式中 Shift+= 一律作为加号进入表达式，不能被当普通字符上屏。
        case FcitxKey_equal: return shift ? '+' : '=';
        default: return 0;
        }
    }
    void applyAction(InputContext *ic, RsTypeState *st, uint32_t action) {
        static const bool trace = std::getenv("RSTYPE_TRACE") != nullptr;
        if (action == RSTYPE_ACTION_COMMIT) {
            const char *img = rstype_last_commit_image(st->engine);
            if (img && *img) {
                // 图片剪贴板条目：交给剪贴板服务写回系统剪贴板并异步触发粘贴（Ctrl+V），
                // 不提交文件路径文本；服务不可用时忽略（不影响继续打字）。
                clipboarddNotify(std::string("PASTE_IMAGE\t") + hexEncode(img));
                rstype_punct_note_digit(st->engine, 0);
                updateUI(ic);
                return;
            }
            const char *text = rstype_commit_text(st->engine);
            if (trace) {
                std::fprintf(stderr, "[rstype-trace] commit action text=%s\n", text ? text : "(null)");
            }
            if (text && *text) {
                ic->commitString(text);
                rstype_stats_note_commit(st->engine, text);
            }
            // 记录本次上屏后的上文最后词，供同一应用重建输入上下文后恢复
            if (st->engine) {
                const char *cw = rstype_context_word(st->engine);
                if (cw && *cw) {
                    lastContextByProgram_[ic->program()] = cw;
                } else {
                    lastContextByProgram_.erase(ic->program());
                }
            }
            rstype_punct_note_digit(st->engine, 0);
            updateUI(ic);
        } else if (action == RSTYPE_ACTION_UPDATE) {
            updateUI(ic);
        }
    }
    void armTranslateTimer() {
        const uint64_t at = now(CLOCK_MONOTONIC) + 50000;
        if (!translateTimer_) {
            translateTimer_ = instance_->eventLoop().addTimeEvent(CLOCK_MONOTONIC, at, 0,
                [this](EventSourceTime *src, uint64_t) {
                    bool active = false;
                    for (auto &kv : states_) {
                        if (!kv.second || !kv.second->engine) continue;
                        const uint32_t a = rstype_translate_tick(kv.second->engine);
                        if (a != RSTYPE_ACTION_NOT_HANDLED) applyAction(kv.first, kv.second.get(), a);
                        const uint32_t v = rstype_voice_tick(kv.second->engine);
                        if (v != RSTYPE_ACTION_NOT_HANDLED) applyAction(kv.first, kv.second.get(), v);
                        const char *pre = rstype_preedit(kv.second->engine);
                        if ((rstype_translate_active(kv.second->engine) && pre && *pre) || rstype_voice_active(kv.second->engine)) active = true;
                    }
                    if (active) { src->setNextInterval(50000); src->setOneShot(); }
                    return true;
                });
            translateTimer_->setOneShot();
        } else {
            translateTimer_->setTime(at);
            translateTimer_->setOneShot();
        }
    }
    Instance *instance_;
    std::unique_ptr<EventSourceTime> translateTimer_;
    std::unordered_map<InputContext *, std::unique_ptr<RsTypeState>> states_;
    // 按应用（program）记住最后一次上屏的上文词，跨输入上下文重建保留
    std::unordered_map<std::string, std::string> lastContextByProgram_;
    // 全局中英文状态：所有应用/输入框共享（任一应用单按 Shift 切换后全局生效）
    bool english_ = false;
    // 状态栏（托盘菜单）动作：中/英、标点 ｜ 繁体输出 ｜ 环境切换
    SimpleAction langAction_, punctAction_, tradAction_, sepInput_, sepTools_, envAction_;
    bool punctOverrideSet_ = false;
    bool punctHalf_ = false;
    // 全角字符模式（Shift+Space 切换；默认半角：数字/字母等直接输出半角，中文标点仍按 PunctuationStyle）
    bool fullwidth_ = false;
    // org.rstype.Input 适配层桥（后台线程收 SET_MODE，主线程按键前应用）
    std::shared_ptr<InputdBridge> bridge_;
};
void RsTypeCandidateList::prev() {
    if (gridPage_ > 0) {
        owner_->gridTurnPage(ic_, static_cast<uint32_t>(gridPage_ - 1));
    }
}
void RsTypeCandidateList::next() {
    if (gridPage_ + 1 < gridPageCount_) {
        owner_->gridTurnPage(ic_, static_cast<uint32_t>(gridPage_ + 1));
    }
}
void RsTypeCandidateList::setPage(int page) {
    // 候选列表始终只包含引擎当前页，本地 page 恒为 0，翻页由引擎控制
    (void)page;
}
void RsTypeCandidateWord::select(InputContext *inputContext) const {
    owner_->selectGlobal(inputContext, index_);
}
void RsTypeEngine::updateUI(InputContext *ic) {
    auto *st = stateFor(ic, false);
    auto &panel = ic->inputPanel();
    panel.reset();
    if (st && st->engine) {
        const char *vp = rstype_voice_preview(st->engine), *vt = rstype_voice_text(st->engine);
        if ((vp && *vp) || (vt && *vt)) {
            Text t;
            if (vp && *vp) { t.append(vp, TextFormatFlag::Underline); if (ic->capabilityFlags().test(CapabilityFlag::Preedit)) panel.setClientPreedit(t); else panel.setPreedit(t); }
            if (vt && *vt) panel.setAuxDown(Text(vt));
            ic->updatePreedit(); ic->updateUserInterface(UserInterfaceComponent::InputPanel, false); return;
        }
    }
    const bool tr = st && st->engine && rstype_translate_active(st->engine) != 0;
    if (!st || !st->engine || (!tr && !rstype_is_composing(st->engine))) {
        // 组合结束（上屏、删空、Esc）时必须通知前端清空内联预编辑，
        // 否则最后一个字母会以预编辑残影留在输入框里删不掉。
        ic->updatePreedit();
        ic->updateUserInterface(UserInterfaceComponent::InputPanel, true);
        return;
    }
    // 预编辑：应用支持内联预编辑时放进客户端（输入框内带下划线），否则显示在候选窗内。
    // 提示框状态下同样设置，确保触发字母/原始输入始终可见。
    Text preedit;
    const bool useClientPreedit = ic->capabilityFlags().test(CapabilityFlag::Preedit);
    const char *pre = rstype_preedit(st->engine);
    const char *hint = rstype_hint_text(st->engine);
    if (tr) {
        // 互译：候选框上方显示攒着的原文+未选拼音，输入框客户端预编辑显示译文（保留上一句直到新译文到达）
        const char *shown = rstype_translate_shown(st->engine);
        const char *title = rstype_translate_title(st->engine);
        const bool hasBox = pre && *pre, hasShown = shown && *shown, hasHint = hint && *hint;
        if (!hasBox && !hasShown && !hasHint) {
            ic->updatePreedit();
            ic->updateUserInterface(UserInterfaceComponent::InputPanel, true);
            return;
        }
        Text box;
        if (hasBox) box.append(pre);
        box.setCursor(static_cast<int>(box.textLength()));
        panel.setPreedit(box);
        if (title && *title) panel.setAuxUp(Text(title));
        std::string down;
        if (useClientPreedit) {
            if (hasShown) {
                Text shownText;
                shownText.append(shown, TextFormatFlag::Underline);
                shownText.setCursor(static_cast<int>(shownText.textLength()));
                panel.setClientPreedit(shownText);
            }
        } else if (hasShown) {
            down = shown;
        }
        if (hasHint) {
            if (!down.empty()) down += "\n";
            down += hint;
        }
        if (!down.empty()) panel.setAuxDown(Text(down));
        if (rstype_candidate_count(st->engine) == 0) {
            ic->updatePreedit();
            ic->updateUserInterface(UserInterfaceComponent::InputPanel, false);
            return;
        }
    } else {
        if (pre && *pre) {
            preedit.append(pre, TextFormatFlag::Underline);
            preedit.setCursor(static_cast<int>(rstype_preedit_cursor(st->engine)));
        }
        if (useClientPreedit) {
            panel.setClientPreedit(preedit);
        } else if (!preedit.empty()) {
            panel.setPreedit(preedit);
        }
        // 计算器空表达式 / 空面板 / 模式引导：使用 auxDown 提示框（纯文本、不可左右选择、数字/空格不提交提示）
        if (hint && *hint) {
            Text hintText;
            hintText.append(hint);
            panel.setAuxDown(hintText);
            ic->updatePreedit();
            ic->updateUserInterface(UserInterfaceComponent::InputPanel, false);
            return;
        }
    }
    const uint32_t total = rstype_candidate_count(st->engine);
    const bool expanded = rstype_is_expanded(st->engine) != 0;
    const uint32_t page = rstype_page(st->engine);
    const uint32_t pageCount = rstype_page_count(st->engine);
    auto candidateList = std::make_unique<RsTypeCandidateList>(
        this, ic, expanded, static_cast<int>(page),
        static_cast<int>(std::max<uint32_t>(1, pageCount)));
    candidateList->setCursorPositionAfterPaging(CursorPositionAfterPaging::ResetToFirst);
    {
        // 候选列表始终只放引擎当前页：常规候选条按宽度流式装填、展开网格按行跨列，
        // 每页条数都不固定，由引擎页边界决定。
        const uint32_t pageStart = rstype_page_start(st->engine);
        const uint32_t globalCursor = rstype_cursor(st->engine);
        const uint32_t localCursor = globalCursor >= pageStart ? globalCursor - pageStart : 0;
        const uint32_t pageSize = std::max<uint32_t>(1, rstype_page_size(st->engine));
        candidateList->setPageSize(static_cast<int>(pageSize));
        candidateList->setLayoutHint(expanded ? CandidateLayoutHint::Grid
                                              : CandidateLayoutHint::Horizontal);
        std::vector<std::string> labels;
        std::vector<int> spans;
        labels.reserve(pageSize);
        spans.reserve(pageSize);
        for (uint32_t i = 0; i < pageSize; ++i) {
            if (expanded) {
                const uint32_t labelIdx = rstype_grid_label_index(st->engine, i);
                labels.push_back(labelIdx > 0 ? std::to_string(labelIdx) + " " : std::string());
                spans.push_back(static_cast<int>(
                    std::max<uint32_t>(1, rstype_grid_span(st->engine, i))));
            } else {
                labels.push_back(std::to_string(i + 1) + " ");
                spans.push_back(1);
            }
        }
        candidateList->setLabels(labels);
        if (expanded) {
            candidateList->setGridSpans(spans);
        }
        for (uint32_t local = 0; local < pageSize; ++local) {
            const uint32_t i = pageStart + local;
            if (i >= total) {
                break;
            }
            const char *text = rstype_candidate_text(st->engine, i);
            if (!text) {
                continue;
            }
            std::string shown;
            const char *imgPath = rstype_candidate_image(st->engine, i);
            if (imgPath && *imgPath) {
                shown = clipboardImageLabel(imgPath);
            } else if (rstype_is_clipboard_panel(st->engine)) {
                // 剪贴板条目多为整句/多行文本：只显示开头约 8 个汉字宽预览，避免一条占满整行
                shown = displayCandidateText(text, kClipboardPreviewUnits);
            } else if (expanded) {
                // 展开网格 6 列等宽、每列约 5 个汉字宽：按引擎给出的跨列数截断，避免超出格子
                shown = displayCandidateText(text, static_cast<double>(spans[local]) * 5.0);
            } else {
                shown = displayCandidateText(text, 20.0);
            }
            if (rstype_candidate_pinned(st->engine, i)) {
                shown = "★ " + shown;
            }
            candidateList->append<RsTypeCandidateWord>(this, i, shown);
        }
        if (!candidateList->empty()) {
            candidateList->setGlobalCursorIndex(static_cast<int>(localCursor));
        }
    }
    panel.setCandidateList(std::move(candidateList));
    ic->updatePreedit();
    // 用默认的延迟刷新：让应用先收到预编辑更新并回传 SetCursorRect，
    // 候选窗在下一轮事件循环按正确光标位置首次显示，避免「先在左边闪一下再跳过去」。
    ic->updateUserInterface(UserInterfaceComponent::InputPanel, false);
}

class RsTypeEngineFactory : public AddonFactory {
public:
    AddonInstance *create(AddonManager *manager) override {
        return new RsTypeEngine(manager->instance());
    }
};
} // namespace fcitx

FCITX_ADDON_FACTORY_V2(rstype, fcitx::RsTypeEngineFactory)