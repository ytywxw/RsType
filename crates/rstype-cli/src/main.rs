//! rstype-cli：无需 fcitx5 即可试打引擎、看候选、测延迟。
//!
//! ```text
//! rstype-cli [--lexicon PATH] [--config PATH] type <拼音>
//! rstype-cli [--lexicon PATH] demo
//! rstype-cli [--lexicon PATH] bench [迭代次数]
//! rstype-cli [--lexicon PATH] eval <cases.tsv>       # 批量评测（首选命中）
//! rstype-cli [--lexicon PATH] dump <cases.tsv> [N]   # 导出每例前 N 候选与分数（TSV，离线 LM 评估用）
//! rstype-cli [--lexicon PATH] top-words  # 预生成 lexicon.bin.topwords 联想缓存
//! rstype-cli [--lexicon PATH] check-chars [8105.dict.yaml]
//! rstype-cli doctor
//! ```

use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Instant;

use rstype_config::Config;
use rstype_core::lexicon::Lexicon;
use rstype_core::{paths, Action, CandidateKind, Engine, Options, Phrases, UserModel};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut lexicon_arg: Option<PathBuf> = None;
    let mut config_arg: Option<PathBuf> = None;
    let mut rest: Vec<String> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--lexicon" => {
                lexicon_arg = args.get(i + 1).map(PathBuf::from);
                i += 2;
            }
            "--config" => {
                config_arg = args.get(i + 1).map(PathBuf::from);
                i += 2;
            }
            other => {
                rest.push(other.to_string());
                i += 1;
            }
        }
    }

    let cmd = rest.first().map(|s| s.as_str()).unwrap_or("help");
    let res = match cmd {
        "type" => cmd_type(&lexicon_arg, &config_arg, rest.get(1).map(|s| s.as_str()).unwrap_or("")),
        "demo" => cmd_demo(&lexicon_arg, &config_arg),
        "bench" => cmd_bench(&lexicon_arg, &config_arg, rest.get(1).and_then(|s| s.parse().ok()).unwrap_or(30)),
        "eval" => cmd_eval(&lexicon_arg, &config_arg, rest.get(1).map(|s| s.as_str()).unwrap_or(""), false, 0),
        "dump" => cmd_eval(
            &lexicon_arg,
            &config_arg,
            rest.get(1).map(|s| s.as_str()).unwrap_or(""),
            true,
            rest.get(2).and_then(|s| s.parse().ok()).unwrap_or(10),
        ),
        "top-words" => cmd_top_words(&lexicon_arg),
        "doctor" => cmd_doctor(&lexicon_arg, &config_arg),
        "check-chars" => cmd_check_chars(
            &lexicon_arg,
            rest.get(1).map(|s| s.as_str()).unwrap_or(".cache/rime-ice/cn_dicts/8105.dict.yaml"),
        ),
        _ => {
            eprintln!("用法:\n  rstype-cli [--lexicon PATH] [--config PATH] type <拼音>\n  rstype-cli [--lexicon PATH] demo\n  rstype-cli [--lexicon PATH] bench [迭代次数]\n  rstype-cli [--lexicon PATH] top-words\n  rstype-cli [--lexicon PATH] check-chars [8105.dict.yaml]\n  rstype-cli doctor");
            return ExitCode::FAILURE;
        }
    };
    match res {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("错误: {e}");
            ExitCode::FAILURE
        }
    }
}

fn find_lexicon(arg: &Option<PathBuf>) -> Option<PathBuf> {
    if let Some(p) = arg {
        return Some(p.clone());
    }
    paths::lexicon_candidates().into_iter().find(|p| p.exists())
}

fn load_engine(lexicon_arg: &Option<PathBuf>, config_arg: &Option<PathBuf>) -> Result<Engine, String> {
    let path = find_lexicon(lexicon_arg).ok_or_else(|| "找不到 lexicon.bin，请先运行 rstype-dict build 或用 --lexicon 指定".to_string())?;
    let lex = Lexicon::load(&path).map_err(|e| format!("加载词库 {} 失败: {e}", path.display()))?;
    let cfg_path = match config_arg.clone() {
        Some(p) => p,
        None => {
            // RF-03：规范路径 ~/.config/rstype/rstype.conf；首次读取时从旧路径只读迁移
            let _ = rstype_config::migrate_legacy_config_if_needed();
            paths::config_path()
        }
    };
    let cfg = if cfg_path.exists() { Config::load(&cfg_path) } else { Config::default() };
    let options: Options = cfg.to_options();
    // R-32/WP-08：按配置加载输入方案（双拼映射 / 五笔码表）；缺失或损坏时提示并回退全拼
    let mut scheme = None;
    let mut scheme_id = "full".to_string();
    if !cfg.scheme.is_empty() && cfg.scheme != "full" {
        match rstype_core::scheme::load_scheme_any(&cfg.scheme, None) {
            Ok(s) => {
                scheme_id = s.id().to_string();
                scheme = Some(s);
            }
            Err(e) => eprintln!("rstype: {e}"),
        }
    }
    let user_path = if scheme_id == "full" {
        paths::user_model_path()
    } else {
        paths::data_dir().join(format!("user-{scheme_id}.tsv"))
    };
    let mut engine = Engine::new(Arc::new(lex), options)
        .with_user(UserModel::load(&user_path))
        .with_phrases(Phrases::load(&paths::phrases_path()));
    if let Some(s) = scheme {
        engine.set_scheme(Some(s));
    }
    if cfg.traditional_output {
        match rstype_core::traditional::load_trad_default(None) {
            Ok(t) => engine.set_traditional_table(Some(Arc::new(t))),
            Err(e) => eprintln!("rstype: 繁体映射表不可用，回退简体输出（{e}）"),
        }
    }
    if cfg.umode_enabled {
        match rstype_core::glyph::load_glyph_default(None) {
            Ok(g) => engine.set_glyph(Some(Arc::new(g))),
            Err(e) => eprintln!("rstype: {e}"),
        }
    }
    Ok(engine)
}

fn kind_name(k: CandidateKind) -> &'static str {
    match k {
        CandidateKind::Phrase => "常用语",
        CandidateKind::Sentence => "整句",
        CandidateKind::Word => "词",
        CandidateKind::Char => "单字",
    }
}

fn kind_tag(k: CandidateKind) -> &'static str {
    match k {
        CandidateKind::Phrase => "P",
        CandidateKind::Sentence => "S",
        CandidateKind::Word => "W",
        CandidateKind::Char => "C",
    }
}

fn cmd_type(lexicon_arg: &Option<PathBuf>, config_arg: &Option<PathBuf>, input: &str) -> Result<(), String> {
    let mut e = load_engine(lexicon_arg, config_arg)?;
    let t0 = Instant::now();
    let mut committed: Vec<String> = Vec::new();
    for c in input.chars() {
        if let Action::Commit(text) = e.process_char(c) {
            committed.push(text);
        }
    }
    let elapsed = t0.elapsed();
    println!("输入: {input}");
    let scheme_label = match e.scheme() {
        Some(s) => format!("{}（{}）", s.name(), s.id()),
        None => "全拼".to_string(),
    };
    println!("方案: {scheme_label}");
    if !committed.is_empty() {
        println!("上屏: {}", committed.join(""));
    }
    if let Some(h) = e.hint_text() {
        if !h.is_empty() {
            println!("提示: {}", h.replace('\n', " / "));
        }
    }
    println!("预编辑: {}", e.preedit());
    println!("候选 ({} 个，{:.2} ms):", e.candidates().len(), elapsed.as_secs_f64() * 1000.0);
    for (i, c) in e.candidates().iter().enumerate() {
        let page = i / e.page_size();
        let idx = i % e.page_size() + 1;
        let page_mark = if page == 0 { String::new() } else { format!("(第{}页) ", page + 1) };
        let comment = match c.comment.as_deref() {
            Some(cm) if !cm.is_empty() => format!("  码: {cm}"),
            _ => String::new(),
        };
        println!(
            "  {page_mark}{idx}. [{}] {}  ({:.2}){comment}",
            kind_tag(c.kind),
            e.output_text(&c.text).replace('\n', "⏎"),
            c.score
        );
        if i >= 319 {
            break;
        }
    }
    let _ = kind_name;
    Ok(())
}

/// 批量评测：按 `期望<TAB>拼音` 逐条输入，输出首选命中（`X` 行与汇总），供 `scripts/eval-cases.sh` 快速跑全量。
/// `dump=true` 时改为输出 TSV：`ok<TAB>期望<TAB>拼音<TAB>` 后每个候选 4 列（文本/分数/类型 S|W|C|P/consumed），最多 top_n 个，供 R-LM-02 离线重排评估。
fn cmd_eval(
    lexicon_arg: &Option<PathBuf>,
    config_arg: &Option<PathBuf>,
    cases_path: &str,
    dump: bool,
    top_n: usize,
) -> Result<(), String> {
    let mut e = load_engine(lexicon_arg, config_arg)?;
    let text = std::fs::read_to_string(cases_path)
        .map_err(|err| format!("读取评测集 {cases_path} 失败: {err}"))?;
    let mut ok = 0usize;
    let mut total = 0usize;
    for raw in text.lines() {
        let line = raw.trim_end_matches('\r');
        if line.trim().is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((zh, py)) = line.split_once('\t') else {
            continue;
        };
        total += 1;
        let _ = e.cancel();
        let mut committed = false;
        for c in py.trim().chars() {
            if matches!(e.process_char(c), Action::Commit(_)) {
                committed = true;
            }
        }
        let cands: Vec<String> = if committed {
            Vec::new()
        } else {
            e.candidates().iter().map(|c| e.output_text(&c.text).replace('\n', "⏎")).collect()
        };
        let top = cands.first().cloned().unwrap_or_default();
        let hit = zh.split('|').any(|a| a == top);
        if hit {
            ok += 1;
        }
        if dump {
            let mut fields = vec![
                if hit { "1".to_string() } else { "0".to_string() },
                zh.to_string(),
                py.trim().to_string(),
            ];
            for c in e.candidates().iter().take(top_n) {
                fields.push(e.output_text(&c.text).replace('\n', "⏎").replace('\t', " "));
                fields.push(format!("{:.6}", c.score));
                fields.push(kind_tag(c.kind).to_string());
                fields.push(c.consumed.to_string());
            }
            println!("{}", fields.join("\t"));
        } else if !hit {
            let preview: Vec<&str> = cands.iter().take(3).map(|s| s.as_str()).collect();
            println!("X {} [{}] -> {}", zh, py.trim(), preview.join(" / "));
        }
    }
    let _ = e.cancel();
    if !dump {
        println!("== {ok}/{total} 首选命中 ==");
    }
    Ok(())
}

fn cmd_check_chars(lexicon_arg: &Option<PathBuf>, dict_path: &str) -> Result<(), String> {
    let path = find_lexicon(lexicon_arg).ok_or_else(|| "找不到 lexicon.bin".to_string())?;
    let lex = Arc::new(Lexicon::load(&path).map_err(|e| format!("加载词库 {} 失败: {e}", path.display()))?);
    let text = std::fs::read_to_string(dict_path).map_err(|e| format!("读取字表 {dict_path} 失败: {e}"))?;
    let mut by_syl: BTreeMap<String, Vec<char>> = BTreeMap::new();
    let mut started = false;
    for raw in text.lines() {
        let line = raw.trim_end_matches('\r');
        if !started {
            if line.trim() == "..." {
                started = true;
            }
            continue;
        }
        let s = line.trim();
        if s.is_empty() || s.starts_with('#') {
            continue;
        }
        let parts: Vec<&str> = s.split('\t').collect();
        if parts.len() < 2 {
            continue;
        }
        let mut chars = parts[0].chars();
        let (Some(ch), None) = (chars.next(), chars.next()) else { continue };
        let syl = parts[1].trim();
        if syl.is_empty() || syl.contains(' ') {
            continue;
        }
        let v = by_syl.entry(syl.to_string()).or_default();
        if !v.contains(&ch) {
            v.push(ch);
        }
    }
    if by_syl.is_empty() {
        return Err(format!("字表 {dict_path} 没有解析到条目"));
    }
    let total_chars: usize = by_syl.values().map(|v| v.len()).sum();
    let mut missing: Vec<(String, Vec<char>)> = Vec::new();
    for (syl, chars) in &by_syl {
        let mut e = Engine::new(lex.clone(), Options::default());
        for c in syl.chars() {
            e.process_char(c);
        }
        let cands: HashSet<&str> = e.candidates().iter().map(|c| c.text.as_str()).collect();
        let miss: Vec<char> = chars.iter().copied().filter(|c| {
            let mut buf = [0u8; 4];
            !cands.contains(c.encode_utf8(&mut buf) as &str)
        }).collect();
        if !miss.is_empty() {
            missing.push((syl.clone(), miss));
        }
    }
    println!(
        "单字候选覆盖检查：音节 {} 个，字表单字（去重）{} 个，缺失音节 {} 个",
        by_syl.len(),
        total_chars,
        missing.len()
    );
    for (syl, miss) in &missing {
        let chars: String = miss.iter().collect();
        println!("  缺失 {syl}: {chars}");
    }
    if missing.is_empty() {
        println!("全部单字都能在对应音节候选中找到。");
        Ok(())
    } else {
        Err(format!("有 {} 个音节缺少单字候选", missing.len()))
    }
}

fn cmd_demo(lexicon_arg: &Option<PathBuf>, config_arg: &Option<PathBuf>) -> Result<(), String> {
    let cases: &[(&str, &str)] = &[
        ("xiangquzijieshangban", "想去字节上班"),
        ("nihao", "你好"),
        ("zhongguo", "中国"),
        ("beijingdaxue", "北京大学"),
        ("bjdx", "北京大学"),
        ("zhongg", "中国（半成品）"),
        ("shurufa", "输入法"),
        ("github", "GitHub（中英混打）"),
        ("xi'an", "西安（隔音符）"),
        ("xinwen", "新闻"),
        ("qingchuli", "请处理"),
        ("qingchuliyixia", "请处理一下"),
        ("mingtiangaishangbanle", "明天该上班了"),
        ("gaishangbanle", "该上班了"),
        ("nizaiganma", "你在干嘛"),
        ("jintiantianqizhenhaowomenyiqiqugongyuanba", "今天天气真好我们一起去公园吧"),
        ("v=1+2*3", "7（计算器）"),
        ("nihso", "你好（错键还原）"),
    ];
    let mut failed = 0;
    for (input, expect) in cases {
        let mut e = load_engine(lexicon_arg, config_arg)?;
        for c in input.chars() {
            e.process_char(c);
        }
        let t = e.candidates().iter().take(5).map(|c| c.text.clone()).collect::<Vec<_>>();
        let ok = t.first().map(|x| x == expect || expect.starts_with(x.as_str())).unwrap_or(false);
        if !ok {
            failed += 1;
        }
        println!(
            "{} {} -> {:?}  预编辑: {}",
            if ok { "✓" } else { "✗" },
            input,
            t,
            e.preedit()
        );
        if !ok {
            println!("    期望: {expect}");
        }
    }
    println!("\n{} 个用例，{} 个通过", cases.len(), cases.len() - failed);
    if failed > 0 {
        Err(format!("{failed} 个用例未通过"))
    } else {
        Ok(())
    }
}

fn cmd_bench(lexicon_arg: &Option<PathBuf>, config_arg: &Option<PathBuf>, iters: usize) -> Result<(), String> {
    let t0 = Instant::now();
    let mut e = load_engine(lexicon_arg, config_arg)?;
    let load_ms = t0.elapsed().as_secs_f64() * 1000.0;
    println!("词库加载: {:.1} ms", load_ms);
    // 首次联想需要扫描词条构建 top_words 缓存，单独测一次避免混入逐键延迟
    e.cancel();
    let t_assoc = Instant::now();
    for c in "nihao".chars() {
        e.process_char(c);
    }
    e.commit_current();
    let _ = e.start_associations();
    println!("首次联想（top_words 预计算）: {:.1} ms", t_assoc.elapsed().as_secs_f64() * 1000.0);
    e.cancel();
    let samples = [
        "xiangquzijieshangban",
        "jintiantianqizhenhaowomenyiqiqugongyuanba",
        "zhongguorenminjiefangjunjunren",
        "shurufashurufashurufa",
        "nihao",
        "zhegegongnengshiyongshenmedeyuanli",
        "bjdx",
        "github",
    ];
    let mut all: Vec<f64> = Vec::with_capacity(iters * samples.len());
    for _ in 0..iters {
        for s in &samples {
            e.cancel();
            let t = Instant::now();
            for c in s.chars() {
                e.process_char(c);
            }
            all.push(t.elapsed().as_secs_f64() * 1000.0);
        }
    }
    e.cancel();
    all.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let p = |q: f64| all[((all.len() as f64 - 1.0) * q) as usize];
    println!(
        "整串按键（含每键重算）: n={}  P50={:.2}ms  P90={:.2}ms  P99={:.2}ms  max={:.2}ms",
        all.len(),
        p(0.50),
        p(0.90),
        p(0.99),
        *all.last().unwrap()
    );
    // 单键延迟：取长句每按一个键的耗时
    let s = "xiangquzijieshangban";
    let mut per_key: Vec<f64> = Vec::new();
    for _ in 0..iters * 5 {
        e.cancel();
        for c in s.chars() {
            let t = Instant::now();
            e.process_char(c);
            per_key.push(t.elapsed().as_secs_f64() * 1000.0);
        }
    }
    e.cancel();
    per_key.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let p2 = |q: f64| per_key[((per_key.len() as f64 - 1.0) * q) as usize];
    println!(
        "单键（长句逐键）: n={}  P50={:.2}ms  P90={:.2}ms  P99={:.2}ms  max={:.2}ms",
        per_key.len(),
        p2(0.50),
        p2(0.90),
        p2(0.99),
        *per_key.last().unwrap()
    );
    Ok(())
}

fn cmd_top_words(lexicon_arg: &Option<PathBuf>) -> Result<(), String> {
    let path = find_lexicon(lexicon_arg)
        .ok_or_else(|| "找不到 lexicon.bin，请用 --lexicon 指定".to_string())?;
    let t0 = Instant::now();
    let lex = Lexicon::load(&path).map_err(|e| format!("加载词库 {} 失败: {e}", path.display()))?;
    let load_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let t1 = Instant::now();
    let n = lex
        .write_top_words_cache(&path)
        .map_err(|e| format!("写入 topwords 缓存失败: {e}"))?;
    let mut side = path.as_os_str().to_os_string();
    side.push(".topwords");
    println!(
        "已生成 {}（{} 个常用词，扫描 {:.1} ms，加载 {:.1} ms）",
        PathBuf::from(side).display(),
        n,
        t1.elapsed().as_secs_f64() * 1000.0,
        load_ms
    );
    Ok(())
}

fn cmd_doctor(_lexicon_arg: &Option<PathBuf>, _config_arg: &Option<PathBuf>) -> Result<(), String> {
    rstype_config::doctor::run()
}
