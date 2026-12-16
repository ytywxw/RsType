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

RsEngine *rstype_engine_new(const char *config_path, const char *data_dir);
void rstype_engine_free(RsEngine *e);
void rstype_engine_reload(RsEngine *e, const char *config_path);
uint32_t rstype_abi_version(void);
const char *rstype_version(void);
uint32_t rstype_lexicon_size(const RsEngine *e);
uint32_t rstype_candidate_layout(RsEngine *e); /* 0 横排 1 竖排 */
uint32_t rstype_shift_toggle(RsEngine *e);     /* 0 左右 1 仅左 2 仅右 3 关闭 */
uint32_t rstype_punctuation_style(RsEngine *e);/* 0 全角 1 半角 */
const char *rstype_toggle_key(RsEngine *e);    /* 自定义切中英快捷键，空串=仅用 Shift */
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
uint32_t rstype_grid_move(RsEngine *e, int32_t dx, int32_t dy);
const char *rstype_hint_text(RsEngine *e);

const char *rstype_commit_text(RsEngine *e);
const char *rstype_preedit(RsEngine *e);
uint32_t rstype_is_composing(RsEngine *e);
uint32_t rstype_candidate_count(RsEngine *e);
const char *rstype_candidate_text(RsEngine *e, uint32_t index);
uint32_t rstype_candidate_kind(RsEngine *e, uint32_t index); /* 0 常用语 1 整句 2 词 3 单字 */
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
uint32_t rstype_save_user(RsEngine *e);
uint32_t rstype_is_calc_mode(RsEngine *e);
uint32_t rstype_is_v_toolbar_menu(RsEngine *e);
uint32_t rstype_show_status_bar(RsEngine *e);
uint32_t rstype_word_char(RsEngine *e, uint32_t last);
uint32_t rstype_forget_current(RsEngine *e);
uint32_t rstype_start_associations(RsEngine *e);
uint32_t rstype_open_v_panel(RsEngine *e, uint32_t which);
uint32_t rstype_clipboard_history(RsEngine *e);
uint32_t rstype_delete_clipboard_current(RsEngine *e);
uint32_t rstype_is_clipboard_panel(RsEngine *e);
uint32_t rstype_is_v_mode(RsEngine *e);
void rstype_add_clipboard_item(RsEngine *e, const char *text);
uint32_t rstype_clear_clipboard_history(RsEngine *e);
uint32_t rstype_toggle_pin_current(RsEngine *e);
uint32_t rstype_candidate_pinned(RsEngine *e, uint32_t index);
uint32_t rstype_set_expanded(RsEngine *e, uint32_t expanded);
uint32_t rstype_is_expanded(RsEngine *e);
uint32_t rstype_grid_cols(RsEngine *e);
uint32_t rstype_set_punctuation_style(RsEngine *e, uint32_t style);
void rstype_add_clipboard_image(RsEngine *e, const char *path);
const char *rstype_candidate_image(RsEngine *e, uint32_t index);
const char *rstype_last_commit_image(RsEngine *e);

#ifdef __cplusplus
}
#endif

#endif /* RSTYPE_H */
