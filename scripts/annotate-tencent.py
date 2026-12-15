#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""给 rime-ice 的 tencent.dict.yaml 补注拼音，生成 rstype-dict 可读的三列 TSV。

rime-ice 的 tencent.dict.yaml 只有 `词<TAB>权重` 两列（依赖 Rime 运行时自动注音），
而 rstype-dict 需要显式拼音列。这里用 pypinyin（词组级注音，能处理多音词）补全第三列。

用法：
  python3 scripts/annotate-tencent.py [--in tencent.dict.yaml] [--out .cache/tencent.dict.yaml]
依赖：pypinyin（本机在 .cache/pylib 下，也可 pip install）。
"""
import argparse
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / ".cache" / "pylib"))
try:
    from pypinyin import lazy_pinyin
except ImportError:  # 允许使用系统已安装的 pypinyin
    from pypinyin import lazy_pinyin  # noqa: F401


def load_syllables():
    text = (ROOT / "crates" / "rstype-core" / "src" / "syllable.rs").read_text(encoding="utf-8")
    m = re.search(r"pub const SYLLABLES: &\[&str\] = &\[(.*?)\];", text, re.S)
    if not m:
        raise SystemExit("无法从 syllable.rs 解析音节表")
    return set(re.findall(r'"([a-z]+)"', m.group(1)))


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--in", dest="src", default=str(ROOT / ".cache/rime-ice/cn_dicts/tencent.dict.yaml"))
    ap.add_argument("--out", dest="out", default=str(ROOT / ".cache/tencent.dict.yaml"))
    args = ap.parse_args()
    syllables = load_syllables()
    src = Path(args.src)
    out = Path(args.out)
    lines = src.read_text(encoding="utf-8").splitlines()
    try:
        start = next(i for i, l in enumerate(lines) if l.strip() == "...") + 1
    except StopIteration:
        raise SystemExit(f"{src} 缺少 ... 正文分隔行")
    kept = skipped = 0
    out_lines = ["# annotated from rime-ice tencent.dict.yaml (pypinyin)", "..."]
    for raw in lines[start:]:
        line = raw.strip()
        if not line or line.startswith("#"):
            continue
        parts = line.split("\t")
        word = parts[0].strip()
        weight = parts[1].strip() if len(parts) > 1 and parts[1].strip() else "100"
        if not word or not re.fullmatch(r"[\u3400-\u9fff\uf900-\ufaff〇]+", word):
            skipped += 1
            continue
        try:
            py = lazy_pinyin(word)
        except Exception:
            skipped += 1
            continue
        if len(py) != len(word) or any(p not in syllables for p in py):
            skipped += 1
            continue
        out_lines.append(f"{word}\t{' '.join(py)}\t{weight}")
        kept += 1
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_text("\n".join(out_lines) + "\n", encoding="utf-8")
    print(f"tencent 注音完成: {out}  保留 {kept} 条，跳过 {skipped} 条")


if __name__ == "__main__":
    main()
