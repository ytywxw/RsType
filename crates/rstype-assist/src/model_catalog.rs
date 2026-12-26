//! 内置模型目录/下载源清单（语音识别与本地翻译共用）。
//!
//! 清单为 JSON 文件（schema 1）：`{"schema":1,"models":[{...}]}`，每条模型记录：
//! `id`、`module`（`voice`/`translate`）、`name`（导入目录名）、`url`（http(s) tar 归档）、
//! `sha256`（64 位十六进制）、`size_bytes`（可选）、`license`、`description`（可选）、
//! `runtime`（可选，内置运行时描述符 `{"command","args"}`，见 `runtime` 模块）。
//!
//! 查找顺序：
//! 1. 环境变量 `RSTYPE_MODEL_CATALOG`（指定文件时独占使用，便于测试/发行版定制）；
//! 2. 用户配置 `~/.config/rstype/model-catalog.json`（覆盖/补充）；
//! 3. 系统清单 `/usr/share/rstype/model-catalog.json`（发行版/打包提供）；
//! 4. 编译内置默认清单（`data/model-catalog.json`，默认条目为空）。
//!
//! 清单只提供元数据；只有用户显式安装/下载时才联网，不静默下载。

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use crate::json::{self, Json};
use crate::model_store;
use crate::runtime::{RuntimeSpec, TRANSLATE_PLACEHOLDERS, VOICE_PLACEHOLDERS};

/// 内置默认清单（仓库 `data/model-catalog.json`，默认无条目；发行版/用户可提供正式清单）。
const BUILTIN_CATALOG: &str = include_str!("../../../data/model-catalog.json");

/// 模型清单条目。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CatalogEntry {
    pub id: String,
    /// `voice` 或 `translate`。
    pub module: String,
    pub name: String,
    pub url: String,
    pub sha256: String,
    pub size_bytes: u64,
    pub license: String,
    pub description: String,
    pub runtime: Option<RuntimeSpec>,
}

impl CatalogEntry {
    pub fn runtime_label(&self) -> String {
        self.runtime
            .as_ref()
            .map(|r| r.label())
            .unwrap_or_default()
    }
}

fn user_catalog_path() -> PathBuf {
    rstype_core::paths::config_dir().join("model-catalog.json")
}

fn system_catalog_path() -> PathBuf {
    PathBuf::from("/usr/share/rstype/model-catalog.json")
}

fn check_id(id: &str) -> Result<(), String> {
    let n = id.trim();
    if n.is_empty() || n.len() > 64 {
        return Err("清单条目 id 长度应为 1–64 个字符".to_string());
    }
    if !n
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    {
        return Err(format!("清单条目 id 含非法字符: {id}"));
    }
    Ok(())
}

fn parse_entry(v: &Json, source: &str) -> Result<CatalogEntry, String> {
    let obj = match v {
        Json::Obj(_) => v,
        _ => return Err(format!("{source}: 模型条目应为对象")),
    };
    let id = obj
        .get("id")
        .and_then(|x| x.as_str())
        .ok_or_else(|| format!("{source}: 模型条目缺少 id"))?
        .trim()
        .to_string();
    check_id(&id).map_err(|e| format!("{source}: {e}"))?;
    let module = obj
        .get("module")
        .and_then(|x| x.as_str())
        .ok_or_else(|| format!("{source}: 条目 {id} 缺少 module"))?
        .trim()
        .to_ascii_lowercase();
    if module != "voice" && module != "translate" {
        return Err(format!(
            "{source}: 条目 {id} 的 module 应为 voice 或 translate: {module}"
        ));
    }
    let name = obj
        .get("name")
        .and_then(|x| x.as_str())
        .ok_or_else(|| format!("{source}: 条目 {id} 缺少 name"))?
        .trim()
        .to_string();
    model_store::sanitize_model_name(&name)
        .map_err(|e| format!("{source}: 条目 {id} 的 name 无效: {e}"))?;
    let url = obj
        .get("url")
        .and_then(|x| x.as_str())
        .ok_or_else(|| format!("{source}: 条目 {id} 缺少 url"))?
        .trim()
        .to_string();
    model_store::valid_download_url(&url).map_err(|e| format!("{source}: 条目 {id}: {e}"))?;
    let sha_raw = obj
        .get("sha256")
        .and_then(|x| x.as_str())
        .ok_or_else(|| format!("{source}: 条目 {id} 缺少 sha256"))?;
    let sha256 =
        model_store::normalize_sha256(sha_raw).map_err(|e| format!("{source}: 条目 {id}: {e}"))?;
    let size_bytes = match obj.get("size_bytes") {
        None | Some(Json::Null) => 0u64,
        Some(Json::Num(n)) if *n >= 0.0 => *n as u64,
        Some(_) => return Err(format!("{source}: 条目 {id} 的 size_bytes 应为非负数字")),
    };
    let license = match obj.get("license").and_then(|x| x.as_str()) {
        Some(s) if !s.trim().is_empty() => s.trim().chars().take(200).collect::<String>(),
        _ => return Err(format!("{source}: 条目 {id} 缺少 license（许可说明）")),
    };
    let description = obj
        .get("description")
        .and_then(|x| x.as_str())
        .map(|s| s.trim().chars().take(500).collect::<String>())
        .unwrap_or_default();
    let runtime = match obj.get("runtime") {
        None | Some(Json::Null) => None,
        Some(rt) => {
            let allowed: &[&str] = if module == "voice" {
                VOICE_PLACEHOLDERS
            } else {
                TRANSLATE_PLACEHOLDERS
            };
            let spec = RuntimeSpec::parse(&rt_to_text(rt), allowed)
                .map_err(|e| format!("{source}: 条目 {id} 的 runtime 无效: {e}"))?;
            Some(spec)
        }
    };
    Ok(CatalogEntry {
        id,
        module,
        name,
        url,
        sha256,
        size_bytes,
        license,
        description,
        runtime,
    })
}

/// 把运行时对象重新序列化为文本交给 `RuntimeSpec::parse`（复用统一校验）。
fn rt_to_text(rt: &Json) -> String {
    match rt {
        Json::Obj(_) => {
            let mut out = String::from("{\"command\":");
            out.push_str(&json::escape_string(
                rt.get("command").and_then(|x| x.as_str()).unwrap_or(""),
            ));
            out.push_str(",\"args\":[");
            if let Some(arr) = rt.get("args").and_then(|x| x.as_array()) {
                for (i, a) in arr.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    out.push_str(&json::escape_string(a.as_str().unwrap_or("\u{0}")));
                }
            }
            out.push_str("]}");
            out
        }
        other => format!("{other:?}"),
    }
}

fn parse_document(text: &str, source: &str) -> Result<Vec<CatalogEntry>, String> {
    let root = json::parse(text).map_err(|e| format!("{source}: JSON 无法解析: {e}"))?;
    if !matches!(root, Json::Obj(_)) {
        return Err(format!("{source}: 清单应为 JSON 对象（含 models 数组）"));
    }
    let arr = root
        .get("models")
        .and_then(|v| v.as_array())
        .ok_or_else(|| format!("{source}: 清单缺少 models 数组"))?;
    let mut out = Vec::new();
    for item in arr {
        out.push(parse_entry(item, source)?);
    }
    Ok(out)
}

fn load_file(path: &Path) -> Result<Vec<CatalogEntry>, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("读取模型清单 {} 失败: {e}", path.display()))?;
    parse_document(&text, &path.display().to_string())
}

/// 加载全部清单条目（按 id 去重，先出现的来源优先）；`module` 为 `voice` 或 `translate`。
pub fn load(module: &str) -> Result<Vec<CatalogEntry>, String> {
    let mut all: Vec<CatalogEntry> = Vec::new();
    if let Some(p) = std::env::var_os("RSTYPE_MODEL_CATALOG").filter(|v| !v.is_empty()) {
        let path = PathBuf::from(p);
        if path.exists() {
            all.extend(load_file(&path)?);
        }
    } else {
        for path in [user_catalog_path(), system_catalog_path()] {
            if path.exists() {
                all.extend(load_file(&path)?);
            }
        }
        // 内置默认清单（默认无条目；仅当用户/系统都未提供同 id 时生效）
        if let Ok(entries) = parse_document(BUILTIN_CATALOG, "内置模型清单") {
            all.extend(entries);
        }
    }
    let mut seen: HashSet<(String, String)> = HashSet::new();
    let mut out = Vec::new();
    for e in all {
        if e.module != module {
            continue;
        }
        let key = (e.module.clone(), e.id.clone());
        if seen.insert(key) {
            out.push(e);
        }
    }
    Ok(out)
}

/// 按 id 查找指定模块的清单条目。
pub fn find(module: &str, id: &str) -> Result<CatalogEntry, String> {
    let entries = load(module)?;
    entries
        .into_iter()
        .find(|e| e.id == id.trim())
        .ok_or_else(|| format!("模型清单中未找到条目: {id}（模块 {module}）"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    fn tmp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "rstype-assist-cat-{tag}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_rt_script(dir: &Path, name: &str) -> String {
        let p = dir.join(name);
        fs::write(&p, "#!/bin/sh\nexit 0\n").unwrap();
        fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).unwrap();
        p.display().to_string()
    }

    #[test]
    fn catalog_parse_filter_dedupe_and_validate() {
        let dir = tmp_dir("parse");
        let cmd = write_rt_script(&dir, "rt.sh");
        let sha = "a".repeat(64);
        let json_text = format!(
            r#"{{"schema":1,"models":[
              {{"id":"v1","module":"voice","name":"vmodel","url":"https://example.test/v.tar.gz","sha256":"{sha}","size_bytes":123,"license":"MIT","description":"voice demo","runtime":{{"command":"{cmd}","args":["{{model_dir}}","{{wav}}"]}}}},
              {{"id":"t1","module":"translate","name":"tmodel","url":"https://example.test/t.tar.gz","sha256":"{sha}","license":"Apache-2.0"}},
              {{"id":"v1","module":"voice","name":"dup","url":"https://example.test/dup.tar.gz","sha256":"{sha}","license":"MIT"}}
            ]}}"#
        );
        let entries = parse_document(&json_text, "test").unwrap();
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0].runtime.as_ref().unwrap().command, cmd);
        // 环境变量清单（独占）与模块过滤、id 去重优先前者
        let cat = dir.join("catalog.json");
        fs::write(&cat, &json_text).unwrap();
        std::env::set_var("RSTYPE_MODEL_CATALOG", &cat);
        let voice = load("voice").unwrap();
        assert_eq!(voice.len(), 1);
        assert_eq!(voice[0].name, "vmodel");
        let trans = load("translate").unwrap();
        assert_eq!(trans.len(), 1);
        assert_eq!(trans[0].name, "tmodel");
        assert_eq!(find("translate", "t1").unwrap().name, "tmodel");
        assert!(find("voice", "t1").is_err());
        // 非法条目拒绝
        for bad in [
            r#"{"models":[{"id":"bad id","module":"voice","name":"m","url":"https://e.test/a","sha256":"@SHA@","license":"MIT"}]}"#.replace("@SHA@", &sha),
            r#"{"models":[{"id":"x","module":"nope","name":"m","url":"https://e.test/a","sha256":"@SHA@","license":"MIT"}]}"#.replace("@SHA@", &sha),
            r#"{"models":[{"id":"x","module":"voice","name":"../m","url":"https://e.test/a","sha256":"@SHA@","license":"MIT"}]}"#.replace("@SHA@", &sha),
            r#"{"models":[{"id":"x","module":"voice","name":"m","url":"ftp://e.test/a","sha256":"@SHA@","license":"MIT"}]}"#.replace("@SHA@", &sha),
            r#"{"models":[{"id":"x","module":"voice","name":"m","url":"https://e.test/a","sha256":"short","license":"MIT"}]}"#.to_string(),
            r#"{"models":[{"id":"x","module":"voice","name":"m","url":"https://e.test/a","sha256":"@SHA@","license":""}]}"#.replace("@SHA@", &sha),
            r#"{"models":[{"id":"x","module":"voice","name":"m","url":"https://e.test/a","sha256":"@SHA@","license":"MIT","runtime":{"command":"/no/such/rt","args":[]}}]}"#.replace("@SHA@", &sha),
            r#"{"models":[{"id":"x","module":"translate","name":"m","url":"https://e.test/a","sha256":"@SHA@","license":"MIT","runtime":{"command":"/bin/sh","args":["{wav}"]}}]}"#.replace("@SHA@", &sha),
        ] {
            assert!(parse_document(&bad, "bad").is_err(), "应拒绝: {bad}");
        }
        std::env::remove_var("RSTYPE_MODEL_CATALOG");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn builtin_catalog_is_valid_and_empty_by_default() {
        let entries = parse_document(BUILTIN_CATALOG, "builtin").unwrap();
        assert!(entries.is_empty(), "默认内置清单当前应为空");
    }
}
