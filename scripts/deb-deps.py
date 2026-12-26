#!/usr/bin/env python3
"""整理 deb 的 Depends 字段（跨发行版兼容）。

用法：
  scripts/deb-deps.py <pkg> [<pkg> ...]   输入构建机 dpkg-query 解析出的直接依赖包名，输出 Depends 串
  scripts/deb-deps.py --self-test         离线自检

规则：
- 包内已自带私有库（如随包 libjson-c.so.4）不写系统依赖；
- 对在不同发行版间改名的包加备选（如 Debian 13 的 libgdk-pixbuf-2.0-0、Qt5 的 t64 改名包）；
- 必带 python3 与 python3-pyqt5；
- 去重、按包名排序，用 ", " 连接。
辅助查询（供 package-deb.sh 依赖检查/收集兜底）：
  --soname <soname>    查询 soname 对应的系统包名（构建机未装运行库时仍可生成 Depends）
  --list-sonames       列出全部已知 soname（每行一个）
"""
import re
import sys

# 构建机（如 Kylin V10）包名 → 跨发行版备选（新名在前，旧名保底）
ALTERNATIVES = {
    "libgdk-pixbuf2.0-0": "libgdk-pixbuf-2.0-0 | libgdk-pixbuf2.0-0",
    "libglib2.0-0": "libglib2.0-0t64 | libglib2.0-0",
    "libuv1": "libuv1t64 | libuv1",
    "libpng16-16": "libpng16-16t64 | libpng16-16",
    # Qt5 前端插件直接依赖的 Qt5 库（Ubuntu 24.04 / Debian 13 起 t64 改名）
    "libqt5core5a": "libqt5core5t64 | libqt5core5a",
    "libqt5dbus5": "libqt5dbus5t64 | libqt5dbus5",
    "libqt5gui5": "libqt5gui5t64 | libqt5gui5",
    "libqt5widgets5": "libqt5widgets5t64 | libqt5widgets5",
    "libqt5core5t64": "libqt5core5t64 | libqt5core5a",
    "libqt5dbus5t64": "libqt5dbus5t64 | libqt5dbus5",
    "libqt5gui5t64": "libqt5gui5t64 | libqt5gui5",
    "libqt5widgets5t64": "libqt5widgets5t64 | libqt5widgets5",
}
# 直接 NEEDED soname → 系统包名（用于构建机未安装运行库时仍能生成 Depends 与放行完整性检查；
# 例如干净构建机未装 libxcb-ewmh2，VM-FIX-09）。包名可用 ALTERNATIVES 进一步展开备选。
SONAME_PACKAGES = {
    "libX11.so.6": "libx11-6",
    "libX11-xcb.so.1": "libx11-xcb1",
    "libXau.so.6": "libxau6",
    "libXdmcp.so.6": "libxdmcp6",
    "libXext.so.6": "libxext6",
    "libXrender.so.1": "libxrender1",
    "libICE.so.6": "libice6",
    "libSM.so.6": "libsm6",
    "libxcb.so.1": "libxcb1",
    "libxcb-cursor.so.0": "libxcb-cursor0",
    "libxcb-ewmh.so.2": "libxcb-ewmh2",
    "libxcb-icccm.so.4": "libxcb-icccm4",
    "libxcb-image.so.0": "libxcb-image0",
    "libxcb-keysyms.so.1": "libxcb-keysyms1",
    "libxcb-randr.so.0": "libxcb-randr0",
    "libxcb-render.so.0": "libxcb-render0",
    "libxcb-render-util.so.0": "libxcb-render-util0",
    "libxcb-shape.so.0": "libxcb-shape0",
    "libxcb-shm.so.0": "libxcb-shm0",
    "libxcb-util.so.1": "libxcb-util1",
    "libxcb-xfixes.so.0": "libxcb-xfixes0",
    "libxcb-xinerama.so.0": "libxcb-xinerama0",
    "libxcb-xkb.so.1": "libxcb-xkb1",
    "libxkbcommon.so.0": "libxkbcommon0",
    "libxkbcommon-x11.so.0": "libxkbcommon-x11-0",
    "libxkbfile.so.1": "libxkbfile1",
    "libdbus-1.so.3": "libdbus-1-3",
    "libsystemd.so.0": "libsystemd0",
    "libexpat.so.1": "libexpat1",
    "libfontconfig.so.1": "libfontconfig1",
    "libfreetype.so.6": "libfreetype6",
    "libz.so.1": "zlib1g",
    "libpng16.so.16": "libpng16-16",
    "libwebp.so.7": "libwebp7",
    "libbrotlidec.so.1": "libbrotli1",
    "libbrotlicommon.so.1": "libbrotli1",
    "libglib-2.0.so.0": "libglib2.0-0",
    "libgobject-2.0.so.0": "libglib2.0-0",
    "libgmodule-2.0.so.0": "libglib2.0-0",
    "libgio-2.0.so.0": "libglib2.0-0",
    "libgdk_pixbuf-2.0.so.0": "libgdk-pixbuf2.0-0",
    "libpango-1.0.so.0": "libpango-1.0-0",
    "libpangocairo-1.0.so.0": "libpangocairo-1.0-0",
    "libcairo.so.2": "libcairo2",
    "libharfbuzz.so.0": "libharfbuzz0b",
    "libfribidi.so.0": "libfribidi0",
    "libthai.so.0": "libthai0",
    "libdatrie.so.1": "libdatrie1",
    "libgraphite2.so.3": "libgraphite2-3",
    "libuv.so.1": "libuv1",
    "libenchant-2.so.2": "libenchant-2-2",
    "libjson-c.so.5": "libjson-c5",
    "libjson-c.so.4": "libjson-c4",
    "libQt5Core.so.5": "libqt5core5a",
    "libQt5DBus.so.5": "libqt5dbus5",
    "libQt5Gui.so.5": "libqt5gui5",
    "libQt5Widgets.so.5": "libqt5widgets5",
}

# 随包自带私有 soname 对应的系统包名（不应写入 Depends）
BUNDLED_PACKAGES = {"libjson-c4"}
REQUIRED_EXTRA = ["python3", "python3-pyqt5"]


def package_for_soname(soname):
    """把直接 NEEDED 的 soname 映射为系统包名；未知返回空串。"""
    name = (soname or "").strip()
    if name in SONAME_PACKAGES:
        return SONAME_PACKAGES[name]
    m = re.match(r"libfmt\.so\.(\d+)$", name)
    if m:
        return "libfmt" + m.group(1)
    return ""


def all_sonames():
    names = set(SONAME_PACKAGES)
    names.update(f"libfmt.so.{v}" for v in (6, 7, 8, 9, 10, 11))
    return sorted(names)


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
    # Qt5 前端插件依赖的 t64 备选与 soname 兜底映射（构建机未装运行库时仍可生成）
    assert depends_string(["libqt5core5a", "libqt5gui5", "libqt5dbus5", "libqt5widgets5"]).startswith(
        "libqt5core5t64 | libqt5core5a, libqt5dbus5t64 | libqt5dbus5, "
        "libqt5gui5t64 | libqt5gui5, libqt5widgets5t64 | libqt5widgets5"
    )
    assert package_for_soname("libxcb-ewmh.so.2") == "libxcb-ewmh2"
    assert package_for_soname("libfmt.so.9") == "libfmt9"
    assert package_for_soname("libQt5Core.so.5") == "libqt5core5a"
    assert package_for_soname("libunknown.so.1") == ""
    print("deb-deps self-test ok")


def main(argv):
    args = [a for a in argv[1:] if a.strip()]
    if args == ["--self-test"]:
        self_test()
        return 0
    if len(args) == 2 and args[0] == "--soname":
        print(package_for_soname(args[1]))
        return 0
    if args == ["--list-sonames"]:
        print("\n".join(all_sonames()))
        return 0
    print(depends_string(args))
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
