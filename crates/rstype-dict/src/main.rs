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
/// 二元语法加成上限（避免语料稀疏造成的极端值；口语短句需要足够大的加成压过错误分词）。
const BIGRAM_CAP: f64 = 4.0;
/// 保留的二元语法条数上限（按加成从高到低截断）。
const BIGRAM_MAX_KEEP: usize = 4_000_000;
/// 二元语法置信度阻尼：出现 c 次的词对，加成乘以 c/(c+K)，抑制只出现一两次的偶然搭配。
const BIGRAM_CONF_K: f64 = 0.5;
/// 词库 unigram 的分母（与 rstype-core 的 LN_TOTAL = ln(1e8) 保持一致）。
const UNIGRAM_TOTAL: f64 = 1.0e8;
/// 词典先验在语料校准后的占比：语料没覆盖到的词仍保留一部分词典权重，避免专业词/冷僻字直接归零。
const DEFAULT_PRIOR_WEIGHT: f64 = 0.08;
/// 词典里没有的词（极少数语料单字）的默认先验权重。
const UNKNOWN_DICT_WEIGHT: u64 = 100;
/// 训练分词时对 3 字及以上词条的额外长度惩罚（每多 1 个字扣 4.5）。
///
/// rime-ice 里包含大量“输入法式”组合短语（在讨论 / 明天再 / 冲一下 / 这个功能 / 收到请回复），
/// 它们作为单 token 概率虽低，却因少切词在 unigram 乘积下占优，会把常用词的词频和跨词 bigram
/// 全部吞掉（例：语料里「在讨论」整词吞掉后，学不到「在→讨论」「明天→再」）。
/// 按多字长度扣分后，这类组合短语在统计时会被拆成词（解码时仍可按整词路径输出同样文本）。
const SEGMENT_LONG_TOKEN_PENALTY: f64 = 4.5;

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
            eprintln!("用法:\n  rstype-dict build --rime-dir <rime-ice 目录> --out <lexicon.bin> [--corpus <语料.txt>] [--tencent-dict <已注音 tencent.dict.yaml>] [--no-en] [--no-tencent]\n  rstype-dict check <lexicon.bin>");
            ExitCode::FAILURE
        }
    }
}

fn cmd_build(args: &[String]) -> Result<(), String> {
    let mut rime_dir: Option<PathBuf> = None;
    let mut out: Option<PathBuf> = None;
    let mut with_en = true;
    let mut with_tencent = true;
    let mut tencent_dict: Option<PathBuf> = None;
    let mut corpus: Option<PathBuf> = None;
    let mut min_bigram: u32 = 2;
    let mut prior: f64 = DEFAULT_PRIOR_WEIGHT;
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
            "--prior" => {
                prior = args
                    .get(i + 1)
                    .and_then(|x| x.parse::<f64>().ok())
                    .map(|v| v.clamp(0.0, 0.9))
                    .unwrap_or(DEFAULT_PRIOR_WEIGHT);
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
            "--tencent-dict" => {
                tencent_dict = args.get(i + 1).map(PathBuf::from);
                i += 2;
            }
            other => return Err(format!("未知参数: {other}")),
        }
    }
    let rime_dir = rime_dir.ok_or("缺少 --rime-dir")?;
    let out = out.ok_or("缺少 --out")?;
    build(&rime_dir, &out, with_en, with_tencent, tencent_dict.as_deref(), corpus.as_deref(), min_bigram, prior)
}

fn build(
    rime_dir: &Path,
    out: &Path,
    with_en: bool,
    with_tencent: bool,
    tencent_dict: Option<&Path>,
    corpus: Option<&Path>,
    min_bigram: u32,
    prior: f64,
) -> Result<(), String> {
    let t0 = Instant::now();
    let mut builder = Builder::new();
    let mut stats = Stats::default();

    for rel in DEFAULT_CN_DICTS {
        if *rel == "cn_dicts/tencent.dict.yaml" && (!with_tencent || tencent_dict.is_some()) {
            continue;
        }
        let path = rime_dir.join(rel);
        if !path.exists() {
            eprintln!("跳过（不存在）: {}", path.display());
            continue;
        }
        load_cn_dict(&path, &mut builder, &mut stats)?;
    }
    if let Some(tp) = tencent_dict {
        if !tp.exists() {
            return Err(format!("tencent 词库不存在: {}（先运行 scripts/annotate-tencent.py 生成注音版）", tp.display()));
        }
        load_cn_dict(tp, &mut builder, &mut stats)?;
    }
    // 每个文本按读音合并后的原始词典权重之和（先验与第一遍分词用）
    let dict_totals = builder.text_weight_totals();
    if let Some(corpus_path) = corpus {
        let t_c = Instant::now();
        let text = fs::read_to_string(corpus_path)
            .map_err(|e| format!("读取语料 {} 失败: {e}", corpus_path.display()))?;
        // 第一遍：按词典权重（归一化为概率）分词，统计词频，用来校准 unigram
        //（词典权重普遍饱和，不能直接当频率用）。
        let dict_total: f64 = dict_totals.values().map(|&w| w as f64).sum::<f64>().max(1.0);
        let pass1 = run_corpus_pass(&text, &dict_totals, dict_total, false);
        let w1 = calibrate(&pass1, &dict_totals, prior);
        // 第二遍：用校准后的 unigram 重新分词，此时「该|上班|了」这类口语切分才稳定，
        // 同时统计词对与句末事件。
        let pass2 = run_corpus_pass(&text, &w1, UNIGRAM_TOTAL, true);
        let w2 = calibrate(&pass2, &dict_totals, prior);
        stats.corpus_chars = pass2.chars;
        stats.bigram_tokens = pass2.tokens as usize;
        stats.bigram_eos = pass2.eos_events as usize;
        stats.bigram_pairs = pass2.pair_counts.len();
        let bigrams = build_bigrams(&pass2, &w2, min_bigram, &mut stats);
        builder.reweight_split(&w2);
        builder.set_bigrams(bigrams);
        println!(
            "  语料 {}：汉字 {}，词 {}，句末 {}，词对 {}（保留 {}），先验占比 {}，耗时 {:.1}s",
            corpus_path.display(),
            stats.corpus_chars,
            stats.bigram_tokens,
            stats.bigram_eos,
            stats.bigram_pairs,
            stats.bigram_kept,
            prior,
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
    if inserted == 0 && bad > 0 && path.to_string_lossy().contains("tencent") {
        eprintln!("    提示: tencent.dict.yaml 只有「词+权重」两列，请先用 scripts/annotate-tencent.py 注音后再用 --tencent-dict 指定");
    }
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

/// 用 unigram 权重对一段纯汉字做 Viterbi 分词（最大化 sum ln P(word)）。
///
/// `weight_total` 是权重归一化分母：P(w) = (weight+1)/total，评分 = sum(ln(weight+1) - ln(total))。
/// 必须按概率打分（每个 token 都要减 ln(total)），否则会把「处理」拆成「处+理」——
/// 因为不归一化时多切一个词就多一份 ln(weight) 正分。
fn segment_han(run: &[char], weights: &HashMap<String, u64>, weight_total: f64, out: &mut Vec<String>) {
    let n = run.len();
    if n == 0 {
        return;
    }
    const MAX_LEN: usize = 8;
    let log_total = weight_total.max(2.0).ln();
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
            // 3 字以上词条在训练分词中加长度惩罚，避免组合短语吞掉常用词的词频与 bigram
            let long_penalty = SEGMENT_LONG_TOKEN_PENALTY * len.saturating_sub(2) as f64;
            let cand = (w + 1.0).ln() - log_total - long_penalty + best[j + 1];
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

/// 一遍语料扫描的统计结果：词频（校准 unigram 用）与词对/句末计数（训练 bigram 用）。
struct PassStats {
    tokens: u64,
    eos_events: u64,
    /// 分句（连续汉字片段）数量，作为 BOS 事件总数
    runs: u64,
    chars: usize,
    ids: HashMap<String, u32>,
    id_text: Vec<String>,
    id_counts: Vec<u32>,
    pair_counts: HashMap<u64, u32>,
    /// 跳词词对计数：(prev2_id << 32) | cur_id，中间词为轻量词
    skip_pair_counts: HashMap<u64, u32>,
}

/// BOS 在 id 表中的固定编号（0 = EOS，1 = BOS，真实词条从 2 开始）
const BOS_ID: u32 = 1;

/// 跳词二元语法允许的中间轻量词（虚词/量词/趋向补语等）
const LIGHT_MIDDLE_WORDS: &[&str] = &[
    "的", "了", "着", "过", "地", "得", "吗", "吧", "呢", "啊", "呀", "哦", "嘛", "哈",
    "一下", "一会儿", "一会", "一点", "一个", "个", "次", "一次", "一种", "一些", "点",
    "起来", "下去", "出来", "进去", "上", "下", "给", "住", "到",
];

fn is_light_middle(word: &str) -> bool {
    LIGHT_MIDDLE_WORDS.contains(&word)
}

impl PassStats {
    fn new() -> Self {
        let bos = rstype_core::lexicon::BOS_SENTINEL.to_string();
        let mut ids = HashMap::new();
        ids.insert(bos.clone(), BOS_ID);
        Self {
            tokens: 0,
            eos_events: 0,
            runs: 0,
            chars: 0,
            ids,
            id_text: vec![String::new(), bos], // 0 = EOS，1 = BOS
            id_counts: vec![0, 0],
            pair_counts: HashMap::new(),
            skip_pair_counts: HashMap::new(),
        }
    }

    fn intern(&mut self, word: &str) -> u32 {
        if let Some(&id) = self.ids.get(word) {
            return id;
        }
        let id = self.id_text.len() as u32;
        self.id_text.push(word.to_string());
        self.ids.insert(word.to_string(), id);
        if self.id_counts.len() <= id as usize {
            self.id_counts.resize(id as usize + 1, 0);
        }
        id
    }
}

fn flush_run(
    ps: &mut PassStats,
    run: &mut Vec<char>,
    words: &mut Vec<String>,
    weights: &HashMap<String, u64>,
    weight_total: f64,
    want_pairs: bool,
    eos: bool,
) {
    if run.is_empty() {
        return;
    }
    words.clear();
    segment_han(run, weights, weight_total, words);
    run.clear();
    ps.runs += 1;
    let mut prev_id: u32 = BOS_ID;
    let mut prev2_id: u32 = 0;
    for w in words.iter() {
        let id = ps.intern(w);
        ps.id_counts[id as usize] += 1;
        ps.tokens += 1;
        if want_pairs {
            *ps.pair_counts.entry(((prev_id as u64) << 32) | id as u64).or_insert(0) += 1;
            // 跳词对：prev2 → 当前词，中间 prev_id 是轻量词（BOS 不算）
            if prev2_id != 0 && prev2_id != BOS_ID {
                let mid = ps.id_text.get(prev_id as usize).map(|x| x.as_str()).unwrap_or("");
                if is_light_middle(mid) {
                    *ps.skip_pair_counts
                        .entry(((prev2_id as u64) << 32) | id as u64)
                        .or_insert(0) += 1;
                }
            }
        }
        prev2_id = prev_id;
        prev_id = id;
    }
    // 只有句末标点/换行才算句末（逗号、顿号等停顿不记 EOS，避免「公园，把…」污染句末统计）
    if eos && prev_id != BOS_ID {
        ps.eos_events += 1;
        if want_pairs {
            *ps.pair_counts.entry((prev_id as u64) << 32).or_insert(0) += 1;
        }
    }
}

fn run_corpus_pass(text: &str, weights: &HashMap<String, u64>, weight_total: f64, want_pairs: bool) -> PassStats {
    let mut ps = PassStats::new();
    let mut run: Vec<char> = Vec::new();
    let mut words: Vec<String> = Vec::new();
    for ch in text.chars() {
        if is_han(ch) {
            run.push(ch);
            ps.chars += 1;
        } else {
            let eos = matches!(ch, '。' | '！' | '？' | '!' | '?' | '…' | '\n');
            flush_run(&mut ps, &mut run, &mut words, weights, weight_total, want_pairs, eos);
        }
    }
    flush_run(&mut ps, &mut run, &mut words, weights, weight_total, want_pairs, true);
    ps
}

/// 把词典权重与语料词频融合成校准后的 unigram 权重（引擎语义：P(w) ≈ weight / 1e8）。
///
/// P(w) = (1 - prior) * count / tokens + prior * dict_weight / Σdict_weight
///
/// 词典里 rime-ice 的权重是相对分且大量词条饱和在 50 万，直接 ln(w+1)-ln(1e8) 会把
/// 「明天 / 清楚 / 处理」都当成一样常用；融合后常用词的相对频率来自真实语料，
/// 没在语料里出现的词靠先验兜底，不至于被抹成 0。
fn calibrate(ps: &PassStats, dict_totals: &HashMap<String, u64>, prior: f64) -> HashMap<String, u64> {
    let w_total: f64 = dict_totals.values().map(|&w| w as f64).sum::<f64>().max(1.0);
    let tokens = ps.tokens.max(1) as f64;
    let to_weight = |p: f64| -> u64 { (p * UNIGRAM_TOTAL).round().max(1.0).min(u32::MAX as f64) as u64 };
    let mut out: HashMap<String, u64> = HashMap::with_capacity(dict_totals.len() + ps.id_text.len());
    for (w, &dw) in dict_totals {
        out.insert(w.clone(), to_weight(prior * dw as f64 / w_total));
    }
    for id in 1..ps.id_text.len() {
        let c = ps.id_counts.get(id).copied().unwrap_or(0) as f64;
        let w = &ps.id_text[id];
        let dw = dict_totals.get(w).copied().unwrap_or(UNKNOWN_DICT_WEIGHT) as f64;
        let p = (1.0 - prior) * c / tokens + prior * dw / w_total;
        out.insert(w.clone(), to_weight(p));
    }
    out
}

fn build_bigrams(ps: &PassStats, final_weights: &HashMap<String, u64>, min_count: u32, stats: &mut Stats) -> Vec<(u64, f32)> {
    // 句末概率由语料统计得到（句末事件数 / 总词数）
    let p_eos = (ps.eos_events as f64 / ps.tokens.max(1) as f64).clamp(0.005, 0.5);
    let p_uni = |w: &str| -> f64 {
        let wt = final_weights.get(w).copied().unwrap_or(1) as f64;
        (wt + 1.0) / UNIGRAM_TOTAL
    };
    let mut general: Vec<(u64, f32)> = Vec::with_capacity(ps.pair_counts.len());
    // 句末（EOS）和句首（BOS）转移数量少但影响大：加成很小（例如 电→EOS）时若被高加成词对挤出
    // 保留上限，就会把「本来有正加成」当成 0，系统性偏向句末/句首加成大的同音词，因此单独全量保留。
    let mut special: Vec<(u64, f32)> = Vec::new();
    for (&key, &c) in ps.pair_counts.iter() {
        if c < min_count {
            continue;
        }
        let a = (key >> 32) as usize;
        let b = (key & 0xffff_ffff) as usize;
        // BOS 作前词时，分母是所有分句数
        let ca = if a == BOS_ID as usize {
            ps.runs as f64
        } else {
            ps.id_counts.get(a).copied().unwrap_or(0) as f64
        };
        if ca <= 0.0 {
            continue;
        }
        // 加 1 平滑的条件概率 P(b|a) = c / (C(a) + 1)
        let p_bi = c as f64 / (ca + 1.0);
        let pu = if b == 0 { p_eos } else { p_uni(&ps.id_text[b]) };
        if pu <= 0.0 {
            continue;
        }
        let ratio = p_bi / pu;
        // 置信度阻尼：只出现一两次的词对可能只是偶然相邻，不让它拿到满额加成。
        let conf = c as f64 / (c as f64 + BIGRAM_CONF_K);
        let mut bonus = (1.0 + ratio).ln() * conf;
        if !bonus.is_finite() || bonus < 0.0 {
            bonus = 0.0;
        }
        if bonus > BIGRAM_CAP {
            bonus = BIGRAM_CAP;
        }
        if bonus <= 1e-4 {
            continue;
        }
        let next = if b == 0 { "" } else { ps.id_text[b].as_str() };
        let pair = (rstype_core::lexicon::bigram_hash(&ps.id_text[a], next), bonus as f32);
        if b == 0 || a == BOS_ID as usize {
            special.push(pair);
        } else {
            general.push(pair);
        }
    }
    // 跳词二元语法：中间隔一个轻量词的词对（学习「充→电」「喝→水」这类跨轻量词搭配）
    for (&key, &c) in ps.skip_pair_counts.iter() {
        if c < min_count {
            continue;
        }
        let a = (key >> 32) as usize;
        let b = (key & 0xffff_ffff) as usize;
        let ca = ps.id_counts.get(a).copied().unwrap_or(0) as f64;
        if ca <= 0.0 || b == 0 {
            continue;
        }
        let p_bi = c as f64 / (ca + 1.0);
        let pu = p_uni(&ps.id_text[b]);
        if pu <= 0.0 {
            continue;
        }
        let ratio = p_bi / pu;
        let conf = c as f64 / (c as f64 + BIGRAM_CONF_K);
        let mut bonus = (1.0 + ratio).ln() * conf;
        if !bonus.is_finite() || bonus < 0.0 {
            bonus = 0.0;
        }
        if bonus > BIGRAM_CAP {
            bonus = BIGRAM_CAP;
        }
        if bonus <= 1e-4 {
            continue;
        }
        general.push((
            rstype_core::lexicon::skip_bigram_hash(&ps.id_text[a], &ps.id_text[b]),
            bonus as f32,
        ));
    }
    stats.bigram_pairs += ps.skip_pair_counts.len();
    general.sort_unstable_by(|x, y| y.1.partial_cmp(&x.1).unwrap_or(std::cmp::Ordering::Equal));
    // 按加成从高到低截断普通词对
    let keep_general = BIGRAM_MAX_KEEP.saturating_sub(special.len());
    general.truncate(keep_general);
    let mut out = general;
    out.extend(special);
    out.sort_unstable_by_key(|x| x.0);
    stats.bigram_kept = out.len();
    out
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
    for (a, b) in [
        ("公园", "吧"),
        ("公园", "把"),
        ("该", "上班了"),
        ("明天", "盖上"),
        ("处理", "一下"),
        ("清楚", "了"),
        ("了", ""),
    ] {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn segment_keeps_word_with_normalized_scores() {
        let mut w: HashMap<String, u64> = HashMap::new();
        w.insert("处".to_string(), 500_000);
        w.insert("理".to_string(), 500_000);
        w.insert("处理".to_string(), 501_532);
        let total: f64 = w.values().map(|&x| x as f64).sum();
        let run: Vec<char> = "处理".chars().collect();
        let mut out = Vec::new();
        segment_han(&run, &w, total, &mut out);
        assert_eq!(out, vec!["处理".to_string()]);
        let run2: Vec<char> = "处".chars().collect();
        out.clear();
        segment_han(&run2, &w, total, &mut out);
        assert_eq!(out, vec!["处".to_string()]);
    }

    #[test]
    fn calibrate_blends_corpus_and_prior() {
        let mut dict_totals: HashMap<String, u64> = HashMap::new();
        dict_totals.insert("明天".to_string(), 500_000);
        dict_totals.insert("清楚".to_string(), 500_252);
        let mut ps = PassStats::new();
        // 语料里「明天」出现 90 次、「清楚」出现 10 次
        let id_a = ps.intern("明天");
        let id_b = ps.intern("清楚");
        ps.id_counts[id_a as usize] = 90;
        ps.id_counts[id_b as usize] = 10;
        ps.tokens = 100;
        let w = calibrate(&ps, &dict_totals, 0.08);
        let wa = w["明天"];
        let wb = w["清楚"];
        assert!(wa > wb * 5, "wa={wa} wb={wb}");
        // 语料未出现的词典词仍保留先验，不会归零
        assert!(w["清楚"] >= 1);
    }
}
