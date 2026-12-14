//! rstype-dict：把 rime-ice 词库转换为 RsType 的 `lexicon.bin` 快照。
//!
//! 用法：
//! ```text
//! rstype-dict build --rime-dir .cache/rime-ice --out data/lexicon.bin
//! rstype-dict check data/lexicon.bin
//! ```
//!
//! 仅使用标准库，不依赖 YAML 解析器：rime 词库正文就是 `词<TAB>拼音<TAB>权重` 的 TSV，
//! 解析 `...` 之后的每一行即可（这也是 rime 词库格式的稳定部分）。

use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Instant;

use rstype_core::lexicon::{Builder, Lexicon};
use rstype_core::syllable;

const DEFAULT_CN_DICTS: &[&str] = &[
    "cn_dicts/8105.dict.yaml",
    "cn_dicts/base.dict.yaml",
    "cn_dicts/ext.dict.yaml",
    "cn_dicts/tencent.dict.yaml",
    "cn_dicts/others.dict.yaml",
];
const DEFAULT_EN_DICTS: &[&str] = &["en_dicts/en.dict.yaml", "en_dicts/en_ext.dict.yaml"];
const DEFAULT_CN_WEIGHT: u32 = 100;
const DEFAULT_EN_WEIGHT: u32 = 1000;
/// 字表（8105）里的字频来自 25 亿字语料，量级与词库（base/ext）的词频不一致（约大一个数量级）。
/// 不缩放会让「中+个」这类二字拆分在打分时压过真正的词（如 zhongg 时「中国」输给「中个」）。
const CHAR_TABLE_SCALE: f64 = 0.1;

#[derive(Default, Debug)]
struct Stats {
    files_loaded: usize,
    lines: usize,
    cn_inserted: usize,
    cn_skipped_bad_code: usize,
    cn_skipped_no_tab: usize,
    en_inserted: usize,
    en_skipped: usize,
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(|s| s.as_str()) {
        Some("build") => match cmd_build(&args[1..]) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("rstype-dict: {e}");
                ExitCode::FAILURE
            }
        },
        Some("check") => match cmd_check(&args[1..]) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("rstype-dict: {e}");
                ExitCode::FAILURE
            }
        },
        _ => {
            eprintln!("用法:\n  rstype-dict build --rime-dir <rime-ice 目录> --out <lexicon.bin> [--no-en] [--no-tencent]\n  rstype-dict check <lexicon.bin>");
            ExitCode::FAILURE
        }
    }
}

fn cmd_build(args: &[String]) -> Result<(), String> {
    let mut rime_dir: Option<PathBuf> = None;
    let mut out: Option<PathBuf> = None;
    let mut with_en = true;
    let mut with_tencent = true;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--rime-dir" => {
                rime_dir = args.get(i + 1).map(PathBuf::from);
                i += 2;
            }
            "--out" => {
                out = args.get(i + 1).map(PathBuf::from);
                i += 2;
            }
            "--no-en" => {
                with_en = false;
                i += 1;
            }
            "--no-tencent" => {
                with_tencent = false;
                i += 1;
            }
            other => return Err(format!("未知参数: {other}")),
        }
    }
    let rime_dir = rime_dir.ok_or("缺少 --rime-dir")?;
    let out = out.ok_or("缺少 --out")?;
    build(&rime_dir, &out, with_en, with_tencent)
}

fn build(rime_dir: &Path, out: &Path, with_en: bool, with_tencent: bool) -> Result<(), String> {
    let t0 = Instant::now();
    let mut builder = Builder::new();
    let mut stats = Stats::default();

    for rel in DEFAULT_CN_DICTS {
        if *rel == "cn_dicts/tencent.dict.yaml" && !with_tencent {
            continue;
        }
        let path = rime_dir.join(rel);
        if !path.exists() {
            eprintln!("跳过（不存在）: {}", path.display());
            continue;
        }
        load_cn_dict(&path, &mut builder, &mut stats)?;
    }
    if with_en {
        for rel in DEFAULT_EN_DICTS {
            let path = rime_dir.join(rel);
            if !path.exists() {
                eprintln!("跳过（不存在）: {}", path.display());
                continue;
            }
            load_en_dict(&path, &mut builder, &mut stats)?;
        }
    }

    let lex = builder.finish();
    lex.save(out).map_err(|e| format!("写入 {} 失败: {e}", out.display()))?;
    let size = fs::metadata(out).map(|m| m.len()).unwrap_or(0);

    println!("词库构建完成: {}", out.display());
    println!(
        "  文件 {} 个，行 {}，中文词条 {}（编码非法跳过 {}），英文词条 {}",
        stats.files_loaded, stats.lines, stats.cn_inserted, stats.cn_skipped_bad_code, stats.en_inserted
    );
    println!(
        "  词库节点 {}，词条 {}，英文 {}，blob {:.1} MB，文件 {:.1} MB",
        lex.node_count(),
        lex.entry_count(),
        lex.en_count(),
        lex.blob_size() as f64 / 1_048_576.0,
        size as f64 / 1_048_576.0
    );
    println!("  耗时 {:.1}s", t0.elapsed().as_secs_f64());
    Ok(())
}

fn read_body(path: &Path) -> io::Result<String> {
    let text = fs::read_to_string(path)?;
    Ok(text)
}

fn load_cn_dict(path: &Path, builder: &mut Builder, stats: &mut Stats) -> Result<(), String> {
    let text = read_body(path).map_err(|e| format!("读取 {} 失败: {e}", path.display()))?;
    stats.files_loaded += 1;
    let scale = if path.to_string_lossy().contains("8105") { CHAR_TABLE_SCALE } else { 1.0 };
    let mut started = false;
    let mut inserted = 0usize;
    let mut bad = 0usize;
    for raw in text.lines() {
        let line = raw.trim_end_matches('\r');
        if !started {
            if line.trim() == "..." {
                started = true;
            }
            continue;
        }
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        stats.lines += 1;
        let parts: Vec<&str> = line.split('\t').collect();
        if parts.len() < 2 {
            stats.cn_skipped_no_tab += 1;
            continue;
        }
        let word = parts[0].trim();
        let code = parts[1].trim();
        if word.is_empty() || code.is_empty() {
            stats.cn_skipped_bad_code += 1;
            bad += 1;
            continue;
        }
        let weight = parts
            .get(2)
            .and_then(|w| w.trim().parse::<f64>().ok())
            .map(|w| (w.max(0.0) * scale).round().clamp(1.0, u32::MAX as f64) as u32)
            .unwrap_or(DEFAULT_CN_WEIGHT);
        let mut syllables: Vec<u16> = Vec::new();
        let mut ok = true;
        for tok in code.split_whitespace() {
            match syllable::id_of(tok) {
                Some(id) => syllables.push(id),
                None => {
                    ok = false;
                    break;
                }
            }
        }
        if !ok || syllables.is_empty() {
            stats.cn_skipped_bad_code += 1;
            bad += 1;
            continue;
        }
        builder.insert(word, &syllables, weight);
        inserted += 1;
    }
    stats.cn_inserted += inserted;
    println!(
        "  {} -> {} 条{}",
        path.display(),
        inserted,
        if bad > 0 { format!("（跳过非法编码 {bad} 条）") } else { String::new() }
    );
    Ok(())
}

fn load_en_dict(path: &Path, builder: &mut Builder, stats: &mut Stats) -> Result<(), String> {
    let text = read_body(path).map_err(|e| format!("读取 {} 失败: {e}", path.display()))?;
    stats.files_loaded += 1;
    let mut started = false;
    let mut inserted = 0usize;
    for raw in text.lines() {
        let line = raw.trim_end_matches('\r');
        if !started {
            if line.trim() == "..." {
                started = true;
            }
            continue;
        }
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        stats.lines += 1;
        let parts: Vec<&str> = line.split('\t').collect();
        let word = parts.first().map(|s| s.trim()).unwrap_or("");
        // 只收不含空白、可打印 ASCII 的写法
        if word.is_empty() || !word.is_ascii() || word.chars().any(|c| c.is_whitespace() || !c.is_ascii_graphic()) {
            stats.en_skipped += 1;
            continue;
        }
        let weight = parts
            .get(2)
            .and_then(|w| w.trim().parse::<f64>().ok())
            .map(|w| w.max(0.0).min(u32::MAX as f64) as u32)
            .unwrap_or(DEFAULT_EN_WEIGHT);
        builder.insert_en(word, weight);
        inserted += 1;
    }
    stats.en_inserted += inserted;
    println!("  {} -> {} 条英文", path.display(), inserted);
    Ok(())
}

fn cmd_check(args: &[String]) -> Result<(), String> {
    let path = args.first().ok_or("缺少 lexicon.bin 路径")?;
    let t0 = Instant::now();
    let lex = Lexicon::load(Path::new(path)).map_err(|e| format!("加载 {path} 失败: {e}"))?;
    println!("加载成功: {path}");
    println!("  节点 {}，词条 {}，英文 {}", lex.node_count(), lex.entry_count(), lex.en_count());
    println!("  耗时 {:.0} ms", t0.elapsed().as_secs_f64() * 1000.0);

    // 抽样自检
    let mut checks = 0;
    for raw in ["nihao", "zhongguo", "xiangquzijieshangban", "beijingdaxue"] {
        let ids = rstype_core::user::parse_pinyin_code(raw).ok_or_else(|| format!("内部错误: {raw}"))?;
        let words = lex.lookup_exact(&ids);
        println!("  {raw} -> {:?}", words.iter().take(3).collect::<Vec<_>>());
        checks += 1;
    }
    let _ = checks;
    let en = lex.en_exact("github");
    println!("  github -> {:?}", en.map(|w| (&w.text, w.weight)));
    // 音节表完整性
    let mut missing: HashSet<&str> = HashSet::new();
    for s in syllable::SYLLABLES {
        if syllable::id_of(s).is_none() {
            missing.insert(s);
        }
    }
    assert!(missing.is_empty());
    Ok(())
}
