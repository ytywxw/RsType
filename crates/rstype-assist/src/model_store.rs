//! 模型资产存储（语音 / 本地翻译共用）：离线导入（SHA256 清单）、校验、列表、删除、在线下载
//! （显式触发、断点续传、归档安全解压）。各模块通过 `ModelScope` 语义（root/标签/提示命令）
//! 调用，业务提示语由调用方传入；不联网除非显式调用下载。

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::service;

/// 模型目录名规范：1–64 字符，不允许路径分隔符、`.`/`..` 与控制字符。
pub fn sanitize_model_name(name: &str) -> Result<String, String> {
    let n = name.trim();
    if n.is_empty() || n.len() > 64 {
        return Err("模型名长度应为 1–64 个字符".to_string());
    }
    if n == "." || n == ".." || n.contains('/') || n.contains('\\') || n.chars().any(|c| c.is_control()) {
        return Err("模型名不能包含路径分隔符或控制字符".to_string());
    }
    Ok(n.to_string())
}

/// 用系统 `sha256sum` 在 `cwd` 下计算给定相对路径的校验清单；返回清单文本。
fn sha256_manifest(cwd: &Path, rels: &[String]) -> Result<String, String> {
    if rels.is_empty() {
        return Err("模型目录中没有可校验的文件".to_string());
    }
    let mut cmd = Command::new("sha256sum");
    cmd.current_dir(cwd).args(rels).stdin(Stdio::null());
    let out = cmd
        .output()
        .map_err(|e| format!("调用 sha256sum 失败（需要系统 coreutils）: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "sha256sum 校验失败: {}",
            String::from_utf8_lossy(&out.stderr).trim().chars().take(200).collect::<String>()
        ));
    }
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    if text.trim().is_empty() {
        return Err("sha256sum 未返回校验结果".to_string());
    }
    Ok(text)
}

fn collect_files(root: &Path, rel_prefix: &str, out: &mut Vec<String>) -> Result<(), String> {
    let rd = fs::read_dir(root).map_err(|e| format!("读取目录 {} 失败: {e}", root.display()))?;
    let mut names: Vec<PathBuf> = Vec::new();
    for e in rd {
        let e = e.map_err(|err| format!("读取目录项失败: {err}"))?;
        names.push(e.path());
    }
    names.sort();
    for p in names {
        let meta = fs::symlink_metadata(&p).map_err(|e| format!("读取 {} 失败: {e}", p.display()))?;
        if meta.file_type().is_symlink() {
            return Err(format!("模型目录不支持符号链接: {}", p.display()));
        }
        let name = p
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or_else(|| "模型文件名不是合法 UTF-8".to_string())?;
        let rel = if rel_prefix.is_empty() {
            name.to_string()
        } else {
            format!("{rel_prefix}/{name}")
        };
        if meta.is_dir() {
            collect_files(&p, &rel, out)?;
        } else if meta.is_file() {
            out.push(rel);
        }
    }
    Ok(())
}

/// 目录内至少包含一个普通文件（模型文件）。
pub fn model_dir_has_files(dir: &Path) -> bool {
    let Ok(rd) = fs::read_dir(dir) else { return false };
    for e in rd.flatten() {
        let p = e.path();
        match fs::symlink_metadata(&p) {
            Ok(m) if m.is_file() => return true,
            Ok(m) if m.is_dir() && model_dir_has_files(&p) => return true,
            _ => {}
        }
    }
    false
}

/// 离线导入本地模型目录到 `root/<name>`（复制文件并写入 SHA256 清单）。
/// 不联网；不覆盖已存在模型；不跟随符号链接；返回导入目录路径。
pub fn import_into(root: &Path, src: &Path, name: Option<&str>) -> Result<PathBuf, String> {
    let src_meta = fs::symlink_metadata(src)
        .map_err(|e| format!("读取模型来源 {} 失败: {e}", src.display()))?;
    if !src_meta.is_dir() {
        return Err(format!("模型来源应为目录: {}", src.display()));
    }
    if !model_dir_has_files(src) {
        return Err(format!("模型来源目录为空: {}", src.display()));
    }
    let default_name = src
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| "无法从目录名推断模型名，请用 --name 指定".to_string())?;
    let name = sanitize_model_name(name.unwrap_or(default_name))?;
    let dest = root.join(&name);
    if dest.exists() {
        return Err(format!(
            "模型已存在：{}（如需替换请先手动删除该目录后重新导入）",
            dest.display()
        ));
    }
    fs::create_dir_all(&root).map_err(|e| format!("创建模型目录 {} 失败: {e}", root.display()))?;
    let mut rels: Vec<String> = Vec::new();
    collect_files(src, "", &mut rels)?;
    if rels.is_empty() {
        return Err(format!("模型来源目录为空: {}", src.display()));
    }
    // 先复制到临时目录，写清单并校验通过后再改名，避免留下半成品模型。
    let tmp = root.join(format!(".{name}.importing-{}", std::process::id()));
    if tmp.exists() {
        fs::remove_dir_all(&tmp).ok();
    }
    let copy_res = (|| -> Result<(), String> {
        for rel in &rels {
            let from = src.join(rel);
            let to = tmp.join(rel);
            if let Some(parent) = to.parent() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("创建模型子目录失败: {e}"))?;
            }
            fs::copy(&from, &to).map_err(|e| format!("复制模型文件 {rel} 失败: {e}"))?;
        }
        let manifest = sha256_manifest(&tmp, &rels)?;
        fs::write(tmp.join("manifest.sha256"), manifest)
            .map_err(|e| format!("写入模型校验清单失败: {e}"))?;
        // 立即按清单复校一次，确保复制内容与来源哈希一致、落盘可读。
        let out = Command::new("sha256sum")
            .current_dir(&tmp)
            .args(["-c", "--status", "manifest.sha256"])
            .stdin(Stdio::null())
            .output()
            .map_err(|e| format!("调用 sha256sum 失败: {e}"))?;
        if !out.status.success() {
            return Err("模型导入后校验失败（文件复制不完整或损坏）".to_string());
        }
        fs::rename(&tmp, &dest).map_err(|e| format!("保存模型目录失败: {e}"))?;
        Ok(())
    })();
    if copy_res.is_err() {
        fs::remove_dir_all(&tmp).ok();
    }
    copy_res?;
    Ok(dest)
}

/// 校验 `root` 下已导入模型的 SHA256 清单；未导入/缺清单/校验不通过返回 Err。
pub fn verify_in(root: &Path, name: &str) -> Result<(), String> {
    let name = sanitize_model_name(name)?;
    let dir = root.join(&name);
    if !dir.is_dir() {
        return Err(format!("模型不存在: {}", dir.display()));
    }
    if !dir.join("manifest.sha256").is_file() {
        return Err(format!("模型缺少校验清单 manifest.sha256: {}", dir.display()));
    }
    let out = Command::new("sha256sum")
        .current_dir(&dir)
        .args(["-c", "--status", "manifest.sha256"])
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("调用 sha256sum 失败: {e}"))?;
    if !out.status.success() {
        return Err(format!("模型校验失败（文件被修改或损坏）: {}", dir.display()));
    }
    Ok(())
}

/// 已导入模型摘要（供 `voice models` / `translate-local models` 与设置页模型管理显示）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelSummary {
    pub name: String,
    pub path: String,
    pub size_bytes: u64,
    pub files: usize,
    pub manifest: bool,
    pub active: bool,
}

fn dir_size_and_files(root: &Path) -> (u64, usize) {
    let mut size = 0u64;
    let mut files = 0usize;
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(rd) = fs::read_dir(&dir) else { continue };
        for e in rd.flatten() {
            let p = e.path();
            let Ok(meta) = fs::symlink_metadata(&p) else { continue };
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                stack.push(p);
            } else if meta.is_file() {
                size = size.saturating_add(meta.len());
                files += 1;
            }
        }
    }
    (size, files)
}

/// 列出 `root` 下的模型（按名称排序；不跟随符号链接；跳过隐藏/临时目录）。
pub fn list_in(root: &Path, active: Option<&Path>) -> Result<Vec<ModelSummary>, String> {
    let rd = match fs::read_dir(root) {
        Ok(rd) => rd,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("读取模型根目录 {} 失败: {e}", root.display())),
    };
    let active_canon = active.map(|p| fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf()));
    let mut out = Vec::new();
    for entry in rd.flatten() {
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else { continue };
        if meta.file_type().is_symlink() || !meta.is_dir() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|s| s.to_str()) else { continue };
        // 跳过隐藏目录（含导入中的 `.名字.importing-*` 临时目录）与非法名字。
        if name.starts_with('.') || sanitize_model_name(name).is_err() {
            continue;
        }
        let (size_bytes, files) = dir_size_and_files(&path);
        let manifest = fs::symlink_metadata(path.join("manifest.sha256"))
            .map(|m| m.is_file() && !m.file_type().is_symlink())
            .unwrap_or(false);
        let canon = fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
        let active = active_canon
            .as_deref()
            .map_or(false, |a| a == canon || a.starts_with(&canon));
        out.push(ModelSummary {
            name: name.to_string(),
            path: path.display().to_string(),
            size_bytes,
            files,
            manifest,
            active,
        });
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(out)
}

/// 删除 `root` 下的模型目录（不可恢复）；正在被 `label` 配置使用或符号链接拒绝删除。
pub fn remove_in(
    root: &Path,
    name: &str,
    active: Option<&Path>,
    label: &str,
    clear_hint: &str,
) -> Result<PathBuf, String> {
    let name = sanitize_model_name(name)?;
    let dir = root.join(&name);
    let meta = match fs::symlink_metadata(&dir) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(format!("模型不存在: {name}"));
        }
        Err(e) => return Err(format!("读取模型目录 {} 失败: {e}", dir.display())),
    };
    if meta.file_type().is_symlink() {
        return Err(format!("拒绝删除符号链接模型目录: {}", dir.display()));
    }
    if !meta.is_dir() {
        return Err(format!("模型路径不是目录: {}", dir.display()));
    }
    if let Some(active) = active {
        let a = fs::canonicalize(active).unwrap_or_else(|_| active.to_path_buf());
        let d = fs::canonicalize(&dir).unwrap_or_else(|_| dir.clone());
        if a == d || a.starts_with(&d) {
            return Err(format!(
                "模型「{name}」正在被{label}配置使用：请先切换模型目录或清除{label}配置（{clear_hint}）后再删除"
            ));
        }
    }
    fs::remove_dir_all(&dir).map_err(|e| format!("删除模型目录 {} 失败: {e}", dir.display()))?;
    Ok(dir)
}

pub fn valid_download_url(url: &str) -> Result<(), String> {
    if url.is_empty() || url.len() > 2048 {
        return Err("模型下载地址不能为空且不超过 2048 个字符".to_string());
    }
    if url.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("模型下载地址不能包含空白或控制字符".to_string());
    }
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return Err("模型下载地址仅支持 http:// 或 https://".to_string());
    }
    Ok(())
}

pub fn normalize_sha256(s: &str) -> Result<String, String> {
    let h = s.trim().to_ascii_lowercase();
    if h.len() != 64 || !h.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("--sha256 需为 64 位十六进制 SHA256".to_string());
    }
    Ok(h)
}

pub fn curl_config_quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            _ => out.push(c),
        }
    }
    out.push('"');
    out
}

fn write_private_file(path: &Path, content: &str) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let mut f = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(path)
            .map_err(|e| format!("写入临时文件 {} 失败: {e}", path.display()))?;
        f.write_all(content.as_bytes())
            .map_err(|e| format!("写入临时文件 {} 失败: {e}", path.display()))?;
        f.sync_all().ok();
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
    }
    #[cfg(not(unix))]
    {
        fs::write(path, content)
            .map_err(|e| format!("写入临时文件 {} 失败: {e}", path.display()))?;
    }
    Ok(())
}

fn sha256_file(path: &Path) -> Result<String, String> {
    let out = Command::new("sha256sum")
        .arg(path)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("调用 sha256sum 失败（需要系统 coreutils）: {e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(format!(
            "计算文件 SHA256 失败: {}",
            err.trim().chars().take(160).collect::<String>()
        ));
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let hash = text.split_whitespace().next().unwrap_or("").to_ascii_lowercase();
    if hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("sha256sum 输出异常".to_string());
    }
    Ok(hash)
}

pub fn archive_entry_safe(name: &str) -> bool {
    if name.is_empty() || name.starts_with('/') || name.chars().any(|c| c.is_control()) {
        return false;
    }
    !name.split('/').any(|c| c == "..")
}

/// 在线下载结果。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DownloadResult {
    /// 导入后的模型目录。
    pub model: PathBuf,
    /// 归档字节数。
    pub bytes: u64,
    /// 是否从已有 `.part` 断点续传。
    pub resumed: bool,
}

/// 显式下载 tar 归档（.tar/.tar.gz/.tar.xz 等）并导入到 `root`。
/// 仅用户显式调用时联网；经系统 `curl` 下载（`RSTYPE_ASSIST_CURL` 可覆盖，仅测试/高级场景），
/// 未完成文件保存为 `<root>/.<name>.part` 并支持断点续传；必须提供预期 SHA256，
/// 校验通过后校验归档路径、安全解压、复用 `import_into` 生成清单并原子落盘；失败保留
/// `.part` 供续传（SHA256 不符或解压/导入失败会清理未完成/异常文件）。
pub fn download_into(
    root: &Path,
    url: &str,
    name: &str,
    expected_sha: &str,
    remove_hint: &str,
) -> Result<DownloadResult, String> {
    let url = url.trim();
    valid_download_url(url)?;
    let name = sanitize_model_name(name)?;
    let expected = normalize_sha256(expected_sha)?;
    let dest = root.join(&name);
    if dest.exists() {
        return Err(format!(
            "模型已存在：{}（如需替换请先 {remove_hint} {name}）",
            dest.display()
        ));
    }
    fs::create_dir_all(&root).map_err(|e| format!("创建模型目录 {} 失败: {e}", root.display()))?;
    let part = root.join(format!(".{name}.part"));
    let meta = root.join(format!(".{name}.part.meta"));
    let marker = format!("{url}\n{expected}\n");
    let resumed = part.is_file();
    if part.exists() {
        let pm = fs::symlink_metadata(&part)
            .map_err(|e| format!("读取未完成下载 {} 失败: {e}", part.display()))?;
        if pm.file_type().is_symlink() || !pm.is_file() {
            return Err(format!("未完成下载路径异常：{}", part.display()));
        }
        let old = fs::read_to_string(&meta).unwrap_or_default();
        if old != marker {
            return Err(format!(
                "存在未完成的下载 {}，但下载地址或校验值与本次不一致：请删除该文件及 {} 后重试，或使用相同地址与 --sha256 续传",
                part.display(),
                meta.display()
            ));
        }
    } else if meta.exists() {
        let _ = fs::remove_file(&meta);
    }
    if !part.exists() {
        write_private_file(&meta, &marker)?;
    }
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let cfg_path = root.join(format!(".{name}.curl-{}-{ts}.conf", std::process::id()));
    let cfg_text = format!(
        "url = {}\noutput = {}\nfail\nlocation\nshow-error\nretry = 3\nretry-delay = 1\nconnect-timeout = 20\ncontinue-at = \"-\"\n",
        curl_config_quote(url),
        curl_config_quote(&part.display().to_string())
    );
    write_private_file(&cfg_path, &cfg_text)?;
    let status = Command::new(service::curl_bin())
        .arg("--config")
        .arg(&cfg_path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::inherit())
        .status();
    let _ = fs::remove_file(&cfg_path);
    match status {
        Ok(st) if st.success() => {}
        Ok(st) => {
            // 已完整下载但再次续传可能被服务端以 416 拒绝：哈希已匹配则继续导入。
            let complete = part.is_file()
                && sha256_file(&part).ok().as_deref() == Some(expected.as_str());
            if !complete {
                return Err(format!(
                    "下载失败（curl 退出码 {:?}；未完成文件已保留，可用相同地址与 --sha256 重新执行断点续传）：{}",
                    st.code(),
                    part.display()
                ));
            }
        }
        Err(e) => {
            let _ = fs::remove_file(&meta);
            return Err(format!("启动 curl 失败（需系统已安装 curl）: {e}"));
        }
    }
    let actual = match sha256_file(&part) {
        Ok(a) => a,
        Err(e) => {
            let _ = fs::remove_file(&meta);
            return Err(format!("下载未产生可校验文件：{e}"));
        }
    };
    if actual != expected {
        let _ = fs::remove_file(&part);
        let _ = fs::remove_file(&meta);
        return Err(format!(
            "下载文件 SHA256 校验失败（期望 {expected}，实际 {actual}）；已删除未完成文件，请核对地址与校验值后重试"
        ));
    }
    let bytes = fs::metadata(&part).map(|m| m.len()).unwrap_or(0);
    let tmp = root.join(format!(".{name}.extract-{}-{ts}", std::process::id()));
    if tmp.exists() {
        let _ = fs::remove_dir_all(&tmp);
    }
    fs::create_dir_all(&tmp).map_err(|e| format!("创建解压目录失败: {e}"))?;
    let outcome = (|| -> Result<PathBuf, String> {
        let lst = Command::new("tar")
            .arg("-tf")
            .arg(&part)
            .stdin(Stdio::null())
            .output()
            .map_err(|e| format!("启动 tar 失败（需系统已安装 tar）: {e}"))?;
        if !lst.status.success() {
            let err = String::from_utf8_lossy(&lst.stderr);
            return Err(format!(
                "读取模型归档目录失败（需 tar 归档，如 .tar/.tar.gz/.tar.xz）: {}",
                err.trim().chars().take(200).collect::<String>()
            ));
        }
        let list = String::from_utf8_lossy(&lst.stdout);
        let mut entries = 0usize;
        for raw in list.lines() {
            let entry = raw.trim_end_matches('\r');
            if entry.is_empty() {
                continue;
            }
            entries += 1;
            if !archive_entry_safe(entry) {
                return Err(format!(
                    "模型归档包含不安全的路径（绝对路径或 ..）：{}",
                    entry.chars().take(120).collect::<String>()
                ));
            }
        }
        if entries == 0 {
            return Err("模型归档为空".to_string());
        }
        let ext = Command::new("tar")
            .args([
                "--no-same-owner",
                "--no-same-permissions",
                "--no-overwrite-dir",
                "--touch",
            ])
            .arg("-xf")
            .arg(&part)
            .arg("-C")
            .arg(&tmp)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .output()
            .map_err(|e| format!("启动 tar 失败: {e}"))?;
        if !ext.status.success() {
            let err = String::from_utf8_lossy(&ext.stderr);
            return Err(format!(
                "解压模型归档失败: {}",
                err.trim().chars().take(200).collect::<String>()
            ));
        }
        let mut top: Vec<PathBuf> = fs::read_dir(&tmp)
            .map_err(|e| format!("读取解压目录失败: {e}"))?
            .flatten()
            .map(|e| e.path())
            .collect();
        top.sort();
        let src_root = if top.len() == 1 {
            let single_dir = fs::symlink_metadata(&top[0])
                .map(|m| m.is_dir() && !m.file_type().is_symlink())
                .unwrap_or(false);
            if single_dir {
                top[0].clone()
            } else {
                tmp.clone()
            }
        } else {
            tmp.clone()
        };
        // 归档自带的同名清单会与重新生成的清单冲突：导入前移除（不跟随符号链接）。
        let _ = fs::remove_file(src_root.join("manifest.sha256"));
        import_into(root, &src_root, Some(&name))
    })();
    let _ = fs::remove_dir_all(&tmp);
    let _ = fs::remove_file(&part);
    let _ = fs::remove_file(&meta);
    let model = outcome?;
    Ok(DownloadResult { model, bytes, resumed })
}
