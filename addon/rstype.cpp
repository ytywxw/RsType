/*
 * RsType fcitx5 插件（薄壳）：把 fcitx5 的按键/输入框事件转给 Rust 引擎（C ABI），
 * 并把候选、预编辑、状态栏更新到 fcitx5 的 InputPanel。
 *
 * 设计约定见 docs/RsType-产品需求与功能规划.md §6.5：
 *  - 本文件不写业务逻辑（切分、解码、候选组织、学习都在 Rust 侧）；
 *  - 只做：按键映射、中文标点转换、中/英切换、UI 更新、生命周期管理。
 */
#include <algorithm>
#include <cctype>
#include <cstdio>
#include <cstdlib>
#include <memory>
#include <string>
#include <unordered_map>

#include <fcitx/addonfactory.h>
#include <fcitx/addoninstance.h>
#include <fcitx/addonmanager.h>
#include <fcitx/candidatelist.h>
#include <fcitx/event.h>
#include <fcitx/inputcontext.h>
#include <fcitx/inputmethodengine.h>
#include <fcitx/inputmethodentry.h>
#include <fcitx/inputpanel.h>
#include <fcitx/instance.h>
#include <fcitx/userinterface.h>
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
};

const char *mapPunct(KeySym sym) {
    for (const auto &m : kPunctMap) {
        if (m.sym == sym) {
            return m.zh;
        }
    }
    return nullptr;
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
    bool english = false;
    bool shiftPressed = false;
    bool shiftUsed = false;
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
    RsTypeCandidateList(RsTypeEngine *owner, InputContext *ic) : owner_(owner), ic_(ic) {}
    void setPage(int page) override;

private:
    RsTypeEngine *owner_;
    InputContext *ic_;
};

class RsTypeEngine : public InputMethodEngine {
public:
    explicit RsTypeEngine(Instance *instance) : instance_(instance) {
        instance_->watchEvent(
            EventType::InputContextDestroyed, EventWatcherPhase::Default,
            [this](Event &event) {
                auto &icEvent = static_cast<InputContextEvent &>(event);
                states_.erase(icEvent.inputContext());
            });
    }

    ~RsTypeEngine() override { states_.clear(); }

    // fcitx5 的 ReloadAddonConfig("rstype") 会调用这里：设置窗口保存后立即重载配置/常用语/用户词库
    void reloadConfig() override {
        for (auto &kv : states_) {
            if (kv.second && kv.second->engine) {
                rstype_engine_reload(kv.second->engine, nullptr);
                rstype_reset(kv.second->engine);
            }
        }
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
                    st->english = !st->english;
                    if (rstype_is_composing(st->engine)) {
                        rstype_reset(st->engine);
                        updateUI(ic);
                    }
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

        // 带 Ctrl/Alt/Super 的组合键交给应用与 fcitx 热键
        if (ctrl || alt || super) {
            return;
        }
        if (release) {
            return;
        }

        const bool composing = rstype_is_composing(st->engine) != 0;
        static const bool trace = std::getenv("RSTYPE_TRACE") != nullptr;
        if (trace) {
            std::fprintf(stderr, "[rstype-trace] key sym=0x%x composing=%d input=%s\n",
                         (unsigned)sym, composing ? 1 : 0, rstype_preedit(st->engine));
        }

        // ---- 字母 ----
        if ((sym >= FcitxKey_a && sym <= FcitxKey_z) ||
            (sym >= FcitxKey_A && sym <= FcitxKey_Z)) {
            if (!composing && (st->english || shift)) {
                // 英文模式或按住 Shift：直接上屏大小写字母
                char buf[2] = {static_cast<char>(sym & 0xff), '\0'};
                if (shift) {
                    buf[0] = static_cast<char>(std::toupper(static_cast<unsigned char>(buf[0])));
                }
                ic->commitString(buf);
                keyEvent.accept();
                return;
            }
            uint32_t ch = static_cast<uint32_t>(std::tolower(static_cast<int>(sym)));
            applyAction(ic, st, rstype_process_char(st->engine, ch));
            keyEvent.accept();
            return;
        }

        // ---- 组合中的功能键 ----
        if (composing) {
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
                action = rstype_select(st->engine, static_cast<uint32_t>(sym - FcitxKey_1));
            } else if (sym == FcitxKey_Left) {
                action = rstype_move_cursor(st->engine, -1);
            } else if (sym == FcitxKey_Right) {
                action = rstype_move_cursor(st->engine, 1);
            } else if (sym == FcitxKey_Up || sym == FcitxKey_Page_Up || sym == FcitxKey_minus) {
                action = rstype_turn_page(st->engine, -1);
            } else if (sym == FcitxKey_Down || sym == FcitxKey_Page_Down || sym == FcitxKey_equal) {
                action = rstype_turn_page(st->engine, 1);
            } else if (sym == FcitxKey_apostrophe) {
                action = rstype_process_char(st->engine, '\'');
            } else if (const char *p = mapPunct(sym)) {
                // 标点：先上屏当前候选，再上屏中文标点
                applyAction(ic, st, rstype_space(st->engine));
                if (!st->english) {
                    ic->commitString(p);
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

        // ---- 未组合：中文模式下标点转全角 ----
        if (!st->english && rstype_is_composing(st->engine) == 0) {
            if (const char *p = mapPunct(sym)) {
                ic->commitString(p);
                keyEvent.accept();
                return;
            }
        }
    }

    void activate(const InputMethodEntry &entry, InputContextEvent &event) override {
        FCITX_UNUSED(entry);
        auto *ic = event.inputContext();
        auto *st = stateFor(ic, true);
        if (st && st->engine) {
            rstype_engine_reload(st->engine, nullptr);
        }
    }

    void deactivate(const InputMethodEntry &entry, InputContextEvent &event) override {
        FCITX_UNUSED(entry);
        reset(entry, event);
    }

    void reset(const InputMethodEntry &entry, InputContextEvent &event) override {
        FCITX_UNUSED(entry);
        auto *ic = event.inputContext();
        auto it = states_.find(ic);
        if (it != states_.end() && it->second->engine && rstype_is_composing(it->second->engine)) {
            rstype_reset(it->second->engine);
            updateUI(ic);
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
        auto *ptr = st.get();
        states_.emplace(ic, std::move(st));
        return ptr;
    }

    void applyAction(InputContext *ic, RsTypeState *st, uint32_t action) {
        static const bool trace = std::getenv("RSTYPE_TRACE") != nullptr;
        if (action == RSTYPE_ACTION_COMMIT) {
            const char *text = rstype_commit_text(st->engine);
            if (trace) {
                std::fprintf(stderr, "[rstype-trace] commit action text=%s\n", text ? text : "(null)");
            }
            if (text && *text) {
                ic->commitString(text);
            }
            updateUI(ic);
        } else if (action == RSTYPE_ACTION_UPDATE) {
            updateUI(ic);
        }
    }

    Instance *instance_;
    std::unordered_map<InputContext *, std::unique_ptr<RsTypeState>> states_;
};

void RsTypeCandidateList::setPage(int page) {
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

    const uint32_t total = rstype_candidate_count(st->engine);
    const uint32_t pageSize = std::max<uint32_t>(1, rstype_page_size(st->engine));
    const uint32_t cursor = rstype_cursor(st->engine);
    const uint32_t page = rstype_page(st->engine);

    // 把全部候选放进列表，由 CommonCandidateList 分页：classicui 才能显示翻页箭头并响应鼠标翻页
    auto candidateList = std::make_unique<RsTypeCandidateList>(this, ic);
    candidateList->setPageSize(static_cast<int>(pageSize));
    candidateList->setLayoutHint(rstype_candidate_layout(st->engine) == 1
                                     ? CandidateLayoutHint::Vertical
                                     : CandidateLayoutHint::Horizontal);
    // 与微信输入法一致的纯数字序号（不显示「1.」点号），末尾留空格隔开候选词
    static const std::vector<std::string> kLabels = {"1 ", "2 ", "3 ", "4 ", "5 ",
                                                     "6 ", "7 ", "8 ", "9 "};
    candidateList->setLabels(kLabels);
    candidateList->setCursorPositionAfterPaging(CursorPositionAfterPaging::ResetToFirst);
    for (uint32_t i = 0; i < total; ++i) {
        const char *text = rstype_candidate_text(st->engine, i);
        if (!text) {
            continue;
        }
        candidateList->append<RsTypeCandidateWord>(this, i, std::string(text));
    }
    if (!candidateList->empty()) {
        candidateList->setPage(static_cast<int>(page));
        candidateList->setGlobalCursorIndex(static_cast<int>(cursor));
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
