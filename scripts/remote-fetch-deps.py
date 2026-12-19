#!/usr/bin/env python3
"""下载目标发行版 amd64 / arm64 打包构建依赖（dev 包 + 构建工具）的 .deb 到目录。

用途：远程构建机可能无法访问 apt 源或经常更换；在开发机按目标发行版对应架构的
apt 源一次性把 fcitx5 / addon 构建所需 dev 包与工具下载好，随源码一起传到目标机
解包到 .cache/sysroot 使用（见 scripts/remote-build.sh）。

apt 源通过 `--repo URL SUITE [COMP...]` 或 `--repos-file FILE` 提供（FILE 每行同 apt
`sources.list` 的 `URL SUITE [COMP...]`，可带 `deb` 前缀；默认组件 main）。脚本不内置
任何镜像地址或发行版仓库名；`scripts/package-deb-remote.sh` 会自动从目标机
`/etc/apt/sources.list*` 提取。

只使用 Python 标准库；默认绕过 http_proxy（内网/镜像源通常直连）。
"""
import argparse
import gzip
import hashlib
import os
import re
import sys
import time
import urllib.parse
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent

# 与 scripts/build-fcitx5-dev.sh 的 DEB_PACKAGES 保持一致（缺失任一包会在该脚本报错），
# 再补上目标机精简系统里没有、但 fcitx5 构建需要的 dev 包与构建工具。
PACKAGES = [
    name
    for line in """
# build-fcitx5-dev.sh DEB_PACKAGES
extra-cmake-modules libcairo2-dev libdatrie-dev libdbus-1-dev libenchant-2-dev
libexpat1-dev libfmt-dev libfontconfig1-dev libfreetype6-dev libfribidi-dev
libgdk-pixbuf2.0-dev libgraphite2-dev libharfbuzz-dev libjson-c-dev
libpango1.0-dev libpixman-1-dev libpthread-stubs0-dev libsystemd-dev libthai-dev
libuv1-dev libx11-dev libxau-dev libxcb1-dev libxcb-cursor-dev libxcb-ewmh-dev
libxcb-icccm4-dev libxcb-image0-dev libxcb-imdkit-dev libxcb-keysyms1-dev
libxcb-randr0-dev libxcb-render0-dev libxcb-shape0-dev libxcb-shm0-dev
libxcb-util-dev libxcb-xfixes0-dev libxcb-xinerama0-dev libxcb-xkb-dev
libxdmcp-dev libxext-dev libxkbcommon-dev libxkbcommon-x11-dev libxkbfile-dev
libxrender-dev zlib1g-dev
# GLib / SELinux / 基础头文件（原开发机系统自带，精简系统需要随 sysroot 提供）
libglib2.0-dev libffi-dev libmount-dev libpcre2-dev uuid-dev libselinux1-dev
libblkid-dev libpng-dev
# 构建工具与运行时
cmake cmake-data ninja-build pkg-config librhash0
# pkg-config 传递依赖 / 过渡包对应的真实包（Kylin 把 libfreetype-dev 拆出）
x11proto-dev libpcre3-dev libpcre3 xtrans-dev xcb-proto
libfreetype-dev libsepol1-dev libxft-dev
""".splitlines()
    for name in line.split("#", 1)[0].split()
]

OPENER = urllib.request.build_opener(urllib.request.ProxyHandler({}))


def parse_repo_line(line):
    """解析一行 apt 源（`URL SUITE [COMP...]` 或 `deb [opts] URL SUITE [COMP...]`）。

    返回 (url, suite, comps) 或 None（注释/空行/无法解析）。
    """
    tokens = line.split("#", 1)[0].split()
    if not tokens:
        return None
    if tokens[0] in ("deb", "deb-src"):
        tokens = tokens[1:]
    # 跳过 [arch=...] 等选项块
    if tokens and tokens[0].startswith("["):
        while tokens and not tokens[0].endswith("]"):
            tokens = tokens[1:]
        tokens = tokens[1:]
    if len(tokens) < 2:
        return None
    url, suite = tokens[0].rstrip("/"), tokens[1]
    comps = tokens[2:] or ["main"]
    if not re.match(r"^https?://", url):
        return None
    return url, suite, comps


def collect_repos(args):
    entries = []
    for spec in args.repo or []:
        parsed = parse_repo_line(" ".join(spec))
        if parsed is None:
            die(f"无法解析 --repo 参数: {' '.join(spec)}（格式: URL SUITE [COMP...]）")
        entries.append(parsed)
    repos_file = args.repos_file or os.environ.get("RSTYPE_REPOS_FILE", "") \
        or os.environ.get("RSTYPE_ARM64_REPOS_FILE", "")
    if repos_file:
        p = Path(repos_file)
        if not p.is_file():
            die(f"apt 源文件不存在: {repos_file}")
        for line in p.read_text(encoding="utf-8").splitlines():
            parsed = parse_repo_line(line)
            if parsed is not None:
                entries.append(parsed)
    if not entries:
        die("缺少目标架构 apt 源：请用 --repo URL SUITE [COMP...]、--repos-file FILE "
            "或环境变量 RSTYPE_REPOS_FILE 提供（格式同 sources.list）")
    # 去重并保持顺序
    seen = set()
    out = []
    for url, suite, comps in entries:
        key = (url, suite, tuple(comps))
        if key not in seen:
            seen.add(key)
            out.append((url, suite, comps))
    return out


def _repo_key(url, suite, comp):
    digest = hashlib.sha1(url.encode("utf-8")).hexdigest()[:10]
    name = os.path.basename(urllib.parse.urlparse(url).path) or "repo"
    name = re.sub(r"[^A-Za-z0-9._-]+", "_", name)[:40]
    return f"{name}_{digest}_{suite}_{comp}"


def die(msg):
    print(f"错误: {msg}", file=sys.stderr)
    sys.exit(1)


def fetch(url, dst=None, timeout=120):
    last = None
    for attempt in range(3):
        try:
            with OPENER.open(url, timeout=timeout) as resp:
                data = resp.read()
            if dst is not None:
                tmp = str(dst) + ".part"
                with open(tmp, "wb") as f:
                    f.write(data)
                os.replace(tmp, dst)
            return data
        except Exception as exc:  # noqa: BLE001
            last = exc
            if attempt < 2:
                time.sleep(1 + attempt)
    if dst is not None and os.path.exists(str(dst) + ".part"):
        try:
            os.unlink(str(dst) + ".part")
        except OSError:
            pass
    raise RuntimeError(f"{url}: {last}")


def _char_order(ch):
    if ch == "~":
        return -1
    if ch.isalpha():
        return ord(ch)
    return ord(ch) + 256


def _verrevcmp(a, b):
    i = j = 0
    la, lb = len(a), len(b)
    while i < la or j < lb:
        first_diff = 0
        while (i < la and not a[i].isdigit()) or (j < lb and not b[j].isdigit()):
            ac = _char_order(a[i]) if i < la and not a[i].isdigit() else 0
            bc = _char_order(b[j]) if j < lb and not b[j].isdigit() else 0
            if ac != bc:
                return ac - bc
            i += 1
            j += 1
        while i < la and a[i] == "0":
            i += 1
        while j < lb and b[j] == "0":
            j += 1
        while i < la and a[i].isdigit() and j < lb and b[j].isdigit():
            if not first_diff:
                first_diff = ord(a[i]) - ord(b[j])
            i += 1
            j += 1
        if i < la and a[i].isdigit():
            return 1
        if j < lb and b[j].isdigit():
            return -1
        if first_diff:
            return first_diff
    return 0


def _split_version(v):
    epoch = 0
    if ":" in v:
        e, v = v.split(":", 1)
        epoch = int(e)
    if "-" in v:
        upstream, revision = v.rsplit("-", 1)
    else:
        upstream, revision = v, ""
    return epoch, upstream, revision


def ver_cmp(a, b):
    ea, ua, ra = _split_version(a)
    eb, ub, rb = _split_version(b)
    if ea != eb:
        return -1 if ea < eb else 1
    r = _verrevcmp(ua, ub)
    if r:
        return r
    return _verrevcmp(ra, rb)


class _VersionKey:
    __slots__ = ("v",)

    def __init__(self, v):
        self.v = v

    def __lt__(self, other):
        return ver_cmp(self.v, other.v) < 0


def parse_packages(text, repo_url, arch):
    entries = {}
    for stanza in text.split("\n\n"):
        if not stanza.strip():
            continue
        fields = {}
        key = None
        for line in stanza.splitlines():
            if line and line[0] in " \t":
                if key:
                    fields[key] += "\n" + line.strip()
            elif ":" in line:
                k, _, v = line.partition(":")
                key = k.strip()
                fields[key] = v.strip()
        name = fields.get("Package")
        if not name or "Filename" not in fields:
            continue
        if fields.get("Architecture") not in (arch, "all"):
            continue
        fields["_repo"] = repo_url
        entries.setdefault(name, []).append(fields)
    return entries


def main():
    ap = argparse.ArgumentParser(description="下载目标架构打包构建依赖 .deb")
    ap.add_argument("--arch", choices=("amd64", "arm64"), default=os.environ.get("RSTYPE_TARGET_ARCH", "amd64"),
                    help="目标 Debian 架构：amd64（x86_64）或 arm64（aarch64），默认 amd64")
    ap.add_argument("--repo", action="append", nargs="+", metavar=("URL", "SUITE"),
                    help="apt 仓库（格式: URL SUITE [COMP...]，可重复）")
    ap.add_argument("--repos-file", default="",
                    help="apt 源列表文件（每行 URL SUITE [COMP...]，可带 deb 前缀；"
                         "或设 RSTYPE_REPOS_FILE）")
    ap.add_argument("--out", default=str(ROOT / ".cache" / "remote-deps"),
                    help="输出目录（默认 .cache/remote-deps）")
    ap.add_argument("--index-dir", default="",
                    help="索引缓存目录（默认输出目录旁的 indices/；上传下游时建议放在上传目录之外）")
    args = ap.parse_args()
    arch = args.arch

    repos = collect_repos(args)
    out = Path(args.out)
    out.mkdir(parents=True, exist_ok=True)
    idx_dir = Path(args.index_dir) if args.index_dir else out.parent / "indices"
    idx_dir.mkdir(parents=True, exist_ok=True)

    allpkgs = {}
    for repo_url, suite, comps in repos:
        for comp in comps:
            url = f"{repo_url}/dists/{suite}/{comp}/binary-{arch}/Packages.gz"
            cache = idx_dir / f"{_repo_key(repo_url, suite, comp)}_{arch}.text"
            try:
                raw = fetch(url, timeout=180)
                text = gzip.decompress(raw).decode("utf-8", "replace")
                cache.write_text(text, encoding="utf-8")
            except Exception as exc:  # noqa: BLE001
                if cache.exists():
                    print(f"警告: 索引下载失败，复用缓存 {url}: {exc}", file=sys.stderr)
                    text = cache.read_text(encoding="utf-8")
                else:
                    print(f"跳过索引 {url}: {exc}", file=sys.stderr)
                    continue
            entries = parse_packages(text, repo_url, arch)
            for name, rows in entries.items():
                allpkgs.setdefault(name, []).extend(rows)

    missing = [p for p in PACKAGES if not allpkgs.get(p)]
    if missing:
        die(f"以下包在 {arch} 索引中不存在（检查 apt 源 URL/发行版/组件）: " + " ".join(missing))

    plan = []
    for name in dict.fromkeys(PACKAGES):
        row = max(allpkgs[name], key=lambda e: _VersionKey(e["Version"]))
        filename = os.path.basename(urllib.parse.unquote(row["Filename"]))
        if not filename.startswith(name + "_"):
            filename = f"{name}_{row['Version']}_{row['Architecture']}.deb"
        plan.append((name, row, filename))
    # 输出目录只保留本次解析出的准确版本集合，避免旧版本/旧架构 .deb 残留被一并解压
    planned_names = {filename for _, _, filename in plan}
    for existing in out.glob("*.deb"):
        if existing.name not in planned_names:
            existing.unlink()

    failed = []
    downloaded = 0
    for name, row, filename in plan:
        dst = out / filename
        if dst.exists() and dst.stat().st_size > 0:
            with open(dst, "rb") as f:
                magic = f.read(8)
            if magic == b"!<arch>\n":
                continue
            dst.unlink()
        url = f"{row['_repo']}/{row['Filename']}"
        try:
            fetch(url, dst=dst, timeout=180)
            with open(dst, "rb") as f:
                if f.read(8) != b"!<arch>\n":
                    raise RuntimeError("下载内容不是 .deb")
            downloaded += 1
        except Exception as exc:  # noqa: BLE001
            failed.append((name, str(exc)))
            if dst.exists():
                dst.unlink()

    if failed:
        for name, err in failed:
            print(f"错误: {name}: {err}", file=sys.stderr)
        die(f"{len(failed)} 个依赖下载失败")
    total = len(list(out.glob("*.deb")))
    print(f"完成: {out}（{arch}）共 {total} 个 .deb（本次新下载 {downloaded} 个）")


if __name__ == "__main__":
    main()
