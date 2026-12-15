/*
 * RsType fcitx5 插件（薄壳）：把 fcitx5 的按键/输入框事件转给 Rust 引擎（C ABI），
 * 并把候选、预编辑、状态栏更新到 fcitx5 的 InputPanel。
 *
 * 设计约定见 docs/RsType-产品需求与功能规划.md §6.5：
 *  - 本文件不写业务逻辑（切分、解码、候选组织、学习都在 Rust 侧）；
 *  - 只做：按键映射、中文标点转换、中/英切换、UI 更新、生命周期管理。
 */
#include <algorithm>
#include <atomic>
#include <cctype>
#include <chrono>
#include <filesystem>
#include <fstream>
#include <sys/select.h>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <dlfcn.h>
#include <memory>
#include <mutex>
#include <string>
#include <thread>
#include <unordered_map>
#include <unistd.h>
#include <vector>

#include <X11/Xatom.h>
#include <X11/Xlib.h>
#include <X11/Xutil.h>
#include <X11/keysym.h>

#include <fcitx/addonfactory.h>
#include <fcitx/addoninstance.h>
#include <fcitx/action.h>
#include <fcitx/addonmanager.h>
#include <fcitx/candidatelist.h>
#include <fcitx/event.h>
#include <fcitx/inputcontext.h>
#include <fcitx/inputmethodengine.h>
#include <fcitx/inputmethodentry.h>
#include <fcitx/inputpanel.h>
#include <fcitx/instance.h>
#include <fcitx/statusarea.h>
#include <fcitx/userinterface.h>
#include <fcitx/userinterfacemanager.h>
#include <fcitx-utils/capabilityflags.h>
#include <fcitx-utils/key.h>
#include <fcitx-utils/keysym.h>
#include <fcitx-utils/log.h>
#include <fcitx-utils/textformatflags.h>

#include "rstype.h"

namespace fcitx {

namespace {

struct PunctMapping {
    KeySym sym;
    const char *zh;
};

// 中文标点（全角）映射；数字写法里的符号由引擎/后续版本处理。
const PunctMapping kPunctMap[] = {
    {FcitxKey_comma, "，"},        {FcitxKey_period, "。"},
    {FcitxKey_question, "？"},     {FcitxKey_exclam, "！"},
    {FcitxKey_colon, "："},        {FcitxKey_semicolon, "；"},
    {FcitxKey_parenleft, "（"},    {FcitxKey_parenright, "）"},
    {FcitxKey_bracketleft, "【"},  {FcitxKey_bracketright, "】"},
    {FcitxKey_braceleft, "「"},    {FcitxKey_braceright, "」"},
    {FcitxKey_less, "《"},         {FcitxKey_greater, "》"},
    {FcitxKey_asciitilde, "～"},   {FcitxKey_grave, "·"},
    {FcitxKey_underscore, "——"},  {FcitxKey_dollar, "￥"},
    {FcitxKey_backslash, "、"},
};

const char *mapPunct(KeySym sym) {
    for (const auto &m : kPunctMap) {
        if (m.sym == sym) {
            return m.zh;
        }
    }
    return nullptr;
}

// 半角标点（对应 kPunctMap 的 ASCII 写法）
const char *mapPunctHalf(KeySym sym) {
    switch (sym) {
    case FcitxKey_comma: return ",";
    case FcitxKey_period: return ".";
    case FcitxKey_question: return "?";
    case FcitxKey_exclam: return "!";
    case FcitxKey_colon: return ":";
    case FcitxKey_semicolon: return ";";
    case FcitxKey_parenleft: return "(";
    case FcitxKey_parenright: return ")";
    case FcitxKey_bracketleft: return "[";
    case FcitxKey_bracketright: return "]";
    case FcitxKey_braceleft: return "{";
    case FcitxKey_braceright: return "}";
    case FcitxKey_less: return "<";
    case FcitxKey_greater: return ">";
    case FcitxKey_asciitilde: return "~";
    case FcitxKey_grave: return "`";
    case FcitxKey_underscore: return "_";
    case FcitxKey_dollar: return "$";
    case FcitxKey_backslash: return "\\";
    default: return nullptr;
    }
}

// 数字内需要保持半角的标点（如 3.14 / 12:30 / 1,000）
bool isNumericPunct(KeySym sym) {
    return sym == FcitxKey_period || sym == FcitxKey_comma || sym == FcitxKey_colon ||
           sym == FcitxKey_semicolon || sym == FcitxKey_underscore;
}

bool continuesNumber(KeySym sym) {
    return sym == FcitxKey_period || sym == FcitxKey_comma || sym == FcitxKey_colon;
}

std::string utf8Encode(char32_t cp) {
    std::string out;
    if (cp <= 0x7f) {
        out.push_back(static_cast<char>(cp));
    } else if (cp <= 0x7ff) {
        out.push_back(static_cast<char>(0xc0 | (cp >> 6)));
        out.push_back(static_cast<char>(0x80 | (cp & 0x3f)));
    } else if (cp <= 0xffff) {
        out.push_back(static_cast<char>(0xe0 | (cp >> 12)));
        out.push_back(static_cast<char>(0x80 | ((cp >> 6) & 0x3f)));
        out.push_back(static_cast<char>(0x80 | (cp & 0x3f)));
    } else {
        out.push_back(static_cast<char>(0xf0 | (cp >> 18)));
        out.push_back(static_cast<char>(0x80 | ((cp >> 12) & 0x3f)));
        out.push_back(static_cast<char>(0x80 | ((cp >> 6) & 0x3f)));
        out.push_back(static_cast<char>(0x80 | (cp & 0x3f)));
    }
    return out;
}

// 全角字符转换（ASCII 可见字符 0x21–0x7E → U+FF01–U+FF5E，空格 → U+3000）
std::string fullwidthChar(unsigned char c) {
    if (c == ' ') {
        return utf8Encode(0x3000);
    }
    if (c >= 0x21 && c <= 0x7e) {
        return utf8Encode(0xfee0 + c);
    }
    return std::string(1, static_cast<char>(c));
}

std::string trimAscii(const std::string &s) {
    size_t a = 0;
    while (a < s.size() && std::isspace(static_cast<unsigned char>(s[a]))) {
        ++a;
    }
    size_t b = s.size();
    while (b > a && std::isspace(static_cast<unsigned char>(s[b - 1]))) {
        --b;
    }
    return s.substr(a, b - a);
}

// ---- 原生 X11 剪贴板读取（不再为每次按 v 启动 xclip 子进程）----
//
// 直接通过 Xlib 向 CLIPBOARD 选择所有者请求 UTF8_STRING / STRING / image/png，
// 支持 INCR 大数据块（截图 PNG 等），文本与图片都走同一套实现。

using XTestFakeKeyEventFn = int (*)(Display *, unsigned int, int, unsigned long);
static XTestFakeKeyEventFn xTestFakeKeyEventFn();
static void waitModifiersReleased(Display *d, int timeoutMs);

struct ClipboardContent {
    bool isImage = false;
    std::string text;
    std::string imagePath;
};

static long long steadyNowMs() {
    return std::chrono::duration_cast<std::chrono::milliseconds>(
               std::chrono::steady_clock::now().time_since_epoch())
        .count();
}

static bool fetchX11Selection(Display *d, Window win, Atom clipboard, Atom target,
                              Atom property, std::string &out, size_t maxBytes,
                              int timeoutMs) {
    out.clear();
    XDeleteProperty(d, win, property);
    XConvertSelection(d, clipboard, target, property, win, CurrentTime);
    XFlush(d);
    const int fd = ConnectionNumber(d);
    const long long deadline = steadyNowMs() + timeoutMs;
    bool incr = false;
    for (;;) {
        while (XPending(d)) {
            XEvent ev;
            XNextEvent(d, &ev);
            if (ev.type == SelectionNotify && ev.xselection.requestor == win &&
                ev.xselection.selection == clipboard && ev.xselection.target == target) {
                if (ev.xselection.property == None) {
                    return false;
                }
                Atom type = None;
                int fmt = 0;
                unsigned long n = 0, after = 0;
                unsigned char *data = nullptr;
                if (XGetWindowProperty(d, win, property, 0, 262144, False, AnyPropertyType, &type,
                                       &fmt, &n, &after, &data) != Success) {
                    return false;
                }
                Atom incrAtom = XInternAtom(d, "INCR", False);
                if (type == incrAtom) {
                    if (data) XFree(data);
                    // 启动 INCR：删除属性，随后从 PropertyNotify 逐块接收
                    XDeleteProperty(d, win, property);
                    XFlush(d);
                    incr = true;
                    continue;
                }
                if (type == None) {
                    if (data) XFree(data);
                    return false;
                }
                const size_t unit = fmt == 32 ? 4 : fmt == 16 ? 2 : 1;
                if (data) {
                    out.assign(reinterpret_cast<const char *>(data), n * unit);
                    XFree(data);
                }
                return true;
            }
            if (ev.type == PropertyNotify && incr && ev.xproperty.window == win &&
                ev.xproperty.atom == property && ev.xproperty.state == PropertyNewValue) {
                Atom type = None;
                int fmt = 0;
                unsigned long n = 0, after = 0;
                unsigned char *data = nullptr;
                if (XGetWindowProperty(d, win, property, 0, 262144, True, AnyPropertyType, &type,
                                       &fmt, &n, &after, &data) == Success) {
                    const size_t unit = fmt == 32 ? 4 : fmt == 16 ? 2 : 1;
                    if (data) {
                        if (out.size() + n * unit <= maxBytes) {
                            out.append(reinterpret_cast<const char *>(data), n * unit);
                        }
                        XFree(data);
                    }
                    if (n == 0) {
                        return !out.empty();
                    }
                }
            }
        }
        long long remain = deadline - steadyNowMs();
        if (remain <= 0) {
            return false;
        }
        fd_set fds;
        FD_ZERO(&fds);
        FD_SET(fd, &fds);
        timeval tv{static_cast<long>(remain / 1000), static_cast<long>((remain % 1000) * 1000)};
        select(fd + 1, &fds, nullptr, nullptr, &tv);
    }
}

static uint64_t fnv1aHash(const std::string &data) {
    uint64_t h = 1469598103934665603ULL;
    for (unsigned char c : data) {
        h ^= c;
        h *= 1099511628211ULL;
    }
    return h;
}

static std::string clipboardImageDir() {
    const char *xdg = std::getenv("XDG_DATA_HOME");
    std::string base;
    if (xdg && *xdg) {
        base = xdg;
    } else {
        const char *home = std::getenv("HOME");
        base = home && *home ? std::string(home) + "/.local/share" : "/tmp";
    }
    return base + "/rstype/clipboard-images";
}

// 解析 PNG IHDR 尺寸；不是 PNG 返回 false。
static bool pngSize(const std::string &data, uint32_t &w, uint32_t &h) {
    static const unsigned char sig[8] = {0x89, 'P', 'N', 'G', 0x0d, 0x0a, 0x1a, 0x0a};
    if (data.size() < 24 || std::memcmp(data.data(), sig, 8) != 0) {
        return false;
    }
    auto be32 = [&](size_t off) -> uint32_t {
        return (static_cast<unsigned char>(data[off]) << 24) |
               (static_cast<unsigned char>(data[off + 1]) << 16) |
               (static_cast<unsigned char>(data[off + 2]) << 8) |
               static_cast<unsigned char>(data[off + 3]);
    };
    w = be32(16);
    h = be32(20);
    return w > 0 && h > 0 && w < 100000 && h < 100000;
}

static std::string saveClipboardImagePng(const std::string &data) {
    uint32_t w = 0, h = 0;
    if (!pngSize(data, w, h) || data.size() > 16 * 1024 * 1024) {
        return {};
    }
    const std::string dir = clipboardImageDir();
    std::error_code ec;
    std::filesystem::create_directories(dir, ec);
    if (ec) {
        return {};
    }
    char nameBuf[128];
    std::snprintf(nameBuf, sizeof(nameBuf), "img-%ux%u-%016llx.png", w, h,
                  static_cast<unsigned long long>(fnv1aHash(data)));
    const std::string path = dir + "/" + nameBuf;
    if (!std::filesystem::exists(path, ec)) {
        std::ofstream ofs(path, std::ios::binary | std::ios::trunc);
        if (!ofs) {
            return {};
        }
        ofs.write(data.data(), static_cast<std::streamsize>(data.size()));
        if (!ofs) {
            return {};
        }
    }
    return path;
}

static ClipboardContent readClipboardNative() {
    ClipboardContent result;
    Display *d = XOpenDisplay(nullptr);
    if (!d) {
        d = XOpenDisplay(":0");
    }
    if (!d) {
        return result;
    }
    const Window root = DefaultRootWindow(d);
    Window win = XCreateSimpleWindow(d, root, 0, 0, 1, 1, 0, 0, 0);
    XSelectInput(d, win, PropertyChangeMask);
    Atom clipboard = XInternAtom(d, "CLIPBOARD", False);
    Atom utf8 = XInternAtom(d, "UTF8_STRING", False);
    Atom property = XInternAtom(d, "RSTYPE_CLIP_READ", False);
    std::string data;
    bool ok = fetchX11Selection(d, win, clipboard, utf8, property, data, 65536, 250);
    if (!ok || data.empty()) {
        ok = fetchX11Selection(d, win, clipboard, XA_STRING, property, data, 65536, 250);
    }
    if (ok && !data.empty()) {
        result.text = data;
        // 过滤明显的二进制（例如某些程序把图片放在 STRING 下）
        bool printable = true;
        for (unsigned char c : data) {
            if (c == 0) {
                printable = false;
                break;
            }
        }
        if (!printable) {
            result.text.clear();
            ok = false;
        }
    }
    if (result.text.empty()) {
        Atom png = XInternAtom(d, "image/png", False);
        std::string img;
        if (fetchX11Selection(d, win, clipboard, png, property, img, 16 * 1024 * 1024, 700) &&
            !img.empty()) {
            std::string path = saveClipboardImagePng(img);
            if (!path.empty()) {
                result.isImage = true;
                result.imagePath = path;
            }
        }
    }
    XDestroyWindow(d, win);
    XCloseDisplay(d);
    return result;
}

// ---- 原生 X11 图片剪贴板写回（选择所有者线程，支持 INCR）----
static std::atomic<uint64_t> gImageClipboardGen{0};

static void pasteClipboardShortcutAsync() {
    std::thread([] {
        usleep(120000);
        Display *d = XOpenDisplay(nullptr);
        if (!d) d = XOpenDisplay(":0");
        if (!d) return;
        auto fn = xTestFakeKeyEventFn();
        if (fn) {
            waitModifiersReleased(d, 300);
            KeyCode ctrl = XKeysymToKeycode(d, XK_Control_L);
            KeyCode v = XKeysymToKeycode(d, XK_v);
            if (ctrl && v) {
                fn(d, ctrl, 1, 0);
                usleep(15000);
                fn(d, v, 1, 0);
                usleep(15000);
                fn(d, v, 0, 0);
                fn(d, ctrl, 0, 0);
                XSync(d, False);
            }
        }
        XCloseDisplay(d);
    }).detach();
}

static void copyImageToClipboard(const std::string &path) {
    std::ifstream ifs(path, std::ios::binary);
    if (!ifs) return;
    std::string data((std::istreambuf_iterator<char>(ifs)), std::istreambuf_iterator<char>());
    if (data.empty()) return;
    static std::once_flag xinitOnce;
    std::call_once(xinitOnce, [] { XInitThreads(); });
    const uint64_t gen = ++gImageClipboardGen;
    std::thread([gen, data] {
        Display *d = XOpenDisplay(nullptr);
        if (!d) d = XOpenDisplay(":0");
        if (!d) return;
        const Window root = DefaultRootWindow(d);
        Window win = XCreateSimpleWindow(d, root, 0, 0, 1, 1, 0, 0, 0);
        Atom clipboard = XInternAtom(d, "CLIPBOARD", False);
        Atom targets = XInternAtom(d, "TARGETS", False);
        Atom png = XInternAtom(d, "image/png", False);
        Atom incrAtom = XInternAtom(d, "INCR", False);
        XSetSelectionOwner(d, clipboard, win, CurrentTime);
        XFlush(d);
        if (XGetSelectionOwner(d, clipboard) != win) {
            XDestroyWindow(d, win);
            XCloseDisplay(d);
            return;
        }
        struct Pending {
            Window req = 0;
            Atom prop = 0;
            size_t off = 0;
            bool active = false;
        } pending;
        auto sendChunk = [&] {
            if (!pending.active) return;
            if (pending.off < data.size()) {
                const size_t n = std::min<size_t>(100000, data.size() - pending.off);
                XChangeProperty(d, pending.req, pending.prop, png, 8, PropModeReplace,
                                reinterpret_cast<const unsigned char *>(data.data() + pending.off),
                                static_cast<int>(n));
                pending.off += n;
            } else {
                XChangeProperty(d, pending.req, pending.prop, png, 8, PropModeReplace, nullptr, 0);
                pending.active = false;
            }
            XFlush(d);
        };
        const int fd = ConnectionNumber(d);
        while (gen == gImageClipboardGen.load()) {
            while (XPending(d)) {
                XEvent ev;
                XNextEvent(d, &ev);
                if (ev.type == SelectionClear) {
                    pending.active = false;
                    goto done;
                }
                if (ev.type == SelectionRequest) {
                    auto req = ev.xselectionrequest;
                    XEvent reply;
                    std::memset(&reply, 0, sizeof(reply));
                    reply.xselection.type = SelectionNotify;
                    reply.xselection.display = req.display;
                    reply.xselection.requestor = req.requestor;
                    reply.xselection.selection = req.selection;
                    reply.xselection.target = req.target;
                    reply.xselection.time = req.time;
                    reply.xselection.property = None;
                    if (req.target == targets) {
                        Atom list[] = {png, targets};
                        XChangeProperty(d, req.requestor, req.property, XA_ATOM, 32, PropModeReplace,
                                        reinterpret_cast<const unsigned char *>(list), 2);
                        reply.xselection.property = req.property;
                    } else if (req.target == png && req.property != None) {
                        if (data.size() <= 100000) {
                            XChangeProperty(d, req.requestor, req.property, png, 8, PropModeReplace,
                                            reinterpret_cast<const unsigned char *>(data.data()),
                                            static_cast<int>(data.size()));
                            reply.xselection.property = req.property;
                        } else {
                            unsigned long total = static_cast<unsigned long>(data.size());
                            XChangeProperty(d, req.requestor, req.property, incrAtom, 32,
                                            PropModeReplace,
                                            reinterpret_cast<const unsigned char *>(&total), 1);
                            reply.xselection.property = req.property;
                            pending = Pending{req.requestor, req.property, 0, true};
                            XSelectInput(d, req.requestor, PropertyChangeMask);
                        }
                    }
                    XSendEvent(d, req.requestor, False, 0, &reply);
                    XFlush(d);
                } else if (ev.type == PropertyNotify && pending.active &&
                           ev.xproperty.window == pending.req && ev.xproperty.atom == pending.prop &&
                           ev.xproperty.state == PropertyDelete) {
                    sendChunk();
                }
            }
            fd_set fds;
            FD_ZERO(&fds);
            FD_SET(fd, &fds);
            timeval tv{0, 100000};
            select(fd + 1, &fds, nullptr, nullptr, &tv);
            if (XGetSelectionOwner(d, clipboard) != win) {
                break;
            }
        }
    done:
        XDestroyWindow(d, win);
        XCloseDisplay(d);
    }).detach();
    pasteClipboardShortcutAsync();
}

// 候选条显示截断：按显示宽度估算（中文/全角=1，ASCII≈0.55）限制在约 24 个汉字宽，
// 避免剪贴板等长文本撑爆候选窗；换行/制表符转为空格，超出加 …。
// 只影响显示文本，选中上屏仍使用引擎里的完整文本。
std::string displayCandidateText(const std::string &text, double maxUnits = 24.0) {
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

struct ToggleKeySpec {
    bool ctrl = false;
    bool alt = false;
    bool shift = false;
    bool super = false;
    KeySym sym = static_cast<KeySym>(0);
    bool valid = false;
};

KeySym keySymFromName(const std::string &rawName) {
    const std::string name = lowerAscii(trimAscii(rawName));
    if (name.empty()) {
        return static_cast<KeySym>(0);
    }
    if (name.size() == 1) {
        char c = name[0];
        return static_cast<KeySym>(static_cast<unsigned char>(c));
    }
    if (name == "space") return FcitxKey_space;
    if (name == "enter" || name == "return") return FcitxKey_Return;
    if (name == "tab") return FcitxKey_Tab;
    if (name == "esc" || name == "escape") return FcitxKey_Escape;
    if (name == "backspace") return FcitxKey_BackSpace;
    if (name == "delete" || name == "del") return FcitxKey_Delete;
    if (name == "insert" || name == "ins") return FcitxKey_Insert;
    if (name == "home") return FcitxKey_Home;
    if (name == "end") return FcitxKey_End;
    if (name == "pageup" || name == "prior") return FcitxKey_Page_Up;
    if (name == "pagedown" || name == "next") return FcitxKey_Page_Down;
    if (name == "up") return FcitxKey_Up;
    if (name == "down") return FcitxKey_Down;
    if (name == "left") return FcitxKey_Left;
    if (name == "right") return FcitxKey_Right;
    if (name.size() >= 2 && name[0] == 'f') {
        char *end = nullptr;
        long n = std::strtol(name.c_str() + 1, &end, 10);
        if (end && *end == '\0' && n >= 1 && n <= 12) {
            return static_cast<KeySym>(FcitxKey_F1 + (n - 1));
        }
    }
    return static_cast<KeySym>(0);
}

// 解析 ToggleKey 配置，如 "Ctrl+Shift+Space"、"Alt+A"、"F9"、"Ctrl+grave"
ToggleKeySpec parseToggleKey(const char *spec) {
    ToggleKeySpec out;
    if (!spec || !*spec) {
        return out;
    }
    std::vector<std::string> parts;
    std::string cur;
    for (const char *p = spec; *p; ++p) {
        if (*p == '+') {
            parts.push_back(cur);
            cur.clear();
        } else {
            cur.push_back(*p);
        }
    }
    parts.push_back(cur);
    if (parts.empty()) {
        return out;
    }
    for (size_t i = 0; i + 1 < parts.size(); ++i) {
        const std::string m = lowerAscii(trimAscii(parts[i]));
        if (m.empty()) {
            continue;
        }
        if (m == "ctrl" || m == "control") {
            out.ctrl = true;
        } else if (m == "alt") {
            out.alt = true;
        } else if (m == "shift") {
            out.shift = true;
        } else if (m == "super" || m == "meta" || m == "win" || m == "cmd") {
            out.super = true;
        } else {
            return out;
        }
    }
    out.sym = keySymFromName(parts.back());
    out.valid = out.sym != static_cast<KeySym>(0);
    return out;
}

bool toggleKeyMatches(const ToggleKeySpec &ks, KeySym sym, bool ctrl, bool alt, bool shift, bool super) {
    if (!ks.valid) {
        return false;
    }
    if (ks.ctrl != ctrl || ks.alt != alt || ks.shift != shift || ks.super != super) {
        return false;
    }
    if (sym >= FcitxKey_A && sym <= FcitxKey_Z) {
        sym = static_cast<KeySym>(sym + 32);
    }
    return sym == ks.sym;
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

bool isUkuiMenuWindow(Display *d, Window w) {
    if (!w) {
        return false;
    }
    bool matched = false;
    char *name = nullptr;
    if (XFetchName(d, w, &name) && name) {
        matched = std::strcmp(name, "ukui-menu") == 0;
        XFree(name);
    }
    if (!matched) {
        Atom netName = XInternAtom(d, "_NET_WM_NAME", False);
        Atom utf8 = XInternAtom(d, "UTF8_STRING", False);
        Atom type = None;
        int fmt = 0;
        unsigned long n = 0, after = 0;
        unsigned char *data = nullptr;
        if (XGetWindowProperty(d, w, netName, 0, 64, False, utf8, &type, &fmt, &n, &after,
                               &data) == Success &&
            data) {
            if (n == std::strlen("ukui-menu") && std::memcmp(data, "ukui-menu", n) == 0) {
                matched = true;
            }
            XFree(data);
        }
    }
    if (!matched) {
        return false;
    }
    XWindowAttributes attr;
    return XGetWindowAttributes(d, w, &attr) && attr.map_state == IsViewable && attr.width > 200;
}

Window findUkuiMenuWindow(Display *d, Window w, int depth) {
    static thread_local int budget = 0;
    if (depth == 0) {
        budget = 3000;
        // 优先查窗口管理器维护的顶层客户端窗口列表，避免遍历整棵窗口树
        const Window root = DefaultRootWindow(d);
        for (const char *prop : {"_NET_CLIENT_LIST_STACKING", "_NET_CLIENT_LIST"}) {
            Atom atom = XInternAtom(d, prop, True);
            if (!atom) {
                continue;
            }
            Atom type = None;
            int fmt = 0;
            unsigned long n = 0, after = 0;
            unsigned char *data = nullptr;
            if (XGetWindowProperty(d, root, atom, 0, 2048, False, XA_WINDOW, &type, &fmt, &n,
                                   &after, &data) == Success &&
                data) {
                Window found = 0;
                auto *ids = reinterpret_cast<Window *>(data);
                for (unsigned long i = 0; i < n && !found; ++i) {
                    if (isUkuiMenuWindow(d, ids[i])) {
                        found = ids[i];
                    }
                }
                XFree(data);
                if (found) {
                    return found;
                }
            }
        }
    }
    if (depth > 16 || budget <= 0) {
        return 0;
    }
    --budget;
    if (isUkuiMenuWindow(d, w)) {
        return w;
    }
    Window root, parent, *children = nullptr;
    unsigned int count = 0;
    if (XQueryTree(d, w, &root, &parent, &children, &count)) {
        Window result = 0;
        for (unsigned int i = 0; i < count && !result && budget > 0; ++i) {
            result = findUkuiMenuWindow(d, children[i], depth + 1);
        }
        if (children) {
            XFree(children);
        }
        if (result) {
            return result;
        }
    }
    return 0;
}

// ukui-menu 3.26.0 的 MainWindow::inputMethodEvent 在搜索框 QLineEdit 尚未获得焦点时会
// 调用 setLineEditFocus -> QLineEdit::setFocus；Qt 的 fcitx 平台输入插件在
// focusObjectChanged 中同步再发 QInputMethodEvent，导致
// setFocus -> inputMethodEvent -> setFocus 无限递归（栈溢出 core dump、开始菜单关闭）。
// 解决：第一次键入字符前，向 ukui-menu 的搜索框发送一次合成鼠标点击（XSendEvent，
// 不移动真实鼠标），让 QLineEdit 先获得焦点；之后输入法事件发给 QLineEdit，一切正常。
static bool clickUkuiMenuSearchBox() {
    Display *d = XOpenDisplay(nullptr);
    if (!d) {
        // fcitx5 若由 D-Bus 激活可能没有 DISPLAY 环境变量；Kylin 桌面固定 :0，兜底尝试
        d = XOpenDisplay(":0");
    }
    if (!d) {
        return false;
    }
    const Window root = DefaultRootWindow(d);
    Window target = findUkuiMenuWindow(d, root, 0);
    bool ok = false;
    if (target) {
        XWindowAttributes attr;
        if (XGetWindowAttributes(d, target, &attr) && attr.map_state == IsViewable && attr.width > 200) {
            int rx = 0, ry = 0;
            Window child = None;
            XTranslateCoordinates(d, target, root, 0, 0, &rx, &ry, &child);
            // 搜索框在菜单顶部，水平居中，约占窗口高度 4%（不同尺寸菜单按比例取）
            const int px = attr.width / 2;
            int py = static_cast<int>(attr.height * 0.038);
            if (py < 8) {
                py = 8;
            }
            XEvent ev;
            std::memset(&ev, 0, sizeof(ev));
            ev.xbutton.type = ButtonPress;
            ev.xbutton.display = d;
            ev.xbutton.window = target;
            ev.xbutton.root = root;
            ev.xbutton.subwindow = None;
            ev.xbutton.time = CurrentTime;
            ev.xbutton.x = px;
            ev.xbutton.y = py;
            ev.xbutton.x_root = rx + px;
            ev.xbutton.y_root = ry + py;
            ev.xbutton.state = 0;
            ev.xbutton.button = Button1;
            ev.xbutton.same_screen = True;
            XSendEvent(d, target, True, ButtonPressMask, &ev);
            ev.xbutton.type = ButtonRelease;
            XSendEvent(d, target, True, ButtonReleaseMask, &ev);
            XFlush(d);
            XSync(d, False);
            ok = true;
            // 给 Qt 事件循环一点时间处理聚焦，避免输入法事件先到时搜索框尚未聚焦
            usleep(60000);
        }
    }
    XCloseDisplay(d);
    return ok;
}

// ---- X11 XTest 合成按键 ----
//
// GTK 的 fcitx4 输入模块收到 fcitx 的 ForwardKey 信号后会把按键包成 GdkEvent
// 放进 GDK 队列，由当前 GTK 焦点控件处理；但 Electron/Chromium 等应用没有普通
// GTK 窗口来分派这个合成事件，ForwardKey 会被直接丢掉，导致自动配对后光标没有
// 移到两个符号中间（或者右括号跳过失败）。这里用 XTest 在 X 服务器层注入真实的
// 左/右方向键事件，GTK/Qt/Chromium/终端都能收到，且不会依赖 GTK 事件分发。
static XTestFakeKeyEventFn xTestFakeKeyEventFn() {
    static std::mutex mu;
    static XTestFakeKeyEventFn fn = nullptr;
    static bool tried = false;
    std::lock_guard<std::mutex> lock(mu);
    if (!tried) {
        tried = true;
        void *handle = dlopen("libXtst.so.6", RTLD_LAZY | RTLD_LOCAL);
        if (handle) {
            fn = reinterpret_cast<XTestFakeKeyEventFn>(dlsym(handle, "XTestFakeKeyEvent"));
        }
    }
    return fn;
}

static bool x11KeyReady() {
    static std::mutex mu;
    static int ready = -1;
    std::lock_guard<std::mutex> lock(mu);
    if (ready < 0) {
        if (!xTestFakeKeyEventFn()) {
            ready = 0;
        } else {
            Display *d = XOpenDisplay(nullptr);
            if (!d) {
                d = XOpenDisplay(":0");
            }
            ready = d ? 1 : 0;
            if (d) {
                XCloseDisplay(d);
            }
        }
    }
    return ready == 1;
}

// 等物理修饰键松开：中文括号/引号多由 Shift+数字/符号 输入，若在 Shift 还按着时注入
// Left，会变成 Shift+Left（选中/按词移动），把刚补上的右半选中甚至替换掉。
static void waitModifiersReleased(Display *d, int timeoutMs) {
    const unsigned long mods[] = {XK_Shift_L, XK_Shift_R, XK_Control_L, XK_Control_R,
                                  XK_Alt_L, XK_Alt_R, XK_Super_L, XK_Super_R};
    KeyCode codes[8] = {0};
    for (int i = 0; i < 8; ++i) {
        codes[i] = XKeysymToKeycode(d, mods[i]);
    }
    for (int waited = 0; waited <= timeoutMs; waited += 5) {
        char keys[32];
        XQueryKeymap(d, keys);
        bool held = false;
        for (int i = 0; i < 8; ++i) {
            const KeyCode kc = codes[i];
            if (kc != 0 && (keys[kc / 8] & (1 << (kc % 8)))) {
                held = true;
                break;
            }
        }
        if (!held) {
            return;
        }
        usleep(5000);
    }
}

static bool sendSyntheticKey(unsigned long sym) {
    auto fn = xTestFakeKeyEventFn();
    if (!fn) {
        return false;
    }
    Display *d = XOpenDisplay(nullptr);
    if (!d) {
        d = XOpenDisplay(":0");
    }
    if (!d) {
        return false;
    }
    const KeyCode keycode = XKeysymToKeycode(d, sym);
    bool ok = false;
    if (keycode != 0) {
        waitModifiersReleased(d, 1000);
        fn(d, keycode, 1, 0);
        usleep(4000);
        fn(d, keycode, 0, 0);
        XSync(d, False);
        ok = true;
    }
    XCloseDisplay(d);
    return ok;
}

static void scheduleSyntheticKey(unsigned long sym, int delayMs) {
    static std::once_flag initOnce;
    std::call_once(initOnce, [] {
        XInitThreads();
    });
    std::thread([sym, delayMs]() {
        if (delayMs > 0) {
            usleep(static_cast<useconds_t>(delayMs) * 1000);
        }
        sendSyntheticKey(sym);
    }).detach();
}

} // namespace

class RsTypeEngine;

class RsTypeState {
public:
    RsTypeState() : engine(rstype_engine_new(nullptr, nullptr)) {}
    ~RsTypeState() {
        if (engine) {
            rstype_engine_free(engine);
        }
    }

    RsEngine *engine = nullptr;
    bool shiftPressed = false;
    bool shiftUsed = false;
    // ukui-menu 开始菜单：第一次键入前是否需要自动点击聚焦搜索框（失焦/重新打开后复位）
    bool ukuiMenuFocused = false;
    // 自动补全的右半字符栈（括号/引号的右半）；再次按对应右半键时跳过已有右字符，
    // 光标移动/焦点切换后清空。
    std::vector<std::string> pendingClose;
    // 插件自己通过 XTest 注入的 Left/Right 次数：这些事件回到 fcitx 时不要清空 pendingClose
    int syntheticLeft = 0;
    int syntheticRight = 0;
    // 上一个直接输出的字符是否为数字（数字内 . , : 等保持半角）
    bool lastWasDigit = false;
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
    int gridColumns() const override { return gridCols_; }
    int gridSpan(int idx) const override {
        return idx >= 0 && static_cast<size_t>(idx) < gridSpans_.size()
                   ? gridSpans_[static_cast<size_t>(idx)]
                   : 1;
    }
    void setGridColumns(int cols) { gridCols_ = cols > 0 ? cols : 6; }
    void setGridSpans(std::vector<int> spans) { gridSpans_ = std::move(spans); }
    bool hasPrev() const override {
        return expanded_ ? gridPage_ > 0 : CommonCandidateList::hasPrev();
    }
    bool hasNext() const override {
        return expanded_ ? gridPage_ + 1 < gridPageCount_
                         : CommonCandidateList::hasNext();
    }
    void prev() override;
    void next() override;

private:
    RsTypeEngine *owner_;
    InputContext *ic_;
    bool expanded_ = false;
    int gridPage_ = 0;
    int gridPageCount_ = 1;
    int gridCols_ = 6;
    std::vector<int> gridSpans_;
};

class RsTypeEngine : public InputMethodEngine {
public:
    explicit RsTypeEngine(Instance *instance) : instance_(instance) {
        langAction_.setShortText("中");
        langAction_.setLongText("切换中/英文");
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
            syncStatusAction(ic);
        });
        punctAction_.setShortText("全角标点");
        punctAction_.setLongText("切换全角/半角标点");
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
        instance_->userInterfaceManager().registerAction("rstype-toggle-language", &langAction_);
        instance_->userInterfaceManager().registerAction("rstype-toggle-punct", &punctAction_);
        instance_->watchEvent(
            EventType::InputContextDestroyed, EventWatcherPhase::Default,
            [this](Event &event) {
                auto &icEvent = static_cast<InputContextEvent &>(event);
                states_.erase(icEvent.inputContext());
            });
        // 失焦后光标位置不可知，清空自动配对状态
        instance_->watchEvent(
            EventType::InputContextFocusOut, EventWatcherPhase::Default,
            [this](Event &event) {
                auto &icEvent = static_cast<InputContextEvent &>(event);
                auto it = states_.find(icEvent.inputContext());
                if (it != states_.end() && it->second) {
                    it->second->pendingClose.clear();
                    it->second->ukuiMenuFocused = false;
                }
            });
    }

    ~RsTypeEngine() override {
        states_.clear();
        instance_->userInterfaceManager().unregisterAction(&langAction_);
        instance_->userInterfaceManager().unregisterAction(&punctAction_);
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
        // 否则 classicui 托盘菜单在下次右键时会立即被收起。
        langAction_.setShortText(english_ ? "英" : "中");
        punctAction_.setShortText(punctHalf_ ? "半角标点" : "全角标点");
        punctAction_.setChecked(punctHalf_);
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
        const Key key = keyEvent.key();
        const KeySym sym = key.sym();
        const KeyStates states = key.states();
        const bool ctrl = states.test(KeyState::Ctrl);
        const bool alt = states.test(KeyState::Alt);
        const bool super = states.test(KeyState::Super);
        const bool shift = states.test(KeyState::Shift);
        const bool release = keyEvent.isRelease();

        // ---- 单按 Shift 切中/英（0.35s 双击由上层热键处理，这里只区分「单独按下」）----
        if (sym == FcitxKey_Shift_L || sym == FcitxKey_Shift_R) {
            const uint32_t shiftMode = rstype_shift_toggle(st->engine);
            const bool isLeft = (sym == FcitxKey_Shift_L);
            const bool toggleEnabled = (shiftMode == 0) || (shiftMode == 1 && isLeft) ||
                                       (shiftMode == 2 && !isLeft);
            if (!toggleEnabled) {
                return;
            }
            if (release) {
                if (st->shiftPressed && !st->shiftUsed) {
                    english_ = !english_;
                    if (rstype_is_composing(st->engine)) {
                        rstype_reset(st->engine);
                        updateUI(ic);
                    }
                    syncStatusAction(ic);
                }
                st->shiftPressed = false;
                st->shiftUsed = false;
            } else {
                st->shiftPressed = true;
                st->shiftUsed = false;
            }
            return;
        }
        if (st->shiftPressed) {
            st->shiftUsed = true;
        }
        if (release) {
            return;
        }

        const bool composing = rstype_is_composing(st->engine) != 0;
        static const bool trace = std::getenv("RSTYPE_TRACE") != nullptr;
        if (trace) {
            std::fprintf(stderr, "[rstype-trace] key sym=0x%x composing=%d english=%d fullwidth=%d input=%s\n",
                         (unsigned)sym, composing ? 1 : 0, english_ ? 1 : 0, fullwidth_ ? 1 : 0,
                         rstype_preedit(st->engine));
        }

        // ---- 自定义切中英快捷键（rstype.conf 的 ToggleKey，如 Ctrl+Shift+Space）----
        if (const char *toggleSpec = rstype_toggle_key(st->engine)) {
            if (*toggleSpec) {
                const ToggleKeySpec ks = parseToggleKey(toggleSpec);
                if (toggleKeyMatches(ks, sym, ctrl, alt, shift, super)) {
                    if (composing) {
                        rstype_reset(st->engine);
                        updateUI(ic);
                    }
                    english_ = !english_;
                    syncStatusAction(ic);
                    keyEvent.accept();
                    return;
                }
            }
        }

        // 剪贴板面板：Ctrl+P 切换当前条目的置顶状态
        if (ctrl && !alt && !super && sym == FcitxKey_p && composing) {
            uint32_t a = rstype_toggle_pin_current(st->engine);
            if (a != RSTYPE_ACTION_NOT_HANDLED) {
                applyAction(ic, st, a);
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
                if (clickUkuiMenuSearchBox()) {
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
            if (!composing && (english_ || shift)) {
                // 英文模式或按住 Shift：直接上屏大小写字母
                char buf[2] = {static_cast<char>(sym & 0xff), '\0'};
                if (shift) {
                    buf[0] = static_cast<char>(std::toupper(static_cast<unsigned char>(buf[0])));
                }
                ic->commitString(fullwidth_ ? fullwidthChar(static_cast<unsigned char>(buf[0]))
                                            : std::string(buf));
                st->lastWasDigit = false;
                keyEvent.accept();
                return;
            }
            uint32_t ch = static_cast<uint32_t>(std::tolower(static_cast<int>(sym)));
            if (!composing && ch == 'v' && rstype_clipboard_history(st->engine)) {
                ClipboardContent clip = readClipboardNative();
                if (clip.isImage && !clip.imagePath.empty()) {
                    rstype_add_clipboard_image(st->engine, clip.imagePath.c_str());
                } else if (!clip.text.empty()) {
                    rstype_add_clipboard_item(st->engine, clip.text.c_str());
                }
            }
            st->lastWasDigit = false;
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
                // 参考微信输入法：展开网格时按 Esc 直接关闭候选框并取消本次组合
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
                action = rstype_is_expanded(st->engine)
                             ? rstype_grid_move(st->engine, -1, 0)
                             : rstype_move_cursor(st->engine, -1);
            } else if (sym == FcitxKey_Right) {
                action = rstype_is_expanded(st->engine)
                             ? rstype_grid_move(st->engine, 1, 0)
                             : rstype_move_cursor(st->engine, 1);
            } else if (sym == FcitxKey_Up) {
                if (rstype_is_expanded(st->engine)) {
                    // 参考微信输入法：网格第一行按上箭头收起网格，其余行正常上移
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
            } else if (sym == FcitxKey_quotedbl) {
                // 组合中按英文双引号键：先上屏当前候选，再输入中文引号（自动配对、光标居中）
                applyAction(ic, st, rstype_space(st->engine));
                commitQuote(ic, st, true);
                st->lastWasDigit = false;
                action = RSTYPE_ACTION_NOT_HANDLED;
            } else if (mapPunct(sym)) {
                // 标点：先上屏当前候选，再上屏中文标点（全角/半角按配置）
                applyAction(ic, st, rstype_space(st->engine));
                if (!english_) {
                    commitPunct(ic, st, sym, false);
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
            if (!english_) {
                if (sym == FcitxKey_quotedbl) {
                    commitQuote(ic, st, true);
                    st->lastWasDigit = false;
                    keyEvent.accept();
                    return;
                }
                if (sym == FcitxKey_apostrophe) {
                    commitQuote(ic, st, false);
                    st->lastWasDigit = false;
                    keyEvent.accept();
                    return;
                }
                if (mapPunct(sym)) {
                    commitPunct(ic, st, sym, st->lastWasDigit);
                    keyEvent.accept();
                    return;
                }
            } else {
                // 英文模式：括号/引号同样自动配对（半角 ASCII，补右半并居中光标）
                if (sym == FcitxKey_quotedbl) {
                    commitQuote(ic, st, true);
                    st->lastWasDigit = false;
                    keyEvent.accept();
                    return;
                }
                if (sym == FcitxKey_apostrophe) {
                    commitQuote(ic, st, false);
                    st->lastWasDigit = false;
                    keyEvent.accept();
                    return;
                }
                if (handlePairedBracket(ic, st, sym)) {
                    st->lastWasDigit = false;
                    keyEvent.accept();
                    return;
                }
            }
            // 全角字符模式：直接输出的可见 ASCII 字符 / 空格转全角
            if (fullwidth_ && (sym == FcitxKey_space || (sym >= 0x21 && sym <= 0x7e))) {
                ic->commitString(fullwidthChar(static_cast<unsigned char>(sym & 0x7f)));
                st->lastWasDigit = (sym >= FcitxKey_0 && sym <= FcitxKey_9);
                keyEvent.accept();
                return;
            }
            // 光标移动/换行/删除等按键：自动补全的右半可能不再紧邻光标，清空配对状态；
            // 但插件自己注入的 Left/Right 是为了把光标移入括号中间/跳过右括号，不能清。
            if (sym == FcitxKey_Left || sym == FcitxKey_Right) {
                if (sym == FcitxKey_Left && st->syntheticLeft > 0) {
                    st->syntheticLeft--;
                } else if (sym == FcitxKey_Right && st->syntheticRight > 0) {
                    st->syntheticRight--;
                } else {
                    st->pendingClose.clear();
                }
            } else if (sym == FcitxKey_Home || sym == FcitxKey_End || sym == FcitxKey_Up ||
                       sym == FcitxKey_Down || sym == FcitxKey_Page_Up ||
                       sym == FcitxKey_Page_Down || sym == FcitxKey_Return ||
                       sym == FcitxKey_KP_Enter || sym == FcitxKey_Tab ||
                       sym == FcitxKey_Delete) {
                st->pendingClose.clear();
            }
            // 数字上下文跟踪：数字键放行给应用并标记，紧随其后的 . , : 等保持半角
            if (sym >= FcitxKey_0 && sym <= FcitxKey_9) {
                st->lastWasDigit = true;
            } else {
                st->lastWasDigit = false;
            }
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
                if (rstype_show_status_bar(st->engine)) {
                    ic->statusArea().addAction(StatusGroup::InputMethod, &langAction_);
                    ic->statusArea().addAction(StatusGroup::InputMethod, &punctAction_);
                } else {
                    ic->statusArea().removeAction(&langAction_);
                    ic->statusArea().removeAction(&punctAction_);
                }
                syncStatusAction(ic);
            }
        }
    }

    void deactivate(const InputMethodEntry &entry, InputContextEvent &event) override {
        FCITX_UNUSED(entry);
        auto it = states_.find(event.inputContext());
        if (it != states_.end() && it->second) {
            it->second->pendingClose.clear();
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
            // pendingClose（否则自动补全的右括号永远无法跳过），改由 deactivate/focusOut
            // 与光标移动键负责清理。
            st->lastWasDigit = false;
            if (st->engine && rstype_is_composing(st->engine)) {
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
            return it->second.get();
        }
        if (!create) {
            return nullptr;
        }
        auto st = std::make_unique<RsTypeState>();
        if (!st->engine) {
            FCITX_ERROR() << "rstype: 引擎创建失败";
            return nullptr;
        }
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

    // 发送光标移动键：优先用 X11 XTest 注入真实方向键（GTK / Qt / Electron / 终端通用），
    // 没有 X11 时退回 fcitx 的 forwardKey。
    void moveCursorKey(InputContext *ic, RsTypeState *st, KeySym sym) {
        if (x11KeyReady()) {
            if (sym == FcitxKey_Left) {
                st->syntheticLeft++;
            } else if (sym == FcitxKey_Right) {
                st->syntheticRight++;
            }
            // 等前端把前面的 CommitString 处理完（本地 D-Bus 往返通常几毫秒）
            scheduleSyntheticKey(static_cast<unsigned long>(sym), 35);
        } else {
            ic->forwardKey(Key(sym));
        }
    }

    // 成对补全（参考微信输入法）：先上屏左半，再补上屏右半，最后把光标移到两个符号中间。
    void commitPaired(InputContext *ic, RsTypeState *st, const std::string &open, const std::string &close) {
        ic->commitString(open);
        ic->commitString(close);
        st->pendingClose.push_back(close);
        moveCursorKey(ic, st, FcitxKey_Left);
    }

    // 若光标右侧紧邻的正是自动补全的右半字符，则跳过它（Right），不再重复输出。
    bool trySkipClose(InputContext *ic, RsTypeState *st, const std::string &close) {
        if (!st->pendingClose.empty() && st->pendingClose.back() == close) {
            st->pendingClose.pop_back();
            moveCursorKey(ic, st, FcitxKey_Right);
            return true;
        }
        return false;
    }

    // 当前是否按 ASCII 半角形式输出配对符号（英文模式或设置半角标点）
    bool asciiPunct(const RsTypeState *st) const {
        const bool half = punctOverrideSet_ ? punctHalf_ : (rstype_punctuation_style(st->engine) != 0);
        return english_ || half;
    }

    void commitQuote(InputContext *ic, RsTypeState *st, bool doubleQ) {
        const bool ascii = asciiPunct(st);
        const std::string open = ascii ? (doubleQ ? "\"" : "'") : (doubleQ ? "“" : "‘");
        const std::string close = ascii ? (doubleQ ? "\"" : "'") : (doubleQ ? "”" : "’");
        // 处于自动补齐的引号内时，再按同一引号键 = 关闭引号（跳过已补的右引号）
        if (trySkipClose(ic, st, close)) {
            return;
        }
        commitPaired(ic, st, open, close);
    }

    // 自动配对的括号（全角中文或 ASCII 半角由当前状态决定）；返回 true 表示已处理。
    bool handlePairedBracket(InputContext *ic, RsTypeState *st, KeySym sym) {
        const bool ascii = asciiPunct(st);
        auto left = [&](const char *zhOpen, const char *zhClose, const char *asOpen, const char *asClose) {
            commitPaired(ic, st, ascii ? asOpen : zhOpen, ascii ? asClose : zhClose);
        };
        auto right = [&](const char *zhClose, const char *asClose) {
            const std::string c = ascii ? asClose : zhClose;
            if (!trySkipClose(ic, st, c)) {
                ic->commitString(c);
            }
        };
        switch (sym) {
        case FcitxKey_parenleft:
            left("（", "）", "(", ")");
            return true;
        case FcitxKey_bracketleft:
            left("【", "】", "[", "]");
            return true;
        case FcitxKey_braceleft:
            left("「", "」", "{", "}");
            return true;
        case FcitxKey_less:
            left("《", "》", "<", ">");
            return true;
        case FcitxKey_parenright:
            right("）", ")");
            return true;
        case FcitxKey_bracketright:
            right("】", "]");
            return true;
        case FcitxKey_braceright:
            right("」", "}");
            return true;
        case FcitxKey_greater:
            right("》", ">");
            return true;
        default:
            return false;
        }
    }

    void commitPunct(InputContext *ic, RsTypeState *st, KeySym sym, bool numericContext) {
        const bool half = punctOverrideSet_ ? punctHalf_ : (rstype_punctuation_style(st->engine) != 0);
        // 数字内的 . , : ; _ 始终半角（如 3.14 / 12:30 / 1,000）
        if (numericContext && isNumericPunct(sym)) {
            if (const char *p = mapPunctHalf(sym)) {
                ic->commitString(p);
                st->lastWasDigit = continuesNumber(sym);
                return;
            }
        }
        if (half || english_) {
            // 半角/英文模式：括号仍自动配对（半角 ASCII），其余标点输出 ASCII
            if (handlePairedBracket(ic, st, sym)) {
                st->lastWasDigit = false;
                return;
            }
            if (const char *h = mapPunctHalf(sym)) {
                ic->commitString(h);
            }
            st->lastWasDigit = false;
            return;
        }
        // 全角中文标点：括号自动配对（左半补右半、光标居中；右半跳过已补字符）
        if (handlePairedBracket(ic, st, sym)) {
            st->lastWasDigit = false;
            return;
        }
        const char *p = mapPunct(sym);
        if (!p) {
            return;
        }
        ic->commitString(p);
        st->lastWasDigit = false;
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
                // 图片剪贴板条目：把图片重新放到系统剪贴板并触发粘贴（Ctrl+V），不提交文件路径文本
                copyImageToClipboard(img);
                st->lastWasDigit = false;
                updateUI(ic);
                return;
            }
            const char *text = rstype_commit_text(st->engine);
            if (trace) {
                std::fprintf(stderr, "[rstype-trace] commit action text=%s\n", text ? text : "(null)");
            }
            if (text && *text) {
                ic->commitString(text);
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
            st->lastWasDigit = false;
            updateUI(ic);
        } else if (action == RSTYPE_ACTION_UPDATE) {
            updateUI(ic);
        }
    }

    Instance *instance_;
    std::unordered_map<InputContext *, std::unique_ptr<RsTypeState>> states_;
    // 按应用（program）记住最后一次上屏的上文词，跨输入上下文重建保留
    std::unordered_map<std::string, std::string> lastContextByProgram_;
    // 全局中英文状态：所有应用/输入框共享（任一应用单按 Shift 或 ToggleKey 切换后全局生效）
    bool english_ = false;
    // 状态栏（托盘菜单）中的中/英切换与标点全半角动作
    SimpleAction langAction_;
    SimpleAction punctAction_;
    bool punctOverrideSet_ = false;
    bool punctHalf_ = false;
    // 全角字符模式（Shift+Space 切换；默认半角：数字/字母等直接输出半角，中文标点仍按 PunctuationStyle）
    bool fullwidth_ = false;
};

void RsTypeCandidateList::prev() {
    if (expanded_) {
        if (gridPage_ > 0) {
            owner_->gridTurnPage(ic_, static_cast<uint32_t>(gridPage_ - 1));
        }
    } else {
        CommonCandidateList::prev();
    }
}

void RsTypeCandidateList::next() {
    if (expanded_) {
        if (gridPage_ + 1 < gridPageCount_) {
            owner_->gridTurnPage(ic_, static_cast<uint32_t>(gridPage_ + 1));
        }
    } else {
        CommonCandidateList::next();
    }
}

void RsTypeCandidateList::setPage(int page) {
    // 展开网格的候选列表只包含当前页，本地 page 恒为 0，翻页由引擎控制
    if (expanded_) {
        return;
    }
    CommonCandidateList::setPage(page);
    if (owner_ && ic_ && page >= 0) {
        owner_->syncPage(ic_, static_cast<uint32_t>(page));
    }
}

void RsTypeCandidateWord::select(InputContext *inputContext) const {
    owner_->selectGlobal(inputContext, index_);
}

void RsTypeEngine::updateUI(InputContext *ic) {
    auto *st = stateFor(ic, false);
    auto &panel = ic->inputPanel();
    panel.reset();
    if (!st || !st->engine || !rstype_is_composing(st->engine)) {
        // 组合结束（上屏、删空、Esc）时必须通知前端清空内联预编辑，
        // 否则最后一个字母会以预编辑残影留在输入框里删不掉。
        ic->updatePreedit();
        ic->updateUserInterface(UserInterfaceComponent::InputPanel, true);
        return;
    }

    // v 计算器空表达式：使用 auxDown 提示框（纯文本、不可左右选择、数字/空格不提交提示）
    const char *hint = rstype_hint_text(st->engine);
    if (hint && *hint) {
        Text hintText;
        hintText.append(hint);
        panel.setAuxDown(hintText);
        ic->updatePreedit();
        ic->updateUserInterface(UserInterfaceComponent::InputPanel, false);
        return;
    }

    const uint32_t total = rstype_candidate_count(st->engine);
    const bool expanded = rstype_is_expanded(st->engine) != 0;
    const uint32_t page = rstype_page(st->engine);
    const uint32_t pageCount = rstype_page_count(st->engine);
    auto candidateList = std::make_unique<RsTypeCandidateList>(
        this, ic, expanded, static_cast<int>(page),
        static_cast<int>(std::max<uint32_t>(1, pageCount)));
    candidateList->setGridColumns(
        expanded ? static_cast<int>(std::max<uint32_t>(1, rstype_grid_cols(st->engine))) : 6);
    candidateList->setCursorPositionAfterPaging(CursorPositionAfterPaging::ResetToFirst);

    if (expanded) {
        // 展开网格：按固定 6 列宽度流式排列，长候选跨多列、每行显示的候选数随内容变化。
        // 列出当前页的候选；标签只显示当前选中行的行内序号（1..N）。
        const uint32_t pageStart = rstype_page_start(st->engine);
        const uint32_t globalCursor = rstype_cursor(st->engine);
        const uint32_t localCursor = globalCursor >= pageStart ? globalCursor - pageStart : 0;
        const uint32_t pageSize = std::max<uint32_t>(1, rstype_page_size(st->engine));
        candidateList->setPageSize(static_cast<int>(pageSize));
        candidateList->setLayoutHint(CandidateLayoutHint::Grid);
        std::vector<std::string> labels;
        std::vector<int> spans;
        labels.reserve(pageSize);
        spans.reserve(pageSize);
        for (uint32_t i = 0; i < pageSize; ++i) {
            const uint32_t labelIdx = rstype_grid_label_index(st->engine, i);
            labels.push_back(labelIdx > 0 ? std::to_string(labelIdx) + " " : std::string());
            spans.push_back(static_cast<int>(
                std::max<uint32_t>(1, rstype_grid_span(st->engine, i))));
        }
        candidateList->setLabels(labels);
        candidateList->setGridSpans(std::move(spans));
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
            } else {
                // 与引擎 GRID_TEXT_BUDGET 保持一致：网格里长候选截断得更短，避免撑破固定列宽
                shown = displayCandidateText(text, 7.0);
            }
            if (rstype_candidate_pinned(st->engine, i)) {
                shown = "★ " + shown;
            }
            candidateList->append<RsTypeCandidateWord>(this, i, shown);
        }
        if (!candidateList->empty()) {
            candidateList->setGlobalCursorIndex(static_cast<int>(localCursor));
        }
    } else {
        // 常规候选条：把全部候选放进列表，由 CommonCandidateList 分页，
        // classicui 才能显示翻页箭头并响应鼠标翻页。
        const uint32_t pageSize = std::max<uint32_t>(1, rstype_page_size(st->engine));
        const uint32_t cursor = rstype_cursor(st->engine);
        candidateList->setPageSize(static_cast<int>(pageSize));
        candidateList->setLayoutHint(rstype_candidate_layout(st->engine) == 1
                                         ? CandidateLayoutHint::Vertical
                                         : CandidateLayoutHint::Horizontal);
        std::vector<std::string> labels;
        labels.reserve(pageSize);
        for (uint32_t i = 0; i < pageSize; ++i) {
            labels.push_back(std::to_string(i + 1) + " ");
        }
        candidateList->setLabels(labels);
        for (uint32_t i = 0; i < total; ++i) {
            const char *text = rstype_candidate_text(st->engine, i);
            if (!text) {
                continue;
            }
            std::string shown;
            const char *imgPath = rstype_candidate_image(st->engine, i);
            if (imgPath && *imgPath) {
                shown = clipboardImageLabel(imgPath);
            } else {
                shown = displayCandidateText(text);
            }
            if (rstype_candidate_pinned(st->engine, i)) {
                shown = "★ " + shown;
            }
            candidateList->append<RsTypeCandidateWord>(this, i, shown);
        }
        if (!candidateList->empty()) {
            candidateList->setPage(static_cast<int>(page));
            candidateList->setGlobalCursorIndex(static_cast<int>(cursor));
        }
    }
    panel.setCandidateList(std::move(candidateList));

    // 预编辑拼音：应用支持内联预编辑时只放进客户端（输入框里带下划线的拼音），
    // 候选窗内不再重复显示拼音行；不支持内联的应用才回退到候选窗内显示。
    Text preedit;
    const bool useClientPreedit = ic->capabilityFlags().test(CapabilityFlag::Preedit);
    const char *pre = rstype_preedit(st->engine);
    if (pre && *pre) {
        preedit.append(pre, TextFormatFlag::Underline);
        preedit.setCursor(preedit.textLength());
    }
    if (useClientPreedit) {
        panel.setClientPreedit(preedit);
    } else if (!preedit.empty()) {
        panel.setPreedit(preedit);
    }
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
