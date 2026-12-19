//! RsType C ABI。
//!
//! 约定：
//! - 所有返回 `const char*` 的字符串由引擎内部缓存，生命周期到下一次调用为止（调用方需立即拷贝）；
//! - 动作码：`0 = 未处理`、`1 = 已更新`、`2 = 上屏`（之后用 `rstype_commit_text` 取文本）；
//! - 任何 panic 都在 FFI 边界捕获，不会跨语言展开；空指针返回安全默认值。

use std::ffi::{c_char, CStr, CString};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use rstype_config::Config;
use rstype_core::lexicon::Lexicon;
use rstype_core::paths;
use rstype_core::syllable;
use rstype_core::clipboard::{load_history as load_clipboard_history, save_history as save_history_file};
#[cfg(test)]
use rstype_core::clipboard::{decode_text as decode_clip_text, encode_text as encode_clip_text};
use rstype_core::engine::ClipEntry;
use rstype_core::{fullwidth_char, Action, Engine, MoveDir, Phrases, PunctAction, PunctKey, PunctState, UserModel};

mod stats_mgr;

const ACTION_NOT_HANDLED: u32 = 0;
const ACTION_UPDATE: u32 = 1;
const ACTION_COMMIT: u32 = 2;

pub struct RsEngine {
    engine: Engine,
    config_path: PathBuf,
    /// 单按 Shift 切中/英模式：0 左右 1 仅左 2 仅右 3 关闭（与 rstype.conf 的 ShiftToggle 对应）。
    shift_toggle: u32,
    /// 中文标点样式：0 全角（Fullwidth），1 半角（Halfwidth）。
    punctuation_style: u32,
    /// 是否显示状态栏（中/英）动作。
    show_status_bar: bool,
    user_path: PathBuf,
    clipboard_path: PathBuf,
    recent_path: PathBuf,
    clipboard_retention_days: u64,
    data_dir: Option<PathBuf>,
    lexicon: Arc<Lexicon>,
    preedit_cache: CString,
    hint_cache: CString,
    commit_cache: CString,
    context_cache: CString,
    candidate_cache: Vec<CString>,
    /// 标点/配对状态（每个输入上下文一份引擎，各自独立）。
    punct: PunctState,
    /// 全角字符转换返回缓冲。
    fullwidth_cache: CString,
    /// 剪贴板服务同步暂存区（rstype_clipboard_sync_begin/entry/commit）。
    clipboard_staging: Vec<ClipEntry>,
}

fn shift_toggle_mode(cfg: &Config) -> u32 {
    match cfg.shift_toggle {
        rstype_config::ShiftToggle::Both => 0,
        rstype_config::ShiftToggle::Left => 1,
        rstype_config::ShiftToggle::Right => 2,
        rstype_config::ShiftToggle::Off => 3,
    }
}

fn punctuation_style_mode(cfg: &Config) -> u32 {
    match cfg.punctuation_style {
        rstype_config::PunctuationStyle::Fullwidth => 0,
        rstype_config::PunctuationStyle::Halfwidth => 1,
    }
}

fn cstring(s: &str) -> CString {
    // 内部字符串不含 NUL；保险起见替换掉
    CString::new(s.replace('\0', "")).unwrap_or_else(|_| CString::new("").unwrap())
}

fn demo_lexicon() -> Lexicon {
    let mut b = rstype_core::lexicon::Builder::new();
    let words: &[(&str, &str, u32)] = &[
        ("你好", "ni hao", 900_000),
        ("世界", "shi jie", 500_000),
        ("中国", "zhong guo", 800_000),
        ("输入法", "shu ru fa", 300_000),
        ("测试", "ce shi", 300_000),
        ("你", "ni", 500_000),
        ("好", "hao", 400_000),
        ("我", "wo", 600_000),
        ("是", "shi", 900_000),
        ("的", "de", 900_000),
    ];
    for (text, code, w) in words {
        let ids: Vec<u16> = code
            .split(' ')
            .filter_map(|x| syllable::id_of(x))
            .collect();
        if !ids.is_empty() {
            b.insert(text, &ids, *w);
        }
    }
    b.insert_en("GitHub", 1000);
    b.finish()
}

/// 进程级词库缓存：(词库路径 → (mtime+大小, 词库))。
/// 每个输入框都会创建一个引擎实例，但 50MB 词库只应从磁盘加载一次；
/// 同时记录文件 mtime/大小，lexicon.bin 被替换后重载配置即可热更新，无需重启 fcitx5。
fn lexicon_cache() -> &'static Mutex<HashMap<PathBuf, ((u64, u64), Arc<Lexicon>)>> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, ((u64, u64), Arc<Lexicon>)>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn file_stamp(path: &Path) -> (u64, u64) {
    match std::fs::metadata(path) {
        Ok(m) => {
            let mtime = m
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_nanos() as u64)
                .unwrap_or(0);
            (mtime, m.len())
        }
        Err(_) => (0, 0),
    }
}

fn load_lexicon(data_dir: Option<&Path>) -> Arc<Lexicon> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(d) = data_dir {
        candidates.push(d.join("lexicon.bin"));
    }
    candidates.extend(paths::lexicon_candidates());
    for p in candidates {
        if p.exists() {
            let key = std::fs::canonicalize(&p).unwrap_or_else(|_| p.clone());
            let stamp = file_stamp(&p);
            if let Some(hit) = lexicon_cache()
                .lock()
                .ok()
                .and_then(|c| c.get(&key).filter(|(s, _)| *s == stamp).map(|(_, l)| l.clone()))
            {
                return hit;
            }
            match Lexicon::load(&p) {
                Ok(l) => {
                    eprintln!("rstype: 已加载词库 {}", p.display());
                    let arc = Arc::new(l);
                    if let Ok(mut c) = lexicon_cache().lock() {
                        c.insert(key, (stamp, arc.clone()));
                    }
                    return arc;
                }
                Err(e) => eprintln!("rstype: 词库 {} 加载失败: {e}", p.display()),
            }
        }
    }
    eprintln!("rstype: 未找到 lexicon.bin，使用内置演示词库（功能受限）");
    Arc::new(demo_lexicon())
}

#[cfg(test)]
fn now_unix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn save_clipboard_history(rs: &RsEngine) -> std::io::Result<()> {
    save_history_file(&rs.clipboard_path, rs.engine.clipboard_entries())
}

fn load_recent_emojis(path: &Path) -> Vec<String> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    let mut out: Vec<String> = Vec::new();
    for line in text.lines() {
        let s = line.trim();
        if s.is_empty() || s.starts_with('#') {
            continue;
        }
        if rstype_core::emoji::kind_of(s) != 0 && !out.iter().any(|x| x == s) {
            out.push(s.to_string());
        }
        if out.len() >= 24 {
            break;
        }
    }
    out
}

fn save_recent_emojis(rs: &RsEngine) -> std::io::Result<()> {
    let path = &rs.recent_path;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut out = String::from("# RsType recent emoji / symbols (local only)\n");
    for item in rs.engine.recent_emojis() {
        out.push_str(item);
        out.push('\n');
    }
    let tmp = path.with_extension("tmp");
    {
        use std::io::Write;
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(out.as_bytes())?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, path)?;
    Ok(())
}

impl RsEngine {
    fn refresh(&mut self) {
        self.preedit_cache = cstring(&self.engine.preedit());
        self.hint_cache = cstring(self.engine.hint_text().as_deref().unwrap_or(""));
        self.context_cache = cstring(self.engine.context_word());
        self.candidate_cache = self.engine.candidates().iter().map(|c| cstring(&c.text)).collect();
    }

    fn apply_action(&mut self, action: Action) -> u32 {
        match action {
            Action::NotHandled => ACTION_NOT_HANDLED,
            Action::Update => {
                self.refresh();
                ACTION_UPDATE
            }
            Action::Commit(text) => {
                self.commit_cache = cstring(&text);
                self.context_cache = cstring(self.engine.context_word());
                let _ = self.engine.user_mut().save(&self.user_path);
                if self.engine.take_recent_dirty() {
                    let _ = save_recent_emojis(self);
                }
                if self.engine.is_composing() {
                    // 分段上屏：只上屏了前缀候选，剩余拼音仍在组合中，刷新预编辑与候选缓存
                    self.refresh();
                } else {
                    self.preedit_cache = CString::new("").unwrap();
                    self.hint_cache = CString::new("").unwrap();
                    self.candidate_cache.clear();
                }
                ACTION_COMMIT
            }
        }
    }

    fn reload(&mut self, config_path: Option<&std::path::Path>) {
        // 未显式指定配置路径时使用创建时的配置文件（之前写成 Config::default()，
        // 导致插件 activate 时调用 reload(nullptr) 把用户配置覆盖成默认值）。
        let path = config_path
            .map(|p| p.to_path_buf())
            .unwrap_or_else(|| self.config_path.clone());
        let cfg = Config::load(&path);
        let stats_dir = self
            .data_dir
            .as_ref()
            .map(|d| d.join("stats"))
            .unwrap_or_else(paths::stats_dir);
        stats_mgr::configure(cfg.stats_enabled, cfg.stats_retention_days, Some(stats_dir));
        self.shift_toggle = shift_toggle_mode(&cfg);
        self.punctuation_style = punctuation_style_mode(&cfg);
        self.show_status_bar = cfg.show_status_bar;
        self.engine.set_options(cfg.to_options());
        let phrases = Phrases::load(&paths::phrases_path());
        self.engine.set_phrases(phrases);
        let user = UserModel::load(&self.user_path);
        *self.engine.user_mut() = user;
        self.clipboard_retention_days = cfg.clipboard_retention_days as u64;
        if cfg.clipboard_history {
            let entries = load_clipboard_history(&self.clipboard_path, self.clipboard_retention_days);
            self.engine.set_clipboard_entries(entries);
        } else {
            self.engine.clear_clipboard();
        }
        self.engine.set_recent_emojis(load_recent_emojis(&self.recent_path));
        // 词库文件若已更新（mtime/大小变化），这里会重新加载并热替换
        let lexicon = load_lexicon(self.data_dir.as_deref());
        self.lexicon = lexicon.clone();
        self.engine.set_lexicon(lexicon);
    }
}

macro_rules! ffi_guard {
    ($default:expr, $body:expr) => {
        catch_unwind(AssertUnwindSafe(|| $body)).unwrap_or($default)
    };
}

/// 创建引擎。`config_path` / `data_dir` 可为 NULL（用默认路径）。
///
/// # Safety
/// 返回的指针需用 `rstype_engine_free` 释放。
#[no_mangle]
pub unsafe extern "C" fn rstype_engine_new(
    config_path: *const c_char,
    data_dir: *const c_char,
) -> *mut RsEngine {
    ffi_guard!(std::ptr::null_mut(), {
        let cfg_path = if config_path.is_null() {
            // RF-03：规范路径 ~/.config/rstype/rstype.conf；首次读取时从旧 fcitx5 路径只读迁移
            let _ = rstype_config::migrate_legacy_config_if_needed();
            paths::config_path()
        } else {
            PathBuf::from(unsafe { CStr::from_ptr(config_path) }.to_string_lossy().into_owned())
        };
        let data_dir = if data_dir.is_null() {
            None
        } else {
            Some(PathBuf::from(unsafe { CStr::from_ptr(data_dir) }.to_string_lossy().into_owned()))
        };
        let lexicon = load_lexicon(data_dir.as_deref());
        let cfg = Config::load(&cfg_path);
        let user_path = data_dir
            .clone()
            .map(|d| d.join("user.tsv"))
            .unwrap_or_else(paths::user_model_path);
        let phrases_path = data_dir
            .clone()
            .map(|d| d.join("phrases.tsv"))
            .unwrap_or_else(paths::phrases_path);
        let clipboard_path = data_dir
            .clone()
            .map(|d| d.join("clipboard.tsv"))
            .unwrap_or_else(paths::clipboard_history_path);
        let recent_path = data_dir
            .clone()
            .map(|d| d.join("recent.tsv"))
            .unwrap_or_else(|| paths::data_dir().join("recent.tsv"));
        let clipboard_retention_days = cfg.clipboard_retention_days as u64;
        let stats_dir = data_dir
            .as_ref()
            .map(|d| d.join("stats"))
            .unwrap_or_else(paths::stats_dir);
        stats_mgr::configure(cfg.stats_enabled, cfg.stats_retention_days, Some(stats_dir));
        let mut engine = Engine::new(lexicon.clone(), cfg.to_options())
            .with_user(UserModel::load(&user_path))
            .with_phrases(Phrases::load(&phrases_path));
        if cfg.clipboard_history {
            engine.set_clipboard_entries(load_clipboard_history(&clipboard_path, clipboard_retention_days));
        }
        engine.set_recent_emojis(load_recent_emojis(&recent_path));
        let shift_toggle = shift_toggle_mode(&cfg);
        let punctuation_style = punctuation_style_mode(&cfg);
        let show_status_bar = cfg.show_status_bar;
        let mut rs = RsEngine {
            engine,
            config_path: cfg_path,
            shift_toggle,
            punctuation_style,
            show_status_bar,
            user_path,
            clipboard_path,
            recent_path,
            clipboard_retention_days,
            data_dir,
            lexicon,
            preedit_cache: CString::new("").unwrap(),
            hint_cache: CString::new("").unwrap(),
            commit_cache: CString::new("").unwrap(),
            context_cache: CString::new("").unwrap(),
            candidate_cache: Vec::new(),
            punct: PunctState::new(),
            fullwidth_cache: CString::new("").unwrap(),
            clipboard_staging: Vec::new(),
        };
        rs.refresh();
        Box::into_raw(Box::new(rs))
    })
}

/// RF-07 / R-45a：记一次按键（keyEvent 只计数与转发；code 为 ASCII 或 RSTYPE_STAT_KEY_*）。
/// 统计默认关闭；未开启时立即返回，不落盘。只保存键标签计数，不保存内容或序列。
#[no_mangle]
pub unsafe extern "C" fn rstype_stats_note_key(e: *mut RsEngine, code: u32) {
    if e.is_null() {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| stats_mgr::note_key(code)));
}

/// RF-07：记一次上屏字数（只取 Unicode 字符数，不保存文本）。
#[no_mangle]
pub unsafe extern "C" fn rstype_stats_note_commit(e: *mut RsEngine, text: *const c_char) {
    if e.is_null() || text.is_null() {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let s = unsafe { CStr::from_ptr(text) }.to_string_lossy();
        stats_mgr::note_commit(s.chars().count() as u64);
    }));
}

/// RF-07：立即把今日统计落盘（引擎释放/停用前调用）。
#[no_mangle]
pub unsafe extern "C" fn rstype_stats_flush() {
    let _ = catch_unwind(AssertUnwindSafe(stats_mgr::flush));
}

/// RF-07：统计是否开启（1=开启；默认 0）。
#[no_mangle]
pub unsafe extern "C" fn rstype_stats_enabled(e: *mut RsEngine) -> u32 {
    if e.is_null() {
        return 0;
    }
    stats_mgr::enabled() as u32
}

/// RF-07：运行时开关统计（关闭时先落盘；持久化由设置页写 `StatsEnabled` 配置键）。
#[no_mangle]
pub unsafe extern "C" fn rstype_stats_set_enabled(e: *mut RsEngine, on: u32) {
    if e.is_null() {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| stats_mgr::set_enabled(on != 0)));
}

/// RF-03/07：清空全部统计文件与内存累计；返回删除的文件数。
#[no_mangle]
pub unsafe extern "C" fn rstype_stats_clear_all(e: *mut RsEngine) -> u32 {
    if e.is_null() {
        return 0;
    }
    catch_unwind(AssertUnwindSafe(stats_mgr::clear_all)).unwrap_or(0)
}

/// RF-07：今日统计 JSON（可人工审计的五个封闭字段，无内容）；缓冲有效期到下次调用。
#[no_mangle]
pub unsafe extern "C" fn rstype_stats_today_json(e: *mut RsEngine) -> *const c_char {
    if e.is_null() {
        return std::ptr::null();
    }
    catch_unwind(AssertUnwindSafe(stats_mgr::today_json)).unwrap_or(std::ptr::null())
}

/// RF-06 平台层：X11 + XTest 是否可用（1=可用）。失败只返回 0，不崩溃。
#[no_mangle]
pub unsafe extern "C" fn rstype_platform_x11_ready() -> u32 {
    ffi_guard!(0, { rstype_platform_x11::x11_key_ready() as u32 })
}

/// RF-06 平台层：异步延迟注入一次 X11 按键（keysym 为 X11 KeySym，如 Left=0xff51）。
/// 返回 1 表示已调度到后台线程，0 表示 X11/XTest 不可用（调用方退回 fcitx forwardKey）。
#[no_mangle]
pub unsafe extern "C" fn rstype_platform_schedule_key(keysym: u64, delay_ms: u32) -> u32 {
    ffi_guard!(0, {
        rstype_platform_x11::schedule_synthetic_key(keysym, delay_ms as u64) as u32
    })
}

/// RF-06 平台层：向 UKUI 开始菜单搜索框发送一次合成点击（规避未聚焦递归崩溃）。
/// 返回 1 表示已点击，0 表示未找到窗口或 X11 不可用。
#[no_mangle]
pub unsafe extern "C" fn rstype_platform_ukui_click_search() -> u32 {
    ffi_guard!(0, { rstype_platform_x11::click_ukui_menu_search_box() as u32 })
}

/// 单按 Shift 切中/英模式：0 左右 1 仅左 2 仅右 3 关闭。
/// # Safety
/// 同 `rstype_engine_free`。
#[no_mangle]
pub unsafe extern "C" fn rstype_shift_toggle(e: *mut RsEngine) -> u32 {
    if e.is_null() {
        return 0;
    }
    unsafe { (*e).shift_toggle }
}

/// 中文标点样式：0 全角（Fullwidth），1 半角（Halfwidth）。
/// # Safety
/// 同 `rstype_engine_free`。
#[no_mangle]
pub unsafe extern "C" fn rstype_punctuation_style(e: *mut RsEngine) -> u32 {
    if e.is_null() {
        return 0;
    }
    unsafe { (*e).punctuation_style }
}

/// 上文最后词（候选重排用）；无上文时返回空串。
/// # Safety
/// 同 `rstype_engine_free`。
#[no_mangle]
pub unsafe extern "C" fn rstype_context_word(e: *mut RsEngine) -> *const c_char {
    if e.is_null() {
        return c"".as_ptr();
    }
    unsafe { (*e).context_cache.as_ptr() }
}

/// 设置上文最后词（前端在新建输入上下文时恢复同一应用的上文用）。
/// # Safety
/// 同 `rstype_engine_free`。
#[no_mangle]
pub unsafe extern "C" fn rstype_set_context_word(e: *mut RsEngine, word: *const c_char) {
    if e.is_null() || word.is_null() {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let rs = unsafe { &mut *e };
        let w = unsafe { CStr::from_ptr(word) }.to_string_lossy();
        rs.engine.set_context_word(&w);
        rs.context_cache = cstring(&w);
    }));
}

/// # Safety
/// `e` 必须是 `rstype_engine_new` 返回且未释放的指针。
#[no_mangle]
pub unsafe extern "C" fn rstype_engine_free(e: *mut RsEngine) {
    if e.is_null() {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let mut boxed = unsafe { Box::from_raw(e) };
        let _ = boxed.engine.user_mut().save(&boxed.user_path);
    }));
}

/// 重新读取配置、常用语与用户词库。
/// # Safety
/// 同 `rstype_engine_free`。
#[no_mangle]
pub unsafe extern "C" fn rstype_engine_reload(e: *mut RsEngine, config_path: *const c_char) {
    if e.is_null() {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let rs = unsafe { &mut *e };
        let path = if config_path.is_null() {
            None
        } else {
            Some(PathBuf::from(unsafe { CStr::from_ptr(config_path) }.to_string_lossy().into_owned()))
        };
        rs.reload(path.as_deref());
        rs.refresh();
    }));
}

#[no_mangle]
pub extern "C" fn rstype_abi_version() -> u32 {
    rstype_core::ABI_VERSION
}

#[no_mangle]
pub extern "C" fn rstype_version() -> *const c_char {
    static VERSION: std::sync::OnceLock<CString> = std::sync::OnceLock::new();
    VERSION.get_or_init(|| cstring(rstype_core::VERSION)).as_ptr()
}

#[no_mangle]
pub extern "C" fn rstype_lexicon_size(e: *const RsEngine) -> u32 {
    if e.is_null() {
        return 0;
    }
    let rs = unsafe { &*e };
    rs.lexicon.entry_count() as u32
}

macro_rules! engine_mut {
    ($e:expr) => {{
        if $e.is_null() {
            return ACTION_NOT_HANDLED;
        }
        unsafe { &mut *$e }
    }};
}

/// 输入一个 Unicode 字符（字母 / 隔音符）。返回动作码。
/// # Safety
/// 同 `rstype_engine_free`。
#[no_mangle]
pub unsafe extern "C" fn rstype_process_char(e: *mut RsEngine, ch: u32) -> u32 {
    let rs = engine_mut!(e);
    ffi_guard!(ACTION_NOT_HANDLED, {
        let Some(c) = char::from_u32(ch) else {
            return ACTION_NOT_HANDLED;
        };
        let a = rs.engine.process_char(c);
        rs.apply_action(a)
    })
}

/// # Safety
/// 同 `rstype_engine_free`。
#[no_mangle]
pub unsafe extern "C" fn rstype_backspace(e: *mut RsEngine) -> u32 {
    let rs = engine_mut!(e);
    ffi_guard!(ACTION_NOT_HANDLED, {
        let a = rs.engine.backspace();
        rs.apply_action(a)
    })
}

/// 空格：上屏当前选中候选。
/// # Safety
/// 同 `rstype_engine_free`。
#[no_mangle]
pub unsafe extern "C" fn rstype_space(e: *mut RsEngine) -> u32 {
    let rs = engine_mut!(e);
    ffi_guard!(ACTION_NOT_HANDLED, {
        let a = rs.engine.commit_current();
        rs.apply_action(a)
    })
}

/// 回车：上屏原始字母。
/// # Safety
/// 同 `rstype_engine_free`。
#[no_mangle]
pub unsafe extern "C" fn rstype_enter(e: *mut RsEngine) -> u32 {
    let rs = engine_mut!(e);
    ffi_guard!(ACTION_NOT_HANDLED, {
        let a = rs.engine.commit_raw();
        rs.apply_action(a)
    })
}

/// Esc：清空组合。
/// # Safety
/// 同 `rstype_engine_free`。
#[no_mangle]
pub unsafe extern "C" fn rstype_escape(e: *mut RsEngine) -> u32 {
    let rs = engine_mut!(e);
    ffi_guard!(ACTION_NOT_HANDLED, {
        let a = rs.engine.cancel();
        rs.apply_action(a)
    })
}

/// 选择当前页第 index 个候选（0 起）。
/// # Safety
/// 同 `rstype_engine_free`。
#[no_mangle]
pub unsafe extern "C" fn rstype_select(e: *mut RsEngine, index: u32) -> u32 {
    let rs = engine_mut!(e);
    ffi_guard!(ACTION_NOT_HANDLED, {
        let a = rs.engine.select(index as usize);
        rs.apply_action(a)
    })
}

/// 选择全局下标为 index 的候选（0 起，跨页；供鼠标点击候选使用）。
/// # Safety
/// 同 `rstype_engine_free`。
#[no_mangle]
pub unsafe extern "C" fn rstype_select_global(e: *mut RsEngine, index: u32) -> u32 {
    let rs = engine_mut!(e);
    ffi_guard!(ACTION_NOT_HANDLED, {
        let idx = index as usize;
        let action = rs.engine.select_global(idx);
        rs.apply_action(action)
    })
}

/// 丢弃当前组合（不学习、不上屏），用于焦点丢失 / reset。
/// # Safety
/// 同 `rstype_engine_free`。
#[no_mangle]
pub unsafe extern "C" fn rstype_reset(e: *mut RsEngine) {
    if e.is_null() {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let rs = unsafe { &mut *e };
        let _ = rs.engine.cancel();
        rs.preedit_cache = CString::new("").unwrap();
        rs.hint_cache = CString::new("").unwrap();
        rs.candidate_cache.clear();
    }));
}

/// 跳到指定页（0 起，用于鼠标点击候选条翻页箭头后同步引擎页）。
/// # Safety
/// 同 `rstype_engine_free`。
#[no_mangle]
pub unsafe extern "C" fn rstype_goto_page(e: *mut RsEngine, page: u32) -> u32 {
    let rs = engine_mut!(e);
    ffi_guard!(ACTION_NOT_HANDLED, {
        let action = rs.engine.goto_page(page as usize);
        rs.apply_action(action)
    })
}

/// 翻页。
/// # Safety
/// 同 `rstype_engine_free`。
#[no_mangle]
pub unsafe extern "C" fn rstype_turn_page(e: *mut RsEngine, delta: i32) -> u32 {
    let rs = engine_mut!(e);
    ffi_guard!(ACTION_NOT_HANDLED, {
        let a = rs.engine.turn_page(delta as isize);
        rs.apply_action(a)
    })
}

/// 移动候选光标。
/// # Safety
/// 同 `rstype_engine_free`。
#[no_mangle]
pub unsafe extern "C" fn rstype_move_cursor(e: *mut RsEngine, delta: i32) -> u32 {
    let rs = engine_mut!(e);
    ffi_guard!(ACTION_NOT_HANDLED, {
        let a = rs.engine.move_cursor(delta as isize);
        rs.apply_action(a)
    })
}

/// 网格展开面板方向键移动（dx 列方向、dy 行方向）。
/// # Safety
/// 同 `rstype_engine_free`。
#[no_mangle]
pub unsafe extern "C" fn rstype_grid_move(e: *mut RsEngine, dx: i32, dy: i32) -> u32 {
    let rs = engine_mut!(e);
    ffi_guard!(ACTION_NOT_HANDLED, {
        let a = rs.engine.grid_move(dx as isize, dy as isize);
        rs.apply_action(a)
    })
}

/// v 计算器提示框文字（多行）；非提示态返回空串。
/// # Safety
/// 同 `rstype_engine_free`。
#[no_mangle]
pub unsafe extern "C" fn rstype_hint_text(e: *mut RsEngine) -> *const c_char {
    if e.is_null() {
        return c"".as_ptr();
    }
    unsafe { &*e }.hint_cache.as_ptr()
}

/// 上屏文本（仅在动作码为 2 后有效）。
/// # Safety
/// 同 `rstype_engine_free`。
#[no_mangle]
pub unsafe extern "C" fn rstype_commit_text(e: *mut RsEngine) -> *const c_char {
    if e.is_null() {
        return std::ptr::null();
    }
    unsafe { &*e }.commit_cache.as_ptr()
}

/// 预编辑文本（含 `'` 分隔符）。
/// # Safety
/// 同 `rstype_engine_free`。
#[no_mangle]
pub unsafe extern "C" fn rstype_preedit(e: *mut RsEngine) -> *const c_char {
    if e.is_null() {
        return std::ptr::null();
    }
    unsafe { &*e }.preedit_cache.as_ptr()
}

/// 是否正在组合输入。
/// # Safety
/// 同 `rstype_engine_free`。
#[no_mangle]
pub unsafe extern "C" fn rstype_is_composing(e: *mut RsEngine) -> u32 {
    if e.is_null() {
        return 0;
    }
    unsafe { &*e }.engine.is_composing() as u32
}

/// 候选总数。
/// # Safety
/// 同 `rstype_engine_free`。
#[no_mangle]
pub unsafe extern "C" fn rstype_candidate_count(e: *mut RsEngine) -> u32 {
    if e.is_null() {
        return 0;
    }
    unsafe { &*e }.candidate_cache.len() as u32
}

/// 第 index 个候选的文本（全局下标，0 起）。
/// # Safety
/// 同 `rstype_engine_free`。
#[no_mangle]
pub unsafe extern "C" fn rstype_candidate_text(e: *mut RsEngine, index: u32) -> *const c_char {
    if e.is_null() {
        return std::ptr::null();
    }
    unsafe { &*e }
        .candidate_cache
        .get(index as usize)
        .map(|c| c.as_ptr())
        .unwrap_or(std::ptr::null())
}


#[no_mangle]
pub unsafe extern "C" fn rstype_cursor(e: *mut RsEngine) -> u32 {
    if e.is_null() {
        return 0;
    }
    unsafe { &*e }.engine.cursor() as u32
}

#[no_mangle]
pub unsafe extern "C" fn rstype_page(e: *mut RsEngine) -> u32 {
    if e.is_null() {
        return 0;
    }
    unsafe { &*e }.engine.page() as u32
}

#[no_mangle]
pub unsafe extern "C" fn rstype_page_size(e: *mut RsEngine) -> u32 {
    if e.is_null() {
        return 7;
    }
    unsafe { &*e }.engine.page_size() as u32
}

#[no_mangle]
pub unsafe extern "C" fn rstype_page_count(e: *mut RsEngine) -> u32 {
    if e.is_null() {
        return 0;
    }
    unsafe { &*e }.engine.page_count() as u32
}

#[no_mangle]
pub unsafe extern "C" fn rstype_page_start(e: *mut RsEngine) -> u32 {
    if e.is_null() {
        return 0;
    }
    unsafe { &*e }.engine.page_start() as u32
}

/// 展开网格中当前页第 local_index 个候选的宽度槽位（1 槽 = 0.1 个汉字宽）。
#[no_mangle]
pub unsafe extern "C" fn rstype_grid_span(e: *mut RsEngine, local_index: u32) -> u32 {
    if e.is_null() {
        return 10;
    }
    unsafe { &*e }.engine.grid_span_at(local_index as usize) as u32
}

#[no_mangle]
pub unsafe extern "C" fn rstype_grid_label_index(e: *mut RsEngine, local_index: u32) -> u32 {
    if e.is_null() {
        return 0;
    }
    unsafe { &*e }.engine.grid_label_index(local_index as usize) as u32
}

/// 当前选中行第 nth 个候选在当前页内的下标（0 起）；越界返回 -1。
#[no_mangle]
pub unsafe extern "C" fn rstype_grid_row_item(e: *mut RsEngine, nth: u32) -> i32 {
    if e.is_null() {
        return -1;
    }
    match unsafe { &*e }.engine.grid_row_item(nth as usize) {
        Some(idx) => idx as i32,
        None => -1,
    }
}

#[no_mangle]
pub unsafe extern "C" fn rstype_grid_first_row(e: *mut RsEngine) -> u32 {
    if e.is_null() {
        return 0;
    }
    unsafe { &*e }.engine.grid_on_first_row() as u32
}

/// 是否处于 v 工具栏分类面板（刚输入 v，尚未进入符号/表情等面板）。
#[no_mangle]
pub unsafe extern "C" fn rstype_is_v_toolbar_menu(e: *mut RsEngine) -> u32 {
    if e.is_null() {
        return 0;
    }
    unsafe { &*e }.engine.is_v_toolbar_menu() as u32
}

/// 是否处于 v 计算器模式。
#[no_mangle]
pub unsafe extern "C" fn rstype_is_calc_mode(e: *mut RsEngine) -> u32 {
    if e.is_null() {
        return 0;
    }
    unsafe { &*e }.engine.is_calc_mode() as u32
}

/// 是否显示状态栏（ShowStatusBar 配置）。
#[no_mangle]
pub unsafe extern "C" fn rstype_show_status_bar(e: *mut RsEngine) -> u32 {
    if e.is_null() {
        return 0;
    }
    unsafe { &*e }.show_status_bar as u32
}

/// 以词定字：取当前候选的首字/尾字并上屏。
/// # Safety
/// 同 `rstype_engine_free`。
#[no_mangle]
pub unsafe extern "C" fn rstype_word_char(e: *mut RsEngine, last: u32) -> u32 {
    let rs = engine_mut!(e);
    ffi_guard!(ACTION_NOT_HANDLED, {
        let a = rs.engine.word_char(last != 0);
        rs.apply_action(a)
    })
}

/// 忘词：删除当前候选的学习记录并立即落盘。
/// # Safety
/// 同 `rstype_engine_free`。
#[no_mangle]
pub unsafe extern "C" fn rstype_forget_current(e: *mut RsEngine) -> u32 {
    let rs = engine_mut!(e);
    ffi_guard!(ACTION_NOT_HANDLED, {
        let a = rs.engine.forget_current();
        if a != Action::NotHandled {
            let _ = rs.engine.user_mut().save(&rs.user_path);
        }
        rs.apply_action(a)
    })
}

/// 进入联想行（Tab）。
/// # Safety
/// 同 `rstype_engine_free`。
#[no_mangle]
pub unsafe extern "C" fn rstype_start_associations(e: *mut RsEngine) -> u32 {
    let rs = engine_mut!(e);
    ffi_guard!(ACTION_NOT_HANDLED, {
        let a = rs.engine.start_associations();
        rs.apply_action(a)
    })
}

/// 打开 v 工具栏面板（0 符号 / 1 表情 / 2 常用语）。
/// # Safety
/// 同 `rstype_engine_free`。
#[no_mangle]
pub unsafe extern "C" fn rstype_open_v_panel(e: *mut RsEngine, which: u32) -> u32 {
    let rs = engine_mut!(e);
    ffi_guard!(ACTION_NOT_HANDLED, {
        let a = rs.engine.open_v_panel(which);
        rs.apply_action(a)
    })
}

/// 是否启用剪贴板历史（v 工具栏）。
#[no_mangle]
pub unsafe extern "C" fn rstype_clipboard_history(e: *mut RsEngine) -> u32 {
    if e.is_null() {
        return 0;
    }
    unsafe { &*e }.engine.options().clipboard_history as u32
}

/// 向剪贴板历史加入一条文本。
/// # Safety
/// `text` 必须是有效 UTF-8 C 字符串；同 `rstype_engine_free`。
#[no_mangle]
pub unsafe extern "C" fn rstype_add_clipboard_item(e: *mut RsEngine, text: *const c_char) {
    if e.is_null() || text.is_null() {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let rs = unsafe { &mut *e };
        let t = unsafe { CStr::from_ptr(text) }.to_string_lossy();
        rs.engine.add_clipboard_item(&t);
        let _ = save_clipboard_history(rs);
        rs.refresh();
    }));
}

/// 向剪贴板历史加入一张图片（path 为本地 PNG 文件路径）。
#[no_mangle]
pub unsafe extern "C" fn rstype_add_clipboard_image(e: *mut RsEngine, path: *const c_char) {
    if e.is_null() || path.is_null() {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let rs = unsafe { &mut *e };
        let p = unsafe { CStr::from_ptr(path) }.to_string_lossy();
        rs.engine.add_clipboard_image(&p);
        let _ = save_clipboard_history(rs);
        rs.refresh();
    }));
}

/// 当前候选若为图片剪贴板条目，返回图片文件路径（否则空串）。
#[no_mangle]
pub unsafe extern "C" fn rstype_candidate_image(e: *mut RsEngine, index: u32) -> *const c_char {
    if e.is_null() {
        return std::ptr::null();
    }
    let rs = unsafe { &*e };
    if let Some(c) = rs.engine.candidates().get(index as usize) {
        if let Some(img) = rs.engine.clipboard_entry_image(&c.text) {
            return img.as_ptr() as *const c_char;
        }
    }
    std::ptr::null()
}

/// 最近一次提交的候选若为图片剪贴板条目，返回图片路径（否则空串）。
#[no_mangle]
pub unsafe extern "C" fn rstype_last_commit_image(e: *mut RsEngine) -> *const c_char {
    if e.is_null() {
        return std::ptr::null();
    }
    match unsafe { &*e }.engine.last_commit_image() {
        Some(p) => p.as_ptr() as *const c_char,
        None => std::ptr::null(),
    }
}

/// 清空剪贴板历史并落盘。
#[no_mangle]
pub unsafe extern "C" fn rstype_clear_clipboard_history(e: *mut RsEngine) -> u32 {
    let rs = engine_mut!(e);
    ffi_guard!(ACTION_NOT_HANDLED, {
        rs.engine.clear_clipboard();
        let _ = save_clipboard_history(rs);
        rs.refresh();
        ACTION_UPDATE
    })
}

/// 在剪贴板面板中切换当前候选置顶状态（Ctrl+P）。
#[no_mangle]
pub unsafe extern "C" fn rstype_toggle_pin_current(e: *mut RsEngine) -> u32 {
    let rs = engine_mut!(e);
    ffi_guard!(ACTION_NOT_HANDLED, {
        let a = rs.engine.toggle_pin_current();
        if a != Action::NotHandled {
            let _ = save_clipboard_history(rs);
        }
        rs.apply_action(a)
    })
}

/// 剪贴板面板中删除当前选中条目（Delete），并落盘。
/// # Safety
/// 同 `rstype_engine_free`。
#[no_mangle]
pub unsafe extern "C" fn rstype_delete_clipboard_current(e: *mut RsEngine) -> u32 {
    let rs = engine_mut!(e);
    ffi_guard!(ACTION_NOT_HANDLED, {
        let a = rs.engine.delete_clipboard_current();
        if a != Action::NotHandled {
            let _ = save_clipboard_history(rs);
        }
        rs.apply_action(a)
    })
}

/// 开始从剪贴板服务同步历史（清空暂存区，不立即改动引擎）。
#[no_mangle]
pub unsafe extern "C" fn rstype_clipboard_sync_begin(e: *mut RsEngine) {
    if e.is_null() {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let rs = unsafe { &mut *e };
        rs.clipboard_staging.clear();
    }));
}

/// 剪贴板同步条目：flags bit0=置顶，bit1=图片（text 为图片路径）。
/// # Safety
/// `text` 必须是有效 UTF-8 C 字符串；同 `rstype_engine_free`。
#[no_mangle]
pub unsafe extern "C" fn rstype_clipboard_sync_entry(
    e: *mut RsEngine,
    text: *const c_char,
    ts: u64,
    flags: u32,
) {
    if e.is_null() || text.is_null() {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let rs = unsafe { &mut *e };
        let text = unsafe { CStr::from_ptr(text) }.to_string_lossy().into_owned();
        if text.is_empty() {
            return;
        }
        let pinned = flags & 1 != 0;
        let is_image = flags & 2 != 0;
        let image = if is_image { Some(text.clone()) } else { None };
        rs.clipboard_staging.push(ClipEntry { text, pinned, ts, image });
    }));
}

/// 提交剪贴板同步（去重/排序/截断 50，不写本地文件——持久化由剪贴板服务负责）；返回条目数。
#[no_mangle]
pub unsafe extern "C" fn rstype_clipboard_sync_commit(e: *mut RsEngine) -> u32 {
    let rs = engine_mut!(e);
    ffi_guard!(0, {
        let staged = std::mem::take(&mut rs.clipboard_staging);
        let n = staged.len();
        rs.engine.set_clipboard_entries(staged);
        rs.refresh();
        n as u32
    })
}

/// 设置剪贴板服务不可用标记（服务未启动/连接失败时降级提示，不影响打字）。
#[no_mangle]
pub unsafe extern "C" fn rstype_set_clipboard_unavailable(e: *mut RsEngine, unavailable: u32) {
    if e.is_null() {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let rs = unsafe { &mut *e };
        rs.engine.set_clipboard_unavailable(unavailable != 0);
        rs.refresh();
    }));
}

/// 当前是否处于 v 工具栏任意状态（主菜单 / 计算器 / 各面板）。
/// # Safety
/// 同 `rstype_engine_free`。
#[no_mangle]
pub unsafe extern "C" fn rstype_is_v_mode(e: *mut RsEngine) -> u32 {
    if e.is_null() {
        return 0;
    }
    unsafe { &*e }.engine.is_v_mode() as u32
}

/// 当前是否处于 v 工具栏剪贴板面板。
/// # Safety
/// 同 `rstype_engine_free`。
#[no_mangle]
pub unsafe extern "C" fn rstype_is_clipboard_panel(e: *mut RsEngine) -> u32 {
    if e.is_null() {
        return 0;
    }
    unsafe { &*e }.engine.is_clipboard_panel() as u32
}

/// 第 index 个候选是否为置顶剪贴板条目。
#[no_mangle]
pub unsafe extern "C" fn rstype_candidate_pinned(e: *mut RsEngine, index: u32) -> u32 {
    if e.is_null() {
        return 0;
    }
    let rs = unsafe { &*e };
    let Some(c) = rs.engine.candidates().get(index as usize) else {
        return 0;
    };
    rs.engine.clipboard_item_pinned(&c.text) as u32
}

/// 切换候选展开面板（18 条网格）。
#[no_mangle]
pub unsafe extern "C" fn rstype_set_expanded(e: *mut RsEngine, expanded: u32) -> u32 {
    let rs = engine_mut!(e);
    ffi_guard!(ACTION_NOT_HANDLED, {
        let a = rs.engine.set_expanded(expanded != 0);
        rs.apply_action(a)
    })
}

#[no_mangle]
pub unsafe extern "C" fn rstype_is_expanded(e: *mut RsEngine) -> u32 {
    if e.is_null() {
        return 0;
    }
    unsafe { &*e }.engine.is_expanded() as u32
}

/// 运行时切换标点全角/半角（0 全角，1 半角），供状态栏动作使用。
#[no_mangle]
pub unsafe extern "C" fn rstype_set_punctuation_style(e: *mut RsEngine, style: u32) -> u32 {
    if e.is_null() {
        return 0;
    }
    let rs = unsafe { &mut *e };
    rs.punctuation_style = style % 2;
    rs.punctuation_style
}

// ---- 标点/全角/成对括号与引号（RF-02：决策已下沉到 rstype-core::punct）----

/// 标点动作类型：上屏文本。
pub const RSTYPE_PUNCT_COMMIT: u32 = 0;
/// 标点动作类型：注入左方向键。
pub const RSTYPE_PUNCT_LEFT: u32 = 1;
/// 标点动作类型：注入右方向键。
pub const RSTYPE_PUNCT_RIGHT: u32 = 2;
/// `rstype_punct_handle` / `rstype_punct_quote` 的 flags：英文模式。
pub const RSTYPE_PUNCT_FLAG_ENGLISH: u32 = 1;
/// flags：半角标点（设置样式或状态栏手动半角）。
pub const RSTYPE_PUNCT_FLAG_HALF: u32 = 2;

const PUNCT_TEXT_MAX: usize = 32;
const PUNCT_ACTIONS_MAX: usize = 4;

/// 单个标点动作（C ABI 与 `addon/rstype.h` 的 `RsPunctAction` 对应）。
#[repr(C)]
#[derive(Clone, Copy)]
pub struct RsPunctAction {
    pub kind: u32,
    pub text: [u8; PUNCT_TEXT_MAX],
}

impl RsPunctAction {
    fn empty() -> Self {
        Self {
            kind: 0,
            text: [0u8; PUNCT_TEXT_MAX],
        }
    }
}

/// `rstype_punct_handle` / `rstype_punct_quote` 的输出（与 `RsPunctResult` 对应）。
#[repr(C)]
#[derive(Clone, Copy)]
pub struct RsPunctResult {
    pub count: u32,
    pub actions: [RsPunctAction; PUNCT_ACTIONS_MAX],
}

impl RsPunctResult {
    fn empty() -> Self {
        Self {
            count: 0,
            actions: [RsPunctAction::empty(); PUNCT_ACTIONS_MAX],
        }
    }
}

fn fill_punct_result(out: *mut RsPunctResult, actions: &[PunctAction]) -> u32 {
    let mut res = RsPunctResult::empty();
    let mut n = 0usize;
    for action in actions.iter().take(PUNCT_ACTIONS_MAX) {
        let mut item = RsPunctAction::empty();
        match action {
            PunctAction::Commit(text) => {
                item.kind = RSTYPE_PUNCT_COMMIT;
                let bytes = text.as_bytes();
                let mut len = bytes.len().min(PUNCT_TEXT_MAX - 1);
                while len > 0 && !text.is_char_boundary(len) {
                    len -= 1;
                }
                item.text[..len].copy_from_slice(&bytes[..len]);
            }
            PunctAction::InjectLeft => item.kind = RSTYPE_PUNCT_LEFT,
            PunctAction::InjectRight => item.kind = RSTYPE_PUNCT_RIGHT,
        }
        res.actions[n] = item;
        n += 1;
    }
    res.count = n as u32;
    if !out.is_null() {
        unsafe { *out = res };
    }
    res.count
}

/// 处理标点/括号键。`code` 为 ASCII 码（0x21–0x7e）；返回写入 `out` 的动作数，
/// 返回 0 表示未处理（英文模式下的非括号标点，应放行给应用）。
/// # Safety
/// `out` 可为 NULL；非 NULL 时必须指向可写的 `RsPunctResult`。
#[no_mangle]
pub unsafe extern "C" fn rstype_punct_handle(
    e: *mut RsEngine,
    code: u32,
    flags: u32,
    out: *mut RsPunctResult,
) -> u32 {
    catch_unwind(AssertUnwindSafe(|| {
        if e.is_null() {
            if !out.is_null() {
                unsafe { *out = RsPunctResult::empty() };
            }
            return 0;
        }
        let key = match PunctKey::from_code(code) {
            Some(k) => k,
            None => {
                if !out.is_null() {
                    unsafe { *out = RsPunctResult::empty() };
                }
                return 0;
            }
        };
        let rs = unsafe { &mut *e };
        let english = flags & RSTYPE_PUNCT_FLAG_ENGLISH != 0;
        let half = flags & RSTYPE_PUNCT_FLAG_HALF != 0;
        let actions = rs.punct.handle_punct(key, english, half);
        fill_punct_result(out, &actions)
    }))
    .unwrap_or(0)
}

/// 处理引号键（`double_quote != 0` 为双引号，否则单引号）。
/// # Safety
/// 同 `rstype_punct_handle`。
#[no_mangle]
pub unsafe extern "C" fn rstype_punct_quote(
    e: *mut RsEngine,
    double_quote: u32,
    flags: u32,
    out: *mut RsPunctResult,
) -> u32 {
    catch_unwind(AssertUnwindSafe(|| {
        if e.is_null() {
            if !out.is_null() {
                unsafe { *out = RsPunctResult::empty() };
            }
            return 0;
        }
        let rs = unsafe { &mut *e };
        let english = flags & RSTYPE_PUNCT_FLAG_ENGLISH != 0;
        let half = flags & RSTYPE_PUNCT_FLAG_HALF != 0;
        let actions = rs.punct.handle_quote(double_quote != 0, english, half);
        fill_punct_result(out, &actions)
    }))
    .unwrap_or(0)
}

/// 记录最近一次普通键是否为数字（数字内半角标点判定用）。
/// # Safety
/// 同 `rstype_engine_free`。
#[no_mangle]
pub unsafe extern "C" fn rstype_punct_note_digit(e: *mut RsEngine, digit: u32) {
    if e.is_null() {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let rs = unsafe { &mut *e };
        rs.punct.note_digit(digit != 0);
    }));
}

/// 方向键/光标移动/换行/删除等按键对自动配对状态的影响：0 左、1 右、2 其它清空。
/// # Safety
/// 同 `rstype_engine_free`。
#[no_mangle]
pub unsafe extern "C" fn rstype_punct_note_move(e: *mut RsEngine, dir: u32) {
    if e.is_null() {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let rs = unsafe { &mut *e };
        let dir = match dir {
            0 => MoveDir::Left,
            1 => MoveDir::Right,
            _ => MoveDir::Other,
        };
        rs.punct.note_move(dir);
    }));
}

/// 清空自动配对状态（失焦/停用输入法时调用）。
/// # Safety
/// 同 `rstype_engine_free`。
#[no_mangle]
pub unsafe extern "C" fn rstype_punct_clear_pending(e: *mut RsEngine) {
    if e.is_null() {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let rs = unsafe { &mut *e };
        rs.punct.clear_pending();
    }));
}

/// 客户端 Reset：清数字上下文、保留自动配对状态。
/// # Safety
/// 同 `rstype_engine_free`。
#[no_mangle]
pub unsafe extern "C" fn rstype_punct_reset(e: *mut RsEngine) {
    if e.is_null() {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let rs = unsafe { &mut *e };
        rs.punct.reset();
    }));
}

/// ASCII 可见字符/空格转全角；返回引擎内缓冲，生命周期到下次调用。
/// # Safety
/// 同 `rstype_engine_free`。
#[no_mangle]
pub unsafe extern "C" fn rstype_fullwidth_char(e: *mut RsEngine, code: u32) -> *const c_char {
    if e.is_null() {
        return c"".as_ptr();
    }
    let rs = unsafe { &mut *e };
    rs.fullwidth_cache = cstring(&fullwidth_char(code));
    rs.fullwidth_cache.as_ptr()
}


#[cfg(test)]
mod tests {
    use super::*;

    static TEST_LOCK: Mutex<()> = Mutex::new(());

    fn test_guard() -> std::sync::MutexGuard<'static, ()> {
        TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner())
    }

    #[test]
    fn ffi_basic_flow() {
        let _g = test_guard();
        // 用临时目录做数据/配置目录，避免测试污染真实用户词库
        let tmp = std::env::temp_dir().join(format!("rstype-ffi-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        std::env::set_var("XDG_DATA_HOME", &tmp);
        std::env::set_var("XDG_CONFIG_HOME", &tmp);
        unsafe {
            let e = rstype_engine_new(std::ptr::null(), std::ptr::null());
            assert!(!e.is_null());
            assert_eq!(rstype_abi_version(), 5);
            for ch in "nihao".chars() {
                assert_eq!(rstype_process_char(e, ch as u32), ACTION_UPDATE);
            }
            assert_eq!(rstype_is_composing(e), 1);
            let preedit = CStr::from_ptr(rstype_preedit(e)).to_str().unwrap().to_string();
            assert_eq!(preedit, "ni'hao");
            assert!(rstype_candidate_count(e) > 0);
            let first = CStr::from_ptr(rstype_candidate_text(e, 0)).to_str().unwrap().to_string();
            assert_eq!(rstype_space(e), ACTION_COMMIT);
            let commit = CStr::from_ptr(rstype_commit_text(e)).to_str().unwrap().to_string();
            assert_eq!(first, commit);
            assert_eq!(rstype_is_composing(e), 0);
            rstype_engine_free(e);
        }
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn clipboard_sync_ffi_and_unavailable_hint() {
        let _g = test_guard();
        let tmp = std::env::temp_dir().join(format!("rstype-ffi-clipsync-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let cfg = tmp.join("rstype.conf");
        std::fs::write(&cfg, "ClipboardHistory=True\nToolbar=True\nCalculator=True\n").unwrap();
        let c_cfg = cstring(cfg.to_str().unwrap());
        let c_data = cstring(tmp.to_str().unwrap());
        let c = |s: &str| cstring(s);
        unsafe {
            let e = rstype_engine_new(c_cfg.as_ptr(), c_data.as_ptr());
            assert!(!e.is_null());
            // 进入 v 工具栏主菜单并选中「剪贴板」分类
            assert_eq!(rstype_process_char(e, 'v' as u32), ACTION_UPDATE);
            let n = rstype_candidate_count(e);
            let mut clip_idx = None;
            for i in 0..n {
                let t = CStr::from_ptr(rstype_candidate_text(e, i)).to_string_lossy();
                if t == "剪贴板" {
                    clip_idx = Some(i);
                }
            }
            let idx = clip_idx.expect("v 菜单应包含剪贴板");
            assert_eq!(rstype_select(e, idx), ACTION_UPDATE);
            // 空历史 + 服务不可用 -> 降级提示；恢复可用 -> 正常空提示
            assert_eq!(rstype_is_clipboard_panel(e), 1);
            rstype_set_clipboard_unavailable(e, 1);
            let hint = CStr::from_ptr(rstype_hint_text(e)).to_string_lossy().into_owned();
            assert!(hint.contains("剪贴板历史不可用"), "{hint}");
            rstype_set_clipboard_unavailable(e, 0);
            let hint = CStr::from_ptr(rstype_hint_text(e)).to_string_lossy().into_owned();
            assert!(hint.contains("暂无剪贴板内容"), "{hint}");
            // 服务返回的列表经 sync_begin/entry/commit 注入引擎（置顶优先）
            rstype_clipboard_sync_begin(e);
            rstype_clipboard_sync_entry(e, c("第二条").as_ptr(), 100, 0);
            let img = tmp.join("img-1x1-x.png");
            std::fs::write(&img, b"\x89PNG\r\n\x1a\n").unwrap();
            rstype_clipboard_sync_entry(e, c(img.to_str().unwrap()).as_ptr(), 50, 2);
            rstype_clipboard_sync_entry(e, c("第一条").as_ptr(), 200, 1);
            assert_eq!(rstype_clipboard_sync_commit(e), 3);
            assert_eq!(rstype_candidate_count(e), 3);
            let first = CStr::from_ptr(rstype_candidate_text(e, 0)).to_string_lossy().into_owned();
            assert_eq!(first, "第一条");
            assert_eq!(rstype_candidate_pinned(e, 0), 1);
            rstype_engine_free(e);
        }
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn clipboard_history_roundtrip_and_retention() {
        let _g = test_guard();
        assert_eq!(decode_clip_text(&encode_clip_text("a\nb\t\\c")), "a\nb\t\\c");
        let tmp = std::env::temp_dir().join(format!("rstype-clip-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let path = tmp.join("clipboard.tsv");
        let now = now_unix();
        let old = now.saturating_sub(10 * 86400);
        std::fs::write(
            &path,
            format!(
                "u\t{now}\t第一行\\n第二行\nu\t{old}\t过期条目\np\t{old}\t置顶旧条目\n"
            ),
        )
        .unwrap();
        let entries = load_clipboard_history(&path, 7);
        assert_eq!(entries.len(), 2, "{entries:?}");
        assert_eq!(entries[0].text, "第一行\n第二行");
        assert!(entries.iter().any(|e| e.pinned && e.text == "置顶旧条目"));
        // 图片条目持久化（i = 未置顶图片，P = 置顶图片）
        let img = tmp.join("img-2x2-test.png");
        std::fs::write(&img, b"\x89PNG\r\n\x1a\n").unwrap();
        std::fs::write(
            &path,
            format!("i\t{now}\t{}\nP\t{old}\t{}\n", img.display(), img.display()),
        )
        .unwrap();
        let entries = load_clipboard_history(&path, 7);
        assert_eq!(entries.len(), 2, "{entries:?}");
        assert!(entries.iter().all(|e| e.image.is_some()));
        assert!(entries.iter().any(|e| e.pinned && e.image.is_some()));
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn stats_default_off_audited_and_clearable() {
        let _g = test_guard();
        let tmp = std::env::temp_dir().join(format!("rstype-stats-ffi-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let data = tmp.join("data");
        std::fs::create_dir_all(&data).unwrap();
        let cfg = tmp.join("rstype.conf");
        let c = |s: &str| cstring(s);
        let c_cfg = c(cfg.to_str().unwrap());
        let c_data = c(data.to_str().unwrap());
        unsafe {
            // 1) 默认关闭：按键/上屏都不落盘
            std::fs::write(&cfg, "StatsEnabled=False\n").unwrap();
            let e = rstype_engine_new(c_cfg.as_ptr(), c_data.as_ptr());
            assert_eq!(rstype_stats_enabled(e), 0);
            rstype_stats_note_key(e, 0x6e);
            rstype_stats_note_commit(e, c("你好").as_ptr());
            rstype_stats_flush();
            let stats_dir = data.join("stats");
            assert!(std::fs::read_dir(&stats_dir).map(|it| it.count()).unwrap_or(0) == 0);
            rstype_engine_free(e);

            // 2) 开启后按天聚合，字段封闭可审计、不含内容
            std::fs::write(&cfg, "StatsEnabled=True\nStatsRetentionDays=30\n").unwrap();
            let e = rstype_engine_new(c_cfg.as_ptr(), c_data.as_ptr());
            assert_eq!(rstype_stats_enabled(e), 1);
            rstype_stats_note_key(e, 0x6e); // n
            rstype_stats_note_key(e, 0x69); // i
            rstype_stats_note_key(e, 0x20); // space
            rstype_stats_note_commit(e, c("你好").as_ptr());
            rstype_stats_flush();
            let today = rstype_core::datetime::now_date_string();
            let path = stats_dir.join(format!("{today}.json"));
            let text = std::fs::read_to_string(&path).expect("stats day file");
            for needle in [
                "\"version\":1",
                "\"total_keys\":3",
                "\"committed_chars\":2",
                "\"n\":1",
                "\"i\":1",
                "\"space\":1",
            ] {
                assert!(text.contains(needle), "缺少 {needle}: {text}");
            }
            for forbidden in ["你好", "nihao", "app", "候选"] {
                assert!(!text.contains(forbidden), "统计不应含内容 {forbidden}: {text}");
            }
            let json = CStr::from_ptr(rstype_stats_today_json(e)).to_string_lossy().into_owned();
            assert!(json.contains("\"total_keys\":3"), "{json}");
            // 3) 清空全部统计并关闭运行时开关
            assert_eq!(rstype_stats_clear_all(e), 1);
            assert!(!path.exists());
            rstype_stats_set_enabled(e, 0);
            assert_eq!(rstype_stats_enabled(e), 0);
            rstype_stats_note_key(e, 0x6e);
            rstype_stats_flush();
            assert!(!path.exists());
            rstype_engine_free(e);
        }
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
