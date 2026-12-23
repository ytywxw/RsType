#!/usr/bin/env python3
"""整理 deb 的 Depends 字段（跨发行版兼容）。

用法：
  scripts/deb-deps.py <pkg> [<pkg> ...]   输入构建机 dpkg-query 解析出的直接依赖包名，输出 Depends 串
  scripts/deb-deps.py --self-test         离线自检

规则：
- 包内已自带私有库（如随包 libjson-c.so.4）不写系统依赖；
- 对在不同发行版间改名的包加备选（如 Debian 13 的 libgdk-pixbuf-2.0-0，Ubuntu 24.04 的 t64 包）；
- 必带 python3 与 python3-pyqt5；
- 去重、按包名排序，用 ", " 连接。
"""
import sys

# 构建机（如 Kylin V10）包名 → 跨发行版备选（新名在前，旧名保底）
ALTERNATIVES = {
    "libgdk-pixbuf2.0-0": "libgdk-pixbuf-2.0-0 | libgdk-pixbuf2.0-0",
    "libglib2.0-0": "libglib2.0-0t64 | libglib2.0-0",
    "libuv1": "libuv1t64 | libuv1",
}
# 随包自带私有 soname 对应的系统包名（不应写入 Depends）
BUNDLED_PACKAGES = {"libjson-c4"}
REQUIRED_EXTRA = ["python3", "python3-pyqt5"]


def normalize(packages):
    """把构建机包名列表整理为跨发行版 Depends 条目列表（已去重、排序）。"""
    out = {}
    for raw in packages:
        pkg = (raw or "").strip()
        if not pkg:
            continue
        if pkg in BUNDLED_PACKAGES:
            continue
        out[pkg] = ALTERNATIVES.get(pkg, pkg)
    for pkg in REQUIRED_EXTRA:
        out.setdefault(pkg, pkg)
    return [out[k] for k in sorted(out)]


def depends_string(packages):
    return ", ".join(normalize(packages))


def self_test():
    got = depends_string(["libc6", "libgdk-pixbuf2.0-0", "libjson-c4", "libc6", " libuv1 "])
    assert got.startswith("libc6, libgdk-pixbuf-2.0-0 | libgdk-pixbuf2.0-0"), got
    assert "libjson-c4" not in got, got
    assert "libuv1t64 | libuv1" in got, got
    assert "python3, python3-pyqt5" in got, got
    # 必带项去重且顺序稳定
    assert normalize(["python3", "libc6"]) == ["libc6", "python3", "python3-pyqt5"]
    # 备选条目按原包名排序（libgdk-pixbuf2.0-0 与 libglib2.0-0、libuv1）
    items = normalize(["libuv1", "libglib2.0-0", "libgdk-pixbuf2.0-0"])
    assert items == [
        "libgdk-pixbuf-2.0-0 | libgdk-pixbuf2.0-0",
        "libglib2.0-0t64 | libglib2.0-0",
        "libuv1t64 | libuv1",
        "python3",
        "python3-pyqt5",
    ], items
    print("deb-deps self-test ok")


def main(argv):
    args = [a for a in argv[1:] if a.strip()]
    if args == ["--self-test"]:
        self_test()
        return 0
    print(depends_string(args))
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
