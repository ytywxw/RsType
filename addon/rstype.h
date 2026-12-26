/* RsType 引擎 C ABI（与 crates/rstype-ffi 对应；改这里时两边同步，并递增 ABI 版本） */
#ifndef RSTYPE_H
#define RSTYPE_H
#include <stdint.h>
#ifdef __cplusplus
extern "C" {
#endif
typedef struct RsEngine RsEngine;

/* 动作码 */
#define RSTYPE_ACTION_NOT_HANDLED 0u
#define RSTYPE_ACTION_UPDATE 1u
#define RSTYPE_ACTION_COMMIT 2u

/* 标点动作（RF-02：标点/配对决策在 rstype-core::punct，addon 只执行动作） */
#define RSTYPE_PUNCT_COMMIT 0u
#define RSTYPE_PUNCT_LEFT 1u
#define RSTYPE_PUNCT_RIGHT 2u
#define RSTYPE_PUNCT_FLAG_ENGLISH 1u
#define RSTYPE_PUNCT_FLAG_HALF 2u
#define RSTYPE_PUNCT_TEXT_MAX 32
#define RSTYPE_PUNCT_ACTIONS_MAX 4

typedef struct RsPunctAction {
    uint32_t kind;
    char text[RSTYPE_PUNCT_TEXT_MAX];
} RsPunctAction;

typedef struct RsPunctResult {
    uint32_t count;
    RsPunctAction actions[RSTYPE_PUNCT_ACTIONS_MAX];
} RsPunctResult;

uint32_t rstype_punct_handle(RsEngine *e, uint32_t code, uint32_t flags, RsPunctResult *out);
uint32_t rstype_punct_quote(RsEngine *e, uint32_t double_quote, uint32_t flags, RsPunctResult *out);
void rstype_punct_note_digit(RsEngine *e, uint32_t digit);
void rstype_punct_note_move(RsEngine *e, uint32_t dir);
void rstype_punct_clear_pending(RsEngine *e);
void rstype_punct_reset(RsEngine *e);
const char *rstype_fullwidth_char(RsEngine *e, uint32_t code);
/* R-18/R-20：直出文本边界前缀与选词快捷键（决策在 core，addon 只调用） */
const char *rstype_text_prefix(RsEngine *e, uint32_t code);
uint32_t rstype_shortcut_action(RsEngine *e, uint32_t key);

RsEngine *rstype_engine_new(const char *config_path, const char *data_dir);
void rstype_engine_free(RsEngine *e);
void rstype_engine_reload(RsEngine *e, const char *config_path);
uint32_t rstype_abi_version(void);
const char *rstype_version(void);
uint32_t rstype_lexicon_size(const RsEngine *e);
uint32_t rstype_shift_toggle(RsEngine *e);     /* 0 左右 1 仅左 2 仅右 3 关闭 */
uint32_t rstype_punctuation_style(RsEngine *e);/* 0 全角 1 半角 */
const char *rstype_context_word(RsEngine *e);  /* 上文最后词（候选重排用），空串=无上文 */
void rstype_set_context_word(RsEngine *e, const char *word); /* 恢复同一应用的上文 */

uint32_t rstype_process_char(RsEngine *e, uint32_t ch);
uint32_t rstype_backspace(RsEngine *e);
uint32_t rstype_space(RsEngine *e);
uint32_t rstype_enter(RsEngine *e);
uint32_t rstype_escape(RsEngine *e);
uint32_t rstype_select(RsEngine *e, uint32_t index_in_page);
uint32_t rstype_select_global(RsEngine *e, uint32_t index);
void rstype_reset(RsEngine *e);
uint32_t rstype_turn_page(RsEngine *e, int32_t delta);
uint32_t rstype_move_cursor(RsEngine *e, int32_t delta);
uint32_t rstype_arrow_move(RsEngine *e, int32_t dx);
uint32_t rstype_grid_move(RsEngine *e, int32_t dx, int32_t dy);
uint32_t rstype_preedit_cursor(RsEngine *e);
const char *rstype_hint_text(RsEngine *e);

const char *rstype_commit_text(RsEngine *e);
const char *rstype_preedit(RsEngine *e);
uint32_t rstype_is_composing(RsEngine *e);
uint32_t rstype_candidate_count(RsEngine *e);
const char *rstype_candidate_text(RsEngine *e, uint32_t index);
uint32_t rstype_cursor(RsEngine *e);
uint32_t rstype_page(RsEngine *e);
uint32_t rstype_page_size(RsEngine *e);
uint32_t rstype_page_count(RsEngine *e);
uint32_t rstype_page_start(RsEngine *e);
uint32_t rstype_grid_span(RsEngine *e, uint32_t local_index);
uint32_t rstype_grid_label_index(RsEngine *e, uint32_t local_index);
int32_t rstype_grid_row_item(RsEngine *e, uint32_t nth);
uint32_t rstype_grid_first_row(RsEngine *e);
uint32_t rstype_goto_page(RsEngine *e, uint32_t page);
uint32_t rstype_is_calc_mode(RsEngine *e);
uint32_t rstype_is_v_toolbar_menu(RsEngine *e);
uint32_t rstype_show_status_bar(RsEngine *e);
uint32_t rstype_trad_enabled(RsEngine *e);
uint32_t rstype_toggle_trad(RsEngine *e);
uint32_t rstype_word_char(RsEngine *e, uint32_t last);
uint32_t rstype_forget_current(RsEngine *e);
uint32_t rstype_start_associations(RsEngine *e);
uint32_t rstype_open_v_panel(RsEngine *e, uint32_t which);
uint32_t rstype_clipboard_history(RsEngine *e);
uint32_t rstype_delete_clipboard_current(RsEngine *e);
uint32_t rstype_is_clipboard_panel(RsEngine *e);
uint32_t rstype_is_v_mode(RsEngine *e);
/* 当前配置下大写 V 是否作为工具栏/计算器入口（适配层只查此标记，不解析配置） */
uint32_t rstype_upper_v_mode(RsEngine *e);
void rstype_add_clipboard_item(RsEngine *e, const char *text);
uint32_t rstype_clear_clipboard_history(RsEngine *e);
uint32_t rstype_toggle_pin_current(RsEngine *e);
uint32_t rstype_candidate_pinned(RsEngine *e, uint32_t index);
uint32_t rstype_set_expanded(RsEngine *e, uint32_t expanded);
uint32_t rstype_is_expanded(RsEngine *e);
uint32_t rstype_set_punctuation_style(RsEngine *e, uint32_t style);
void rstype_add_clipboard_image(RsEngine *e, const char *path);
const char *rstype_candidate_image(RsEngine *e, uint32_t index);
const char *rstype_last_commit_image(RsEngine *e);
/* RF-05：v 面板经剪贴板服务同步历史（不落本地文件，由服务持久化） */
void rstype_clipboard_sync_begin(RsEngine *e);
void rstype_clipboard_sync_entry(RsEngine *e, const char *text, uint64_t ts, uint32_t flags);
uint32_t rstype_clipboard_sync_commit(RsEngine *e);
void rstype_set_clipboard_unavailable(RsEngine *e, uint32_t unavailable);
/* RF-07 打字统计：只计数不含内容；默认关闭（StatsEnabled=False） */
#define RSTYPE_STAT_KEY_ENTER 0x100u
#define RSTYPE_STAT_KEY_BACKSPACE 0x101u
#define RSTYPE_STAT_KEY_DELETE 0x102u
#define RSTYPE_STAT_KEY_TAB 0x103u
#define RSTYPE_STAT_KEY_ESC 0x104u
#define RSTYPE_STAT_KEY_LEFT 0x105u
#define RSTYPE_STAT_KEY_RIGHT 0x106u
#define RSTYPE_STAT_KEY_UP 0x107u
#define RSTYPE_STAT_KEY_DOWN 0x108u
#define RSTYPE_STAT_KEY_SHIFT 0x109u
#define RSTYPE_STAT_KEY_CAPSLOCK 0x10au
#define RSTYPE_STAT_KEY_SHIFT_L 0x10bu
#define RSTYPE_STAT_KEY_SHIFT_R 0x10cu
#define RSTYPE_STAT_KEY_CTRL 0x10du
#define RSTYPE_STAT_KEY_WIN 0x10eu
#define RSTYPE_STAT_KEY_ALT 0x10fu
#define RSTYPE_STAT_KEY_MENU 0x110u
void rstype_set_context_info(RsEngine *e, const char *program, uint32_t password);
void rstype_stats_note_key(RsEngine *e, uint32_t code);
void rstype_stats_note_commit(RsEngine *e, const char *text);
void rstype_stats_flush(void);
uint32_t rstype_stats_enabled(RsEngine *e);
void rstype_stats_set_enabled(RsEngine *e, uint32_t on);
uint32_t rstype_stats_clear_all(RsEngine *e);
const char *rstype_stats_today_json(RsEngine *e);

/* RF-06 平台层：合成按键注入与开始菜单辅助（rstype-platform-x11） */
uint32_t rstype_platform_x11_ready(void);
uint32_t rstype_platform_schedule_key(uint64_t keysym, uint32_t delay_ms);
uint32_t rstype_platform_ukui_click_search(void);
/* v0.4 互译「译」模式（输入框/候选条内联；密码框不进入） */
uint32_t rstype_translate_ready(RsEngine *e); uint32_t rstype_translate_active(RsEngine *e);
uint32_t rstype_translate_enter(RsEngine *e); uint32_t rstype_translate_leave(RsEngine *e);
uint32_t rstype_translate_abort(RsEngine *e); uint32_t rstype_translate_key(RsEngine *e, uint32_t sym, uint32_t shift);
uint32_t rstype_translate_emit(RsEngine *e, const char *text); uint32_t rstype_translate_tick(RsEngine *e); uint32_t rstype_translate_hotkey(RsEngine *e, uint32_t sym, uint32_t release, uint32_t modifiers); uint32_t rstype_translate_shift_enabled(RsEngine *e);
const char *rstype_translate_shown(RsEngine *e); const char *rstype_translate_title(RsEngine *e);
/* v0.4 语音转文字（内联；按住语音键说话松开识别，默认左右 Alt，可配任意键；密码框不启动） */ uint32_t rstype_voice_ready(RsEngine *e); uint32_t rstype_voice_active(RsEngine *e); uint32_t rstype_voice_abort(RsEngine *e);
uint32_t rstype_voice_key(RsEngine *e, uint32_t sym, uint32_t release); uint32_t rstype_voice_key_mods(RsEngine *e, uint32_t sym, uint32_t release, uint32_t modifiers); uint32_t rstype_voice_tick(RsEngine *e);
const char *rstype_voice_preview(RsEngine *e); const char *rstype_voice_text(RsEngine *e);
#ifdef __cplusplus
}
#endif

#endif /* RSTYPE_H */
