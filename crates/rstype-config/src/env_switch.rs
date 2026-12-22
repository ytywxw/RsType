//! R-84 输入法环境快照与一键切换（仅用户级）。
//!
//! 设计边界（与 `docs/RsType-后续版本与插件生态规划.md` R-84/Q27 一致）：
//! - 安装时由 postinst 调用 `rstype-config env baseline` 生成系统只读基准
//!   （原默认输入法框架、输入法自启动项、`im-config` 设置），不改全局自启动；
//! - 每个用户首次启用时以「系统基准 + 该用户配置」生成
//!   `~/.config/rstype/env-snapshot.json`（0600），只记录配置与路径，不记录输入内容；
//! - 切换状态按用户保存：`~/.config/rstype/env-mode` = `rstype` | `system`；
//! - 切回系统输入法时停内置 fcitx5 与 `rstype-clipboardd`/`rstype-inputd`，
//!   用 `~/.config/autostart` 的用户级 override（`Hidden=true`）停用 RsType 自启动，
//!   按快照恢复原自启动项/环境变量并拉起原框架；再切回 RsType 时反向操作并重新接管；
//! - 全程仅写当前用户目录，不调用 pkexec/sudo，不改 `/etc`；无图形会话时只改配置；
//! - 支持重新探测/重置快照：`rstype-config env redetect`。
//!
//! 为了可测试与可审计，本模块不引入第三方依赖：JSON 使用内部极简解析/序列化器，
//! 键顺序固定、2 空格缩进，可直接用 `python3 -m json.tool` 校验。

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use rstype_core::paths;

pub const MODE_RSTYPE: &str = "rstype";
pub const MODE_SYSTEM: &str = "system";
pub const ENV_MODE_FILE: &str = "env-mode";
pub const ENV_SNAPSHOT_FILE: &str = "env-snapshot.json";
pub const ENV_BASELINE_FILE: &str = "env-baseline.json";
pub const ENV_BACKUP_DIR: &str = "env-backup";
pub const MANAGED_MARKER: &str = "X-RsType-Managed=true";

/// 需要快照/恢复的输入法环境变量（与规划 R-84 一致）。
pub const IM_ENV_KEYS: &[&str] = &[
    "GTK_IM_MODULE",
    "QT_IM_MODULE",
    "XMODIFIERS",
    "SDL_IM_MODULE",
    "INPUT_METHOD",
];

/// RsType 自身通过 XDG autostart 启动的桌面项（系统级安装时位于 `/etc/xdg/autostart`，
/// 用户级开发安装时位于 `~/.config/autostart`）。
pub const RSTYPE_AUTOSTART_NAMES: &[&str] = &[
    "rstype-fcitx5.desktop",
    "rstype-clipboardd.desktop",
    "rstype-inputd.desktop",
    "rstype-update-check.desktop",
];

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn home_dir() -> PathBuf {
    std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"))
}

fn config_home() -> PathBuf {
    paths::config_dir()
        .parent()
        .map(PathBuf::from)
        .unwrap_or_else(|| home_dir().join(".config"))
}

pub fn env_mode_path() -> PathBuf {
    paths::config_dir().join(ENV_MODE_FILE)
}

pub fn env_snapshot_path() -> PathBuf {
    paths::config_dir().join(ENV_SNAPSHOT_FILE)
}

pub fn autostart_dir() -> PathBuf {
    config_home().join("autostart")
}

pub fn backup_dir() -> PathBuf {
    paths::config_dir().join(ENV_BACKUP_DIR)
}

/// 系统只读基准路径：`RSTYPE_ENV_BASELINE` 覆盖 → `/usr/share/rstype/env-baseline.json`
/// → 用户数据目录（`install-dev.sh` 开发安装的基准）→ `/usr/local/share/rstype/env-baseline.json`。
pub fn env_baseline_path() -> PathBuf {
    if let Some(p) = std::env::var_os("RSTYPE_ENV_BASELINE").filter(|v| !v.is_empty()) {
        return PathBuf::from(p);
    }
    let candidates = [
        PathBuf::from("/usr/share/rstype").join(ENV_BASELINE_FILE),
        paths::data_dir().join(ENV_BASELINE_FILE),
        PathBuf::from("/usr/local/share/rstype").join(ENV_BASELINE_FILE),
    ];
    candidates
        .iter()
        .find(|p| p.exists())
        .cloned()
        .unwrap_or_else(|| candidates[0].clone())
}

// ---------------------------------------------------------------------------
// 极简 JSON（无第三方依赖，便于审计与测试）
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
enum Json {
    Null,
    Bool(bool),
    Int(i64),
    Str(String),
    Arr(Vec<Json>),
    Obj(Vec<(String, Json)>),
}

impl Json {
    fn str(v: &str) -> Json {
        Json::Str(v.to_string())
    }
    fn int(v: u64) -> Json {
        Json::Int(v as i64)
    }
    fn get<'a>(&'a self, key: &str) -> Option<&'a Json> {
        match self {
            Json::Obj(items) => items.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }
    fn as_str(&self) -> Option<&str> {
        match self {
            Json::Str(s) => Some(s),
            _ => None,
        }
    }
    fn as_bool(&self) -> Option<bool> {
        match self {
            Json::Bool(b) => Some(*b),
            _ => None,
        }
    }
    fn as_u64(&self) -> Option<u64> {
        match self {
            Json::Int(n) if *n >= 0 => Some(*n as u64),
            _ => None,
        }
    }
    fn as_arr(&self) -> Option<&[Json]> {
        match self {
            Json::Arr(v) => Some(v),
            _ => None,
        }
    }
    fn to_pretty(&self) -> String {
        let mut out = String::new();
        self.write_pretty(&mut out, 0);
        out.push('\n');
        out
    }
    fn write_pretty(&self, out: &mut String, indent: usize) {
        let pad = "  ".repeat(indent);
        let pad_in = "  ".repeat(indent + 1);
        match self {
            Json::Null => out.push_str("null"),
            Json::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
            Json::Int(n) => out.push_str(&n.to_string()),
            Json::Str(s) => out.push_str(&json_quote(s)),
            Json::Arr(items) => {
                if items.is_empty() {
                    out.push_str("[]");
                    return;
                }
                out.push_str("[\n");
                for (i, item) in items.iter().enumerate() {
                    out.push_str(&pad_in);
                    item.write_pretty(out, indent + 1);
                    if i + 1 < items.len() {
                        out.push(',');
                    }
                    out.push('\n');
                }
                out.push_str(&pad);
                out.push(']');
            }
            Json::Obj(items) => {
                if items.is_empty() {
                    out.push_str("{}");
                    return;
                }
                out.push_str("{\n");
                for (i, (k, v)) in items.iter().enumerate() {
                    out.push_str(&pad_in);
                    out.push_str(&json_quote(k));
                    out.push_str(": ");
                    v.write_pretty(out, indent + 1);
                    if i + 1 < items.len() {
                        out.push(',');
                    }
                    out.push('\n');
                }
                out.push_str(&pad);
                out.push('}');
            }
        }
    }
}

fn json_quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

struct JsonParser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonParser<'a> {
    fn new(s: &'a str) -> Self {
        Self { bytes: s.as_bytes(), pos: 0 }
    }
    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len()
            && matches!(self.bytes[self.pos], b' ' | b'\t' | b'\r' | b'\n')
        {
            self.pos += 1;
        }
    }
    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }
    fn parse(&mut self) -> Result<Json, String> {
        self.skip_ws();
        let v = self.parse_value()?;
        self.skip_ws();
        if self.pos != self.bytes.len() {
            return Err("JSON 末尾存在多余内容".to_string());
        }
        Ok(v)
    }
    fn parse_value(&mut self) -> Result<Json, String> {
        self.skip_ws();
        match self.peek() {
            Some(b'{') => self.parse_obj(),
            Some(b'[') => self.parse_arr(),
            Some(b'"') => Ok(Json::Str(self.parse_string()?)),
            Some(b't') => self.expect_lit("true", Json::Bool(true)),
            Some(b'f') => self.expect_lit("false", Json::Bool(false)),
            Some(b'n') => self.expect_lit("null", Json::Null),
            Some(c) if c == b'-' || c.is_ascii_digit() => self.parse_number(),
            _ => Err("JSON 值格式无效".to_string()),
        }
    }
    fn expect_lit(&mut self, lit: &str, v: Json) -> Result<Json, String> {
        let end = self.pos + lit.len();
        if end <= self.bytes.len() && &self.bytes[self.pos..end] == lit.as_bytes() {
            self.pos = end;
            Ok(v)
        } else {
            Err(format!("JSON 字面量无效（期望 {lit}）"))
        }
    }
    fn parse_number(&mut self) -> Result<Json, String> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        while let Some(c) = self.peek() {
            if c.is_ascii_digit() {
                self.pos += 1;
            } else {
                break;
            }
        }
        let text = std::str::from_utf8(&self.bytes[start..self.pos])
            .map_err(|_| "JSON 数字无效".to_string())?;
        text.parse::<i64>()
            .map(Json::Int)
            .map_err(|_| format!("JSON 数字无效: {text}"))
    }
    fn parse_string(&mut self) -> Result<String, String> {
        if self.peek() != Some(b'"') {
            return Err("JSON 字符串缺少引号".to_string());
        }
        self.pos += 1;
        let mut out = String::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            self.pos += 1;
            match b {
                b'"' => return Ok(out),
                b'\\' => {
                    if self.pos >= self.bytes.len() {
                        return Err("JSON 字符串转义不完整".to_string());
                    }
                    let e = self.bytes[self.pos];
                    self.pos += 1;
                    match e {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'b' => out.push('\u{0008}'),
                        b'f' => out.push('\u{000c}'),
                        b'u' => {
                            if self.pos + 4 > self.bytes.len() {
                                return Err("JSON unicode 转义不完整".to_string());
                            }
                            let hex = std::str::from_utf8(&self.bytes[self.pos..self.pos + 4])
                                .map_err(|_| "JSON unicode 转义无效".to_string())?;
                            let code = u32::from_str_radix(hex, 16)
                                .map_err(|_| "JSON unicode 转义无效".to_string())?;
                            out.push(char::from_u32(code).unwrap_or('\u{fffd}'));
                            self.pos += 4;
                        }
                        other => {
                            return Err(format!("JSON 不支持的转义字符: \\{}", other as char));
                        }
                    }
                }
                c if c < 0x80 => out.push(c as char),
                _ => {
                    // 多字节 UTF-8：退回按字符解析
                    let start = self.pos - 1;
                    let s = std::str::from_utf8(&self.bytes[start..])
                        .map_err(|_| "JSON 字符串不是有效 UTF-8".to_string())?;
                    let ch = s.chars().next().ok_or_else(|| "JSON 字符串无效".to_string())?;
                    out.push(ch);
                    self.pos = start + ch.len_utf8();
                }
            }
        }
        Err("JSON 字符串未闭合".to_string())
    }
    fn parse_arr(&mut self) -> Result<Json, String> {
        self.pos += 1; // [
        let mut items = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Ok(Json::Arr(items));
        }
        loop {
            items.push(self.parse_value()?);
            self.skip_ws();
            match self.peek() {
                Some(b',') => {
                    self.pos += 1;
                }
                Some(b']') => {
                    self.pos += 1;
                    break;
                }
                _ => return Err("JSON 数组格式无效".to_string()),
            }
        }
        Ok(Json::Arr(items))
    }
    fn parse_obj(&mut self) -> Result<Json, String> {
        self.pos += 1; // {
        let mut items = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Ok(Json::Obj(items));
        }
        loop {
            self.skip_ws();
            let key = self.parse_string()?;
            self.skip_ws();
            if self.peek() != Some(b':') {
                return Err("JSON 对象缺少冒号".to_string());
            }
            self.pos += 1;
            let value = self.parse_value()?;
            items.push((key, value));
            self.skip_ws();
            match self.peek() {
                Some(b',') => {
                    self.pos += 1;
                }
                Some(b'}') => {
                    self.pos += 1;
                    break;
                }
                _ => return Err("JSON 对象格式无效".to_string()),
            }
        }
        Ok(Json::Obj(items))
    }
}

fn json_parse(text: &str) -> Result<Json, String> {
    JsonParser::new(text).parse()
}

// ---------------------------------------------------------------------------
// 基准/快照数据结构
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AutostartEntry {
    pub name: String,
    /// `system`（/etc/xdg/autostart）或 `user`（~/.config/autostart）
    pub scope: String,
    pub path: String,
    pub exec: String,
    pub hidden: bool,
}

impl AutostartEntry {
    fn to_json(&self) -> Json {
        Json::Obj(vec![
            ("name".into(), Json::str(&self.name)),
            ("scope".into(), Json::str(&self.scope)),
            ("path".into(), Json::str(&self.path)),
            ("exec".into(), Json::str(&self.exec)),
            ("hidden".into(), Json::Bool(self.hidden)),
        ])
    }
    fn from_json(j: &Json) -> Option<Self> {
        Some(Self {
            name: j.get("name")?.as_str()?.to_string(),
            scope: j.get("scope").and_then(|v| v.as_str()).unwrap_or("system").to_string(),
            path: j.get("path").and_then(|v| v.as_str()).unwrap_or("").to_string(),
            exec: j.get("exec").and_then(|v| v.as_str()).unwrap_or("").to_string(),
            hidden: j.get("hidden").and_then(|v| v.as_bool()).unwrap_or(false),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct ImConfig {
    pub default_mode: String,
    pub preferred_rule: String,
    pub xinput_zh_cn: String,
    pub xinput_target: String,
}

impl ImConfig {
    fn to_json(&self) -> Json {
        Json::Obj(vec![
            ("default_mode".into(), Json::str(&self.default_mode)),
            ("preferred_rule".into(), Json::str(&self.preferred_rule)),
            ("xinput_zh_cn".into(), Json::str(&self.xinput_zh_cn)),
            ("xinput_target".into(), Json::str(&self.xinput_target)),
        ])
    }
    fn from_json(j: &Json) -> Self {
        Self {
            default_mode: j.get("default_mode").and_then(|v| v.as_str()).unwrap_or("").to_string(),
            preferred_rule: j.get("preferred_rule").and_then(|v| v.as_str()).unwrap_or("").to_string(),
            xinput_zh_cn: j.get("xinput_zh_cn").and_then(|v| v.as_str()).unwrap_or("").to_string(),
            xinput_target: j.get("xinput_target").and_then(|v| v.as_str()).unwrap_or("").to_string(),
        }
    }
}

fn env_map_to_json(env: &BTreeMap<String, String>) -> Json {
    Json::Obj(env.iter().map(|(k, v)| (k.clone(), Json::str(v))).collect())
}

fn env_map_from_json(j: &Json) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    if let Json::Obj(items) = j {
        for (k, v) in items {
            if let Some(s) = v.as_str() {
                map.insert(k.clone(), s.to_string());
            }
        }
    }
    // 保证五个标准键始终存在（缺失视为空）
    for &k in IM_ENV_KEYS {
        map.entry(k.to_string()).or_default();
    }
    map
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Baseline {
    pub version: u32,
    pub framework: String,
    /// 原框架启动命令（绝对路径优先；空表示无/未探测到）
    pub framework_bin: String,
    pub autostart: Vec<AutostartEntry>,
    pub env: BTreeMap<String, String>,
    pub im_config: ImConfig,
    pub captured_at: u64,
}

impl Baseline {
    fn to_json(&self) -> Json {
        Json::Obj(vec![
            ("version".into(), Json::int(self.version as u64)),
            ("kind".into(), Json::str("system-baseline")),
            ("framework".into(), Json::str(&self.framework)),
            ("framework_bin".into(), Json::str(&self.framework_bin)),
            (
                "autostart".into(),
                Json::Arr(self.autostart.iter().map(|e| e.to_json()).collect()),
            ),
            ("env".into(), env_map_to_json(&self.env)),
            ("im_config".into(), self.im_config.to_json()),
            ("captured_at".into(), Json::int(self.captured_at)),
        ])
    }
    pub fn to_json_text(&self) -> String {
        self.to_json().to_pretty()
    }
    fn from_json(j: &Json) -> Result<Self, String> {
        let version = j.get("version").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
        if version != 1 {
            return Err(format!("不支持的系统基准版本: {version}"));
        }
        let framework = j
            .get("framework")
            .and_then(|v| v.as_str())
            .ok_or_else(|| "系统基准缺少 framework".to_string())?
            .to_string();
        let autostart = j
            .get("autostart")
            .and_then(|v| v.as_arr())
            .map(|arr| arr.iter().filter_map(AutostartEntry::from_json).collect())
            .unwrap_or_default();
        let env = j.get("env").map(env_map_from_json).unwrap_or_else(|| {
            let mut m = BTreeMap::new();
            for &k in IM_ENV_KEYS {
                m.insert(k.to_string(), String::new());
            }
            m
        });
        Ok(Self {
            version,
            framework,
            framework_bin: j
                .get("framework_bin")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string(),
            autostart,
            env,
            im_config: j.get("im_config").map(ImConfig::from_json).unwrap_or_default(),
            captured_at: j.get("captured_at").and_then(|v| v.as_u64()).unwrap_or(0),
        })
    }
    pub fn from_json_text(text: &str) -> Result<Self, String> {
        let j = json_parse(text)?;
        Self::from_json(&j)
    }
    pub fn load(path: &Path) -> Result<Self, String> {
        let text = fs::read_to_string(path)
            .map_err(|e| format!("读取系统基准 {} 失败: {e}", path.display()))?;
        Self::from_json_text(&text)
            .map_err(|e| format!("系统基准 {} 无效: {e}", path.display()))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub version: u32,
    pub created_at: u64,
    pub updated_at: u64,
    pub baseline_path: String,
    pub baseline_found: bool,
    pub baseline_error: String,
    pub framework: String,
    pub framework_bin: String,
    pub autostart: Vec<AutostartEntry>,
    pub env: BTreeMap<String, String>,
    pub im_config: ImConfig,
    pub user_xinputrc: String,
    pub user_xinputrc_existed: bool,
    pub fcitx5_profile_existed: bool,
    pub classicui_conf_existed: bool,
}

impl Snapshot {
    fn to_json(&self) -> Json {
        Json::Obj(vec![
            ("version".into(), Json::int(self.version as u64)),
            ("kind".into(), Json::str("user-snapshot")),
            ("created_at".into(), Json::int(self.created_at)),
            ("updated_at".into(), Json::int(self.updated_at)),
            ("baseline_path".into(), Json::str(&self.baseline_path)),
            ("baseline_found".into(), Json::Bool(self.baseline_found)),
            ("baseline_error".into(), Json::str(&self.baseline_error)),
            ("framework".into(), Json::str(&self.framework)),
            ("framework_bin".into(), Json::str(&self.framework_bin)),
            (
                "autostart".into(),
                Json::Arr(self.autostart.iter().map(|e| e.to_json()).collect()),
            ),
            ("env".into(), env_map_to_json(&self.env)),
            ("im_config".into(), self.im_config.to_json()),
            ("user_xinputrc".into(), Json::str(&self.user_xinputrc)),
            (
                "user_xinputrc_existed".into(),
                Json::Bool(self.user_xinputrc_existed),
            ),
            (
                "fcitx5_profile_existed".into(),
                Json::Bool(self.fcitx5_profile_existed),
            ),
            (
                "classicui_conf_existed".into(),
                Json::Bool(self.classicui_conf_existed),
            ),
        ])
    }
    pub fn to_json_text(&self) -> String {
        self.to_json().to_pretty()
    }
    fn from_json(j: &Json) -> Result<Self, String> {
        let version = j.get("version").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
        if version != 1 {
            return Err(format!("不支持的用户快照版本: {version}"));
        }
        let framework = j
            .get("framework")
            .and_then(|v| v.as_str())
            .unwrap_or("unknown")
            .to_string();
        let autostart = j
            .get("autostart")
            .and_then(|v| v.as_arr())
            .map(|arr| arr.iter().filter_map(AutostartEntry::from_json).collect())
            .unwrap_or_default();
        let env = j.get("env").map(env_map_from_json).unwrap_or_else(|| {
            let mut m = BTreeMap::new();
            for &k in IM_ENV_KEYS {
                m.insert(k.to_string(), String::new());
            }
            m
        });
        Ok(Self {
            version,
            created_at: j.get("created_at").and_then(|v| v.as_u64()).unwrap_or(0),
            updated_at: j.get("updated_at").and_then(|v| v.as_u64()).unwrap_or(0),
            baseline_path: j
                .get("baseline_path")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string(),
            baseline_found: j
                .get("baseline_found")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
            baseline_error: j
                .get("baseline_error")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string(),
            framework,
            framework_bin: j
                .get("framework_bin")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string(),
            autostart,
            env,
            im_config: j.get("im_config").map(ImConfig::from_json).unwrap_or_default(),
            user_xinputrc: j
                .get("user_xinputrc")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string(),
            user_xinputrc_existed: j
                .get("user_xinputrc_existed")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
            fcitx5_profile_existed: j
                .get("fcitx5_profile_existed")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
            classicui_conf_existed: j
                .get("classicui_conf_existed")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
        })
    }
    pub fn from_json_text(text: &str) -> Result<Self, String> {
        let j = json_parse(text)?;
        Self::from_json(&j)
    }
    pub fn load(path: &Path) -> Result<Self, String> {
        let text = fs::read_to_string(path)
            .map_err(|e| format!("读取用户快照 {} 失败: {e}", path.display()))?;
        Self::from_json_text(&text)
            .map_err(|e| format!("用户快照 {} 无效（可运行 rstype-config env redetect 重新探测）: {e}", path.display()))
    }
}

// ---------------------------------------------------------------------------
// 系统基准探测
// ---------------------------------------------------------------------------

fn root_path(root: &Path, abs: &str) -> PathBuf {
    if root == Path::new("/") {
        PathBuf::from(abs)
    } else {
        root.join(abs.trim_start_matches('/'))
    }
}

fn parse_desktop_exec(text: &str) -> (String, bool, String) {
    let mut exec = String::new();
    let mut name = String::new();
    let mut hidden = false;
    let mut in_entry = false;
    let mut saw_entry = false;
    for line in text.lines() {
        let t = line.trim();
        if t.starts_with('[') && t.ends_with(']') {
            in_entry = t == "[Desktop Entry]";
            if in_entry {
                saw_entry = true;
            }
            continue;
        }
        if !in_entry || t.is_empty() || t.starts_with('#') {
            continue;
        }
        if let Some((k, v)) = t.split_once('=') {
            let key = k.trim();
            let val = v.trim();
            match key {
                "Exec" => exec = val.to_string(),
                "Name" if name.is_empty() => name = val.to_string(),
                "Hidden" | "X-GNOME-Autostart-enabled" => {
                    if key == "Hidden" && val.eq_ignore_ascii_case("true") {
                        hidden = true;
                    }
                    if key == "X-GNOME-Autostart-enabled" && val.eq_ignore_ascii_case("false") {
                        hidden = true;
                    }
                }
                _ => {}
            }
        }
    }
    if !saw_entry {
        // 容忍没有 [Desktop Entry] 头的简易文件
        for line in text.lines() {
            if let Some((k, v)) = line.trim().split_once('=') {
                match k.trim() {
                    "Exec" => exec = v.trim().to_string(),
                    "Hidden" if v.trim().eq_ignore_ascii_case("true") => hidden = true,
                    _ => {}
                }
            }
        }
    }
    (exec, hidden, name)
}

fn is_relevant_autostart(name: &str, exec: &str, display_name: &str) -> bool {
    if name.starts_with("rstype-") || name == "rstype-fcitx5.desktop" {
        return false;
    }
    let hay = format!("{name} {exec} {display_name}").to_lowercase();
    hay.contains("fcitx")
        || hay.contains("ibus")
        || hay.contains("im-launch")
        || hay.contains("输入法")
        || hay.contains("input method")
}

/// 扫描指定 sysroot 下的系统输入法自启动项（排除 RsType 自身桌面项）。
fn scan_system_autostart(root: &Path) -> Vec<AutostartEntry> {
    let dir = root_path(root, "/etc/xdg/autostart");
    let mut out = Vec::new();
    let Ok(entries) = fs::read_dir(&dir) else {
        return out;
    };
    let mut paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    paths.sort();
    for path in paths {
        if path.extension().and_then(|s| s.to_str()) != Some("desktop") {
            continue;
        }
        let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        let Ok(text) = fs::read_to_string(&path) else {
            continue;
        };
        let (exec, hidden, display_name) = parse_desktop_exec(&text);
        if !is_relevant_autostart(name, &exec, &display_name) {
            continue;
        }
        out.push(AutostartEntry {
            name: name.to_string(),
            scope: "system".into(),
            path: format!("/etc/xdg/autostart/{name}"),
            exec,
            hidden,
        });
    }
    out
}

fn parse_shell_assignments(text: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for line in text.lines() {
        let t = line.trim();
        if t.is_empty() || t.starts_with('#') {
            continue;
        }
        let t = t.strip_prefix("export ").unwrap_or(t).trim();
        let Some((k, v)) = t.split_once('=') else {
            continue;
        };
        let key = k.trim();
        if !key.chars().all(|c| c.is_ascii_uppercase() || c == '_' || c.is_ascii_digit()) {
            continue;
        }
        let mut val = v.trim().trim_end_matches(';').trim().to_string();
        if (val.starts_with('"') && val.ends_with('"') && val.len() >= 2)
            || (val.starts_with('\'') && val.ends_with('\'') && val.len() >= 2)
        {
            val = val[1..val.len() - 1].to_string();
        }
        // 跳过含 shell 展开/引用的动态赋值
        if val.contains("$(") || val.contains('`') || val.contains("${") || val.starts_with('/') {
            // 路径型值（如 XIM_PROGRAM）仍保留给调用方按需使用；这里只收环境变量
        }
        map.insert(key.to_string(), val);
    }
    map
}

fn extract_key_from_im_config(text: &str, key: &str) -> String {
    let pat = format!("{key}=");
    for line in text.lines() {
        let t = line.trim();
        if t.starts_with('#') {
            continue;
        }
        if let Some(pos) = t.find(&pat) {
            let rest = t[pos + pat.len()..].trim();
            let mut val = rest
                .split([';', ' ', '\t', '#'])
                .next()
                .unwrap_or("")
                .trim()
                .trim_matches(|c| c == '"' || c == '\'')
                .to_string();
            if val.contains('$') {
                val.clear();
            }
            if !val.is_empty() {
                return val;
            }
        }
    }
    String::new()
}

/// 在给定 sysroot 下探测系统原输入法基准（供 postinst 与单测使用，不读用户配置）。
pub fn capture_baseline_at(root: &Path, ignore_self_fcitx5: bool) -> Baseline {
    let autostart = scan_system_autostart(root);
    let xinput_path = root_path(root, "/etc/X11/xinit/xinput.d/zh_CN");
    let xinput_text = fs::read_to_string(&xinput_path).ok();
    let xinput_target = fs::read_link(&xinput_path)
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_default();
    let xinput_map = xinput_text
        .as_deref()
        .map(parse_shell_assignments)
        .unwrap_or_default();

    let default_conf = fs::read_to_string(root_path(root, "/etc/default/im-config")).unwrap_or_default();
    let im_config = ImConfig {
        default_mode: extract_key_from_im_config(&default_conf, "IM_CONFIG_DEFAULT_MODE"),
        preferred_rule: extract_key_from_im_config(&default_conf, "IM_CONFIG_PREFERRED_RULE"),
        xinput_zh_cn: "/etc/X11/xinit/xinput.d/zh_CN".to_string(),
        xinput_target: xinput_target.clone(),
    };

    let has_bin = |abs: &str| -> bool {
        let p = root_path(root, abs);
        p.is_file()
    };
    let fcitx4_bin = if has_bin("/usr/bin/fcitx-autostart") {
        "/usr/bin/fcitx-autostart"
    } else if has_bin("/usr/bin/fcitx") {
        "/usr/bin/fcitx"
    } else {
        ""
    };
    let fcitx5_bin = if has_bin("/usr/local/bin/fcitx5") {
        "/usr/local/bin/fcitx5"
    } else if has_bin("/usr/bin/fcitx5") && !ignore_self_fcitx5 {
        "/usr/bin/fcitx5"
    } else {
        ""
    };
    let ibus_bin = if has_bin("/usr/bin/ibus-daemon") {
        "/usr/bin/ibus-daemon"
    } else {
        ""
    };

    let lower_exec = |e: &AutostartEntry| e.exec.to_lowercase();
    let is_fcitx5_desktop = |e: &AutostartEntry| {
        lower_exec(e).contains("fcitx5") && !e.hidden
    };
    let is_fcitx4_desktop = |e: &AutostartEntry| {
        let ex = lower_exec(e);
        !e.hidden
            && !ex.contains("fcitx5")
            && (ex.contains("fcitx-autostart")
                || ex.split_whitespace().any(|w| w.ends_with("/fcitx") || w == "fcitx"))
    };
    let is_ibus_desktop = |e: &AutostartEntry| {
        let ex = lower_exec(e);
        !e.hidden && (ex.contains("ibus") || e.name.to_lowercase().contains("ibus"))
    };
    let has_im_launch = autostart
        .iter()
        .any(|e| e.name == "im-launch.desktop" && !e.hidden);

    let xinput_hint = if let Some(text) = &xinput_text {
        let low = text.to_lowercase();
        if low.contains("fcitx5") {
            Some("fcitx5")
        } else if low.contains("fcitx") || xinput_target.to_lowercase().contains("fcitx") {
            Some("fcitx4")
        } else if low.contains("ibus") {
            Some("ibus")
        } else {
            None
        }
    } else {
        None
    };

    let framework = if autostart.iter().any(is_fcitx4_desktop) {
        "fcitx4"
    } else if autostart.iter().any(is_fcitx5_desktop) {
        "fcitx5"
    } else if autostart.iter().any(is_ibus_desktop) {
        "ibus"
    } else if has_im_launch && !ibus_bin.is_empty() {
        "ibus"
    } else if let Some(h) = xinput_hint {
        h
    } else if !fcitx4_bin.is_empty() {
        "fcitx4"
    } else if !ibus_bin.is_empty() {
        "ibus"
    } else if !fcitx5_bin.is_empty() {
        "fcitx5"
    } else {
        "none"
    };

    let framework_bin = match framework {
        "fcitx4" => fcitx4_bin.to_string(),
        "fcitx5" => fcitx5_bin.to_string(),
        "ibus" => ibus_bin.to_string(),
        _ => String::new(),
    };

    let mut env = BTreeMap::new();
    for &k in IM_ENV_KEYS {
        env.insert(k.to_string(), String::new());
    }
    let defaults: &[(&str, &str)] = match framework {
        "fcitx4" => &[
            ("GTK_IM_MODULE", "fcitx"),
            ("QT_IM_MODULE", "fcitx"),
            ("XMODIFIERS", "@im=fcitx"),
        ],
        "fcitx5" => &[
            ("GTK_IM_MODULE", "fcitx5"),
            ("QT_IM_MODULE", "fcitx5"),
            ("XMODIFIERS", "@im=fcitx"),
        ],
        "ibus" => &[
            ("GTK_IM_MODULE", "ibus"),
            ("QT_IM_MODULE", "ibus"),
            ("XMODIFIERS", "@im=ibus"),
        ],
        _ => &[],
    };
    for (k, v) in defaults {
        env.insert((*k).to_string(), (*v).to_string());
    }
    for &k in IM_ENV_KEYS {
        if let Some(v) = xinput_map.get(k) {
            if !v.is_empty() && !v.contains('$') {
                env.insert(k.to_string(), v.clone());
            }
        }
    }

    Baseline {
        version: 1,
        framework: framework.to_string(),
        framework_bin,
        autostart,
        env,
        im_config,
        captured_at: unix_now(),
    }
}

/// 探测当前系统基准（支持 `RSTYPE_ENV_SYSROOT` 测试钩子与 postinst 的
/// `RSTYPE_ENV_IGNORE_SELF_FCITX5=1`，避免把 RsType 自带的 `/usr/bin/fcitx5` 当成原框架）。
pub fn capture_baseline() -> Baseline {
    let root = std::env::var_os("RSTYPE_ENV_SYSROOT")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"));
    let ignore_self = std::env::var("RSTYPE_ENV_IGNORE_SELF_FCITX5")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false);
    capture_baseline_at(&root, ignore_self)
}

// ---------------------------------------------------------------------------
// 用户快照
// ---------------------------------------------------------------------------

fn scan_user_autostart() -> Vec<AutostartEntry> {
    let dir = autostart_dir();
    let mut out = Vec::new();
    let Ok(entries) = fs::read_dir(&dir) else {
        return out;
    };
    let mut paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    paths.sort();
    for path in paths {
        if path.extension().and_then(|s| s.to_str()) != Some("desktop") {
            continue;
        }
        let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if RSTYPE_AUTOSTART_NAMES.contains(&name) {
            continue;
        }
        let Ok(text) = fs::read_to_string(&path) else {
            continue;
        };
        if text.contains(MANAGED_MARKER) {
            continue;
        }
        let (exec, hidden, display_name) = parse_desktop_exec(&text);
        if !is_relevant_autostart(name, &exec, &display_name) {
            continue;
        }
        out.push(AutostartEntry {
            name: name.to_string(),
            scope: "user".into(),
            path: path.to_string_lossy().to_string(),
            exec,
            hidden,
        });
    }
    out
}

fn copy_if_exists(src: &Path, dst: &Path) -> io::Result<bool> {
    if !src.is_file() {
        return Ok(false);
    }
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::copy(src, dst)?;
    Ok(true)
}

fn user_fcitx5_profile_path() -> PathBuf {
    paths::fcitx5_config_dir().join("profile")
}

fn user_classicui_conf_path() -> PathBuf {
    paths::classicui_conf_path()
}

/// 用系统基准 + 当前用户配置生成快照（不覆盖已存在的快照）。
pub fn ensure_snapshot() -> Result<Snapshot, String> {
    let path = env_snapshot_path();
    if path.exists() {
        let snap = Snapshot::load(&path)?;
        // 确保权限保持 0600（外部工具可能改动）
        let _ = set_mode_0600(&path);
        return Ok(snap);
    }
    let baseline_path = env_baseline_path();
    let (baseline, found, err) = if baseline_path.exists() {
        match Baseline::load(&baseline_path) {
            Ok(b) => (Some(b), true, String::new()),
            Err(e) => (None, false, e),
        }
    } else {
        (None, false, String::new())
    };

    let mut autostart: Vec<AutostartEntry> = baseline
        .as_ref()
        .map(|b| b.autostart.clone())
        .unwrap_or_default();
    let user_entries = scan_user_autostart();
    autostart.extend(user_entries);

    let mut env = baseline
        .as_ref()
        .map(|b| b.env.clone())
        .unwrap_or_else(|| {
            let mut m = BTreeMap::new();
            for &k in IM_ENV_KEYS {
                m.insert(k.to_string(), String::new());
            }
            m
        });
    let xinputrc = home_dir().join(".xinputrc");
    let xinputrc_existed = xinputrc.is_file();
    if let Ok(text) = fs::read_to_string(&xinputrc) {
        let parsed = parse_shell_assignments(&text);
        for &k in IM_ENV_KEYS {
            if let Some(v) = parsed.get(k) {
                if !v.is_empty() {
                    env.insert(k.to_string(), v.clone());
                }
            }
        }
    }

    // 备份用户原有 fcitx5 / xinputrc 配置（若存在），切回系统框架时可原样恢复
    let backup = backup_dir();
    let profile = user_fcitx5_profile_path();
    let classic = user_classicui_conf_path();
    if profile.is_file() && !backup.join("fcitx5-profile").exists() {
        let _ = copy_if_exists(&profile, &backup.join("fcitx5-profile"));
    }
    if classic.is_file() && !backup.join("classicui.conf").exists() {
        let _ = copy_if_exists(&classic, &backup.join("classicui.conf"));
    }
    if xinputrc.is_file() && !backup.join("xinputrc").exists() {
        if let Ok(text) = fs::read_to_string(&xinputrc) {
            if !managed_xinputrc(&text) {
                let _ = copy_if_exists(&xinputrc, &backup.join("xinputrc"));
            }
        }
    }

    let now = unix_now();
    let snap = Snapshot {
        version: 1,
        created_at: now,
        updated_at: now,
        baseline_path: baseline_path.to_string_lossy().to_string(),
        baseline_found: found,
        baseline_error: err,
        framework: baseline
            .as_ref()
            .map(|b| b.framework.clone())
            .unwrap_or_else(|| "unknown".to_string()),
        framework_bin: baseline
            .as_ref()
            .map(|b| b.framework_bin.clone())
            .unwrap_or_default(),
        autostart,
        env,
        im_config: baseline
            .as_ref()
            .map(|b| b.im_config.clone())
            .unwrap_or_default(),
        user_xinputrc: xinputrc.to_string_lossy().to_string(),
        user_xinputrc_existed: xinputrc_existed,
        fcitx5_profile_existed: profile.is_file(),
        classicui_conf_existed: classic.is_file(),
    };
    write_private(&path, &snap.to_json_text())?;
    Ok(snap)
}

/// 重新探测快照：重建快照并保留当前模式，随后按当前模式重新应用配置。
pub fn redetect_snapshot() -> Result<(Snapshot, ApplyReport), String> {
    let mode = read_mode();
    let path = env_snapshot_path();
    if path.exists() {
        let _ = fs::remove_file(&path);
    }
    // 重新探测时不覆盖原有 fcitx5 备份（若已存在）
    let snap = ensure_snapshot()?;
    // 清掉旧的环境文件/overrides 后按当前模式重新应用
    let report = apply_mode(&mode, true)?;
    Ok((snap, report))
}

// ---------------------------------------------------------------------------
// 模式、环境变量文件与自启动 override
// ---------------------------------------------------------------------------

pub fn read_mode() -> String {
    match fs::read_to_string(env_mode_path()) {
        Ok(t) => {
            let v = t.trim().to_ascii_lowercase();
            if v == MODE_SYSTEM {
                MODE_SYSTEM.to_string()
            } else {
                MODE_RSTYPE.to_string()
            }
        }
        Err(_) => MODE_RSTYPE.to_string(),
    }
}

pub fn mode_display(mode: &str) -> &'static str {
    if mode == MODE_SYSTEM {
        "系统输入法（system）"
    } else {
        "RsType 接管输入法（rstype）"
    }
}

fn write_private(path: &Path, content: &str) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("创建目录 {} 失败: {e}", parent.display()))?;
    }
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, content).map_err(|e| format!("写入 {} 失败: {e}", tmp.display()))?;
    let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
    fs::rename(&tmp, path).map_err(|e| format!("保存 {} 失败: {e}", path.display()))?;
    let _ = set_mode_0600(path);
    Ok(())
}

fn set_mode_0600(path: &Path) -> io::Result<()> {
    if path.exists() {
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

pub fn set_mode(mode: &str) -> Result<(), String> {
    let m = if mode == MODE_SYSTEM { MODE_SYSTEM } else { MODE_RSTYPE };
    let path = env_mode_path();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("创建目录 {} 失败: {e}", parent.display()))?;
    }
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, format!("{m}\n")).map_err(|e| format!("写入 {} 失败: {e}", tmp.display()))?;
    fs::rename(&tmp, &path).map_err(|e| format!("保存 {} 失败: {e}", path.display()))?;
    Ok(())
}

fn valid_desktop_name(name: &str) -> bool {
    !name.is_empty()
        && !name.contains('/')
        && !name.contains("..")
        && name.ends_with(".desktop")
}

fn is_managed_override(text: &str) -> bool {
    text.contains(MANAGED_MARKER)
}

fn autostart_backup_path(name: &str) -> PathBuf {
    backup_dir().join("autostart").join(name)
}

fn disable_autostart_entry(name: &str) -> Result<(), String> {
    if !valid_desktop_name(name) {
        return Ok(());
    }
    let dir = autostart_dir();
    fs::create_dir_all(&dir).map_err(|e| format!("创建 {} 失败: {e}", dir.display()))?;
    let path = dir.join(name);
    let bak = autostart_backup_path(name);
    if path.is_file() && !bak.is_file() {
        if let Ok(text) = fs::read_to_string(&path) {
            if !is_managed_override(&text) {
                copy_if_exists(&path, &bak)
                    .map_err(|e| format!("备份 {} 失败: {e}", path.display()))?;
            }
        }
    }
    let content = format!(
        "[Desktop Entry]\nType=Application\nName=RsType Autostart Override\nComment=Managed by rstype-config env (Hidden=true disables autostart)\nHidden=true\nX-GNOME-Autostart-enabled=false\n{MANAGED_MARKER}\n"
    );
    fs::write(&path, content).map_err(|e| format!("写入 {} 失败: {e}", path.display()))
}

fn restore_autostart_entry(name: &str) -> Result<(), String> {
    if !valid_desktop_name(name) {
        return Ok(());
    }
    let path = autostart_dir().join(name);
    let bak = autostart_backup_path(name);
    if bak.is_file() {
        if path.exists() {
            fs::remove_file(&path).ok();
        }
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("创建 {} 失败: {e}", parent.display()))?;
        }
        fs::copy(&bak, &path).map_err(|e| format!("恢复 {} 失败: {e}", path.display()))?;
        let _ = fs::remove_file(&bak);
    } else if path.is_file() {
        if let Ok(text) = fs::read_to_string(&path) {
            if is_managed_override(&text) {
                fs::remove_file(&path).map_err(|e| format!("移除 {} 失败: {e}", path.display()))?;
            }
        }
    }
    Ok(())
}

fn rstype_autostart_names() -> Vec<String> {
    let mut names: Vec<String> = RSTYPE_AUTOSTART_NAMES.iter().map(|s| s.to_string()).collect();
    let sys_dir = root_path(
        &std::env::var_os("RSTYPE_ENV_SYSROOT")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/")),
        "/etc/xdg/autostart",
    );
    if let Ok(entries) = fs::read_dir(sys_dir) {
        for p in entries.flatten().map(|e| e.path()) {
            if let Some(name) = p.file_name().and_then(|s| s.to_str()) {
                if name.starts_with("rstype-") && name.ends_with(".desktop") {
                    names.push(name.to_string());
                }
            }
        }
    }
    names.sort();
    names.dedup();
    names
}

fn original_autostart_names(snap: &Snapshot) -> Vec<String> {
    let mut names: Vec<String> = snap
        .autostart
        .iter()
        .filter(|e| !e.hidden && !e.name.starts_with("rstype-"))
        .map(|e| e.name.clone())
        .collect();
    names.sort();
    names.dedup();
    names
}

fn rstype_env() -> BTreeMap<String, String> {
    let mut m = BTreeMap::new();
    for &k in IM_ENV_KEYS {
        m.insert(k.to_string(), String::new());
    }
    for (k, v) in [
        ("GTK_IM_MODULE", "fcitx"),
        ("QT_IM_MODULE", "fcitx"),
        ("XMODIFIERS", "@im=fcitx"),
        ("SDL_IM_MODULE", "fcitx"),
    ] {
        m.insert(k.to_string(), v.to_string());
    }
    m
}

fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

fn render_env_snippet(mode: &str, framework: &str, env: &BTreeMap<String, String>) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "# Generated by `rstype-config env` (mode={mode}, original framework={framework}).\n"
    ));
    out.push_str("# 仅包含输入法环境变量，不含输入内容；注销重登或重开应用后生效。\n");
    for &k in IM_ENV_KEYS {
        let v = env.get(k).map(|s| s.as_str()).unwrap_or("");
        if !v.is_empty() {
            out.push_str(&format!("export {k}={}\n", sh_quote(v)));
        } else {
            out.push_str(&format!("# {k}: (未设置)\n"));
        }
    }
    out
}

fn managed_xinputrc(text: &str) -> bool {
    text.contains("Managed by rstype-config env") || text.contains("Managed by RsType env switch")
}

fn write_xinputrc(mode: &str, snap: &Snapshot, prev_mode: &str) -> Result<(), String> {
    let path = home_dir().join(".xinputrc");
    let bak = backup_dir().join("xinputrc");
    let existing = fs::read_to_string(&path).ok();
    let existing_unmanaged = existing.as_deref().map(|t| !managed_xinputrc(t)).unwrap_or(false);
    if mode == MODE_SYSTEM {
        if bak.is_file() {
            // 原用户 `~/.xinputrc` 存在：按快照原样恢复（备份保留用于后续循环/审计）
            if path.exists() {
                let _ = fs::remove_file(&path);
            }
            fs::copy(&bak, &path).map_err(|e| format!("恢复 {} 失败: {e}", path.display()))?;
            return Ok(());
        }
        if existing_unmanaged {
            copy_if_exists(&path, &bak).map_err(|e| format!("备份 {} 失败: {e}", path.display()))?;
            return Ok(());
        }
        let env = snap.env.clone();
        let content = render_env_snippet(MODE_SYSTEM, &snap.framework, &env)
            .replace("# Generated by `rstype-config env`", "# Managed by rstype-config env");
        write_0644(&path, &content)
    } else {
        // 从系统模式切回 RsType：先保存用户在系统模式下可能修改过的 `.xinputrc`
        if prev_mode == MODE_SYSTEM && existing_unmanaged {
            copy_if_exists(&path, &bak).map_err(|e| format!("备份 {} 失败: {e}", path.display()))?;
        } else if existing_unmanaged && !bak.is_file() {
            copy_if_exists(&path, &bak).map_err(|e| format!("备份 {} 失败: {e}", path.display()))?;
        }
        let env = rstype_env();
        let content = render_env_snippet(MODE_RSTYPE, &snap.framework, &env)
            .replace("# Generated by `rstype-config env`", "# Managed by rstype-config env");
        write_0644(&path, &content)
    }
}

fn write_env_active(mode: &str, snap: &Snapshot) -> Result<(), String> {
    let path = paths::config_dir().join("env-active.sh");
    let env = if mode == MODE_SYSTEM { snap.env.clone() } else { rstype_env() };
    write_0644(&path, &render_env_snippet(mode, &snap.framework, &env))
}

fn write_0644(path: &Path, content: &str) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("创建目录 {} 失败: {e}", parent.display()))?;
    }
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, content).map_err(|e| format!("写入 {} 失败: {e}", tmp.display()))?;
    let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o644));
    fs::rename(&tmp, path).map_err(|e| format!("保存 {} 失败: {e}", path.display()))?;
    Ok(())
}

fn backup_user_fcitx5_config(snap: &Snapshot, mode: &str, prev_mode: &str) -> Result<(), String> {
    let backup = backup_dir();
    let profile = user_fcitx5_profile_path();
    let classic = user_classicui_conf_path();
    if mode == MODE_SYSTEM {
        let bprof = backup.join("fcitx5-profile");
        if bprof.is_file() {
            if let Some(parent) = profile.parent() {
                fs::create_dir_all(parent).map_err(|e| format!("创建 {} 失败: {e}", parent.display()))?;
            }
            fs::copy(&bprof, &profile).map_err(|e| format!("恢复 fcitx5 profile 失败: {e}"))?;
        }
        let bclassic = backup.join("classicui.conf");
        if bclassic.is_file() {
            if let Some(parent) = classic.parent() {
                fs::create_dir_all(parent).map_err(|e| format!("创建 {} 失败: {e}", parent.display()))?;
            }
            fs::copy(&bclassic, &classic).map_err(|e| format!("恢复 classicui.conf 失败: {e}"))?;
        }
    } else if prev_mode == MODE_SYSTEM {
        // 从系统模式切回前备份系统模式下最新用户配置，供下次切回原样恢复
        if profile.is_file() {
            let _ = copy_if_exists(&profile, &backup.join("fcitx5-profile"));
        }
        if classic.is_file() {
            let _ = copy_if_exists(&classic, &backup.join("classicui.conf"));
        }
    }
    let _ = snap;
    Ok(())
}

// ---------------------------------------------------------------------------
// 运行时进程控制（无图形会话时全部跳过）
// ---------------------------------------------------------------------------

pub fn has_graphics_session() -> bool {
    if std::env::var("RSTYPE_ENV_FORCE_NO_SESSION")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false)
    {
        return false;
    }
    if std::env::var("RSTYPE_ENV_FORCE_SESSION")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false)
    {
        return true;
    }
    let disp = std::env::var("DISPLAY").unwrap_or_default();
    let way = std::env::var("WAYLAND_DISPLAY").unwrap_or_default();
    !disp.trim().is_empty() || !way.trim().is_empty()
}

fn find_in_path(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        let cand = dir.join(name);
        if cand.is_file() {
            return Some(cand);
        }
    }
    None
}

fn resolve_service_bin(env_key: &str, name: &str) -> Option<PathBuf> {
    if let Some(p) = std::env::var_os(env_key).filter(|v| !v.is_empty()) {
        let p = PathBuf::from(p);
        if p.is_file() {
            return Some(p);
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let p = dir.join(name);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    for p in [
        PathBuf::from("/usr/bin").join(name),
        home_dir().join(".local/bin").join(name),
        PathBuf::from("/usr/local/bin").join(name),
    ] {
        if p.is_file() {
            return Some(p);
        }
    }
    find_in_path(name)
}

fn resolve_clipboardd() -> Option<PathBuf> {
    resolve_service_bin("RSTYPE_CLIPBOARDD_BIN", "rstype-clipboardd")
}

fn resolve_inputd() -> Option<PathBuf> {
    resolve_service_bin("RSTYPE_INPUTD_BIN", "rstype-inputd")
}

fn resolve_session_start() -> Option<PathBuf> {
    resolve_service_bin("RSTYPE_SESSION_START", "rstype-session-start")
        .or_else(|| {
            for p in [
                PathBuf::from("/usr/libexec/rstype/rstype-session-start"),
                home_dir().join(".local/bin/rstype-session-start"),
            ] {
                if p.is_file() {
                    return Some(p);
                }
            }
            None
        })
        .or_else(|| {
            let p = home_dir().join(".local/bin/rstype-fcitx5");
            if p.is_file() {
                Some(p)
            } else {
                None
            }
        })
}

fn run_cmd_quiet(program: &Path, args: &[&str]) -> bool {
    Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

fn pkill_exact(proc_name: &str) {
    let _ = Command::new("pkill")
        .args(["-x", proc_name])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

fn pkill_full(pattern: &str) {
    let _ = Command::new("pkill")
        .args(["-f", pattern])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

fn spawn_detached(program: &Path, args: &[&str]) -> bool {
    Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .is_ok()
}

pub fn stop_rs_type_services() -> Vec<String> {
    let mut actions = Vec::new();
    if let Some(bin) = resolve_clipboardd() {
        let _ = run_cmd_quiet(&bin, &["stop"]);
        actions.push("停止 rstype-clipboardd".to_string());
    }
    pkill_full("rstype-clipboardd serve");
    pkill_exact("rstype-inputd");
    pkill_exact("fcitx5");
    actions.push("停止内置 fcitx5 / rstype-inputd".to_string());
    actions
}

pub fn ensure_rs_type_services() -> Vec<String> {
    let mut actions = Vec::new();
    if read_mode() == MODE_SYSTEM {
        return actions;
    }
    if let Some(bin) = resolve_clipboardd() {
        if spawn_detached(&bin, &["serve"]) {
            actions.push("确保 rstype-clipboardd 运行".to_string());
        }
    }
    let inputd_running = Command::new("pgrep")
        .args(["-x", "rstype-inputd"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if !inputd_running {
        if let Some(bin) = resolve_inputd() {
            if spawn_detached(&bin, &["serve"]) {
                actions.push("确保 rstype-inputd 运行".to_string());
            }
        }
    }
    actions
}

/// 解析基准里记录的框架启动命令：生产环境（无 sysroot）为系统绝对路径；
/// 测试可通过 `RSTYPE_ENV_SYSROOT` 指向模拟系统树，避免误执行宿主真实输入法进程。
fn resolve_framework_bin(bin: &str) -> Option<PathBuf> {
    let bin = bin.trim();
    if bin.is_empty() {
        return None;
    }
    let sysroot = std::env::var_os("RSTYPE_ENV_SYSROOT")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"));
    if bin.starts_with('/') {
        let p = root_path(&sysroot, bin);
        if p.is_file() {
            return Some(p);
        }
        return None;
    }
    find_in_path(bin)
}

fn start_original_framework(snap: &Snapshot, actions: &mut Vec<String>, warnings: &mut Vec<String>) {
    let bin = snap.framework_bin.trim();
    let custom_bin = |fallback: &str| -> Option<PathBuf> {
        resolve_framework_bin(bin).or_else(|| find_in_path(fallback))
    };
    match snap.framework.as_str() {
        "fcitx4" => {
            if let Some(p) = custom_bin("fcitx-autostart") {
                let ok = if p.file_name().and_then(|s| s.to_str()) == Some("fcitx-autostart")
                    || bin.ends_with("fcitx-autostart")
                {
                    run_cmd_quiet(&p, &[])
                } else {
                    run_cmd_quiet(&p, &["-d"])
                };
                if ok {
                    actions.push("已拉起原 fcitx4（fcitx-autostart）".to_string());
                } else {
                    warnings.push("拉起原 fcitx4 失败，请注销重登或手动启动 fcitx".to_string());
                }
            } else if let Some(p) = find_in_path("fcitx") {
                if run_cmd_quiet(&p, &["-d"]) {
                    actions.push("已拉起原 fcitx4（fcitx -d）".to_string());
                } else {
                    warnings.push("拉起原 fcitx4 失败，请注销重登或手动启动 fcitx".to_string());
                }
            } else {
                warnings.push("未找到 fcitx/fcitx-autostart，请注销重登恢复系统输入法".to_string());
            }
        }
        "ibus" => {
            if let Some(p) = custom_bin("ibus-daemon") {
                if run_cmd_quiet(&p, &["-drx"]) {
                    actions.push("已拉起原 ibus（ibus-daemon -drx）".to_string());
                } else {
                    warnings.push("拉起原 ibus 失败，请注销重登或手动启动 ibus-daemon".to_string());
                }
            } else {
                warnings.push("未找到 ibus-daemon，请注销重登恢复系统输入法".to_string());
            }
        }
        "fcitx5" => {
            if let Some(p) = custom_bin("fcitx5") {
                if run_cmd_quiet(&p, &["-r", "-d"]) {
                    actions.push("已拉起原系统 fcitx5".to_string());
                } else {
                    warnings.push("拉起原系统 fcitx5 失败，请注销重登或手动启动".to_string());
                }
            } else {
                warnings.push("未找到原系统 fcitx5，请注销重登恢复系统输入法".to_string());
            }
        }
        "none" => {
            actions.push("原环境无输入法框架，无需拉起进程；已恢复环境变量与自启动配置".into());
        }
        other => {
            warnings.push(format!(
                "原输入法框架为 {other}，无法自动拉起；已停用 RsType 并恢复配置，请注销重登"
            ));
        }
    }
}

fn kill_other_frameworks() {
    pkill_exact("fcitx");
    pkill_exact("ibus-daemon");
    pkill_exact("fcitx5");
}

// ---------------------------------------------------------------------------
// 应用切换
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct ApplyReport {
    pub mode: String,
    pub framework: String,
    pub session: bool,
    pub actions: Vec<String>,
    pub warnings: Vec<String>,
}

fn apply_autostart(snap: &Snapshot, mode: &str) -> Result<(), String> {
    let rstype_names = rstype_autostart_names();
    let orig_names = original_autostart_names(snap);
    if mode == MODE_SYSTEM {
        for name in &rstype_names {
            disable_autostart_entry(name)?;
        }
        for name in &orig_names {
            restore_autostart_entry(name)?;
        }
    } else {
        for name in &orig_names {
            disable_autostart_entry(name)?;
        }
        for name in &rstype_names {
            restore_autostart_entry(name)?;
        }
    }
    Ok(())
}

/// 按指定模式应用用户级配置/自启动/环境变量与运行时切换。
pub fn apply_mode(mode: &str, _skip_autostart_cleanup: bool) -> Result<ApplyReport, String> {
    let prev_mode = read_mode();
    let snap = ensure_snapshot()?;
    let mode = if mode == MODE_SYSTEM { MODE_SYSTEM } else { MODE_RSTYPE };
    set_mode(mode)?;
    apply_autostart(&snap, mode)?;
    write_env_active(mode, &snap)?;
    write_xinputrc(mode, &snap, &prev_mode)?;
    backup_user_fcitx5_config(&snap, mode, &prev_mode)?;

    let session = has_graphics_session();
    let mut report = ApplyReport {
        mode: mode.to_string(),
        framework: snap.framework.clone(),
        session,
        actions: Vec::new(),
        warnings: Vec::new(),
    };
    if !session {
        report
            .actions
            .push("未检测到图形会话（DISPLAY/WAYLAND_DISPLAY 均未设置）：仅更新自启动与环境配置".into());
        return Ok(report);
    }
    if mode == MODE_SYSTEM {
        report.actions.extend(stop_rs_type_services());
        start_original_framework(&snap, &mut report.actions, &mut report.warnings);
    } else {
        // 切回 RsType：不先结束旧输入法进程，由会话启动器预热内置 fcitx5 并通过
        // D-Bus 名称队列原子交接，已打开的应用无需重启即可继续输入。
        if let Some(bin) = resolve_session_start() {
            if run_cmd_quiet(&bin, &[]) {
                report.actions.push(format!(
                    "已启动 RsType 会话启动器（{}，预热并原子交接输入法）",
                    bin.display()
                ));
            } else {
                report.warnings.push(format!(
                    "启动 RsType 会话启动器失败（{}），请注销重登或手动运行",
                    bin.display()
                ));
            }
        } else {
            kill_other_frameworks();
            report.actions.push("已停止原输入法框架进程".into());
            report
                .warnings
                .push("未找到 rstype-session-start，请注销重登或手动启动 RsType".into());
        }
        report.actions.extend(ensure_rs_type_services());
    }
    Ok(report)
}

/// 状态汇总（供 CLI 与设置窗口使用）。
#[derive(Clone, Debug)]
pub struct EnvStatus {
    pub mode: String,
    pub mode_file: String,
    pub snapshot_file: String,
    pub snapshot_exists: bool,
    pub snapshot_permissions: String,
    pub baseline_path: String,
    pub baseline_found: bool,
    pub snapshot: Option<Snapshot>,
    pub snapshot_error: String,
    pub rstype_autostart_disabled: Vec<String>,
    pub original_autostart_disabled: Vec<String>,
    pub xinputrc: String,
    pub xinputrc_managed: bool,
    pub env_active: String,
}

fn octal_mode(path: &Path) -> String {
    fs::metadata(path)
        .map(|m| format!("{:04o}", m.permissions().mode() & 0o777))
        .unwrap_or_default()
}

pub fn status() -> EnvStatus {
    let mode = read_mode();
    let mode_file = env_mode_path();
    let snapshot_file = env_snapshot_path();
    let mut snapshot = None;
    let mut snapshot_error = String::new();
    if snapshot_file.exists() {
        match Snapshot::load(&snapshot_file) {
            Ok(s) => snapshot = Some(s),
            Err(e) => snapshot_error = e,
        }
    }
    let snap_ref = snapshot.as_ref();
    let mut rstype_disabled = Vec::new();
    let mut orig_disabled = Vec::new();
    for &name in RSTYPE_AUTOSTART_NAMES {
        let p = autostart_dir().join(name);
        if let Ok(text) = fs::read_to_string(&p) {
            if is_managed_override(&text) {
                rstype_disabled.push(name.to_string());
            }
        }
    }
    if let Some(s) = snap_ref {
        for e in &s.autostart {
            let p = autostart_dir().join(&e.name);
            if let Ok(text) = fs::read_to_string(&p) {
                if is_managed_override(&text) {
                    orig_disabled.push(e.name.clone());
                }
            }
        }
    }
    let xr = home_dir().join(".xinputrc");
    let xinputrc_managed = fs::read_to_string(&xr).map(|t| managed_xinputrc(&t)).unwrap_or(false);
    EnvStatus {
        mode,
        mode_file: mode_file.to_string_lossy().to_string(),
        snapshot_file: snapshot_file.to_string_lossy().to_string(),
        snapshot_exists: snapshot_file.exists(),
        snapshot_permissions: octal_mode(&snapshot_file),
        baseline_path: env_baseline_path().to_string_lossy().to_string(),
        baseline_found: snapshot.as_ref().map(|s| s.baseline_found).unwrap_or(false),
        snapshot,
        snapshot_error,
        rstype_autostart_disabled: rstype_disabled,
        original_autostart_disabled: orig_disabled,
        xinputrc: xr.to_string_lossy().to_string(),
        xinputrc_managed,
        env_active: paths::config_dir().join("env-active.sh").to_string_lossy().to_string(),
    }
}

impl EnvStatus {
    pub fn to_json_text(&self) -> String {
        let snapshot_json = match &self.snapshot {
            Some(s) => s.to_json(),
            None => Json::Null,
        };
        let obj = Json::Obj(vec![
            ("mode".into(), Json::str(&self.mode)),
            ("mode_display".into(), Json::str(mode_display(&self.mode))),
            ("mode_file".into(), Json::str(&self.mode_file)),
            ("snapshot_file".into(), Json::str(&self.snapshot_file)),
            ("snapshot_exists".into(), Json::Bool(self.snapshot_exists)),
            (
                "snapshot_permissions".into(),
                Json::str(&self.snapshot_permissions),
            ),
            ("baseline_path".into(), Json::str(&self.baseline_path)),
            ("baseline_found".into(), Json::Bool(self.baseline_found)),
            ("snapshot_error".into(), Json::str(&self.snapshot_error)),
            (
                "framework".into(),
                Json::str(
                    self.snapshot
                        .as_ref()
                        .map(|s| s.framework.as_str())
                        .unwrap_or("unknown"),
                ),
            ),
            (
                "rstype_autostart_disabled".into(),
                Json::Arr(self.rstype_autostart_disabled.iter().map(|s| Json::str(s)).collect()),
            ),
            (
                "original_autostart_disabled".into(),
                Json::Arr(self.original_autostart_disabled.iter().map(|s| Json::str(s)).collect()),
            ),
            ("xinputrc".into(), Json::str(&self.xinputrc)),
            ("xinputrc_managed".into(), Json::Bool(self.xinputrc_managed)),
            ("env_active".into(), Json::str(&self.env_active)),
            ("snapshot".into(), snapshot_json),
        ]);
        obj.to_pretty()
    }
}

/// 生成人类可读状态文本。
pub fn render_status(st: &EnvStatus) -> String {
    let mut out = String::new();
    out.push_str("输入法环境切换（仅当前用户；不调用 pkexec，不改系统配置）\n");
    out.push_str(&format!("  当前模式: {}\n", mode_display(&st.mode)));
    out.push_str(&format!("  模式文件: {}\n", st.mode_file));
    if st.snapshot_exists {
        out.push_str(&format!(
            "  用户快照: {}（权限 {}，仅配置与路径，不含输入内容）\n",
            st.snapshot_file, st.snapshot_permissions
        ));
    } else {
        out.push_str(&format!("  用户快照: {}（尚未生成）\n", st.snapshot_file));
    }
    out.push_str(&format!(
        "  系统基准: {}（{}）\n",
        st.baseline_path,
        if st.baseline_found { "已加载" } else { "缺失或无效" }
    ));
    if !st.snapshot_error.is_empty() {
        out.push_str(&format!("  快照错误: {}\n", st.snapshot_error));
    }
    if let Some(s) = &st.snapshot {
        out.push_str(&format!(
            "  原输入法框架: {}{}\n",
            s.framework,
            if s.framework_bin.is_empty() {
                String::new()
            } else {
                format!("（启动命令 {}）", s.framework_bin)
            }
        ));
        if !s.baseline_found && !s.baseline_error.is_empty() {
            out.push_str(&format!("  基准问题: {}\n", s.baseline_error));
        }
        let sys: Vec<&AutostartEntry> = s.autostart.iter().filter(|e| e.scope == "system").collect();
        let usr: Vec<&AutostartEntry> = s.autostart.iter().filter(|e| e.scope == "user").collect();
        out.push_str(&format!(
            "  原自启动项: 系统 {} 项，用户 {} 项（快照记录路径与 Exec，便于人工审计）\n",
            sys.len(),
            usr.len()
        ));
        for e in &s.autostart {
            out.push_str(&format!(
                "    [{}] {}{} — {}\n",
                e.scope,
                e.name,
                if e.hidden { "（已隐藏）" } else { "" },
                e.exec
            ));
        }
        let env_pairs: Vec<String> = IM_ENV_KEYS
            .iter()
            .map(|k| {
                let v = s.env.get(*k).map(|x| x.as_str()).unwrap_or("");
                format!("{k}={}", if v.is_empty() { "(未设置)" } else { v })
            })
            .collect();
        out.push_str(&format!("  原环境变量: {}\n", env_pairs.join(" ")));
        out.push_str(&format!(
            "  im-config: 默认模式={}，首选规则={}，xinput(zh_CN)={}\n",
            if s.im_config.default_mode.is_empty() { "(未读取)" } else { &s.im_config.default_mode },
            if s.im_config.preferred_rule.is_empty() { "(未读取)" } else { &s.im_config.preferred_rule },
            if s.im_config.xinput_zh_cn.is_empty() { "(无)" } else { &s.im_config.xinput_zh_cn }
        ));
    }
    out.push_str(&format!(
        "  RsType 自启动覆盖: {}\n",
        if st.rstype_autostart_disabled.is_empty() {
            "无（RsType 自启动启用）".to_string()
        } else {
            format!("已停用 {}", st.rstype_autostart_disabled.join(", "))
        }
    ));
    out.push_str(&format!(
        "  原框架自启动覆盖: {}\n",
        if st.original_autostart_disabled.is_empty() {
            "无".to_string()
        } else {
            format!("已停用 {}", st.original_autostart_disabled.join(", "))
        }
    ));
    out.push_str(&format!(
        "  环境文件: {}（`~/.xinputrc` {}）\n",
        st.env_active,
        if st.xinputrc_managed { "由 RsType 管理" } else { "保留原样/未管理" }
    ));
    out.push_str("提示: 切换后请重开应用或注销重新登录，跨框架环境切换才会彻底生效。\n");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp_dir(tag: &str) -> PathBuf {
        let mut p = std::env::temp_dir();
        p.push(format!("rstype-env-test-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn mini_json_roundtrip_and_escape() {
        let j = Json::Obj(vec![
            ("mode".into(), Json::str("rstype")),
            ("n".into(), Json::int(42)),
            ("ok".into(), Json::Bool(true)),
            (
                "arr".into(),
                Json::Arr(vec![Json::str("a\"b\\c\n中文"), Json::Null]),
            ),
        ]);
        let text = j.to_pretty();
        let back = json_parse(&text).unwrap();
        assert_eq!(back, j);
        assert_eq!(back.get("n").and_then(|v| v.as_u64()), Some(42));
        assert!(json_parse("{bad}").is_err());
    }

    #[test]
    fn baseline_detects_four_framework_fixtures() {
        // fcitx4：系统自启动 fcitx-autostart + xinput fcitx
        let root = tmp_dir("fcitx4");
        fs::create_dir_all(root.join("etc/xdg/autostart")).unwrap();
        fs::create_dir_all(root.join("etc/X11/xinit/xinput.d")).unwrap();
        fs::create_dir_all(root.join("usr/bin")).unwrap();
        fs::write(
            root.join("etc/xdg/autostart/fcitx-autostart.desktop"),
            "[Desktop Entry]\nExec=fcitx-autostart\nName=Fcitx\n",
        )
        .unwrap();
        fs::write(
            root.join("etc/X11/xinit/xinput.d/zh_CN"),
            "XIM=fcitx\nGTK_IM_MODULE=fcitx\nQT_IM_MODULE=fcitx\n",
        )
        .unwrap();
        fs::write(root.join("usr/bin/fcitx-autostart"), "#!/bin/sh\n").unwrap();
        let b = capture_baseline_at(&root, true);
        assert_eq!(b.framework, "fcitx4");
        assert_eq!(b.framework_bin, "/usr/bin/fcitx-autostart");
        assert_eq!(b.env.get("GTK_IM_MODULE").map(String::as_str), Some("fcitx"));
        assert_eq!(b.env.get("XMODIFIERS").map(String::as_str), Some("@im=fcitx"));
        assert_eq!(b.autostart.len(), 1);
        assert_eq!(b.autostart[0].path, "/etc/xdg/autostart/fcitx-autostart.desktop");
        // 序列化/解析往返
        let round = Baseline::from_json_text(&b.to_json_text()).unwrap();
        assert_eq!(round.framework, b.framework);
        assert_eq!(round.env, b.env);
        assert_eq!(round.autostart, b.autostart);
        let _ = fs::remove_dir_all(&root);

        // 系统 fcitx5
        let root = tmp_dir("fcitx5");
        fs::create_dir_all(root.join("etc/xdg/autostart")).unwrap();
        fs::create_dir_all(root.join("usr/bin")).unwrap();
        fs::write(
            root.join("etc/xdg/autostart/org.fcitx.Fcitx5.desktop"),
            "[Desktop Entry]\nExec=fcitx5 -d\nName=Fcitx 5\n",
        )
        .unwrap();
        fs::create_dir_all(root.join("etc/X11/xinit/xinput.d")).unwrap();
        fs::write(
            root.join("etc/X11/xinit/xinput.d/zh_CN"),
            "XIM_PROGRAM=/usr/bin/fcitx5\nGTK_IM_MODULE=fcitx5\nQT_IM_MODULE=fcitx5\n",
        )
        .unwrap();
        fs::write(root.join("usr/bin/fcitx5"), "#!/bin/sh\n").unwrap();
        let b = capture_baseline_at(&root, false);
        assert_eq!(b.framework, "fcitx5");
        assert_eq!(b.framework_bin, "/usr/bin/fcitx5");
        assert_eq!(b.env.get("QT_IM_MODULE").map(String::as_str), Some("fcitx5"));
        let _ = fs::remove_dir_all(&root);

        // ibus：im-launch + ibus-daemon（没有 fcitx 自启动）
        let root = tmp_dir("ibus");
        fs::create_dir_all(root.join("etc/xdg/autostart")).unwrap();
        fs::create_dir_all(root.join("usr/bin")).unwrap();
        fs::write(
            root.join("etc/xdg/autostart/im-launch.desktop"),
            "[Desktop Entry]\nName=im-launch\nExec=im-launch true\n",
        )
        .unwrap();
        fs::write(root.join("usr/bin/ibus-daemon"), "#!/bin/sh\n").unwrap();
        let b = capture_baseline_at(&root, true);
        assert_eq!(b.framework, "ibus");
        assert_eq!(b.framework_bin, "/usr/bin/ibus-daemon");
        assert_eq!(b.env.get("GTK_IM_MODULE").map(String::as_str), Some("ibus"));
        let _ = fs::remove_dir_all(&root);

        // 无框架
        let root = tmp_dir("none");
        let b = capture_baseline_at(&root, true);
        assert_eq!(b.framework, "none");
        assert!(b.framework_bin.is_empty());
        assert!(b.autostart.is_empty());
        assert!(b.env.values().all(|v| v.is_empty()));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn snapshot_and_env_snippet_are_auditable_config_only() {
        let snap = Snapshot {
            version: 1,
            created_at: 100,
            updated_at: 100,
            baseline_path: "/usr/share/rstype/env-baseline.json".into(),
            baseline_found: true,
            baseline_error: String::new(),
            framework: "fcitx4".into(),
            framework_bin: "/usr/bin/fcitx-autostart".into(),
            autostart: vec![AutostartEntry {
                name: "fcitx-autostart.desktop".into(),
                scope: "system".into(),
                path: "/etc/xdg/autostart/fcitx-autostart.desktop".into(),
                exec: "fcitx-autostart".into(),
                hidden: false,
            }],
            env: {
                let mut m = BTreeMap::new();
                for &k in IM_ENV_KEYS {
                    m.insert(k.to_string(), String::new());
                }
                m.insert("GTK_IM_MODULE".into(), "fcitx".into());
                m.insert("XMODIFIERS".into(), "@im=fcitx".into());
                m
            },
            im_config: ImConfig {
                default_mode: "auto".into(),
                preferred_rule: "zh_CN,fcitx".into(),
                xinput_zh_cn: "/etc/X11/xinit/xinput.d/zh_CN".into(),
                xinput_target: "fcitx".into(),
            },
            user_xinputrc: "/home/u/.xinputrc".into(),
            user_xinputrc_existed: false,
            fcitx5_profile_existed: false,
            classicui_conf_existed: false,
        };
        let text = snap.to_json_text();
        let parsed = Snapshot::from_json_text(&text).unwrap();
        assert_eq!(parsed, snap);
        // 仅配置/路径：字段名固定，不应出现文本/候选/按键序列等字段
        for forbidden in ["input_text", "candidate", "keystrokes", "app_name"] {
            assert!(!text.contains(forbidden), "unexpected field {forbidden}");
        }
        let snippet = render_env_snippet("system", "fcitx4", &snap.env);
        assert!(snippet.contains("export GTK_IM_MODULE='fcitx'"));
        assert!(snippet.contains("# SDL_IM_MODULE: (未设置)"));
        let rst = render_env_snippet("rstype", "fcitx4", &rstype_env());
        assert!(rst.contains("export XMODIFIERS='@im=fcitx'"));
        assert!(rst.contains("export SDL_IM_MODULE='fcitx'"));
        // 管理标记检测
        assert!(is_managed_override("[Desktop Entry]\nHidden=true\nX-RsType-Managed=true\n"));
        assert!(!is_managed_override("[Desktop Entry]\nHidden=true\n"));
        assert!(valid_desktop_name("fcitx-autostart.desktop"));
        assert!(!valid_desktop_name("../evil.desktop"));
    }

    #[test]
    fn env_keys_are_fixed_five_vars() {
        assert_eq!(
            IM_ENV_KEYS,
            &["GTK_IM_MODULE", "QT_IM_MODULE", "XMODIFIERS", "SDL_IM_MODULE", "INPUT_METHOD"]
        );
    }
}
