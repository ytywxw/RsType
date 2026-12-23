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

use rstype_core::glyph::{build_glyph, GlyphBuildEntry, GlyphData};
use rstype_core::lexicon::{Builder, Lexicon};
use rstype_core::scheme::{build_codetable, build_scheme, CodeTable, ShuangpinScheme};
use rstype_core::syllable;
use rstype_core::traditional::{build_trad_table, parse_opencc_text, TradTable};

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
        Some("build-glyph") => match cmd_build_glyph(&args[1..]) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("rstype-dict: {e}");
                ExitCode::FAILURE
            }
        },
        Some("check-glyph") => match cmd_check_glyph(&args[1..]) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("rstype-dict: {e}");
                ExitCode::FAILURE
            }
        },
        Some("build-trad") => match cmd_build_trad(&args[1..]) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("rstype-dict: {e}");
                ExitCode::FAILURE
            }
        },
        Some("check-trad") => match cmd_check_trad(&args[1..]) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("rstype-dict: {e}");
                ExitCode::FAILURE
            }
        },
        Some("build-scheme") => match cmd_build_scheme(&args[1..]) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("rstype-dict: {e}");
                ExitCode::FAILURE
            }
        },
        Some("check-scheme") => match cmd_check_scheme(&args[1..]) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("rstype-dict: {e}");
                ExitCode::FAILURE
            }
        },
        Some("build-wubi") => match cmd_build_wubi(&args[1..]) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("rstype-dict: {e}");
                ExitCode::FAILURE
            }
        },
        _ => {
            eprintln!("用法:\n  rstype-dict build --rime-dir <rime-ice 目录> --out <lexicon.bin> [--corpus <语料.txt>] [--tencent-dict <已注音 tencent.dict.yaml>] [--overrides <词频修正.tsv>] [--no-en] [--no-tencent]\n  rstype-dict check <lexicon.bin>\n  rstype-dict build-trad --dict-dir <OpenCC data/dictionary 目录> --out <trad.bin>\n  rstype-dict check-trad <trad.bin>\n  rstype-dict build-glyph --data-dir <fetch-glyph-data.sh 输出目录> --out <glyph.bin>\n  rstype-dict check-glyph <glyph.bin>\n  rstype-dict build-scheme --dir <方案源目录> --out <schemes 输出目录>\n  rstype-dict check-scheme <方案目录 或 .scheme 文件>...\n  rstype-dict build-wubi --dict <五笔码表.dict.yaml> --out <方案.scheme> [--id wubi86|wubi98 --name 五笔86|五笔98]");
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
    let mut overrides: Option<PathBuf> = None;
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
            "--overrides" => {
                overrides = args.get(i + 1).map(PathBuf::from);
                i += 2;
            }
            other => return Err(format!("未知参数: {other}")),
        }
    }
    let rime_dir = rime_dir.ok_or("缺少 --rime-dir")?;
    let out = out.ok_or("缺少 --out")?;
    build(&rime_dir, &out, with_en, with_tencent, tencent_dict.as_deref(), corpus.as_deref(), overrides.as_deref(), min_bigram, prior)
}

fn build(
    rime_dir: &Path,
    out: &Path,
    with_en: bool,
    with_tencent: bool,
    tencent_dict: Option<&Path>,
    corpus: Option<&Path>,
    overrides_path: Option<&Path>,
    min_bigram: u32,
    prior: f64,
) -> Result<(), String> {
    let t0 = Instant::now();
    let mut builder = Builder::new();
    let mut stats = Stats::default();
    // 词频修正表：语料领域偏差导致同音常用词排序与词典先验相反时的少量人工校准（默认空）。
    let overrides: HashMap<String, f64> = match overrides_path {
        Some(p) => load_overrides(p)?,
        None => HashMap::new(),
    };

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
    let missing: Vec<&String> = overrides.keys().filter(|w| !dict_totals.contains_key(*w)).collect();
    if !missing.is_empty() {
        eprintln!("词频修正表：{} 个词条不在词典中，已忽略: {:?}", missing.len(), missing);
    }
    if let Some(corpus_path) = corpus {
        let t_c = Instant::now();
        let text = fs::read_to_string(corpus_path)
            .map_err(|e| format!("读取语料 {} 失败: {e}", corpus_path.display()))?;
        // 第一遍：按词典权重（归一化为概率）分词，统计词频，用来校准 unigram
        //（词典权重普遍饱和，不能直接当频率用）。
        let dict_total: f64 = dict_totals.values().map(|&w| w as f64).sum::<f64>().max(1.0);
        let pass1 = run_corpus_pass(&text, &dict_totals, dict_total, false);
        let mut w1 = calibrate(&pass1, &dict_totals, prior);
        apply_overrides(&mut w1, &overrides);
        // 第二遍：用校准后的 unigram 重新分词，此时「该|上班|了」这类口语切分才稳定，
        // 同时统计词对与句末事件。
        let pass2 = run_corpus_pass(&text, &w1, UNIGRAM_TOTAL, true);
        let mut w2 = calibrate(&pass2, &dict_totals, prior);
        apply_overrides(&mut w2, &overrides);
        if !overrides.is_empty() {
            println!("  词频修正表：{} 条", overrides.len());
        }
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
    if corpus.is_none() && !overrides.is_empty() {
        // 无语料时以词典权重为基准应用修正表（保持与带语料构建相同的语义）。
        let mut w0 = dict_totals.clone();
        apply_overrides(&mut w0, &overrides);
        builder.reweight_split(&w0);
        println!("  词频修正表：{} 条（无校准语料）", overrides.len());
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

/// 加载词频修正表：每行 `词<TAB>倍率`（倍率 > 0），`#` 开头与空行忽略。
/// 用途：校准语料存在领域偏差、导致同音常用词权重排序与词典先验相反时的少量人工校正；
/// 倍率乘在校准后的 unigram 权重上（同时影响二元语法归一与最终词条权重）。
fn load_overrides(path: &Path) -> Result<HashMap<String, f64>, String> {
    let text = fs::read_to_string(path)
        .map_err(|e| format!("读取词频修正表 {} 失败: {e}", path.display()))?;
    let mut map: HashMap<String, f64> = HashMap::new();
    for (idx, raw) in text.lines().enumerate() {
        // 容忍文件开头的 UTF-8 BOM（部分编辑器会写入）
        let line = raw.trim_end_matches('\r').trim_start_matches('\u{feff}').trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut parts = line.split('\t');
        let word = parts.next().unwrap_or("").trim();
        let factor_s = parts.next().unwrap_or("").trim();
        if word.is_empty() || factor_s.is_empty() || parts.next().is_some() {
            return Err(format!("{}:{}: 格式应为 词<TAB>倍率", path.display(), idx + 1));
        }
        let factor: f64 = factor_s
            .parse()
            .map_err(|_| format!("{}:{}: 倍率不是数字: {factor_s}", path.display(), idx + 1))?;
        if !factor.is_finite() || factor <= 0.0 {
            return Err(format!("{}:{}: 倍率必须为正数: {factor_s}", path.display(), idx + 1));
        }
        if map.insert(word.to_string(), factor).is_some() {
            eprintln!("词频修正表 {}:{}: 重复词条「{word}」，以后者为准", path.display(), idx + 1);
        }
    }
    Ok(map)
}

/// 把词频修正表按倍率作用到权重表上；不在表中的词忽略（由构建流程统一提示）。
fn apply_overrides(weights: &mut HashMap<String, u64>, overrides: &HashMap<String, f64>) {
    for (word, &factor) in overrides {
        if let Some(w) = weights.get_mut(word) {
            *w = (*w as f64 * factor).round().clamp(1.0, u32::MAX as f64) as u64;
        }
    }
}

/// 把词典权重与语料词频融合成校准后的 unigram 权重（引擎语义：P(w) ≈ weight / 1e8）。
///
/// P(w) = (1 - prior) * count / tokens + prior * dict_weight / Σdict_weight
///
/// 词典里 rime-ice 的权重是相对分且大量词条饱和在 50 万，直接 ln(w+1)-ln(1e8) 会把
/// 「明天 / 清楚 / 处理」都当成一样常用；融合后常用词的相对频率来自真实语料，
/// 没在语料里出现的词靠先验兜底，不至于被抹成 0。
fn calibrate(ps: &PassStats, dict_totals: &HashMap<String, u64>, prior: f64) -> HashMap<String, u64> {    let w_total: f64 = dict_totals.values().map(|&w| w as f64).sum::<f64>().max(1.0);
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
    println!("  github -> {:?}", en.map(|w| (w.text, w.weight)));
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

fn single_char(s: &str) -> Option<char> {
    let mut it = s.chars();
    match (it.next(), it.next()) {
        (Some(c), None) => Some(c),
        _ => None,
    }
}

/// 展开 Conway 笔顺模式中的平铺括号分组（如 `(1112|3112|3332)`、`(|4)`）。
/// 不支持反向引用 `\1` 与嵌套括号：官方 8105 字表中大陆笔顺缺失的 273 字均无这类模式，
/// 已由大陆笔顺覆盖的字不会走到这里；遇到则返回 `None`。
/// 返回全部展开结果（首个非空结果为采用的规范笔顺，与模式中的首选写法一致）。
fn expand_conway(pattern: &str) -> Option<Vec<String>> {
    const MAX_ALT: usize = 4096;
    let bs = pattern.as_bytes();
    let mut out: Vec<String> = vec![String::new()];
    let mut i = 0;
    while i < bs.len() {
        match bs[i] {
            b'1'..=b'5' => {
                for s in &mut out {
                    s.push(bs[i] as char);
                }
                i += 1;
            }
            b'(' => {
                let mut depth = 0usize;
                let mut end = None;
                for (j, &c) in bs.iter().enumerate().skip(i) {
                    if c == b'(' {
                        depth += 1;
                        if depth > 1 {
                            return None;
                        }
                    } else if c == b')' {
                        depth -= 1;
                        if depth == 0 {
                            end = Some(j);
                            break;
                        }
                    }
                }
                let end = end?;
                let inner = &pattern[i + 1..end];
                let opts: Vec<&str> = inner.split('|').collect();
                if opts.iter().any(|o| !o.bytes().all(|c| (b'1'..=b'5').contains(&c))) {
                    return None;
                }
                let mut next = Vec::new();
                for base in &out {
                    for o in &opts {
                        if next.len() >= MAX_ALT {
                            return None;
                        }
                        let mut s = base.clone();
                        s.push_str(o);
                        next.push(s);
                    }
                }
                out = next;
                i = end + 1;
            }
            _ => return None,
        }
    }
    Some(out)
}

fn cmd_build_glyph(args: &[String]) -> Result<(), String> {
    let mut data_dir: Option<PathBuf> = None;
    let mut out: Option<PathBuf> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--data-dir" => {
                data_dir = args.get(i + 1).map(PathBuf::from);
                i += 2;
            }
            "--out" => {
                out = args.get(i + 1).map(PathBuf::from);
                i += 2;
            }
            other => return Err(format!("未知参数: {other}")),
        }
    }
    let data_dir = data_dir.ok_or("缺少 --data-dir")?;
    let out = out.ok_or("缺少 --out")?;
    let t0 = Instant::now();
    let read = |name: &str| -> Result<String, String> {
        let p = data_dir.join(name);
        fs::read_to_string(&p).map_err(|e| {
            format!("读取 {} 失败: {e}（可用 scripts/fetch-glyph-data.sh 获取）", p.display())
        })
    };
    let official_text = read("official.txt")?;
    let ccs_text = read("strokes_ccs.tsv")?;
    let conway_text = read("strokes_conway.tsv")?;
    let chaizi_text = read("chaizi.tsv")?;
    let ranking_text = read("ranking.txt")?;

    // 1) 官方 8105 字表
    let mut official: Vec<char> = Vec::new();
    let mut official_set: HashSet<char> = HashSet::new();
    for line in official_text.lines() {
        let s = line.trim();
        if let Some(c) = single_char(s) {
            if official_set.insert(c) {
                official.push(c);
            }
        }
    }
    if official.is_empty() {
        return Err("官方字表为空".to_string());
    }

    // 2) 大陆笔顺（主数据）
    let mut ccs: HashMap<char, String> = HashMap::new();
    for line in ccs_text.lines() {
        let Some((k, v)) = line.split_once('\t') else { continue };
        let Some(c) = single_char(k.trim()) else { continue };
        let v = v.trim();
        if !v.is_empty() && v.bytes().all(|b| (b'1'..=b'5').contains(&b)) {
            ccs.entry(c).or_insert_with(|| v.to_string());
        }
    }

    // 3) Conway 笔顺模式（补齐大陆笔顺缺失的扩展区字）
    let mut conway: HashMap<char, String> = HashMap::new();
    for line in conway_text.lines() {
        let Some((k, v)) = line.split_once('\t') else { continue };
        let Some(c) = single_char(k.trim()) else { continue };
        conway.entry(c).or_insert_with(|| v.trim().to_string());
    }

    // 4) 拆字：保留源数据中首个 2–4 单字部件且部件均在官方字表内的拆法
    let mut chaizi: HashMap<char, Vec<char>> = HashMap::new();
    for line in chaizi_text.lines() {
        let Some((k, v)) = line.split_once('\t') else { continue };
        let Some(c) = single_char(k.trim()) else { continue };
        let parts: Vec<char> = v.trim().chars().collect();
        if !(2..=4).contains(&parts.len()) {
            continue;
        }
        if !parts.iter().all(|p| official_set.contains(p)) {
            continue;
        }
        chaizi.entry(c).or_insert(parts);
    }

    // 5) 常用度排名：按首次出现顺序从 1 递增（仅记官方字表内汉字）
    let mut ranking: HashMap<char, u32> = HashMap::new();
    let mut next_rank: u32 = 1;
    for line in ranking_text.lines() {
        let s = line.trim();
        if s.is_empty() || s.starts_with('#') {
            continue;
        }
        for c in s.chars() {
            if official_set.contains(&c) && !ranking.contains_key(&c) {
                ranking.insert(c, next_rank);
                next_rank += 1;
            }
        }
    }

    let mut entries: Vec<GlyphBuildEntry> = Vec::with_capacity(official.len());
    let mut ccs_used = 0usize;
    let mut conway_used = 0usize;
    let mut conway_expanded = 0usize;
    let mut conway_direct = 0usize;
    let mut comp_count = 0usize;
    let mut missing: Vec<char> = Vec::new();
    for &ch in &official {
        let strokes = if let Some(s) = ccs.get(&ch) {
            ccs_used += 1;
            s.clone()
        } else if let Some(pat) = conway.get(&ch) {
            let seq = expand_conway(pat)
                .and_then(|v| v.into_iter().find(|s| !s.is_empty()))
                .ok_or_else(|| format!("无法展开 {ch} 的 Conway 笔顺模式: {pat}"))?;
            conway_used += 1;
            if pat.bytes().all(|b| (b'1'..=b'5').contains(&b)) {
                conway_direct += 1;
            } else {
                conway_expanded += 1;
            }
            seq
        } else {
            missing.push(ch);
            continue;
        };
        let comps = chaizi.get(&ch).cloned().unwrap_or_default();
        if !comps.is_empty() {
            comp_count += 1;
        }
        let rank = ranking.get(&ch).copied().unwrap_or(0);
        entries.push(GlyphBuildEntry { ch, strokes, comps, rank });
    }
    if !missing.is_empty() {
        let sample: String = missing.iter().take(20).collect();
        return Err(format!("有 {} 个官方字缺少笔顺数据（前若干: {sample}）", missing.len()));
    }
    let bytes = build_glyph(&entries)?;
    if let Some(parent) = out.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("创建目录 {} 失败: {e}", parent.display()))?;
        }
    }
    let tmp = out.with_extension("tmp");
    fs::write(&tmp, &bytes).map_err(|e| format!("写入 {} 失败: {e}", tmp.display()))?;
    fs::rename(&tmp, &out).map_err(|e| format!("替换 {} 失败: {e}", out.display()))?;
    let g = GlyphData::parse(&bytes)?;
    println!("已生成: {}", out.display());
    println!(
        "  官方字表 {} 字，大陆笔顺 {}，Conway 补全 {}（纯数字 {}，正则展开 {}），有拆字 {}，有排名 {}",
        g.len(),
        ccs_used,
        conway_used,
        conway_direct,
        conway_expanded,
        comp_count,
        ranking.len()
    );
    println!(
        "  文件 {} 字节，耗时 {:.0} ms",
        bytes.len(),
        t0.elapsed().as_secs_f64() * 1000.0
    );
    Ok(())
}

fn cmd_check_glyph(args: &[String]) -> Result<(), String> {
    let path = args.first().ok_or("缺少 glyph.bin 路径")?;
    let t0 = Instant::now();
    let g = GlyphData::load(Path::new(path))?;
    println!("加载成功: {path}");
    let mut with_comps = 0usize;
    let mut ranked = 0usize;
    let mut min_s = usize::MAX;
    let mut max_s = 0usize;
    for i in 0..g.len() {
        let e = g.entry_by_index(i).ok_or("条目索引越界")?;
        let n = g.strokes(e).len();
        min_s = min_s.min(n);
        max_s = max_s.max(n);
        if e.comp_count > 0 {
            with_comps += 1;
        }
        if e.rank > 0 {
            ranked += 1;
        }
    }
    println!(
        "  版本 {}，条目 {} 字，有拆字 {}，有排名 {}，笔画长度 {}..={}，文件 {} 字节，耗时 {:.2} ms",
        g.version(),
        g.len(),
        with_comps,
        ranked,
        min_s,
        max_s,
        g.file_len(),
        t0.elapsed().as_secs_f64() * 1000.0
    );
    let checks: Vec<(char, &str, Vec<char>, Option<u32>)> = vec![
        ('一', "1", vec![], Some(3)),
        ('明', "25113511", vec!['日', '月'], Some(186)),
        ('好', "531521", vec!['女', '子'], None),
        ('淼', "253425342534", vec!['水', '水', '水'], None),
        ('㤘', "24435511", vec![], None),
    ];
    for (ch, want_strokes, want_comps, want_rank) in checks {
        let e = g.lookup(ch).ok_or_else(|| format!("自检失败：缺少字 {ch}"))?;
        let strokes = std::str::from_utf8(g.strokes(e)).map_err(|_| "笔画不是 UTF-8".to_string())?;
        let comps = g.comps(e);
        println!("  {ch}: 笔画 {strokes}，部件 {:?}，排名 {}", comps.iter().collect::<String>(), e.rank);
        if strokes != want_strokes {
            return Err(format!("自检失败：{ch} 期望笔画 {want_strokes}，实际 {strokes}"));
        }
        if comps != want_comps {
            return Err(format!("自检失败：{ch} 期望部件 {:?}，实际 {:?}", want_comps, comps));
        }
        if let Some(r) = want_rank {
            if e.rank != r {
                return Err(format!("自检失败：{ch} 期望排名 {r}，实际 {}", e.rank));
            }
        }
    }
    Ok(())
}

fn cmd_build_trad(args: &[String]) -> Result<(), String> {
    let mut dict_dir: Option<PathBuf> = None;
    let mut out: Option<PathBuf> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--dict-dir" => {
                dict_dir = args.get(i + 1).map(PathBuf::from);
                i += 2;
            }
            "--out" => {
                out = args.get(i + 1).map(PathBuf::from);
                i += 2;
            }
            other => return Err(format!("未知参数: {other}")),
        }
    }
    let dict_dir = dict_dir.ok_or("缺少 --dict-dir")?;
    let out = out.ok_or("缺少 --out")?;
    let t0 = Instant::now();
    let char_path = dict_dir.join("STCharacters.txt");
    let phrase_path = dict_dir.join("STPhrases.txt");
    let char_text = fs::read_to_string(&char_path)
        .map_err(|e| format!("读取 {} 失败: {e}（可用 scripts/fetch-opencc.sh 获取）", char_path.display()))?;
    let phrase_text = fs::read_to_string(&phrase_path)
        .map_err(|e| format!("读取 {} 失败: {e}（可用 scripts/fetch-opencc.sh 获取）", phrase_path.display()))?;
    let (c1, p1) = parse_opencc_text(&char_text);
    let (c2, p2) = parse_opencc_text(&phrase_text);
    let mut chars = c1;
    chars.extend(c2);
    let mut phrases = p1;
    phrases.extend(p2);
    let bytes = build_trad_table(&chars, &phrases)?;
    if let Some(parent) = out.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("创建目录 {} 失败: {e}", parent.display()))?;
    }
    let tmp = out.with_extension("tmp");
    fs::write(&tmp, &bytes).map_err(|e| format!("写入 {} 失败: {e}", tmp.display()))?;
    fs::rename(&tmp, &out).map_err(|e| format!("替换 {} 失败: {e}", out.display()))?;
    let table = TradTable::parse(&bytes)?;
    println!("已生成: {}", out.display());
    println!(
        "  字表 {} 项，词组 {} 项，文件 {} 字节，耗时 {:.0} ms",
        table.char_count(),
        table.phrase_count(),
        bytes.len(),
        t0.elapsed().as_secs_f64() * 1000.0
    );
    Ok(())
}

fn cmd_check_trad(args: &[String]) -> Result<(), String> {
    let path = args.first().ok_or("缺少 trad.bin 路径")?;
    let t0 = Instant::now();
    let table = TradTable::load(Path::new(path))?;
    println!("加载成功: {path}");
    println!(
        "  版本 {}，字表 {} 项，词组 {} 项，文件 {} 字节，耗时 {:.2} ms",
        table.version(),
        table.char_count(),
        table.phrase_count(),
        table.file_len(),
        t0.elapsed().as_secs_f64() * 1000.0
    );
    for (src, want) in [
        ("中国", "中國"),
        ("学习", "學習"),
        ("汉语", "漢語"),
        ("中华人民共和国", "中華人民共和國"),
        ("头发", "頭髮"),
    ] {
        let got = table.convert(src);
        println!("  {src} -> {got}");
        if got != want {
            return Err(format!("转换自检失败：{src} 期望 {want}，实际 {got}"));
        }
    }
    Ok(())
}

fn cmd_build_scheme(args: &[String]) -> Result<(), String> {
    let mut dir: Option<PathBuf> = None;
    let mut out_dir: Option<PathBuf> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--dir" => {
                dir = args.get(i + 1).map(PathBuf::from);
                i += 2;
            }
            "--out" => {
                out_dir = args.get(i + 1).map(PathBuf::from);
                i += 2;
            }
            other => return Err(format!("未知参数: {other}")),
        }
    }
    let dir = dir.ok_or("缺少 --dir")?;
    let out_dir = out_dir.ok_or("缺少 --out")?;
    let t0 = Instant::now();
    let mut entries: Vec<PathBuf> = fs::read_dir(&dir)
        .map_err(|e| format!("读取目录 {} 失败: {e}", dir.display()))?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("txt"))
        .collect();
    entries.sort();
    if entries.is_empty() {
        return Err(format!("目录 {} 下没有 .txt 方案源文件", dir.display()));
    }
    fs::create_dir_all(&out_dir).map_err(|e| format!("创建目录 {} 失败: {e}", out_dir.display()))?;
    let mut total_bytes = 0usize;
    let mut built = 0usize;
    for src_path in &entries {
        let src = fs::read_to_string(src_path)
            .map_err(|e| format!("读取 {} 失败: {e}", src_path.display()))?;
        let bytes = build_scheme(&src)
            .map_err(|e| format!("{} 校验失败: {e}", src_path.display()))?;
        let id = ShuangpinScheme::from_bytes(&bytes)
            .map_err(|e| format!("{} 封装结果无法解析: {e}", src_path.display()))?
            .id()
            .to_string();
        let out_path = out_dir.join(format!("{id}.scheme"));
        let tmp = out_path.with_extension("scheme.tmp");
        fs::write(&tmp, &bytes).map_err(|e| format!("写入 {} 失败: {e}", tmp.display()))?;
        fs::rename(&tmp, &out_path).map_err(|e| format!("替换 {} 失败: {e}", out_path.display()))?;
        total_bytes += bytes.len();
        built += 1;
        println!("  {} -> {}（{} 字节）", src_path.display(), out_path.display(), bytes.len());
    }
    println!(
        "方案构建完成: {} 个，共 {} 字节，耗时 {:.0} ms",
        built,
        total_bytes,
        t0.elapsed().as_secs_f64() * 1000.0
    );
    Ok(())
}

fn check_scheme_file(path: &Path) -> Result<(), String> {
    let t0 = Instant::now();
    let bytes = fs::read(path).map_err(|e| format!("读取方案数据 {} 失败: {e}", path.display()))?;
    if bytes.len() < 20 || &bytes[..4] != b"RSSP" {
        return Err(format!("{}: 方案数据标识不匹配或过短", path.display()));
    }
    let kind = u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]);
    match kind {
        1 => {
            let s = ShuangpinScheme::from_bytes(&bytes)
                .map_err(|e| format!("{}: {e}", path.display()))?;
            if s.syllable_count() != syllable::SYLLABLES.len() {
                return Err(format!(
                    "{}: 覆盖音节 {} 个，应为 {}",
                    path.display(),
                    s.syllable_count(),
                    syllable::SYLLABLES.len()
                ));
            }
            for &syl in syllable::SYLLABLES {
                let code = s
                    .encode_syllable(syl)
                    .ok_or_else(|| format!("{}: 缺少音节 {syl} 的编码", path.display()))?;
                if s.decode_code(&code).is_none() {
                    return Err(format!("{}: 编码 {code} 无法解码", path.display()));
                }
            }
            println!(
                "  {}：id={} 名称={} 数据版本 {}（双拼映射），覆盖音节 {}，文件 {} 字节，耗时 {:.2} ms",
                path.display(),
                s.id(),
                s.name(),
                s.data_version(),
                s.syllable_count(),
                s.file_len(),
                t0.elapsed().as_secs_f64() * 1000.0
            );
            Ok(())
        }
        2 => {
            let t = CodeTable::from_bytes(&bytes)
                .map_err(|e| format!("{}: {e}", path.display()))?;
            t.validate()?;
            if t.id() == "wubi86" || t.id() == "wubi98" {
                for (code, want) in [
                    ("khlg", "中国"),
                    ("wqvb", "你好"),
                    ("ggll", "一"),
                    ("vb", "好"),
                    ("gggg", "王"),
                ] {
                    let entries = t.lookup(code);
                    if !entries.iter().any(|e| e.text == want) {
                        return Err(format!("{}: 编码 {code} 缺少条目「{want}」", path.display()));
                    }
                }
                if t.id() == "wubi86" && t.word_code("好") != Some("vbg") {
                    return Err(format!(
                        "{}: 「好」首选全码应为 vbg，实际 {:?}",
                        path.display(),
                        t.word_code("好")
                    ));
                }
                if t.id() == "wubi86" && t.remaining_code("好", "vb") != Some("g") {
                    return Err(format!("{}: 「好」余码提示异常", path.display()));
                }
            }
            println!(
                "  {}：id={} 名称={} 数据版本 {}（码表型），条目 {}，编码 {}，文件 {} 字节，耗时 {:.2} ms",
                path.display(),
                t.id(),
                t.name(),
                t.data_version(),
                t.entry_count(),
                t.code_count(),
                t.file_len(),
                t0.elapsed().as_secs_f64() * 1000.0
            );
            Ok(())
        }
        other => Err(format!("{}: 不支持的方案类型: {other}", path.display())),
    }
}

fn cmd_build_wubi(args: &[String]) -> Result<(), String> {
    let mut dict: Option<PathBuf> = None;
    let mut out: Option<PathBuf> = None;
    let mut id = "wubi86".to_string();
    let mut name = "五笔86".to_string();
    let mut version: u32 = 1;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--dict" => {
                dict = args.get(i + 1).map(PathBuf::from);
                i += 2;
            }
            "--out" => {
                out = args.get(i + 1).map(PathBuf::from);
                i += 2;
            }
            "--id" => {
                id = args.get(i + 1).cloned().ok_or("缺少 --id 参数值")?;
                i += 2;
            }
            "--name" => {
                name = args.get(i + 1).cloned().ok_or("缺少 --name 参数值")?;
                i += 2;
            }
            "--version" => {
                version = args
                    .get(i + 1)
                    .and_then(|s| s.parse().ok())
                    .ok_or("--version 参数非法")?;
                i += 2;
            }
            other => return Err(format!("未知参数: {other}")),
        }
    }
    let dict = dict.ok_or("缺少 --dict")?;
    let out = out.ok_or("缺少 --out")?;
    let t0 = Instant::now();
    let src = fs::read_to_string(&dict)
        .map_err(|e| format!("读取码表 {} 失败: {e}", dict.display()))?;
    let mut started = false;
    let mut total_lines = 0usize;
    let mut skipped_zero = 0usize;
    let mut skipped_bad = 0usize;
    let mut rows: Vec<(String, String, u64)> = Vec::new();
    for raw in src.lines() {
        let line = raw.trim_end_matches('\r');
        if !started {
            if line.trim() == "..." {
                started = true;
            }
            continue;
        }
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        total_lines += 1;
        let parts: Vec<&str> = line.split('\t').collect();
        if parts.len() < 2 {
            skipped_bad += 1;
            continue;
        }
        let text = parts[0].trim();
        let code = parts[1].trim().to_ascii_lowercase();
        let weight: u64 = parts
            .get(2)
            .and_then(|s| s.trim().parse::<u64>().ok())
            .unwrap_or(0);
        if text.is_empty()
            || code.is_empty()
            || code.len() > 4
            || !code.bytes().all(|b| (b'a'..=b'y').contains(&b))
        {
            skipped_bad += 1;
            continue;
        }
        // 零权重/缺权重条目为扩展区生僻字：不进入码表（不调频，仅过滤无频次生僻字）
        if weight == 0 {
            skipped_zero += 1;
            continue;
        }
        if weight > u32::MAX as u64 {
            skipped_bad += 1;
            continue;
        }
        rows.push((text.to_string(), code, weight));
    }
    if !started {
        return Err(format!("{}: 未找到码表正文（缺少 ... 分隔行）", dict.display()));
    }
    if rows.is_empty() {
        return Err("码表没有有效条目".to_string());
    }
    let bytes = build_codetable(&id, &name, version, &rows)?;
    let t = CodeTable::from_bytes(&bytes)?;
    t.validate()?;
    if let Some(parent) = out.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("创建目录 {} 失败: {e}", parent.display()))?;
        }
    }
    let tmp = out.with_extension("scheme.tmp");
    fs::write(&tmp, &bytes).map_err(|e| format!("写入 {} 失败: {e}", tmp.display()))?;
    fs::rename(&tmp, &out).map_err(|e| format!("替换 {} 失败: {e}", out.display()))?;
    println!("  码表源: {}（正文 {} 行）", dict.display(), total_lines);
    println!(
        "  跳过: 零权重/无权重 {} 行，非法行 {} 行；收录 {} 条",
        skipped_zero,
        skipped_bad,
        rows.len()
    );
    println!(
        "  {}：id={} 名称={}，条目 {}，编码 {}，文件 {} 字节，耗时 {:.0} ms",
        out.display(),
        t.id(),
        t.name(),
        t.entry_count(),
        t.code_count(),
        bytes.len(),
        t0.elapsed().as_secs_f64() * 1000.0
    );
    Ok(())
}

fn cmd_check_scheme(args: &[String]) -> Result<(), String> {
    if args.is_empty() {
        return Err("缺少方案目录或 .scheme 文件路径".to_string());
    }
    let mut files: Vec<PathBuf> = Vec::new();
    for a in args {
        let p = PathBuf::from(a);
        if p.is_dir() {
            let mut found: Vec<PathBuf> = fs::read_dir(&p)
                .map_err(|e| format!("读取目录 {} 失败: {e}", p.display()))?
                .filter_map(|e| e.ok().map(|e| e.path()))
                .filter(|x| x.extension().and_then(|s| s.to_str()) == Some("scheme"))
                .collect();
            found.sort();
            if found.is_empty() {
                return Err(format!("目录 {} 下没有 .scheme 文件", p.display()));
            }
            files.extend(found);
        } else {
            files.push(p);
        }
    }
    for f in &files {
        check_scheme_file(f)?;
    }
    println!("方案自检完成: {} 个文件全部通过", files.len());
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
    fn overrides_scale_weights_and_skip_unknown() {
        let mut w: HashMap<String, u64> = HashMap::new();
        w.insert("登录".to_string(), 100);
        w.insert("登陆".to_string(), 120);
        let mut o: HashMap<String, f64> = HashMap::new();
        o.insert("登录".to_string(), 2.0);
        o.insert("不存在的词".to_string(), 9.0);
        apply_overrides(&mut w, &o);
        assert_eq!(w["登录"], 200);
        assert_eq!(w["登陆"], 120);
        assert!(!w.contains_key("不存在的词"));
    }

    #[test]
    fn load_overrides_parses_and_rejects_bad_lines() {
        let p = std::env::temp_dir()
            .join(format!("rstype-overrides-parse-test-{}.tsv", std::process::id()));
        fs::write(&p, "# 注释\n\n登录\t2.0\n会议\t 1.5 \n").unwrap();
        let m = load_overrides(&p).expect("合法修正表应解析成功");
        assert_eq!(m.len(), 2);
        assert_eq!(m.get("登录"), Some(&2.0));
        assert_eq!(m.get("会议"), Some(&1.5));
        for bad in ["只有词\n", "登录\t-1\n", "登录\tabc\n", "登录\t2\t多余\n"] {
            fs::write(&p, bad).unwrap();
            assert!(load_overrides(&p).is_err(), "应拒绝非法行: {bad:?}");
        }
        let _ = fs::remove_file(&p);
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
