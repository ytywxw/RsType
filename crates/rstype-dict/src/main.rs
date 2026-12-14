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

use std::collections::{HashMap, HashSet};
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
/// 二元语法加成上限（避免语料稀疏造成的极端值）。
const BIGRAM_CAP: f64 = 3.0;
/// 保留的二元语法条数上限（按加成从高到低截断）。
const BIGRAM_MAX_KEEP: usize = 600_000;
/// 词库 unigram 的分母（与 rstype-core 的 LN_TOTAL = ln(1e8) 保持一致）。
const UNIGRAM_TOTAL: f64 = 1.0e8;

#[derive(Default, Debug)]
struct Stats {
    files_loaded: usize,
    lines: usize,
    cn_inserted: usize,
    cn_skipped_bad_code: usize,
    cn_skipped_no_tab: usize,
    en_inserted: usize,
    en_skipped: usize,
    corpus_chars: usize,
    bigram_tokens: usize,
    bigram_pairs: usize,
    bigram_kept: usize,
    bigram_eos: usize,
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
            eprintln!("用法:\n  rstype-dict build --rime-dir <rime-ice 目录> --out <lexicon.bin> [--corpus <语料.txt>] [--no-en] [--no-tencent]\n  rstype-dict check <lexicon.bin>");
            ExitCode::FAILURE
        }
    }
}

fn cmd_build(args: &[String]) -> Result<(), String> {
    let mut rime_dir: Option<PathBuf> = None;
    let mut out: Option<PathBuf> = None;
    let mut with_en = true;
    let mut with_tencent = true;
    let mut corpus: Option<PathBuf> = None;
    let mut min_bigram: u32 = 2;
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
            "--corpus" => {
                corpus = args.get(i + 1).map(PathBuf::from);
                i += 2;
            }
            "--min-bigram" => {
                min_bigram = args.get(i + 1).and_then(|x| x.parse().ok()).unwrap_or(2);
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
    build(&rime_dir, &out, with_en, with_tencent, corpus.as_deref(), min_bigram)
}

fn build(
    rime_dir: &Path,
    out: &Path,
    with_en: bool,
    with_tencent: bool,
    corpus: Option<&Path>,
    min_bigram: u32,
) -> Result<(), String> {
    let t0 = Instant::now();
    let mut builder = Builder::new();
    let mut stats = Stats::default();
    let mut weights: HashMap<String, u32> = HashMap::new();

    for rel in DEFAULT_CN_DICTS {
        if *rel == "cn_dicts/tencent.dict.yaml" && !with_tencent {
            continue;
        }
        let path = rime_dir.join(rel);
        if !path.exists() {
            eprintln!("跳过（不存在）: {}", path.display());
            continue;
        }
        load_cn_dict(&path, &mut builder, &mut stats, &mut weights)?;
    }
    if let Some(corpus_path) = corpus {
        let t_c = Instant::now();
        let bigrams = train_bigrams(corpus_path, &weights, min_bigram, &mut stats)?;
        builder.set_bigrams(bigrams);
        println!(
            "  语料 {}：汉字 {}，词 {}，句末 {}，词对 {}（保留 {}），耗时 {:.1}s",
            corpus_path.display(),
            stats.corpus_chars,
            stats.bigram_tokens,
            stats.bigram_eos,
            stats.bigram_pairs,
            stats.bigram_kept,
            t_c.elapsed().as_secs_f64()
        );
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
        "  词库节点 {}，词条 {}，英文 {}，二元语法 {}，blob {:.1} MB，文件 {:.1} MB",
        lex.node_count(),
        lex.entry_count(),
        lex.en_count(),
        lex.bigram_count(),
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

fn load_cn_dict(
    path: &Path,
    builder: &mut Builder,
    stats: &mut Stats,
    weights: &mut HashMap<String, u32>,
) -> Result<(), String> {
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
        // 记录文本 → 最大权重，供二元语法计算 P(unigram) 使用
        let w = weights.entry(word.to_string()).or_insert(0);
        if weight > *w {
            *w = weight;
        }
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

// ---------------------------------------------------------------------------
// 词二元语法训练（语料 → 词对加成）
// ---------------------------------------------------------------------------

fn is_han(c: char) -> bool {
    matches!(c as u32, 0x4e00..=0x9fff | 0x3400..=0x4dbf)
}

/// 用词库权重对一段纯汉字做 Viterbi 分词（最大化 sum ln(weight+1)）。
fn segment_han(run: &[char], weights: &HashMap<String, u32>, out: &mut Vec<String>) {
    let n = run.len();
    if n == 0 {
        return;
    }
    const MAX_LEN: usize = 8;
    let mut best = vec![f64::NEG_INFINITY; n + 1];
    let mut next = vec![0usize; n + 1];
    let mut buf = String::new();
    best[n] = 0.0;
    for i in (0..n).rev() {
        buf.clear();
        let max_j = (i + MAX_LEN).min(n);
        for j in i..max_j {
            buf.push(run[j]);
            let len = j + 1 - i;
            let w = if len == 1 {
                // 单字都可用（词库里有就用词库权重，没有也允许切分）
                weights.get(&buf).copied().unwrap_or(100) as f64
            } else {
                match weights.get(&buf) {
                    Some(&w) => w as f64,
                    None => continue,
                }
            };
            let cand = (w + 1.0).ln() + best[j + 1];
            if cand > best[i] {
                best[i] = cand;
                next[i] = j + 1;
            }
        }
        if best[i].is_finite() {
            continue;
        }
        // 兜底：单字
        best[i] = best[i + 1];
        next[i] = i + 1;
    }
    let mut i = 0;
    while i < n {
        let j = next[i].max(i + 1);
        out.push(run[i..j].iter().collect());
        i = j;
    }
}

fn train_bigrams(
    path: &Path,
    weights: &HashMap<String, u32>,
    min_count: u32,
    stats: &mut Stats,
) -> Result<Vec<(u64, f32)>, String> {
    let text = fs::read_to_string(path).map_err(|e| format!("读取语料 {} 失败: {e}", path.display()))?;

    let mut ids: HashMap<String, u32> = HashMap::new();
    let mut id_text: Vec<String> = vec![String::new()]; // 0 = EOS
    let mut counts: Vec<u32> = vec![0]; // 每个词的总出现次数
    let mut pair_counts: HashMap<u64, u32> = HashMap::new();
    let mut tokens: u64 = 0;

    let mut intern = |word: &str, ids: &mut HashMap<String, u32>, id_text: &mut Vec<String>| -> u32 {
        if let Some(&id) = ids.get(word) {
            return id;
        }
        let id = id_text.len() as u32;
        id_text.push(word.to_string());
        ids.insert(word.to_string(), id);
        id
    };

    let mut run: Vec<char> = Vec::new();
    let mut words: Vec<String> = Vec::new();
    let mut eos_events: u64 = 0;
    let flush = |run: &mut Vec<char>,
                 words: &mut Vec<String>,
                 counts: &mut Vec<u32>,
                 pair_counts: &mut HashMap<u64, u32>,
                 ids: &mut HashMap<String, u32>,
                 id_text: &mut Vec<String>,
                 tokens: &mut u64,
                 eos_events: &mut u64,
                 eos: bool| {
        if run.is_empty() {
            return;
        }
        words.clear();
        segment_han(run, weights, words);
        run.clear();
        let mut prev_id: u32 = 0;
        for w in words.iter() {
            let id = intern(w, ids, id_text);
            if counts.len() <= id as usize {
                counts.resize(id as usize + 1, 0);
            }
            counts[id as usize] += 1;
            *tokens += 1;
            if prev_id != 0 {
                *pair_counts.entry(((prev_id as u64) << 32) | id as u64).or_insert(0) += 1;
            }
            prev_id = id;
        }
        // 只有句末标点/换行才算句末（逗号、顿号等停顿不记 EOS，避免「公园，把…」污染句末统计）
        if eos && prev_id != 0 {
            *eos_events += 1;
            *pair_counts.entry(((prev_id as u64) << 32) | 0u64).or_insert(0) += 1;
        }
    };

    for ch in text.chars() {
        if is_han(ch) {
            run.push(ch);
            stats.corpus_chars += 1;
        } else {
            let eos = matches!(ch, '。' | '！' | '？' | '!' | '?' | '…' | '\n');
            flush(
                &mut run, &mut words, &mut counts, &mut pair_counts, &mut ids, &mut id_text,
                &mut tokens, &mut eos_events, eos,
            );
        }
    }
    flush(
        &mut run, &mut words, &mut counts, &mut pair_counts, &mut ids, &mut id_text,
        &mut tokens, &mut eos_events, true,
    );
    stats.bigram_tokens = tokens as usize;
    stats.bigram_pairs = pair_counts.len();
    // 句末概率由语料统计得到（句末事件数 / 总词数）
    let p_eos = (eos_events as f64 / tokens.max(1) as f64).clamp(0.005, 0.5);
    stats.bigram_eos = eos_events as usize;

    let mut out: Vec<(u64, f32)> = Vec::with_capacity(pair_counts.len());
    for (&key, &c) in pair_counts.iter() {
        if c < min_count {
            continue;
        }
        let a = (key >> 32) as usize;
        let b = (key & 0xffff_ffff) as usize;
        let ca = counts.get(a).copied().unwrap_or(0) as f64;
        if ca <= 0.0 {
            continue;
        }
        // 加 1 平滑的条件概率 P(b|a) = c / (C(a) + 1)
        let p_bi = c as f64 / (ca + 1.0);
        let pu = if b == 0 {
            p_eos
        } else {
            let w = weights.get(&id_text[b]).copied().unwrap_or(100) as f64;
            (w + 1.0) / UNIGRAM_TOTAL
        };
        let r = p_bi / pu;
        let mut bonus = (1.0 + r).ln();
        if !bonus.is_finite() || bonus < 0.0 {
            bonus = 0.0;
        }
        if bonus > BIGRAM_CAP {
            bonus = BIGRAM_CAP;
        }
        if bonus <= 1e-4 {
            continue;
        }
        out.push((
            rstype_core::lexicon::bigram_hash(&id_text[a], &id_text[b]),
            bonus as f32,
        ));
    }
    out.sort_unstable_by(|x, y| y.1.partial_cmp(&x.1).unwrap_or(std::cmp::Ordering::Equal));
    // 按加成从高到低截断
    out.truncate(BIGRAM_MAX_KEEP);
    out.sort_unstable_by_key(|x| x.0);
    stats.bigram_kept = out.len();
    Ok(out)
}

fn cmd_check(args: &[String]) -> Result<(), String> {
    let path = args.first().ok_or("缺少 lexicon.bin 路径")?;
    let t0 = Instant::now();
    let lex = Lexicon::load(Path::new(path)).map_err(|e| format!("加载 {path} 失败: {e}"))?;
    println!("加载成功: {path}");
    println!(
        "  节点 {}，词条 {}，英文 {}，二元语法 {}",
        lex.node_count(),
        lex.entry_count(),
        lex.en_count(),
        lex.bigram_count()
    );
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
    for (a, b) in [("公园", "吧"), ("公园", "把"), ("该", "上班"), ("盖", "上"), ("盖", "办"), ("是", "用"), ("使用", "什么")] {
        println!("  bigram({a},{b}) = {:.3}", lex.bigram_bonus(a, b));
    }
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
