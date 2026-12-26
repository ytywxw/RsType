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

fn translate_title_with_config(base: String, cfg: &Config) -> String {
    let mut title = match cfg.assist_translate_target {
        rstype_config::TranslateTarget::Auto => base,
        rstype_config::TranslateTarget::English => "译为英文 互译：".to_string(),
        rstype_config::TranslateTarget::Chinese => "译为简体中文 互译：".to_string(),
    };
    if cfg.assist_translate_formal {
        if let Some(pos) = title.rfind('：') {
            title.insert_str(pos, "（正式）");
        } else {
            title.push_str("（正式）");
        }
    }
    title
}
use rstype_core::lexicon::Lexicon;
use rstype_core::paths;
use rstype_core::syllable;
use rstype_core::clipboard::{load_history as load_clipboard_history, save_history as save_history_file};
#[cfg(test)]
use rstype_core::clipboard::{decode_text as decode_clip_text, encode_text as encode_clip_text};
use rstype_core::engine::ClipEntry;
use rstype_core::glyph::GlyphData;
use rstype_core::scheme::{load_scheme_any, SchemeData};
use rstype_core::traditional::TradTable;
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
    /// R-21：预编辑文本内的光标字节偏移（与 preedit_cache 同步刷新）。
    preedit_cursor_cache: u32,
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
    /// N-06 开发者模式：开启时把上屏事件写入 devlog.jsonl（默认关、密码框不记）。
    devlog_enabled: bool,
    devlog_path: PathBuf,
    devlog_password: bool,
    /// 当前输入框是否密码框（每键由适配层透传；密码框不进入/不保留「译」）。
    password_box: bool,
    /// v0.4 互译：候选窗内联视图缓存与异步翻译结果槽。
    translate_shown_cache: CString,
    translate_title_cache: CString,
    translate_slot: Arc<Mutex<TranslateSlot>>,
    /// v0.4 语音转文字（输入法内联）：录音会话 / 异步识别 / 预览状态。
    voice: Mutex<VoicePhase>,
    voice_result: Arc<Mutex<Option<(u64, Result<rstype_assist::voice::VoiceResult, String>)>>>,
    voice_gen: u64,
    voice_preview_cache: CString,
    voice_text_cache: CString,
}

enum VoicePhase {
    Idle,
    Recording(rstype_assist::voice::RecorderSession),
    Recognizing(u64),
    Preview { raw: String, polished: Option<String>, error: Option<String> },
    Notice(String),
}

fn voice_texts(phase: &VoicePhase) -> (String, String) {
    match phase {
        VoicePhase::Idle => (String::new(), String::new()),
        VoicePhase::Recording(_) => (
            String::new(),
            "正在听… 松开 Alt 结束 · Esc 取消（本地离线识别）".to_string(),
        ),
        VoicePhase::Recognizing(_) => {
            (String::new(), "识别中…（本地离线）· Esc 取消".to_string())
        }
        VoicePhase::Preview { raw, polished, error } => {
            let preview = polished
                .as_ref()
                .filter(|s| !s.trim().is_empty())
                .cloned()
                .unwrap_or_else(|| raw.clone());
            let text = if preview.trim().is_empty() {
                match error {
                    Some(e) => format!("{e}（按 Esc 关闭）"),
                    None => "按 Esc 关闭".to_string(),
                }
            } else if let Some(e) = error {
                format!("{e}（回车/空格上屏识别原文 · Esc 取消）")
            } else if polished.is_some() {
                "回车/空格上屏整理结果 · Esc 取消".to_string()
            } else {
                "回车/空格上屏 · Esc 取消".to_string()
            };
            (preview, text)
        }
        VoicePhase::Notice(msg) => (String::new(), msg.clone()),
    }
}

fn voice_ready_now(rs: &RsEngine) -> bool {
    if rs.password_box {
        return false;
    }
    let cfg = Config::load(&rs.config_path);
    if !cfg.assist_voice_enabled || !cfg.assist_voice_consent {
        return false;
    }
    rstype_assist::voice::load(&rstype_assist::voice::default_config_path())
        .ok()
        .flatten()
        .map(|v| rstype_assist::voice::config_usable(&v))
        .unwrap_or(false)
}

fn voice_copy_result_on() -> bool {
    rstype_assist::voice::load(&rstype_assist::voice::default_config_path())
        .ok()
        .flatten()
        .map(|v| v.copy_result)
        .unwrap_or(false)
}

fn spawn_clipboard_copy(text: String) {
    std::thread::spawn(move || {
        let req = rstype_clipboardd::protocol::Request::CopyText(text).encode();
        let _ = rstype_clipboardd::client::request(&rstype_clipboardd::socket_path(), &req);
    });
}

fn voice_key_matches(sym: u32, modifiers: u32) -> bool {
    const CTRL: u32 = 1;
    const ALT: u32 = 2;
    const SUPER: u32 = 8;
    let v = rstype_assist::voice::load(&rstype_assist::voice::default_config_path())
        .ok()
        .flatten()
        .unwrap_or_else(rstype_assist::voice::VoiceConfig::default);
    if !rstype_assist::voice::key_allows(&v, sym) {
        return false;
    }
    let is_modifier = (0xffe1..=0xffee).contains(&sym);
    let blocked = if is_modifier {
        match sym {
            0xffe3 | 0xffe4 => ALT | SUPER,
            0xffe9 | 0xffea => CTRL | SUPER,
            0xffeb | 0xffec => CTRL | ALT,
            0xffe7 | 0xffe8 => CTRL,
            _ => CTRL | ALT | SUPER,
        }
    } else {
        CTRL | ALT | SUPER
    };
    modifiers & blocked == 0
}

/// 互译可用性：模块开启+同意+对应后端有效（默认 BYOK；`AssistTranslateBackend=Local` 时
/// 本地翻译器与模型目录可用），且当前不是密码框。
fn translate_ready_now(rs: &RsEngine) -> bool {
    if rs.password_box {
        return false;
    }
    let cfg = Config::load(&rs.config_path);
    if !cfg.assist_translate_enabled || !cfg.assist_translate_consent {
        return false;
    }
    match cfg.assist_translate_backend {
        rstype_config::TranslateBackend::Local => rstype_assist::local_translate::load(
            &rstype_assist::local_translate::default_config_path(),
        )
        .ok()
        .flatten()
        .map(|v| rstype_assist::local_translate::config_usable(&v).0)
        .unwrap_or(false),
        rstype_config::TranslateBackend::Byok => matches!(
            rstype_assist::byok::load(&rstype_assist::byok::default_path()),
            Ok(Some(_))
        ),
    }
}

/// 自定义互译快捷键匹配：键名命中且未叠加冲突修饰键（修饰键自身不与其他主修饰键同按）。
fn translate_key_matches(key: &str, sym: u32, modifiers: u32) -> bool {
    if rstype_config::keys::translate_key_sym(key) != Some(sym) {
        return false;
    }
    const CTRL: u32 = 1;
    const ALT: u32 = 2;
    const SHIFT: u32 = 4;
    const SUPER: u32 = 8;
    let is_modifier = (0xffe1..=0xffee).contains(&sym);
    let blocked = if is_modifier {
        match sym {
            0xffe3 | 0xffe4 => ALT | SHIFT | SUPER,
            0xffe9 | 0xffea => CTRL | SHIFT | SUPER,
            0xffeb | 0xffec => CTRL | ALT | SHIFT,
            0xffe7 | 0xffe8 => CTRL | ALT | SHIFT,
            _ => CTRL | ALT | SHIFT | SUPER,
        }
    } else {
        CTRL | ALT | SHIFT | SUPER
    };
    modifiers & blocked == 0
}

fn translate_enter_impl(rs: &mut RsEngine) -> u32 {
    if !translate_ready_now(rs) {
        return ACTION_NOT_HANDLED;
    }
    rs.voice_abort_inner();
    if let Ok(mut slot) = rs.translate_slot.lock() {
        slot.result = None;
    }
    let a = rs.engine.translate_enter();
    rs.apply_action(a)
}

fn translate_leave_impl(rs: &mut RsEngine) -> u32 {
    if let Ok(mut slot) = rs.translate_slot.lock() {
        slot.result = None;
    }
    let a = rs.engine.translate_leave();
    rs.apply_action(a)
}

fn spawn_voice_recognition(
    slot: Arc<Mutex<Option<(u64, Result<rstype_assist::voice::VoiceResult, String>)>>>,
    config_path: PathBuf,
    gen: u64,
    wav: PathBuf,
) {
    let byok_path = rstype_assist::byok::default_path();
    let curl = rstype_assist::service::curl_bin();
    std::thread::spawn(move || {
        let cfg = Config::load(&config_path);
        let res = rstype_assist::voice::transcribe_wav(&wav, &cfg, &byok_path, &curl);
        let _ = std::fs::remove_file(&wav);
        if let Ok(mut s) = slot.lock() {
            *s = Some((gen, res));
        }
    });
}

#[derive(Default)]
struct TranslateSlot {
    /// 最近完成的翻译结果（版本号，结果）；只保留版本不比已有结果旧的一条。
    result: Option<(u64, Result<String, String>)>,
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

/// 进程级繁体映射表缓存：(路径 → (mtime+大小, 映射表))；默认关闭时不会加载。
fn trad_cache() -> &'static Mutex<HashMap<PathBuf, ((u64, u64), Arc<TradTable>)>> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, ((u64, u64), Arc<TradTable>)>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn load_trad(data_dir: Option<&Path>) -> Option<Arc<TradTable>> {
    for p in rstype_core::traditional::trad_candidates(data_dir) {
        if !p.exists() {
            continue;
        }
        let key = std::fs::canonicalize(&p).unwrap_or_else(|_| p.clone());
        let stamp = file_stamp(&p);
        if let Some(hit) = trad_cache()
            .lock()
            .ok()
            .and_then(|c| c.get(&key).filter(|(s, _)| *s == stamp).map(|(_, t)| t.clone()))
        {
            return Some(hit);
        }
        match TradTable::load(&p) {
            Ok(t) => {
                eprintln!("rstype: 已加载繁体映射表 {}", p.display());
                let arc = Arc::new(t);
                if let Ok(mut c) = trad_cache().lock() {
                    c.insert(key, (stamp, arc.clone()));
                }
                return Some(arc);
            }
            Err(e) => eprintln!("rstype: 繁体映射表 {} 加载失败: {e}（回退简体输出）", p.display()),
        }
    }
    None
}

/// 进程级 u 模式字库缓存：(路径 → (mtime+大小, 字库))；缺失/损坏时不缓存失败结果。
fn glyph_cache() -> &'static Mutex<HashMap<PathBuf, ((u64, u64), Arc<GlyphData>)>> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, ((u64, u64), Arc<GlyphData>)>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn load_glyph(data_dir: Option<&Path>) -> Option<Arc<GlyphData>> {
    for p in rstype_core::glyph::glyph_candidates(data_dir) {
        if !p.exists() {
            continue;
        }
        let key = std::fs::canonicalize(&p).unwrap_or_else(|_| p.clone());
        let stamp = file_stamp(&p);
        if let Some(hit) = glyph_cache()
            .lock()
            .ok()
            .and_then(|c| c.get(&key).filter(|(s, _)| *s == stamp).map(|(_, g)| g.clone()))
        {
            return Some(hit);
        }
        match GlyphData::load(&p) {
            Ok(g) => {
                eprintln!("rstype: 已加载字库 {}", p.display());
                let arc = Arc::new(g);
                if let Ok(mut c) = glyph_cache().lock() {
                    c.insert(key, (stamp, arc.clone()));
                }
                return Some(arc);
            }
            Err(e) => eprintln!("rstype: 字库 {} 加载失败: {e}（u 模式已禁用，全拼正常）", p.display()),
        }
    }
    None
}

/// R-32：输入方案对应的用户词频文件路径（全拼 `user.tsv`；双拼按方案独立 `user-<id>.tsv`）。
fn user_path_for_scheme(data_dir: Option<&Path>, scheme_id: &str) -> PathBuf {
    if scheme_id.is_empty() || scheme_id == "full" {
        data_dir
            .map(|d| d.join("user.tsv"))
            .unwrap_or_else(paths::user_model_path)
    } else {
        data_dir
            .map(|d| d.join(format!("user-{scheme_id}.tsv")))
            .unwrap_or_else(|| paths::data_dir().join(format!("user-{scheme_id}.tsv")))
    }
}

/// R-32/WP-08：按配置加载输入方案（双拼映射 / 五笔码表）；数据缺失/损坏时打印原因并回退全拼。
fn load_configured_scheme(scheme: &str, data_dir: Option<&Path>) -> (Option<SchemeData>, String) {
    if scheme.is_empty() || scheme == "full" {
        return (None, "full".to_string());
    }
    match load_scheme_any(scheme, data_dir) {
        Ok(s) => {
            let id = s.id().to_string();
            (Some(s), id)
        }
        Err(e) => {
            eprintln!("rstype: {e}");
            (None, "full".to_string())
        }
    }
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
    }
    std::fs::rename(&tmp, path)?;
    Ok(())
}

impl RsEngine {
    fn voice_abort_inner(&mut self) {
        if let Ok(mut ph) = self.voice.lock() {
            let old = std::mem::replace(&mut *ph, VoicePhase::Idle);
            if let VoicePhase::Recording(sess) = old {
                sess.cancel();
            }
        }
        self.voice_gen = self.voice_gen.wrapping_add(1);
        if let Ok(mut slot) = self.voice_result.lock() {
            *slot = None;
        }
        self.voice_preview_cache = CString::new("").unwrap();
        self.voice_text_cache = CString::new("").unwrap();
    }

    fn voice_refresh_caches(&mut self) {
        let (preview, text) = match self.voice.lock() {
            Ok(ph) => voice_texts(&ph),
            Err(_) => (String::new(), String::new()),
        };
        self.voice_preview_cache = cstring(&preview);
        self.voice_text_cache = cstring(&text);
    }

    fn refresh(&mut self) {
        self.preedit_cache = cstring(&self.engine.preedit());
        self.preedit_cursor_cache = self.engine.preedit_cursor() as u32;
        self.hint_cache = cstring(self.engine.hint_text().as_deref().unwrap_or(""));
        self.context_cache = cstring(self.engine.context_word());
        self.translate_shown_cache = cstring(self.engine.translate_shown());
        let title = if self.engine.translate_active() {
            let cfg = Config::load(&self.config_path);
            translate_title_with_config(self.engine.translate_title(), &cfg)
        } else {
            String::new()
        };
        self.translate_title_cache = cstring(&title);
        self.candidate_cache = self
            .engine
            .candidates()
            .iter()
            .map(|c| {
                let text = self.engine.output_text(&c.text);
                match c.comment.as_deref() {
                    Some(cm) if !cm.is_empty() => cstring(&format!("{text} {cm}")),
                    _ => cstring(&text),
                }
            })
            .collect();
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
                if let Some(rec) = self.engine.take_devlog_record() {
                    if self.devlog_enabled && !self.devlog_password {
                        // 记录失败不影响打字（忽略写入错误）
                        let _ = rstype_core::devlog::append_line(&self.devlog_path, &rec.to_json());
                    }
                }
                let _ = self.engine.user_mut().save(&self.user_path);
                if self.engine.take_recent_dirty() {
                    let _ = save_recent_emojis(self);
                }
                if self.engine.is_composing() {
                    // 分段上屏：只上屏了前缀候选，剩余拼音仍在组合中，刷新预编辑与候选缓存
                    self.refresh();
                } else {
                    self.preedit_cache = CString::new("").unwrap();
                    self.preedit_cursor_cache = 0;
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
        self.devlog_enabled = cfg.developer_mode;
        self.devlog_path = self
            .data_dir
            .as_ref()
            .map(|d| d.join("devlog.jsonl"))
            .unwrap_or_else(paths::devlog_path);
        self.engine.set_devlog_enabled(cfg.developer_mode);
        self.shift_toggle = shift_toggle_mode(&cfg);
        self.punctuation_style = punctuation_style_mode(&cfg);
        self.show_status_bar = cfg.show_status_bar;
        let trad = if cfg.traditional_output {
            load_trad(self.data_dir.as_deref())
        } else {
            None
        };
        self.engine.set_traditional_table(trad);
        let glyph = if cfg.umode_enabled { load_glyph(self.data_dir.as_deref()) } else { None };
        self.engine.set_glyph(glyph);
        let (scheme, active_scheme_id) = load_configured_scheme(&cfg.scheme, self.data_dir.as_deref());
        self.user_path = user_path_for_scheme(self.data_dir.as_deref(), &active_scheme_id);
        self.engine.set_scheme(scheme);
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
        // 配置重载/切回输入上下文时丢弃未完成的互译原文与译文，避免旧模式残留
        if self.engine.translate_active() {
            self.engine.translate_abort();
        }
        if let Ok(mut slot) = self.translate_slot.lock() {
            slot.result = None;
        }
        self.voice_abort_inner();
        // 设置窗口「刷新」会触发 ReloadAddonConfig：顺带把运行中尚未落盘的统计写入磁盘
        stats_mgr::flush();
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
        let (scheme, active_scheme_id) = load_configured_scheme(&cfg.scheme, data_dir.as_deref());
        let user_path = user_path_for_scheme(data_dir.as_deref(), &active_scheme_id);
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
        let devlog_enabled = cfg.developer_mode;
        let devlog_path = data_dir
            .as_ref()
            .map(|d| d.join("devlog.jsonl"))
            .unwrap_or_else(paths::devlog_path);
        let mut engine = Engine::new(lexicon.clone(), cfg.to_options())
            .with_user(UserModel::load(&user_path))
            .with_phrases(Phrases::load(&phrases_path));
        engine.set_scheme(scheme);
        engine.set_devlog_enabled(devlog_enabled);
        if cfg.clipboard_history {
            engine.set_clipboard_entries(load_clipboard_history(&clipboard_path, clipboard_retention_days));
        }
        if cfg.traditional_output {
            engine.set_traditional_table(load_trad(data_dir.as_deref()));
        }
        if cfg.umode_enabled {
            engine.set_glyph(load_glyph(data_dir.as_deref()));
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
            preedit_cursor_cache: 0,
            hint_cache: CString::new("").unwrap(),
            commit_cache: CString::new("").unwrap(),
            context_cache: CString::new("").unwrap(),
            candidate_cache: Vec::new(),
            punct: PunctState::new(),
            fullwidth_cache: CString::new("").unwrap(),
            clipboard_staging: Vec::new(),
            devlog_enabled,
            devlog_path,
            devlog_password: false,
            password_box: false,
            translate_shown_cache: CString::new("").unwrap(),
            translate_title_cache: CString::new("").unwrap(),
            translate_slot: Arc::new(Mutex::new(TranslateSlot::default())),
            voice: Mutex::new(VoicePhase::Idle),
            voice_result: Arc::new(Mutex::new(None)),
            voice_gen: 0,
            voice_preview_cache: CString::new("").unwrap(),
            voice_text_cache: CString::new("").unwrap(),
        };
        rs.refresh();
        Box::into_raw(Box::new(rs))
    })
}

/// N-06：适配层透传当前输入框上下文（program 为应用名；password 非 0 表示密码框）。
/// 仅在开发者模式开启时更新引擎上下文，关闭时立即返回，不进入打字热路径开销。
///
/// # Safety
/// 同 `rstype_engine_free`。
#[no_mangle]
pub unsafe extern "C" fn rstype_set_context_info(
    e: *mut RsEngine,
    program: *const c_char,
    password: u32,
) {
    if e.is_null() || program.is_null() {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let rs = unsafe { &mut *e };
        let pwd = password != 0;
        rs.password_box = pwd;
        if pwd && rs.engine.translate_active() {
            let _ = rs.engine.translate_abort();
        }
        if pwd {
            rs.voice_abort_inner();
        }
        if !rs.devlog_enabled {
            return;
        }
        let app = unsafe { CStr::from_ptr(program) }.to_string_lossy();
        rs.devlog_password = pwd;
        rs.engine.set_devlog_context(&app, pwd);
    }));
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

macro_rules! engine_mut {
    ($e:expr) => {{
        if $e.is_null() {
            return ACTION_NOT_HANDLED;
        }
        unsafe { &mut *$e }
    }};
}

/// v0.4 互译：模块可用（开启+同意+BYOK 有效，且当前不是密码框）。
#[no_mangle]
pub unsafe extern "C" fn rstype_translate_ready(e: *mut RsEngine) -> u32 {
    if e.is_null() {
        return 0;
    }
    ffi_guard!(0, {
        let rs = unsafe { &*e };
        translate_ready_now(rs) as u32
    })
}

/// v0.4 互译：是否处于「译」模式。
#[no_mangle]
pub unsafe extern "C" fn rstype_translate_active(e: *mut RsEngine) -> u32 {
    if e.is_null() {
        return 0;
    }
    unsafe { &*e }.engine.translate_active() as u32
}

/// v0.4 互译：进入「译」模式（需 ready 且非密码框）。
#[no_mangle]
pub unsafe extern "C" fn rstype_translate_enter(e: *mut RsEngine) -> u32 {
    let rs = engine_mut!(e);
    ffi_guard!(ACTION_NOT_HANDLED, translate_enter_impl(rs))
}

/// v0.4 互译：离开「译」模式，有原文则原文原样上屏。
#[no_mangle]
pub unsafe extern "C" fn rstype_translate_leave(e: *mut RsEngine) -> u32 {
    let rs = engine_mut!(e);
    ffi_guard!(ACTION_NOT_HANDLED, translate_leave_impl(rs))
}

/// v0.4 互译：自定义互译快捷键处理（`AssistTranslateKey` 非 Shift/off 时生效）。
/// 按下匹配键：处于「译」模式则离开并上屏原文，否则可用时进入「译」模式；
/// 返回 `NOT_HANDLED` 表示不处理，`UPDATE` 表示按键释放已消费（无需动作），其余为动作码。
#[no_mangle]
pub unsafe extern "C" fn rstype_translate_hotkey(
    e: *mut RsEngine,
    sym: u32,
    release: u32,
    modifiers: u32,
) -> u32 {
    let rs = engine_mut!(e);
    ffi_guard!(ACTION_NOT_HANDLED, {
        let cfg = Config::load(&rs.config_path);
        if !translate_key_matches(&cfg.assist_translate_key, sym, modifiers) {
            return ACTION_NOT_HANDLED;
        }
        let active = rs.engine.translate_active();
        if release != 0 {
            return if active || translate_ready_now(rs) {
                ACTION_UPDATE
            } else {
                ACTION_NOT_HANDLED
            };
        }
        if active {
            return translate_leave_impl(rs);
        }
        if !translate_ready_now(rs) {
            return ACTION_NOT_HANDLED;
        }
        translate_enter_impl(rs)
    })
}

/// v0.4 互译：单按 Shift 是否仍用于 中→英→译→中 循环（`AssistTranslateKey=Shift` 时为 1）。
#[no_mangle]
pub unsafe extern "C" fn rstype_translate_shift_enabled(e: *mut RsEngine) -> u32 {
    if e.is_null() {
        return 1;
    }
    ffi_guard!(1, {
        let rs = unsafe { &*e };
        let cfg = Config::load(&rs.config_path);
        (cfg.assist_translate_key == "Shift") as u32
    })
}

/// v0.4 互译：丢弃「译」模式与原文（失焦/重置/重载）。
#[no_mangle]
pub unsafe extern "C" fn rstype_translate_abort(e: *mut RsEngine) -> u32 {
    let rs = engine_mut!(e);
    ffi_guard!(ACTION_NOT_HANDLED, {
        if let Ok(mut slot) = rs.translate_slot.lock() {
            slot.result = None;
        }
        let a = rs.engine.translate_abort();
        rs.apply_action(a)
    })
}

/// v0.4 互译：把适配层直接输出的文本/标点攒入原文（不上屏）。
#[no_mangle]
pub unsafe extern "C" fn rstype_translate_emit(e: *mut RsEngine, text: *const c_char) -> u32 {
    let rs = engine_mut!(e);
    ffi_guard!(ACTION_NOT_HANDLED, {
        if text.is_null() {
            return ACTION_NOT_HANDLED;
        }
        let t = unsafe { CStr::from_ptr(text) }.to_string_lossy();
        let a = rs.engine.translate_emit(&t);
        rs.apply_action(a)
    })
}

/// v0.4 互译：无拼音输入时的专用按键（回车/空格/Esc/退格/方向键/数字符号）；
/// 有拼音输入或普通字母返回 NOT_HANDLED 走常规拼音/候选逻辑。
#[no_mangle]
pub unsafe extern "C" fn rstype_translate_key(e: *mut RsEngine, sym: u32, shift: u32) -> u32 {
    let rs = engine_mut!(e);
    ffi_guard!(ACTION_NOT_HANDLED, {
        if !rs.engine.translate_active() || !rs.engine.input().is_empty() {
            return ACTION_NOT_HANDLED;
        }
        let foreign = rs.engine.translate_foreign_active();
        const XK_RETURN: u32 = 0xff0d;
        const XK_KP_ENTER: u32 = 0xff8d;
        const XK_ESCAPE: u32 = 0xff1b;
        const XK_BACKSPACE: u32 = 0xff08;
        let action = match sym {
            XK_RETURN | XK_KP_ENTER => {
                if shift != 0 {
                    rs.engine.translate_confirm_original()
                } else {
                    rs.engine.translate_confirm()
                }
            }
            0x20 => {
                if foreign {
                    if rs.engine.translate_source().is_empty() {
                        Action::Update
                    } else {
                        rs.engine.translate_emit(" ")
                    }
                } else {
                    rs.engine.translate_confirm()
                }
            }
            XK_ESCAPE => rs.engine.translate_escape(),
            XK_BACKSPACE => rs.engine.translate_backspace(),
            0xff09 => rs.engine.translate_toggle_foreign(),
            0xff51..=0xff58 | 0xff60 | 0xff61 | 0xffe1 => {
                // 左右上下/Home/End/PageUp/PageDown：原文没有光标，吞掉不挪应用光标
                Action::Update
            }
            0x21..=0x7e => {
                let b = sym as u8;
                if b.is_ascii_alphabetic() {
                    if !foreign {
                        Action::NotHandled
                    } else {
                        let c = if b.is_ascii_lowercase() && shift != 0 {
                            b.to_ascii_uppercase()
                        } else {
                            b
                        };
                        rs.engine.translate_emit(&(c as char).to_string())
                    }
                } else if foreign {
                    // 外文直录：数字与符号按原样进入原文（不做中文标点转换）
                    rs.engine.translate_emit(&(b as char).to_string())
                } else {
                    // 数字与符号作为原文；中文标点样式下按全/半角转换常见标点
                    let mut out = String::new();
                    if let Some(pk) = PunctKey::from_code(sym) {
                        if rs.punctuation_style == 0 {
                            if let Some(z) = pk.zh() {
                                out.push_str(z);
                            } else {
                                out.push(b as char);
                            }
                        } else if let Some(h) = pk.half() {
                            out.push_str(h);
                        } else {
                            out.push(b as char);
                        }
                    } else {
                        out.push(b as char);
                    }
                    rs.engine.translate_emit(&out)
                }
            }
            _ => Action::NotHandled,
        };
        rs.apply_action(action)
    })
}

/// v0.4 互译：定时轮询（取回异步译文 + 停顿 0.5 秒后发请求）；有提交/刷新时返回动作码。
#[no_mangle]
pub unsafe extern "C" fn rstype_translate_tick(e: *mut RsEngine) -> u32 {
    let rs = engine_mut!(e);
    ffi_guard!(ACTION_NOT_HANDLED, {
        if !rs.engine.translate_active() {
            return ACTION_NOT_HANDLED;
        }
        let finished = rs.translate_slot.lock().ok().and_then(|mut slot| slot.result.take());
        if let Some((ver, res)) = finished {
            let action = rs.engine.translate_apply_result(ver, res);
            if action != Action::NotHandled {
                return rs.apply_action(action);
            }
        }
        if let Some((ver, source)) = rs.engine.translate_take_request() {
            let cfg = Config::load(&rs.config_path);
            let slot = rs.translate_slot.clone();
            std::thread::spawn(move || {
                let byok_path = rstype_assist::byok::default_path();
                let local_path = rstype_assist::local_translate::default_config_path();
                let curl = rstype_assist::service::curl_bin();
                let res = rstype_assist::service::translate_with(
                    &source,
                    &cfg,
                    &byok_path,
                    &local_path,
                    &curl,
                );
                if let Ok(mut s) = slot.lock() {
                    let newer = s.result.as_ref().map(|(v, _)| ver >= *v).unwrap_or(true);
                    if newer {
                        s.result = Some((ver, res));
                    }
                }
            });
            return ACTION_UPDATE;
        }
        ACTION_NOT_HANDLED
    })
}

/// v0.4 互译：客户端预编辑显示的译文（新译文到达前保留上一句）。
#[no_mangle]
pub unsafe extern "C" fn rstype_translate_shown(e: *mut RsEngine) -> *const c_char {
    if e.is_null() {
        return std::ptr::null();
    }
    unsafe { &*e }.translate_shown_cache.as_ptr()
}

/// v0.4 互译：候选窗上方方向标签（如「中→英 互译：」）。
#[no_mangle]
pub unsafe extern "C" fn rstype_translate_title(e: *mut RsEngine) -> *const c_char {
    if e.is_null() {
        return std::ptr::null();
    }
    unsafe { &*e }.translate_title_cache.as_ptr()
}

/// v0.4 语音转文字：当前输入框可启动语音（已开启+已同意+本地识别器/模型可用，且非密码框）。
#[no_mangle]
pub unsafe extern "C" fn rstype_voice_ready(e: *mut RsEngine) -> u32 {
    if e.is_null() {
        return 0;
    }
    ffi_guard!(0, {
        let rs = unsafe { &*e };
        voice_ready_now(rs) as u32
    })
}

/// v0.4 语音转文字：是否有正在进行的语音状态（录音/识别/预览/提示）。
#[no_mangle]
pub unsafe extern "C" fn rstype_voice_active(e: *mut RsEngine) -> u32 {
    if e.is_null() {
        return 0;
    }
    ffi_guard!(0, {
        let rs = unsafe { &*e };
        match rs.voice.lock() {
            Ok(ph) => (!matches!(*ph, VoicePhase::Idle)) as u32,
            Err(_) => 0,
        }
    })
}

/// v0.4 语音转文字：按键处理（按住语音键说话松开识别，默认左右 Alt 均可、可配任意键；Esc 取消；预览时回车/空格上屏）。
unsafe fn voice_key_impl(e: *mut RsEngine, sym: u32, release: u32, modifiers: u32) -> u32 {
    let rs = engine_mut!(e);
    ffi_guard!(ACTION_NOT_HANDLED, {
        const XK_ESCAPE: u32 = 0xff1b;
        const XK_RETURN: u32 = 0xff0d;
        const XK_KP_ENTER: u32 = 0xff8d;
        let press = release == 0;
        let key_match = voice_key_matches(sym, modifiers);
        let active = match rs.voice.lock() {
            Ok(ph) => !matches!(*ph, VoicePhase::Idle),
            Err(_) => false,
        };
        if !active {
            if !(key_match && press) || !voice_ready_now(rs) {
                return ACTION_NOT_HANDLED;
            }
        }
        let cfg_opt = if !active { Some(Config::load(&rs.config_path)) } else { None };
        let slot_arc = rs.voice_result.clone();
        let config_path = rs.config_path.clone();
        let mut action = Action::NotHandled;
        let mut changed = false;
        let mut pass_through = false;
        let mut committed_text: Option<String> = None;
        {
            let mut ph = match rs.voice.lock() {
                Ok(g) => g,
                Err(_) => return ACTION_NOT_HANDLED,
            };
            match &mut *ph {
                VoicePhase::Idle => {
                    if key_match && press {
                        if let Some(cfg) = cfg_opt {
                            if rs.engine.translate_active() {
                                let _ = rs.engine.translate_abort();
                            }
                            match rstype_assist::voice::RecorderSession::start(&cfg) {
                                Ok(sess) => {
                                    *ph = VoicePhase::Recording(sess);
                                    changed = true;
                                }
                                Err(err) => {
                                    *ph = VoicePhase::Notice(format!(
                                        "语音不可用：{err}（按 Esc 关闭）"
                                    ));
                                    changed = true;
                                }
                            }
                        }
                    }
                }
                VoicePhase::Recording(_) => {
                    if key_match && !press {
                        let old = std::mem::replace(&mut *ph, VoicePhase::Idle);
                        if let VoicePhase::Recording(sess) = old {
                            // 短按语音键（<200ms，常见为菜单键/切换键）不触发识别，静默取消。
                            if sess.elapsed() < std::time::Duration::from_millis(200) {
                                sess.cancel();
                            } else {
                                match sess.stop() {
                                    Ok(wav) => {
                                        rs.voice_gen = rs.voice_gen.wrapping_add(1);
                                        let gen = rs.voice_gen;
                                        if let Ok(mut slot) = slot_arc.lock() {
                                            *slot = None;
                                        }
                                        spawn_voice_recognition(
                                            slot_arc.clone(),
                                            config_path.clone(),
                                            gen,
                                            wav,
                                        );
                                        *ph = VoicePhase::Recognizing(gen);
                                    }
                                    Err(err) => {
                                        *ph = VoicePhase::Notice(format!("{err}（按 Esc 关闭）"));
                                    }
                                }
                            }
                        }
                        changed = true;
                    } else if sym == XK_ESCAPE && press {
                        let old = std::mem::replace(&mut *ph, VoicePhase::Idle);
                        if let VoicePhase::Recording(sess) = old {
                            sess.cancel();
                        }
                        changed = true;
                    } else if press && !key_match {
                        // 按住语音键期间又按下其它键：视为组合键（如菜单快捷键），取消录音并把按键还给应用。
                        let old = std::mem::replace(&mut *ph, VoicePhase::Idle);
                        if let VoicePhase::Recording(sess) = old {
                            sess.cancel();
                        }
                        changed = true;
                        pass_through = true;
                    } else {
                        changed = true;
                    }
                }
                VoicePhase::Recognizing(_) => {
                    if sym == XK_ESCAPE && press {
                        *ph = VoicePhase::Idle;
                        rs.voice_gen = rs.voice_gen.wrapping_add(1);
                        if let Ok(mut slot) = slot_arc.lock() {
                            *slot = None;
                        }
                    }
                    changed = true;
                }
                VoicePhase::Preview { raw, polished, error: _ } => {
                    if sym == XK_ESCAPE && press {
                        *ph = VoicePhase::Idle;
                        changed = true;
                    } else if (sym == XK_RETURN || sym == XK_KP_ENTER || sym == 0x20) && press {
                        let text = polished
                            .clone()
                            .filter(|s| !s.trim().is_empty())
                            .unwrap_or_else(|| raw.clone());
                        *ph = VoicePhase::Idle;
                        changed = true;
                        if !text.trim().is_empty() {
                            committed_text = Some(text.clone());
                            action = Action::Commit(text);
                        }
                    } else {
                        changed = true;
                    }
                }
                VoicePhase::Notice(_) => {
                    if press {
                        *ph = VoicePhase::Idle;
                    }
                    changed = true;
                }
            }
        }
        if changed {
            rs.voice_refresh_caches();
            if pass_through {
                return ACTION_NOT_HANDLED;
            }
            if let Some(t) = committed_text {
                // 可选：上屏同时把结果写入剪贴板（由剪贴板服务持有所有权，不写历史；失败静默不影响上屏）。
                if voice_copy_result_on() {
                    spawn_clipboard_copy(t);
                }
            }
            if !matches!(action, Action::NotHandled) {
                return rs.apply_action(action);
            }
            return ACTION_UPDATE;
        }
        ACTION_NOT_HANDLED
    })
}

/// v0.4 语音转文字：按键处理（旧版无修饰键参数；等价于 modifiers=0，保留以兼容已编译调用方）。
#[no_mangle]
pub unsafe extern "C" fn rstype_voice_key(e: *mut RsEngine, sym: u32, release: u32) -> u32 {
    voice_key_impl(e, sym, release, 0)
}

/// v0.4 语音转文字：带修饰键状态的按键处理（modifiers 位：1 Ctrl / 2 Alt / 4 Shift / 8 Super；
/// 非修饰键语音键在 Ctrl/Alt/Super 组合下不触发，修饰键语音键不与其他主修饰键组合）。
#[no_mangle]
pub unsafe extern "C" fn rstype_voice_key_mods(
    e: *mut RsEngine,
    sym: u32,
    release: u32,
    modifiers: u32,
) -> u32 {
    voice_key_impl(e, sym, release, modifiers)
}

/// v0.4 语音转文字：定时轮询（录音进程状态 / 异步识别完成）。
#[no_mangle]
pub unsafe extern "C" fn rstype_voice_tick(e: *mut RsEngine) -> u32 {
    let rs = engine_mut!(e);
    ffi_guard!(ACTION_NOT_HANDLED, {
        let slot_arc = rs.voice_result.clone();
        let config_path = rs.config_path.clone();
        let mut changed = false;
        {
            let mut ph = match rs.voice.lock() {
                Ok(g) => g,
                Err(_) => return ACTION_NOT_HANDLED,
            };
            match &mut *ph {
                VoicePhase::Recording(sess) => {
                    let polled = sess.poll();
                    if let Some(res) = polled {
                        let old = std::mem::replace(&mut *ph, VoicePhase::Idle);
                        drop(old);
                        match res {
                            Ok(wav) => {
                                rs.voice_gen = rs.voice_gen.wrapping_add(1);
                                let gen = rs.voice_gen;
                                if let Ok(mut slot) = slot_arc.lock() {
                                    *slot = None;
                                }
                                spawn_voice_recognition(
                                    slot_arc.clone(),
                                    config_path.clone(),
                                    gen,
                                    wav,
                                );
                                *ph = VoicePhase::Recognizing(gen);
                            }
                            Err(err) => {
                                *ph = VoicePhase::Notice(format!("{err}（按 Esc 关闭）"));
                            }
                        }
                        changed = true;
                    }
                }
                VoicePhase::Recognizing(gen) => {
                    let g = *gen;
                    let got = slot_arc.lock().ok().and_then(|mut s| s.take());
                    if let Some((rg, res)) = got {
                        if rg == g {
                            *ph = match res {
                                Ok(vr) => VoicePhase::Preview {
                                    raw: vr.raw,
                                    polished: vr.polished,
                                    error: vr.polish_error,
                                },
                                Err(err) => VoicePhase::Preview {
                                    raw: String::new(),
                                    polished: None,
                                    error: Some(err),
                                },
                            };
                            changed = true;
                        } else if let Ok(mut s) = slot_arc.lock() {
                            *s = Some((rg, res));
                        }
                    }
                }
                _ => {}
            }
        }
        if changed {
            rs.voice_refresh_caches();
            return ACTION_UPDATE;
        }
        ACTION_NOT_HANDLED
    })
}

/// v0.4 语音转文字：内联预览文本（整理后结果或识别原文；录音/识别中为空）。
#[no_mangle]
pub unsafe extern "C" fn rstype_voice_preview(e: *mut RsEngine) -> *const c_char {
    if e.is_null() {
        return std::ptr::null();
    }
    unsafe { &*e }.voice_preview_cache.as_ptr()
}

/// v0.4 语音转文字：状态/提示文本（正在听/识别中/整理中/操作提示/错误）。
#[no_mangle]
pub unsafe extern "C" fn rstype_voice_text(e: *mut RsEngine) -> *const c_char {
    if e.is_null() {
        return std::ptr::null();
    }
    unsafe { &*e }.voice_text_cache.as_ptr()
}

/// v0.4 语音转文字：中止并清理（失焦/切到密码框/重置）。
#[no_mangle]
pub unsafe extern "C" fn rstype_voice_abort(e: *mut RsEngine) -> u32 {
    let rs = engine_mut!(e);
    ffi_guard!(ACTION_NOT_HANDLED, {
        let was_active = match rs.voice.lock() {
            Ok(ph) => !matches!(*ph, VoicePhase::Idle),
            Err(_) => false,
        };
        if !was_active {
            return ACTION_NOT_HANDLED;
        }
        rs.voice_abort_inner();
        ACTION_UPDATE
    })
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
        let a = if rs.engine.translate_active() && rs.engine.input().is_empty() {
            rs.engine.translate_confirm()
        } else {
            rs.engine.commit_raw()
        };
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
        rs.voice_abort_inner();
        if rs.engine.translate_active() {
            let _ = rs.engine.translate_abort();
            if let Ok(mut slot) = rs.translate_slot.lock() {
                slot.result = None;
            }
        } else {
            let _ = rs.engine.cancel();
        }
        rs.refresh();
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

/// R-21：横向方向键统一入口（光标移动模式改输入光标，否则候选/网格导航）。
/// # Safety
/// 同 `rstype_engine_free`。
#[no_mangle]
pub unsafe extern "C" fn rstype_arrow_move(e: *mut RsEngine, dx: i32) -> u32 {
    let rs = engine_mut!(e);
    ffi_guard!(ACTION_NOT_HANDLED, {
        let a = rs.engine.arrow_horizontal(dx as isize);
        rs.apply_action(a)
    })
}

/// R-21：预编辑文本内的光标字节偏移（用于前端内联预编辑定位）。
/// # Safety
/// 同 `rstype_engine_free`。
#[no_mangle]
pub unsafe extern "C" fn rstype_preedit_cursor(e: *mut RsEngine) -> u32 {
    if e.is_null() {
        return 0;
    }
    unsafe { &*e }.preedit_cursor_cache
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

/// 展开网格中当前页第 local_index 个候选占据的列数（1..6，6 列等宽网格）。
#[no_mangle]
pub unsafe extern "C" fn rstype_grid_span(e: *mut RsEngine, local_index: u32) -> u32 {
    if e.is_null() {
        return 1;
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

/// 打开 v 工具栏面板（0 符号 / 1 表情 / 2 常用语 / 3 剪贴板 / 4 计算器）。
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

/// R-12：繁体输出当前开关状态（配置值；开启时托盘菜单显示选中）。
#[no_mangle]
pub unsafe extern "C" fn rstype_trad_enabled(e: *mut RsEngine) -> u32 {
    if e.is_null() {
        return 0;
    }
    unsafe { &*e }.engine.options().traditional_output as u32
}

/// R-12：切换繁体输出并写回配置文件（供托盘菜单快捷开关；返回切换后的状态）。
#[no_mangle]
pub unsafe extern "C" fn rstype_toggle_trad(e: *mut RsEngine) -> u32 {
    if e.is_null() {
        return 0;
    }
    ffi_guard!(0, {
        let rs = unsafe { &mut *e };
        let cfg = Config::load(&rs.config_path);
        let new_val = !cfg.traditional_output;
        let base = std::fs::read_to_string(&rs.config_path).unwrap_or_else(|_| Config::default().to_ini());
        let val = if new_val { "True" } else { "False" };
        let text = rstype_config::ime::set_ini_value_preserve(&base, "TraditionalOutput", val);
        if let Err(err) = rstype_config::write_atomic(&rs.config_path, &text) {
            eprintln!("rstype: 写入繁体输出配置失败: {err}");
        }
        let table = if new_val { load_trad(rs.data_dir.as_deref()) } else { None };
        rs.engine.set_traditional_table(table);
        let mut opts = rs.engine.options().clone();
        opts.traditional_output = new_val;
        rs.engine.set_options(opts);
        rs.refresh();
        new_val as u32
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

/// R-32：当前输入方案下是否由大写 `V` 触发 v 工具栏/计算器（小写 `v` 为字母键）。
/// 适配层用于在未组合时把 Shift+V 交给核心而不是直出大写字母。
/// # Safety
/// 同 `rstype_engine_free`。
#[no_mangle]
pub unsafe extern "C" fn rstype_upper_v_mode(e: *mut RsEngine) -> u32 {
    if e.is_null() {
        return 0;
    }
    unsafe { &*e }.engine.upper_v_mode() as u32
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
        for a in &actions {
            if let PunctAction::Commit(text) = a {
                rs.engine.note_output_text(text);
            }
        }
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
        for a in &actions {
            if let PunctAction::Commit(text) = a {
                rs.engine.note_output_text(text);
            }
        }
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
        rs.engine.reset_auto_space();
    }));
}

/// R-18：直出外部 ASCII 字符前询问是否需要前置空格（返回 `" "` 或 `""`），并更新边界状态。
/// 默认开关关闭时始终返回 `""`，不影响原有直出行为。
/// # Safety
/// 同 `rstype_engine_free`。
#[no_mangle]
pub unsafe extern "C" fn rstype_text_prefix(e: *mut RsEngine, code: u32) -> *const c_char {
    if e.is_null() {
        return c"".as_ptr();
    }
    let need = catch_unwind(AssertUnwindSafe(|| {
        let rs = unsafe { &mut *e };
        match char::from_u32(code) {
            Some(c) => rs.engine.external_char_prefix(c),
            None => false,
        }
    }))
    .unwrap_or(false);
    if need {
        c" ".as_ptr()
    } else {
        c"".as_ptr()
    }
}

/// R-20：选词快捷键（`key`: 0=`;` 选第 2 候选，1=`'` 选第 3 候选）。
/// 返回与普通动作一致的动作码（0 未处理 / 2 上屏）。
/// # Safety
/// 同 `rstype_engine_free`。
#[no_mangle]
pub unsafe extern "C" fn rstype_shortcut_action(e: *mut RsEngine, key: u32) -> u32 {
    let rs = engine_mut!(e);
    ffi_guard!(ACTION_NOT_HANDLED, {
        let ch = match key {
            0 => ';',
            1 => '\'',
            _ => return ACTION_NOT_HANDLED,
        };
        let action = rs.engine.shortcut_select(ch);
        rs.apply_action(action)
    })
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
    fn translate_title_reflects_target_and_formal() {
        let mut cfg = Config::default();
        assert_eq!(
            translate_title_with_config("中→英 互译：".to_string(), &cfg),
            "中→英 互译："
        );
        assert_eq!(
            translate_title_with_config("英→中 互译：".to_string(), &cfg),
            "英→中 互译："
        );
        cfg.assist_translate_formal = true;
        assert_eq!(
            translate_title_with_config("中→英 互译：".to_string(), &cfg),
            "中→英 互译（正式）："
        );
        cfg.assist_translate_target = rstype_config::TranslateTarget::English;
        assert_eq!(
            translate_title_with_config("英→中 互译：".to_string(), &cfg),
            "译为英文 互译（正式）："
        );
        cfg.assist_translate_formal = false;
        cfg.assist_translate_target = rstype_config::TranslateTarget::Chinese;
        assert_eq!(
            translate_title_with_config("中→英 互译：".to_string(), &cfg),
            "译为简体中文 互译："
        );
    }

    #[test]
    fn translate_hotkey_matching_respects_key_and_modifiers() {
        assert!(!translate_key_matches("Shift", 0xffe1, 0));
        assert!(!translate_key_matches("off", 0xffc6, 0));
        assert!(translate_key_matches("F9", 0xffc6, 0));
        assert!(!translate_key_matches("F9", 0xffc7, 0));
        // 非修饰键在 Ctrl/Alt/Shift/Super 组合下不触发
        assert!(!translate_key_matches("F9", 0xffc6, 1));
        assert!(!translate_key_matches("F9", 0xffc6, 2));
        assert!(!translate_key_matches("F9", 0xffc6, 4));
        assert!(!translate_key_matches("F9", 0xffc6, 8));
        // 修饰键自身匹配，不与其它主修饰键组合（Ctrl 状态不阻止 Control_R）
        assert!(translate_key_matches("Control_R", 0xffe4, 1));
        assert!(!translate_key_matches("Control_R", 0xffe4, 2));
        assert!(translate_key_matches("Control_R", 0xffe4, 0));
        assert!(!translate_key_matches("Control_R", 0xffe3, 0));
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
            assert_eq!(rstype_abi_version(), 8);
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

    #[test]
    fn space_and_select_ffi_and_reload() {
        let _g = test_guard();
        let tmp = std::env::temp_dir().join(format!("rstype-space-ffi-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let data = tmp.join("data");
        std::fs::create_dir_all(&data).unwrap();
        let cfg = tmp.join("rstype.conf");
        let c = |s: &str| cstring(s);
        let c_cfg = c(cfg.to_str().unwrap());
        let c_data = c(data.to_str().unwrap());
        let prefix = |e: *mut RsEngine, ch: char| unsafe {
            CStr::from_ptr(rstype_text_prefix(e, ch as u32))
                .to_str()
                .unwrap()
                .to_string()
        };
        let commit_nihao = |e: *mut RsEngine| unsafe {
            for ch in "nihao".chars() {
                let _ = rstype_process_char(e, ch as u32);
            }
            assert_eq!(rstype_space(e), ACTION_COMMIT);
            CStr::from_ptr(rstype_commit_text(e))
                .to_str()
                .unwrap()
                .to_string()
        };
        unsafe {
            std::fs::write(
                &cfg,
                "AutoSpaceCJKAlpha=True\nAutoSpaceCJKDigit=False\nSemicolonSelect=False\n",
            )
            .unwrap();
            let e = rstype_engine_new(c_cfg.as_ptr(), c_data.as_ptr());
            assert!(!e.is_null());
            let first = commit_nihao(e);
            assert!(!first.starts_with(' '), "{first}");
            assert_eq!(prefix(e, 'L'), " ", "汉字→字母开启后应补空格");
            assert_eq!(prefix(e, 'i'), "", "连续字母不重复补空格");
            assert_eq!(prefix(e, '5'), "", "数字开关关闭：字母→数字不补空格");
            // 数字开关关闭：数字→汉字不补空格
            let next = commit_nihao(e);
            assert_eq!(next, first);

            // 重载配置立即生效：字母开关关、数字开关开
            std::fs::write(
                &cfg,
                "AutoSpaceCJKAlpha=False\nAutoSpaceCJKDigit=True\nSemicolonSelect=False\n",
            )
            .unwrap();
            rstype_engine_reload(e, c_cfg.as_ptr());
            // 上一次提交以汉字结尾 -> 汉字→数字应补空格
            assert_eq!(prefix(e, '5'), " ");
            // 数字→汉字应补空格
            let next = commit_nihao(e);
            assert_eq!(next, format!(" {first}"));
            // 失焦清空边界状态后不再凭空补空格
            rstype_punct_clear_pending(e);
            assert_eq!(prefix(e, '5'), "");
            // 选词键关闭时返回未处理
            assert_eq!(rstype_shortcut_action(e, 0), ACTION_NOT_HANDLED);
            rstype_engine_free(e);
        }
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn preedit_cursor_and_arrow_ffi_reload() {
        let _g = test_guard();
        let tmp = std::env::temp_dir().join(format!("rstype-preedit-ffi-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let data = tmp.join("data");
        std::fs::create_dir_all(&data).unwrap();
        let cfg = tmp.join("rstype.conf");
        let c = |s: &str| cstring(s);
        let c_cfg = c(cfg.to_str().unwrap());
        let c_data = c(data.to_str().unwrap());
        let text = |p: *const c_char| unsafe { CStr::from_ptr(p).to_str().unwrap().to_string() };
        unsafe {
            std::fs::write(
                &cfg,
                "SyllableSeparator=Space\nPreSegment=True\nCursorMoveMode=True\n",
            )
            .unwrap();
            let e = rstype_engine_new(c_cfg.as_ptr(), c_data.as_ptr());
            assert!(!e.is_null());
            // 空格分隔预编辑
            for ch in "nihao".chars() {
                let _ = rstype_process_char(e, ch as u32);
            }
            assert_eq!(text(rstype_preedit(e)), "ni hao");
            assert_eq!(rstype_preedit_cursor(e), 6);
            assert_eq!(rstype_reset(e), ());
            let _ = rstype_enter(e);

            // 光标模式：nhao 左移 3 位插 i -> nihao 上屏「你好」
            for ch in "nhao".chars() {
                let _ = rstype_process_char(e, ch as u32);
            }
            assert_eq!(rstype_arrow_move(e, -1), ACTION_UPDATE);
            assert_eq!(rstype_arrow_move(e, -1), ACTION_UPDATE);
            assert_eq!(rstype_arrow_move(e, -1), ACTION_UPDATE);
            let _ = rstype_process_char(e, 'i' as u32);
            assert_eq!(text(rstype_preedit(e)), "ni hao");
            assert_eq!(rstype_preedit_cursor(e), 3);
            assert_eq!(rstype_space(e), ACTION_COMMIT);
            assert_eq!(text(rstype_commit_text(e)), "你好");

            // 重载：关闭分音节；方向键恢复候选导航（不再移动输入光标）
            std::fs::write(
                &cfg,
                "SyllableSeparator=Space\nPreSegment=False\nCursorMoveMode=False\n",
            )
            .unwrap();
            rstype_engine_reload(e, c_cfg.as_ptr());
            for ch in "nihao".chars() {
                let _ = rstype_process_char(e, ch as u32);
            }
            assert_eq!(text(rstype_preedit(e)), "nihao");
            assert_eq!(rstype_preedit_cursor(e), 5);
            assert_eq!(rstype_arrow_move(e, 1), ACTION_UPDATE);
            assert_eq!(text(rstype_preedit(e)), "nihao");
            assert_eq!(rstype_preedit_cursor(e), 5);
            rstype_engine_free(e);
        }
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn traditional_output_ffi_candidates_commit_and_fallback() {
        let _g = test_guard();
        let tmp = std::env::temp_dir().join(format!("rstype-trad-ffi-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let data = tmp.join("data");
        std::fs::create_dir_all(&data).unwrap();
        let cfg = tmp.join("rstype.conf");
        let c = |s: &str| cstring(s);
        let c_cfg = c(cfg.to_str().unwrap());
        let c_data = c(data.to_str().unwrap());
        let text = |p: *const c_char| unsafe { CStr::from_ptr(p).to_str().unwrap().to_string() };
        let trad_path = data.join("trad.bin");
        // 限定候选路径仅指向临时 trad.bin，避免本机已安装的映射表干扰「缺失回退」用例
        struct TradEnvGuard(Option<std::ffi::OsString>);
        impl Drop for TradEnvGuard {
            fn drop(&mut self) {
                match &self.0 {
                    Some(v) => std::env::set_var("RSTYPE_TRAD", v),
                    None => std::env::remove_var("RSTYPE_TRAD"),
                }
            }
        }
        let _env = TradEnvGuard(std::env::var_os("RSTYPE_TRAD"));
        std::env::set_var("RSTYPE_TRAD", &trad_path);
        let bytes = rstype_core::traditional::build_trad_table(
            &[
                ("国".to_string(), "國".to_string()),
                ("你".to_string(), "你".to_string()),
                ("好".to_string(), "好".to_string()),
            ],
            &[
                ("中国".to_string(), "中國".to_string()),
                ("你好".to_string(), "你好".to_string()),
            ],
        )
        .unwrap();
        std::fs::write(&trad_path, &bytes).unwrap();
        std::fs::write(&cfg, "TraditionalOutput=True\n").unwrap();
        unsafe {
            let e = rstype_engine_new(c_cfg.as_ptr(), c_data.as_ptr());
            assert!(!e.is_null());
            for ch in "zhongguo".chars() {
                let _ = rstype_process_char(e, ch as u32);
            }
            // 候选展示与上屏一致（均转繁体）
            let mut cands = Vec::new();
            for i in 0..rstype_candidate_count(e) {
                cands.push(text(rstype_candidate_text(e, i)));
            }
            assert!(cands.iter().any(|x| x == "中國"), "候选应显示繁体: {cands:?}");
            assert!(!cands.iter().any(|x| x == "中国"), "开启繁体后候选中不应出现简体目标词: {cands:?}");
            assert_eq!(rstype_space(e), ACTION_COMMIT);
            assert_eq!(text(rstype_commit_text(e)), "中國");

            // 重载关闭：恢复简体（候选与上屏一致）
            std::fs::write(&cfg, "TraditionalOutput=False\n").unwrap();
            rstype_engine_reload(e, c_cfg.as_ptr());
            for ch in "zhongguo".chars() {
                let _ = rstype_process_char(e, ch as u32);
            }
            let mut cands = Vec::new();
            for i in 0..rstype_candidate_count(e) {
                cands.push(text(rstype_candidate_text(e, i)));
            }
            assert!(cands.iter().any(|x| x == "中国"), "关闭繁体后候选应恢复简体: {cands:?}");
            assert_eq!(rstype_space(e), ACTION_COMMIT);
            assert_eq!(text(rstype_commit_text(e)), "中国");

            // 数据缺失降级：配置仍开启但 trad.bin 被删除 → 回退简体，不崩溃
            std::fs::remove_file(&trad_path).unwrap();
            std::fs::write(&cfg, "TraditionalOutput=True\n").unwrap();
            rstype_engine_reload(e, c_cfg.as_ptr());
            for ch in "zhongguo".chars() {
                let _ = rstype_process_char(e, ch as u32);
            }
            assert_eq!(rstype_space(e), ACTION_COMMIT);
            assert_eq!(text(rstype_commit_text(e)), "中国");
            rstype_engine_free(e);
        }
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn trad_toggle_ffi_writes_config_and_switches_output() {
        let _g = test_guard();
        let tmp = std::env::temp_dir().join(format!("rstype-trad-toggle-ffi-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let data = tmp.join("data");
        std::fs::create_dir_all(&data).unwrap();
        let cfg = tmp.join("rstype.conf");
        let c = |s: &str| cstring(s);
        let c_cfg = c(cfg.to_str().unwrap());
        let c_data = c(data.to_str().unwrap());
        let text = |p: *const c_char| unsafe { CStr::from_ptr(p).to_str().unwrap().to_string() };
        let trad_path = data.join("trad.bin");
        struct TradEnvGuard(Option<std::ffi::OsString>);
        impl Drop for TradEnvGuard {
            fn drop(&mut self) {
                match &self.0 {
                    Some(v) => std::env::set_var("RSTYPE_TRAD", v),
                    None => std::env::remove_var("RSTYPE_TRAD"),
                }
            }
        }
        let _env = TradEnvGuard(std::env::var_os("RSTYPE_TRAD"));
        std::env::set_var("RSTYPE_TRAD", &trad_path);
        let bytes = rstype_core::traditional::build_trad_table(
            &[("国".to_string(), "國".to_string())],
            &[("中国".to_string(), "中國".to_string())],
        )
        .unwrap();
        std::fs::write(&trad_path, &bytes).unwrap();
        std::fs::write(&cfg, "# 保留注释\nTraditionalOutput=False\nScheme=full\n").unwrap();
        unsafe {
            let e = rstype_engine_new(c_cfg.as_ptr(), c_data.as_ptr());
            assert!(!e.is_null());
            assert_eq!(rstype_trad_enabled(e), 0);
            assert_eq!(rstype_toggle_trad(e), 1);
            assert_eq!(rstype_trad_enabled(e), 1);
            let saved = std::fs::read_to_string(&cfg).unwrap();
            assert!(saved.contains("TraditionalOutput=True"), "{saved}");
            assert!(saved.contains("# 保留注释") && saved.contains("Scheme=full"), "写回应保留其他行: {saved}");
            for ch in "zhongguo".chars() {
                let _ = rstype_process_char(e, ch as u32);
            }
            let mut cands = Vec::new();
            for i in 0..rstype_candidate_count(e) {
                cands.push(text(rstype_candidate_text(e, i)));
            }
            assert!(cands.iter().any(|x| x == "中國"), "切换开启后候选应为繁体: {cands:?}");
            // 再次切换关闭：配置写回 False，候选恢复简体
            assert_eq!(rstype_toggle_trad(e), 0);
            assert_eq!(rstype_trad_enabled(e), 0);
            let saved = std::fs::read_to_string(&cfg).unwrap();
            assert!(saved.contains("TraditionalOutput=False"), "{saved}");
            let mut cands = Vec::new();
            for i in 0..rstype_candidate_count(e) {
                cands.push(text(rstype_candidate_text(e, i)));
            }
            assert!(cands.iter().any(|x| x == "中国"), "切回简体后候选应为简体: {cands:?}");
            rstype_engine_free(e);
        }
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn umode_ffi_stroke_decompose_and_disabled_or_missing_fallback() {
        let _g = test_guard();
        let tmp = std::env::temp_dir().join(format!("rstype-umode-ffi-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let data = tmp.join("data");
        std::fs::create_dir_all(&data).unwrap();
        let cfg = tmp.join("rstype.conf");
        let c = |s: &str| cstring(s);
        let c_cfg = c(cfg.to_str().unwrap());
        let c_data = c(data.to_str().unwrap());
        let text = |p: *const c_char| unsafe { CStr::from_ptr(p).to_str().unwrap().to_string() };

        // 最小隔离词库（单字读音供拆字使用 + 你好供全拼回归）
        let mut b = rstype_core::lexicon::Builder::new();
        for (w, syl, weight) in [
            ("日", "ri", 1000u32),
            ("月", "yue", 1000),
            ("水", "shui", 1000),
            ("你", "ni", 500_000),
            ("好", "hao", 400_000),
            ("你好", "ni hao", 600_000),
        ] {
            let ids: Vec<u16> = syl.split(' ').filter_map(syllable::id_of).collect();
            b.insert(w, &ids, weight);
        }
        b.finish().save(&data.join("lexicon.bin")).unwrap();

        let glyph_path = data.join("glyph.bin");
        struct GlyphEnvGuard(Option<std::ffi::OsString>);
        impl Drop for GlyphEnvGuard {
            fn drop(&mut self) {
                match &self.0 {
                    Some(v) => std::env::set_var("RSTYPE_GLYPH", v),
                    None => std::env::remove_var("RSTYPE_GLYPH"),
                }
            }
        }
        let _env = GlyphEnvGuard(std::env::var_os("RSTYPE_GLYPH"));
        std::env::set_var("RSTYPE_GLYPH", &glyph_path);
        let glyph_bytes = rstype_core::glyph::build_glyph(&[
            rstype_core::glyph::GlyphBuildEntry {
                ch: '一',
                strokes: "1".to_string(),
                comps: vec![],
                rank: 1,
            },
            rstype_core::glyph::GlyphBuildEntry {
                ch: '明',
                strokes: "25113511".to_string(),
                comps: vec!['日', '月'],
                rank: 10,
            },
            rstype_core::glyph::GlyphBuildEntry {
                ch: '淼',
                strokes: "253425342534".to_string(),
                comps: vec!['水', '水', '水'],
                rank: 0,
            },
        ])
        .unwrap();
        std::fs::write(&glyph_path, &glyph_bytes).unwrap();
        std::fs::write(&cfg, "UmodeEnabled=True\n").unwrap();

        unsafe {
            let e = rstype_engine_new(c_cfg.as_ptr(), c_data.as_ptr());
            assert!(!e.is_null());
            // 单打 u：进入 u 模式提示，预编辑原始输入
            let _ = rstype_process_char(e, 'u' as u32);
            assert_eq!(text(rstype_preedit(e)), "u");
            assert!(text(rstype_hint_text(e)).contains("笔画"));
            assert_eq!(rstype_candidate_count(e), 0);
            // 笔画 uh → 一
            let _ = rstype_process_char(e, 'h' as u32);
            assert_eq!(text(rstype_preedit(e)), "uh");
            assert_eq!(text(rstype_candidate_text(e, 0)), "一");
            // 退格回退：uh → u（仍在 u 模式）→ 退出
            assert_eq!(rstype_backspace(e), ACTION_UPDATE);
            assert_eq!(text(rstype_preedit(e)), "u");
            assert!(text(rstype_hint_text(e)).contains("笔画"));
            assert_eq!(rstype_backspace(e), ACTION_UPDATE);
            assert_eq!(rstype_is_composing(e), 0);

            // 拆字（隔音符可选）+ 上屏接入既有链路
            for ch in "uri'yue".chars() {
                let _ = rstype_process_char(e, ch as u32);
            }
            assert_eq!(text(rstype_preedit(e)), "uri'yue");
            assert_eq!(text(rstype_candidate_text(e, 0)), "明");
            assert_eq!(rstype_space(e), ACTION_COMMIT);
            assert_eq!(text(rstype_commit_text(e)), "明");

            // 3 部件拆字：淼
            for ch in "ushuishuishui".chars() {
                let _ = rstype_process_char(e, ch as u32);
            }
            assert_eq!(text(rstype_candidate_text(e, 0)), "淼");
            // Esc 退出
            assert_eq!(rstype_escape(e), ACTION_UPDATE);
            assert_eq!(rstype_is_composing(e), 0);

            // 关闭开关：u 不再进入 u 模式，全拼正常
            std::fs::write(&cfg, "UmodeEnabled=False\n").unwrap();
            rstype_engine_reload(e, c_cfg.as_ptr());
            let _ = rstype_process_char(e, 'u' as u32);
            assert_eq!(text(rstype_hint_text(e)), "");
            let _ = rstype_process_char(e, 'h' as u32);
            let mut names = Vec::new();
            for i in 0..rstype_candidate_count(e) {
                names.push(text(rstype_candidate_text(e, i)));
            }
            assert!(!names.iter().any(|x| x == "一"), "关闭 u 模式后不应命中笔画字: {names:?}");
            let _ = rstype_escape(e);
            for ch in "nihao".chars() {
                let _ = rstype_process_char(e, ch as u32);
            }
            assert_eq!(rstype_space(e), ACTION_COMMIT);
            assert_eq!(text(rstype_commit_text(e)), "你好");

            // 数据损坏：配置开启但 glyph.bin 损坏 → u 模式禁用，全拼正常
            std::fs::write(&glyph_path, b"not-a-glyph-table").unwrap();
            std::fs::write(&cfg, "UmodeEnabled=True\n").unwrap();
            rstype_engine_reload(e, c_cfg.as_ptr());
            let _ = rstype_process_char(e, 'u' as u32);
            assert_eq!(text(rstype_hint_text(e)), "");
            let _ = rstype_process_char(e, 'h' as u32);
            let mut names = Vec::new();
            for i in 0..rstype_candidate_count(e) {
                names.push(text(rstype_candidate_text(e, i)));
            }
            assert!(!names.iter().any(|x| x == "一"), "损坏字库不应命中笔画字: {names:?}");
            let _ = rstype_escape(e);
            for ch in "nihao".chars() {
                let _ = rstype_process_char(e, ch as u32);
            }
            assert_eq!(rstype_space(e), ACTION_COMMIT);
            assert_eq!(text(rstype_commit_text(e)), "你好");

            // 数据缺失：同样回退全拼
            std::fs::remove_file(&glyph_path).unwrap();
            rstype_engine_reload(e, c_cfg.as_ptr());
            let _ = rstype_process_char(e, 'u' as u32);
            assert_eq!(text(rstype_hint_text(e)), "");
            let _ = rstype_process_char(e, 'h' as u32);
            let mut names = Vec::new();
            for i in 0..rstype_candidate_count(e) {
                names.push(text(rstype_candidate_text(e, i)));
            }
            assert!(!names.iter().any(|x| x == "一"), "缺失字库不应命中笔画字: {names:?}");
            let _ = rstype_escape(e);

            // 恢复字库后重新加载即恢复 u 模式
            std::fs::write(&glyph_path, &glyph_bytes).unwrap();
            rstype_engine_reload(e, c_cfg.as_ptr());
            let _ = rstype_process_char(e, 'u' as u32);
            assert!(text(rstype_hint_text(e)).contains("笔画"));
            // 单打 u 时编辑区显示 u，空格/回车均可原样输出字母 u（中文模式正常输入 u）
            assert_eq!(text(rstype_preedit(e)), "u");
            assert_eq!(rstype_space(e), ACTION_COMMIT);
            assert_eq!(text(rstype_commit_text(e)), "u");
            let _ = rstype_process_char(e, 'u' as u32);
            assert_eq!(rstype_enter(e), ACTION_COMMIT);
            assert_eq!(text(rstype_commit_text(e)), "u");
            // 未完成的部件拼音输入仍保持提示态且预编辑可见（候选条不消失）
            let _ = rstype_process_char(e, 'u' as u32);
            let _ = rstype_process_char(e, 'r' as u32);
            assert_eq!(text(rstype_preedit(e)), "ur");
            assert!(!text(rstype_hint_text(e)).is_empty());
            let _ = rstype_escape(e);
            rstype_engine_free(e);
        }
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn scheme_ffi_shuangpin_upper_v_user_file_and_fallback() {
        let _g = test_guard();
        let tmp = std::env::temp_dir().join(format!("rstype-scheme-ffi-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let data = tmp.join("data");
        let schemes_dir = data.join("schemes");
        std::fs::create_dir_all(&schemes_dir).unwrap();
        // 隔离方案查找：移除环境变量，仅用 data_dir/schemes
        struct SchemeEnvGuard(Option<std::ffi::OsString>);
        impl Drop for SchemeEnvGuard {
            fn drop(&mut self) {
                match &self.0 {
                    Some(v) => std::env::set_var("RSTYPE_SCHEMES", v),
                    None => std::env::remove_var("RSTYPE_SCHEMES"),
                }
            }
        }
        let _env = SchemeEnvGuard(std::env::var_os("RSTYPE_SCHEMES"));
        let empty_schemes = tmp.join("empty-schemes");
        std::fs::create_dir_all(&empty_schemes).unwrap();
        // 限定方案查找目录位于临时目录，避免命中本机已安装的方案数据
        std::env::set_var("RSTYPE_SCHEMES", &schemes_dir);

        let c = |s: &str| cstring(s);
        let text = |p: *const c_char| unsafe { CStr::from_ptr(p).to_str().unwrap().to_string() };
        let nat_bytes =
            rstype_core::scheme::build_scheme(include_str!("../../../data/schemes/natural.txt")).unwrap();
        let nat_path = schemes_dir.join("natural.scheme");
        std::fs::write(&nat_path, &nat_bytes).unwrap();

        // 最小词库
        let mut b = rstype_core::lexicon::Builder::new();
        for (w, syl, weight) in [
            ("中", "zhong", 700_000u32),
            ("国", "guo", 500_000),
            ("中国", "zhong guo", 800_000),
            ("京", "jing", 100_000),
            ("学", "xue", 300_000),
            ("你", "ni", 500_000),
            ("好", "hao", 400_000),
            ("你好", "ni hao", 600_000),
        ] {
            let ids: Vec<u16> = syl.split(' ').filter_map(syllable::id_of).collect();
            b.insert(w, &ids, weight);
        }
        b.finish().save(&data.join("lexicon.bin")).unwrap();

        let cfg = tmp.join("rstype.conf");
        std::fs::write(&cfg, "Scheme=natural\nUserLearning=True\nToolbar=True\nCalculator=True\n").unwrap();
        let c_cfg = c(cfg.to_str().unwrap());
        let c_data = c(data.to_str().unwrap());

        unsafe {
            let e = rstype_engine_new(c_cfg.as_ptr(), c_data.as_ptr());
            assert!(!e.is_null());
            assert_eq!(rstype_abi_version(), 8);
            assert_eq!(rstype_upper_v_mode(e), 1, "双拼方案下大写 V 为面板入口");

            // 双拼输入：vsgo -> 中国，编辑区显示全拼
            for ch in "vsgo".chars() {
                assert_eq!(rstype_process_char(e, ch as u32), ACTION_UPDATE);
            }
            assert_eq!(text(rstype_preedit(e)), "zhong'guo");
            assert!(rstype_is_v_mode(e) == 0);
            assert_eq!(text(rstype_candidate_text(e, 0)), "中国");
            assert_eq!(rstype_space(e), ACTION_COMMIT);
            assert_eq!(text(rstype_commit_text(e)), "中国");
            // 方案独立用户词频文件 user-natural.tsv，不污染全拼 user.tsv
            let nat_user = data.join("user-natural.tsv");
            assert!(nat_user.exists(), "应写入 user-natural.tsv");
            assert!(!data.join("user.tsv").exists(), "双拼学习不应写入全拼词库");

            // 小写 v 是声母键 zh，不进 v 面板
            let _ = rstype_process_char(e, 'v' as u32);
            assert_eq!(rstype_is_v_mode(e), 0);
            assert_eq!(text(rstype_preedit(e)), "zh");
            let _ = rstype_escape(e);

            // 大写 V：进入 v 面板并可用计算器（先显示触发字母 v）
            assert_eq!(rstype_process_char(e, 'V' as u32), ACTION_UPDATE);
            assert_eq!(rstype_is_v_mode(e), 1);
            assert_eq!(text(rstype_preedit(e)), "v");
            let _ = rstype_process_char(e, '=' as u32);
            for ch in "1+2".chars() {
                assert_eq!(rstype_process_char(e, ch as u32), ACTION_UPDATE);
            }
            assert_eq!(rstype_is_calc_mode(e), 1);
            assert_eq!(text(rstype_preedit(e)), "v1+2");
            assert_eq!(text(rstype_candidate_text(e, 0)), "3");
            let _ = rstype_escape(e);

            // 重载切回全拼：大写 V 模式关闭，旧用例正常，学习写 user.tsv
            std::fs::write(&cfg, "Scheme=full\nUserLearning=True\nToolbar=True\nCalculator=True\n").unwrap();
            rstype_engine_reload(e, c_cfg.as_ptr());
            assert_eq!(rstype_upper_v_mode(e), 0);
            for ch in "nihao".chars() {
                let _ = rstype_process_char(e, ch as u32);
            }
            assert_eq!(text(rstype_preedit(e)), "ni'hao");
            assert_eq!(rstype_space(e), ACTION_COMMIT);
            assert_eq!(text(rstype_commit_text(e)), "你好");
            assert!(data.join("user.tsv").exists(), "全拼学习应写入 user.tsv");

            // 切回方案，再破坏方案数据 → 重载回退全拼、不崩溃
            std::fs::write(&cfg, "Scheme=natural\n").unwrap();
            rstype_engine_reload(e, c_cfg.as_ptr());
            assert_eq!(rstype_upper_v_mode(e), 1);
            std::fs::write(&nat_path, b"broken-scheme-data").unwrap();
            rstype_engine_reload(e, c_cfg.as_ptr());
            assert_eq!(rstype_upper_v_mode(e), 0, "损坏方案应回退全拼");
            for ch in "nihao".chars() {
                let _ = rstype_process_char(e, ch as u32);
            }
            assert_eq!(text(rstype_candidate_text(e, 0)), "你好");
            let _ = rstype_escape(e);

            // 方案缺失（配置指向方案但数据不存在）→ 启动即回退全拼
            std::fs::remove_file(&nat_path).unwrap();
            rstype_engine_reload(e, c_cfg.as_ptr());
            assert_eq!(rstype_upper_v_mode(e), 0);
            // 恢复方案后重载恢复
            std::fs::write(&nat_path, &nat_bytes).unwrap();
            rstype_engine_reload(e, c_cfg.as_ptr());
            assert_eq!(rstype_upper_v_mode(e), 1);
            for ch in "vsgo".chars() {
                let _ = rstype_process_char(e, ch as u32);
            }
            assert_eq!(text(rstype_candidate_text(e, 0)), "中国");
            rstype_engine_free(e);

            // 启动时方案缺失：直接从空方案目录创建引擎 → 回退全拼
            let empty_data = tmp.join("empty-data");
            std::fs::create_dir_all(&empty_data).unwrap();
            std::fs::copy(data.join("lexicon.bin"), empty_data.join("lexicon.bin")).unwrap();
            std::fs::write(&cfg, "Scheme=natural\n").unwrap();
            std::env::set_var("RSTYPE_SCHEMES", &empty_schemes);
            let c_empty = c(empty_data.to_str().unwrap());
            let e2 = rstype_engine_new(c_cfg.as_ptr(), c_empty.as_ptr());
            assert!(!e2.is_null());
            assert_eq!(rstype_upper_v_mode(e2), 0);
            for ch in "nihao".chars() {
                let _ = rstype_process_char(e2, ch as u32);
            }
            let mut names = Vec::new();
            for i in 0..rstype_candidate_count(e2) {
                names.push(text(rstype_candidate_text(e2, i)));
            }
            assert!(!names.is_empty());
            rstype_engine_free(e2);
        }
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn wubi_ffi_rules_z_pinyin_and_pinyin_isolation() {
        let _g = test_guard();
        let tmp = std::env::temp_dir().join(format!("rstype-wubi-ffi-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let data = tmp.join("data");
        let schemes_dir = data.join("schemes");
        std::fs::create_dir_all(&schemes_dir).unwrap();
        struct SchemeEnvGuard(Option<std::ffi::OsString>);
        impl Drop for SchemeEnvGuard {
            fn drop(&mut self) {
                match &self.0 {
                    Some(v) => std::env::set_var("RSTYPE_SCHEMES", v),
                    None => std::env::remove_var("RSTYPE_SCHEMES"),
                }
            }
        }
        let _env = SchemeEnvGuard(std::env::var_os("RSTYPE_SCHEMES"));
        std::env::set_var("RSTYPE_SCHEMES", &schemes_dir);

        let c = |s: &str| cstring(s);
        let text = |p: *const c_char| unsafe { CStr::from_ptr(p).to_str().unwrap().to_string() };
        let rows: Vec<(String, String, u64)> = vec![
            ("一".into(), "g".into(), 100),
            ("工".into(), "a".into(), 90),
            ("好".into(), "vb".into(), 50),
            ("好".into(), "vbg".into(), 90),
            ("中国".into(), "khlg".into(), 80),
            ("你好".into(), "wqvb".into(), 70),
            ("王".into(), "gggg".into(), 90),
            ("五一".into(), "gggg".into(), 60),
            ("发".into(), "v".into(), 80),
        ];
        let wubi_bytes =
            rstype_core::scheme::build_codetable("wubi86", "五笔86", 1, &rows).unwrap();
        let wubi_path = schemes_dir.join("wubi86.scheme");
        std::fs::write(&wubi_path, &wubi_bytes).unwrap();

        let mut b = rstype_core::lexicon::Builder::new();
        for (w, syl, weight) in [
            ("你", "ni", 500_000u32),
            ("好", "hao", 400_000),
            ("你好", "ni hao", 600_000),
            ("一", "yi", 100_000),
            ("中国", "zhong guo", 800_000),
        ] {
            let ids: Vec<u16> = syl.split(' ').filter_map(syllable::id_of).collect();
            b.insert(w, &ids, weight);
        }
        b.finish().save(&data.join("lexicon.bin")).unwrap();

        let cfg = tmp.join("rstype.conf");
        let base_conf = "Scheme=wubi86\nToolbar=True\nCalculator=True\nWubiAutoCommit=True\nWubiShowRemaining=True\n";
        std::fs::write(&cfg, base_conf).unwrap();
        let c_cfg = c(cfg.to_str().unwrap());
        let c_data = c(data.to_str().unwrap());
        unsafe {
            let e = rstype_engine_new(c_cfg.as_ptr(), c_data.as_ptr());
            assert!(!e.is_null());
            assert_eq!(rstype_abi_version(), 8);
            assert_eq!(rstype_upper_v_mode(e), 1, "码表方案下大写 V 为面板入口");

            // 四码唯一自动上屏：khlg -> 中国（第 4 键直接上屏）
            for ch in "khl".chars() {
                assert_eq!(rstype_process_char(e, ch as u32), ACTION_UPDATE);
            }
            assert_eq!(text(rstype_preedit(e)), "khl");
            assert_eq!(rstype_process_char(e, 'g' as u32), ACTION_COMMIT);
            assert_eq!(text(rstype_commit_text(e)), "中国");
            assert_eq!(rstype_is_composing(e), 0);

            // 余码提示：vb -> 好 后显示余码 g（候选显示附加值，上屏仍为「好」）
            for ch in "vb".chars() {
                let _ = rstype_process_char(e, ch as u32);
            }
            assert_eq!(rstype_candidate_count(e), 1);
            assert_eq!(text(rstype_candidate_text(e, 0)), "好 g");
            assert_eq!(rstype_space(e), ACTION_COMMIT);
            assert_eq!(text(rstype_commit_text(e)), "好");

            // 第五码顶字：gggg 多候选，再按 g → 上屏「王」且 g 成为新编码首键
            for ch in "gggg".chars() {
                let _ = rstype_process_char(e, ch as u32);
            }
            assert_eq!(rstype_candidate_count(e), 2);
            assert_eq!(rstype_process_char(e, 'g' as u32), ACTION_COMMIT);
            assert_eq!(text(rstype_commit_text(e)), "王");
            assert_eq!(rstype_is_composing(e), 1);
            assert_eq!(text(rstype_preedit(e)), "g");
            assert_eq!(rstype_space(e), ACTION_COMMIT);
            assert_eq!(text(rstype_commit_text(e)), "一");

            // z 临时拼音：提示 + 编辑区 + 反查五笔码
            let _ = rstype_process_char(e, 'z' as u32);
            assert!(text(rstype_hint_text(e)).contains("临时拼音"));
            for ch in "nihao".chars() {
                let _ = rstype_process_char(e, ch as u32);
            }
            assert_eq!(text(rstype_preedit(e)), "z'ni'hao");
            assert_eq!(text(rstype_candidate_text(e, 0)), "你好 wqvb");
            assert_eq!(rstype_space(e), ACTION_COMMIT);
            assert_eq!(text(rstype_commit_text(e)), "你好");

            // 空码提示 + 空格只清空不上屏
            for ch in "uu".chars() {
                let _ = rstype_process_char(e, ch as u32);
            }
            assert!(text(rstype_hint_text(e)).contains("空码"));
            assert_eq!(rstype_candidate_count(e), 0);
            let _ = rstype_space(e);
            assert_eq!(rstype_is_composing(e), 0);

            // 小写 v 是编码键（发），大写 V 才是 v 面板
            let _ = rstype_process_char(e, 'v' as u32);
            assert_eq!(rstype_is_v_mode(e), 0);
            assert_eq!(text(rstype_candidate_text(e, 0)), "发");
            let _ = rstype_escape(e);
            assert_eq!(rstype_process_char(e, 'V' as u32), ACTION_UPDATE);
            assert_eq!(rstype_is_v_mode(e), 1);
            let _ = rstype_escape(e);

            // 五笔与 z 临时拼音均不写入拼音用户词库（user.tsv / user-wubi86.tsv 都不产生学习记录）
            assert!(!data.join("user.tsv").exists());
            let wubi_user = data.join("user-wubi86.tsv");
            if wubi_user.exists() {
                assert!(std::fs::read_to_string(&wubi_user).unwrap().trim().is_empty());
            }

            // 关闭自动上屏与余码提示后重载即时生效
            std::fs::write(
                &cfg,
                "Scheme=wubi86\nWubiAutoCommit=False\nWubiShowRemaining=False\n",
            )
            .unwrap();
            rstype_engine_reload(e, c_cfg.as_ptr());
            for ch in "khlg".chars() {
                assert_eq!(rstype_process_char(e, ch as u32), ACTION_UPDATE);
            }
            assert_eq!(rstype_is_composing(e), 1);
            assert_eq!(text(rstype_candidate_text(e, 0)), "中国");
            assert_eq!(rstype_space(e), ACTION_COMMIT);
            assert_eq!(text(rstype_commit_text(e)), "中国");
            for ch in "vb".chars() {
                let _ = rstype_process_char(e, ch as u32);
            }
            assert_eq!(text(rstype_candidate_text(e, 0)), "好");
            let _ = rstype_escape(e);

            // 方案数据损坏/缺失 → 回退全拼并保持大写 V 模式关闭
            std::fs::write(&wubi_path, b"broken").unwrap();
            rstype_engine_reload(e, c_cfg.as_ptr());
            assert_eq!(rstype_upper_v_mode(e), 0);
            for ch in "nihao".chars() {
                let _ = rstype_process_char(e, ch as u32);
            }
            assert_eq!(text(rstype_candidate_text(e, 0)), "你好");
            let _ = rstype_escape(e);
            std::fs::write(&wubi_path, &wubi_bytes).unwrap();
            std::fs::write(&cfg, base_conf).unwrap();
            rstype_engine_reload(e, c_cfg.as_ptr());
            assert_eq!(rstype_upper_v_mode(e), 1);
            rstype_engine_free(e);

            // 启动时方案缺失 → 回退全拼
            std::fs::remove_file(&wubi_path).unwrap();
            let e2 = rstype_engine_new(c_cfg.as_ptr(), c_data.as_ptr());
            assert!(!e2.is_null());
            assert_eq!(rstype_upper_v_mode(e2), 0);
            rstype_engine_free(e2);
        }
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
