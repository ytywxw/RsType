#!/usr/bin/env python3
"""R-LM-02：字符级 n-gram 语言模型基线评估（离线重排实验，不改引擎排序）。

流程：
1. 用 `rstype-cli dump tools/eval/cases.tsv 10` 导出每例当前候选与分数；
2. 从本地语料（.cache/corpus/...，不随仓库分发）统计字符 1/2/3-gram，计算候选句的平均对数概率；
3. 在候选前 N 条上做简单重排：`rank_prior + alpha * lm_mean_logprob`（rank_prior = -当前名次），
   扫描 alpha 与当前基线比较首选命中；同时报告延迟（纯 Python 打分，作为成本上界）。
4. 只做评估，不修改引擎/候选排序；是否值得继续到轻量神经 LM（R-LM-03）由报告结论决定。

用法：
  python3 tools/eval/ngram_baseline.py --dump .cache/rlm02-dump.tsv \
      --corpus .cache/corpus/corpus_dialog.txt --max-chars 3000000 --top 10
"""
import argparse
import math
import pathlib
import sys
import time
from collections import Counter, defaultdict


def load_model(paths, max_chars):
    uni = Counter()
    bi = Counter()
    tri = Counter()
    bi_ctx = Counter()
    tri_ctx = Counter()
    total = 0
    used = 0
    for p in paths:
        try:
            with open(p, encoding="utf-8", errors="ignore") as f:
                for line in f:
                    chars = [c for c in line.strip() if not c.isspace()]
                    if not chars:
                        continue
                    prev2, prev1 = "<s>", "<s>"
                    for ch in chars:
                        uni[ch] += 1
                        bi[(prev1, ch)] += 1
                        tri[(prev2, prev1, ch)] += 1
                        bi_ctx[prev1] += 1
                        tri_ctx[(prev2, prev1)] += 1
                        prev2, prev1 = prev1, ch
                        total += 1
                        used += 1
                        if max_chars and used >= max_chars:
                            break
                    if max_chars and used >= max_chars:
                        break
        except OSError as e:
            print(f"读取语料 {p} 失败: {e}", file=sys.stderr)
        if max_chars and used >= max_chars:
            break
    if total == 0:
        raise SystemExit("语料为空，无法构建 n-gram 模型")
    vocab = len(uni)
    # 低阶平滑：未见字概率用 1/(V+1)
    return {
        "uni": uni, "bi": bi, "tri": tri, "bi_ctx": bi_ctx, "tri_ctx": tri_ctx,
        "V": vocab, "total": total, "chars": used,
    }


def score_text(model, text, logs):
    uni, bi, tri = model["uni"], model["bi"], model["tri"]
    bi_ctx, tri_ctx = model["bi_ctx"], model["tri_ctx"]
    V, total = model["V"], model["total"]
    chars = [c for c in text if not c.isspace()]
    if not chars:
        return 0.0
    s = 0.0
    prev2, prev1 = "<s>", "<s>"
    p_unk = 1.0 / (V + 1)
    for ch in chars:
        c3 = tri.get((prev2, prev1, ch), 0)
        c2 = bi.get((prev1, ch), 0)
        c1 = uni.get(ch, 0)
        ctx3 = tri_ctx.get((prev2, prev1), 0)
        ctx2 = bi_ctx.get(prev1, 0)
        p = 0.0
        if ctx3 > 0:
            p += 0.5 * c3 / ctx3
        if ctx2 > 0:
            p += 0.3 * c2 / ctx2
        p += 0.15 * (c1 + 0.5) / (total + 0.5 * (V + 1))
        p += 0.05 * p_unk
        if p <= 0.0:
            p = 1e-12
        s += logs(ch, p)
        prev2, prev1 = prev1, ch
    return s / len(chars)


def parse_dump(path, top_n):
    cases = []
    for line in open(path, encoding="utf-8"):
        line = line.rstrip("\n")
        if not line.strip():
            continue
        f = line.split("\t")
        if len(f) < 3:
            continue
        ok = f[0] == "1"
        zh, py = f[1], f[2]
        rest = f[3:]
        cands = []
        i = 0
        while i + 3 < len(rest) and len(cands) < top_n:
            cands.append((rest[i], float(rest[i + 1]), rest[i + 2], rest[i + 3]))
            i += 4
        cases.append({"ok": ok, "zh": zh, "py": py, "cands": cands})
    return cases


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--dump", default=".cache/rlm02-dump.tsv")
    ap.add_argument("--corpus", action="append", default=[])
    ap.add_argument("--max-chars", type=int, default=3_000_000)
    ap.add_argument("--top", type=int, default=10)
    ap.add_argument("--alphas", default="0.1,0.25,0.5,1,2,3,5")
    args = ap.parse_args()
    corpora = args.corpus or [
        p for p in [
            ".cache/corpus/corpus_dialog.txt",
            ".cache/corpus/corpus_wiki.txt",
        ] if pathlib.Path(p).exists()
    ]
    if not corpora:
        raise SystemExit("找不到本地语料（.cache/corpus/corpus_dialog.txt 等），请用 --corpus 指定")
    t0 = time.time()
    model = load_model(corpora, args.max_chars)
    build_s = time.time() - t0
    print(f"语料: {', '.join(corpora)}；使用 {model['chars']} 字，字表 {model['V']}，"
          f"bigram {len(model['bi'])}，trigram {len(model['tri'])}；建表 {build_s:.1f}s")
    cases = parse_dump(args.dump, args.top)
    if not cases:
        raise SystemExit("dump 为空")
    # 缓存每个候选的 LM 平均对数概率并计时
    pairs = set()
    for c in cases:
        for text, _s, _k, _cov in c["cands"]:
            pairs.add(text)
    t1 = time.time()
    score_cache = {}
    long_log = math.log
    for text in pairs:
        score_cache[text] = score_text(model, text, lambda _c, p: long_log(p))
    score_s = time.time() - t1
    score_ms = (score_s * 1000.0 / len(pairs)) if pairs else 0.0
    print(f"候选 {len(pairs)} 条，LM 打分总耗时 {score_s * 1000:.1f} ms，平均 {score_ms:.3f} ms/候选")
    base_hit = sum(1 for c in cases if c["cands"] and c["cands"][0][0] in c["zh"].split("|"))
    oracle = sum(1 for c in cases if any(x[0] in c["zh"].split("|") for x in c["cands"]))
    print(f"总用例 {len(cases)}；当前首选命中 {base_hit}/{len(cases)}；前 {args.top} 候选含正确项 {oracle}/{len(cases)}")
    alphas = [float(x) for x in args.alphas.split(",") if x.strip()]
    best = None
    for alpha in alphas:
        hits = 0
        fixed = []
        broken = []
        for c in cases:
            if not c["cands"]:
                continue
            acc = c["zh"].split("|")
            base = c["cands"][0][0] in acc
            best_i = 0
            best_score = -1e18
            for i, (text, _eng, _kind, _cov) in enumerate(c["cands"]):
                s = -i + alpha * score_cache.get(text, 0.0)
                if s > best_score:
                    best_score = s
                    best_i = i
            top = c["cands"][best_i][0]
            hit = top in acc
            if hit:
                hits += 1
            if hit and not base:
                fixed.append((c["zh"], c["py"], c["cands"][0][0], top))
            if base and not hit:
                broken.append((c["zh"], c["py"], c["cands"][0][0], top))
        delta = hits - base_hit
        print(f"alpha={alpha:<4} 命中 {hits}/{len(cases)}（{delta:+d}）修好 {len(fixed)} 弄坏 {len(broken)}")
        if best is None or hits > best[0] or (hits == best[0] and len(broken) < len(best[3])):
            best = (hits, alpha, fixed, broken)
    if best:
        hits, alpha, fixed, broken = best
        print(f"\n最佳 alpha={alpha}：命中 {hits}/{len(cases)}（基线 {base_hit}，{hits - base_hit:+d}）")
        for x in fixed[:8]:
            print("  + 修好:", x)
        for x in broken[:8]:
            print("  - 弄坏:", x)


if __name__ == "__main__":
    main()
