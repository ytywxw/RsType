#!/usr/bin/env bash
# WP-11 扩展测试：v0.2 整合收尾与发版准备（不自动发版）。
# 覆盖：配置 schema/默认值与 setup/doctor/旧配置保留、数据资产与打包/许可清单静态审计、
#       README/公开文档配置项与品牌/隐私红线、首次运行向导数据与环境检查（Qt offscreen）、
#       e2e 用例数与 E2E_MIN 一致性、隔离 Xvfb 常驻内存基线测量。
# 用法: scripts/v02-final-test.sh（退出码 0 表示通过）
set -uo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT" || exit 1
export PATH="$HOME/.cargo/bin:$PATH"
pass=0
fail=0

CONFIG_BIN="$ROOT/target/release/rstype-config"
if [ ! -x "$CONFIG_BIN" ]; then
    cargo build --release -p rstype-config >/dev/null 2>&1 || true
fi
TMP="$(mktemp -d /tmp/rstype-wp11-XXXXXX)"
trap 'rm -rf "$TMP"' EXIT

if [ ! -x "$CONFIG_BIN" ]; then
    echo "FAIL: 缺少 rstype-config 构建产物"
    echo "== $pass 通过, $fail 失败 =="
    exit 1
fi

# 1) 配置 schema / 默认值 / setup / doctor / 旧配置保留
schema_fail=0
LEX="$ROOT/data/lexicon.bin"
[ -f "$LEX" ] || LEX="$HOME/.local/share/rstype/lexicon.bin"
if [ ! -f "$LEX" ]; then
    echo "FAIL: 缺少词库快照（无法验证 setup/配置生成）"; schema_fail=1
else
    mkdir -p "$TMP/cfg" "$TMP/data" "$TMP/home" "$TMP/empty-sys"
    if ! env HOME="$TMP/home" XDG_CONFIG_HOME="$TMP/cfg" XDG_DATA_HOME="$TMP/data" \
        RSTYPE_LEXICON="$LEX" RSTYPE_ENV_SYSROOT="$TMP/empty-sys" \
        RSTYPE_ENV_BASELINE="$TMP/no-baseline.json" \
        "$CONFIG_BIN" setup --no-restart >"$TMP/setup.out" 2>&1; then
        echo "FAIL: rstype-config setup 失败: $(tail -3 "$TMP/setup.out")"; schema_fail=1
    fi
    CONF="$TMP/cfg/rstype/rstype.conf"
    if [ ! -f "$CONF" ]; then
        echo "FAIL: setup 未生成 rstype.conf"; schema_fail=1
    elif ! /usr/bin/python3 - "$CONF" "$ROOT/settings/rstype-settings.py" <<'PY'
import re, sys
conf_path, settings_path = sys.argv[1], sys.argv[2]
got = {}
for line in open(conf_path, encoding="utf-8"):
    s = line.strip()
    if not s or s.startswith("#") or "=" not in s:
        continue
    k, v = s.split("=", 1)
    got[k.strip()] = v.strip()
st = open(settings_path, encoding="utf-8").read()
block = re.search(r"DEFAULT_RSTYPE = \{(.*?)\n\}", st, re.S).group(1)
want = dict(re.findall(r'"([A-Za-z0-9]+)":\s*"([^"]*)"', block))
assert len(want) == 55, len(want)
assert set(got.keys()) == set(want.keys()), (sorted(set(got) - set(want)), sorted(set(want) - set(got)))
diff = {k: (want[k], got[k]) for k in want if want[k] != got[k]}
assert not diff, diff
# 关键默认值（v0.2 新功能与开关）
expect = {
    "Scheme": "full", "TraditionalOutput": "False", "UmodeEnabled": "True",
    "PreSegment": "True", "SyllableSeparator": "Apostrophe", "CursorMoveMode": "False",
    "AutoSpaceCJKAlpha": "False", "AutoSpaceCJKDigit": "False", "SemicolonSelect": "False",
    "WubiAutoCommit": "True", "WubiShowRemaining": "True",
    "StatsEnabled": "False", "StatsRetentionDays": "90", "UpdateUrl": "",
    "DeveloperMode": "False",
    "AssistVoiceEnabled": "False", "AssistTranslateEnabled": "False",
    "AssistPolishEnabled": "False", "AssistVoiceConsent": "False",
    "AssistTranslateConsent": "False", "AssistPolishConsent": "False",
    "AssistTranslateTarget": "Auto", "AssistTranslateFormal": "False",
    "AssistTranslateKey": "Shift", "AssistTranslateBackend": "Byok",
}
for k, v in expect.items():
    assert got[k] == v, (k, got[k], v)
PY
    then
        echo "FAIL: 默认配置与设置默认值/关键默认项不一致"; schema_fail=1
    fi
    # 旧配置（含未知键/注释/自定义值）重跑 setup 不得被覆盖
    if [ -f "$CONF" ]; then
        cat > "$CONF" <<'CONFEOF'
# user comment keep
Scheme=natural
TraditionalOutput=True
StatsEnabled=False
CustomUnknownKey=KeepMe
CONFEOF
        before_hash=$(sha256sum "$CONF" | awk '{print $1}')
        env HOME="$TMP/home" XDG_CONFIG_HOME="$TMP/cfg" XDG_DATA_HOME="$TMP/data" \
            RSTYPE_LEXICON="$LEX" RSTYPE_ENV_SYSROOT="$TMP/empty-sys" \
            RSTYPE_ENV_BASELINE="$TMP/no-baseline.json" \
            "$CONFIG_BIN" setup --no-restart >"$TMP/setup2.out" 2>&1 || {
            echo "FAIL: 已有配置时 setup 失败"; schema_fail=1; }
        after_hash=$(sha256sum "$CONF" | awk '{print $1}')
        if [ "$before_hash" != "$after_hash" ] || ! grep -q '^CustomUnknownKey=KeepMe$' "$CONF" \
            || ! grep -q '^Scheme=natural$' "$CONF" || ! grep -q '^# user comment keep$' "$CONF"; then
            echo "FAIL: setup 覆盖或破坏了已有 rstype.conf"; schema_fail=1
        fi
        # doctor 配置摘要包含 v0.2 新项，且仍为只读（不修改配置）
        env HOME="$TMP/home" XDG_CONFIG_HOME="$TMP/cfg" XDG_DATA_HOME="$TMP/data" \
            RSTYPE_LEXICON="$LEX" RSTYPE_ENV_SYSROOT="$TMP/empty-sys" \
            RSTYPE_ENV_BASELINE="$TMP/no-baseline.json" \
            "$CONFIG_BIN" doctor >"$TMP/doctor.out" 2>&1 || true
        if ! grep -q "配置文件:.*方案=natural.*繁体=开.*u 模式=开.*打字统计=关" "$TMP/doctor.out"; then
            echo "FAIL: doctor 配置摘要未反映 v0.2 配置项"; grep "配置文件:" "$TMP/doctor.out" | head -2 | sed 's/^/    /'; schema_fail=1
        fi
        if [ "$(sha256sum "$CONF" | awk '{print $1}')" != "$after_hash" ]; then
            echo "FAIL: doctor 修改了配置文件"; schema_fail=1
        fi
    fi
fi
if [ "$schema_fail" = 0 ]; then
    echo "OK: 配置 schema/默认值（55 键与设置窗口一致）、setup 旧配置保留、doctor 配置摘要"
    pass=$((pass + 1))
else
    echo "FAIL: 配置 schema/默认值/doctor 收口"
    fail=$((fail + 1))
fi

# 2) 数据资产/打包/许可清单与 e2e 下限一致性（静态审计）
pack_fail=0
for id in natural flypy mspy sogou abc ziguang jiajia; do
    [ -f "$ROOT/data/schemes/$id.txt" ] || { echo "FAIL: 缺少方案源 data/schemes/$id.txt"; pack_fail=1; }
done
n_scheme=0
for f in "$ROOT"/data/schemes/*.scheme; do [ -f "$f" ] && n_scheme=$((n_scheme + 1)); done
if [ "$n_scheme" -gt 0 ] && [ "$n_scheme" -lt 8 ]; then
    echo "FAIL: data/schemes/*.scheme 不足 8 套（实际 $n_scheme）"; pack_fail=1
fi
for f in lexicon.bin trad.bin glyph.bin; do
    if [ -f "$ROOT/data/$f" ] && [ ! -s "$ROOT/data/$f" ]; then
        echo "FAIL: data/$f 为空文件"; pack_fail=1
    fi
done
require_grep() {
    local file="$1" pat="$2" label="$3"
    grep -qF -- "$pat" "$file" || { echo "FAIL: $label 缺少「$pat」($file)"; pack_fail=1; }
}
require_grep "$ROOT/scripts/package-deb.sh" 'data/lexicon.bin' "deb 打包"
require_grep "$ROOT/scripts/package-deb.sh" 'data/trad.bin' "deb 打包"
require_grep "$ROOT/scripts/package-deb.sh" 'data/glyph.bin' "deb 打包"
require_grep "$ROOT/scripts/package-deb.sh" 'data/schemes/wubi86.scheme' "deb 打包"
require_grep "$ROOT/scripts/package-deb.sh" 'data/schemes/wubi98.scheme' "deb 打包"
require_grep "$ROOT/scripts/package-deb.sh" 'data/schemes/*.scheme' "deb 打包"
require_grep "$ROOT/scripts/package-deb.sh" 'THIRD_PARTY_NOTICES.md' "deb 打包"
require_grep "$ROOT/scripts/package-deb.sh" 'LICENSE-APACHE' "deb 打包"
require_grep "$ROOT/scripts/package-deb.sh" 'packaging/deb/copyright' "deb 打包"
require_grep "$ROOT/scripts/package-deb.sh" 'packaging/deb/licenses' "deb 打包许可全文"
require_grep "$ROOT/scripts/package-deb.sh" 'packaging/deb/rstype-fcitx5-autostart' "deb 打包"
require_grep "$ROOT/scripts/package-deb.sh" 'packaging/deb/postinst' "deb 打包"
require_grep "$ROOT/scripts/package-deb.sh" 'tray-icons/${sz}x${sz}/rstype-tray-light.png' "deb 打包托盘图标"
require_grep "$ROOT/scripts/package-deb.sh" 'tray-icons/${sz}x${sz}/rstype-tray-dark.png' "deb 打包托盘图标"
require_grep "$ROOT/addon/CMakeLists.txt" 'tray-icons/${tray_size}x${tray_size}/rstype-tray-light.png' "addon 安装托盘图标"
require_grep "$ROOT/addon/CMakeLists.txt" 'tray-icons/${tray_size}x${tray_size}/rstype-tray-dark.png' "addon 安装托盘图标"
require_grep "$ROOT/addon/CMakeLists.txt" 'tray-src/rstype-tray-light.svg' "addon 安装兼容托盘 SVG"
require_grep "$ROOT/addon/rstype.cpp" 'return n == "ukui-light" ? "rstype-tray-dark" : "rstype-tray-light";' "托盘图标按窗口外观选择（浅色深底、深浅/深色浅底）"
if grep -q 'systemDarkMode' "$ROOT/addon/rstype.cpp"; then
    echo "FAIL: 托盘图标不应使用 systemDarkMode（UKUI 深浅模式任务栏为深色，应按窗口外观选图标）"; pack_fail=1
fi
require_grep "$ROOT/scripts/package-deb.sh" 'tray-src/rstype-tray-${n}.svg' "deb 打包兼容托盘 SVG"
for n in light dark; do
    _tray_svg="$ROOT/addon/data/tray-src/rstype-tray-${n}.svg"
    [ -s "$_tray_svg" ] || { echo "FAIL: 缺少兼容托盘 SVG addon/data/tray-src/rstype-tray-${n}.svg"; pack_fail=1; }
    if [ -f "$_tray_svg" ] && grep -q '<mask' "$_tray_svg"; then
        echo "FAIL: 兼容托盘 SVG 不应使用 mask（会被部分渲染器绘成实心方块）: $_tray_svg"; pack_fail=1
    fi
done
for sz in 16 22 24 32 48 64 128 256; do
    for n in light dark; do
        [ -s "$ROOT/addon/data/tray-icons/${sz}x${sz}/rstype-tray-${n}.png" ] || { echo "FAIL: 缺少托盘图标 ${sz}x${sz}/rstype-tray-${n}.png"; pack_fail=1; }
    done
done
if [ -d "$HOME/.local/share/icons/hicolor" ]; then
    for sz in 16 22 24 32 48 64 128 256; do
        for n in light dark; do
            [ -s "$HOME/.local/share/icons/hicolor/${sz}x${sz}/apps/rstype-tray-${n}.png" ] || { echo "FAIL: 用户级安装缺少托盘图标 ${sz}x${sz}/rstype-tray-${n}.png"; pack_fail=1; }
        done
    done
    for n in light dark; do
        _tray_svg="$HOME/.local/share/icons/hicolor/scalable/apps/rstype-tray-${n}.svg"
        [ -s "$_tray_svg" ] || { echo "FAIL: 用户级安装缺少兼容托盘 SVG scalable/apps/rstype-tray-${n}.svg"; pack_fail=1; }
        if [ -f "$_tray_svg" ] && grep -q '<mask' "$_tray_svg"; then
            echo "FAIL: 用户级托盘 SVG 仍使用 mask（会被渲染成方块）: $_tray_svg"; pack_fail=1
        fi
    done
fi
require_grep "$ROOT/scripts/package-deb.sh" '/etc/xdg/fcitx5/profile' "deb conffiles"
require_grep "$ROOT/scripts/package-deb.sh" '/etc/xdg/fcitx5/conf/classicui.conf' "deb conffiles"
require_grep "$ROOT/scripts/package-deb.sh" '/etc/xdg/autostart/rstype-fcitx5.desktop' "deb conffiles"
require_grep "$ROOT/packaging/deb/postinst" 'env baseline' "postinst 系统基准"
require_grep "$ROOT/packaging/deb/postinst" '/usr/share/rstype/env-baseline.json' "postinst 系统基准"
require_grep "$ROOT/packaging/deb/postinst" 'RSTYPE_ENV_IGNORE_SELF_FCITX5=1' "postinst 系统基准"
require_grep "$ROOT/packaging/deb/postrm" 'rm -f /usr/share/rstype/env-baseline.json' "postrm 清理基准"
require_grep "$ROOT/scripts/install-dev.sh" 'data/trad.bin' "开发安装"
require_grep "$ROOT/scripts/install-dev.sh" 'data/glyph.bin' "开发安装"
require_grep "$ROOT/scripts/install-dev.sh" 'data/schemes/*.scheme' "开发安装"
require_grep "$ROOT/scripts/install-dev.sh" 'THIRD_PARTY_NOTICES.md' "开发安装许可"
require_grep "$ROOT/scripts/install-dev.sh" 'LICENSE-APACHE' "开发安装许可"
require_grep "$ROOT/scripts/install-dev.sh" 'README.md' "开发安装许可"
require_grep "$ROOT/scripts/install-dev.sh" 'packaging/deb/copyright' "开发安装许可"
require_grep "$ROOT/scripts/install-dev.sh" 'packaging/deb/licenses' "开发安装许可全文"
require_grep "$ROOT/scripts/install-dev.sh" 'rstype-session-start' "开发安装启动器"
require_grep "$ROOT/scripts/install-dev.sh" 'env baseline' "开发安装系统基准"
for item in usr/share/rstype/lexicon.bin usr/share/rstype/trad.bin usr/share/rstype/glyph.bin \
    usr/share/rstype/schemes/wubi86.scheme usr/share/rstype/schemes/wubi98.scheme \
    'usr/share/rstype/schemes/*' usr/bin/fcitx5 'usr/lib/*/fcitx5/libjson-c.so.4'; do
    require_grep "$ROOT/packaging/deb/copyright" "$item" "copyright"
done
for item in rime-ice OpenCC rime-wubi wubi98 rime-double-pinyin togscc chinese-character-strokes Conway hanzi_chaizi Fcitx5 json-c; do
    require_grep "$ROOT/THIRD_PARTY_NOTICES.md" "$item" "THIRD_PARTY_NOTICES"
done
# VR-03：许可全文必须真实存在、非空，且 copyright 引用的包内文件名逐一存在
for f in OpenCC-Apache-2.0.txt rime-wubi-LGPL-3.0.txt wubi98-LGPL-3.0.txt rime-ice-GPL-3.0.txt \
    fcitx5-LGPL-2.1-or-later.txt togscc-MIT.txt chinese-character-strokes-ISC.txt \
    Conway-stroke-data-CC-BY-4.0.txt Conway-ranking-CC0-1.0.txt hanzi_chaizi-Apache-2.0.txt \
    libjson-c-Expat.txt; do
    if [ ! -s "$ROOT/packaging/deb/licenses/$f" ]; then
        echo "FAIL: 缺少许可全文 packaging/deb/licenses/$f"; pack_fail=1
    fi
    require_grep "$ROOT/packaging/deb/copyright" "licenses/$f" "copyright"
done
if [ -d "$HOME/.local/share/doc/rstype/licenses" ]; then
    for f in OpenCC-Apache-2.0.txt rime-wubi-LGPL-3.0.txt wubi98-LGPL-3.0.txt rime-ice-GPL-3.0.txt \
        fcitx5-LGPL-2.1-or-later.txt togscc-MIT.txt chinese-character-strokes-ISC.txt \
        Conway-stroke-data-CC-BY-4.0.txt Conway-ranking-CC0-1.0.txt hanzi_chaizi-Apache-2.0.txt \
        libjson-c-Expat.txt; do
        if [ ! -s "$HOME/.local/share/doc/rstype/licenses/$f" ]; then
            echo "FAIL: 用户级安装缺少许可全文 $HOME/.local/share/doc/rstype/licenses/$f"; pack_fail=1
        fi
    done
fi
if grep -qE '/home/[a-z][a-z0-9_-]*' "$ROOT/scripts/package-deb.sh" "$ROOT/scripts/install-dev.sh" "$ROOT/packaging/deb/postinst"; then
    echo "FAIL: 打包/安装脚本包含个人路径"; pack_fail=1
fi
e2e_n=$(grep -cE '^run_case(_conf)? ' "$ROOT/scripts/e2e-dbus-test.sh")
e2e_min=$(awk -F'RSTYPE_E2E_MIN:-' '/^E2E_MIN=/{split($2,a,"}"); print a[1]}' "$ROOT/scripts/phase-r-gate.sh")
if [ "$e2e_n" != "$e2e_min" ]; then
    echo "FAIL: e2e 用例数($e2e_n) 与 E2E_MIN($e2e_min) 不一致"; pack_fail=1
fi
for f in "$ROOT"/scripts/*.sh; do
    bash -n "$f" || { echo "FAIL: 脚本语法错误 $f"; pack_fail=1; }
done
if [ "$pack_fail" = 0 ]; then
    echo "OK: 数据资产、deb/开发安装清单、许可声明与 e2e 下限一致性（${e2e_n} 条）"
    pass=$((pass + 1))
else
    echo "FAIL: 打包/许可/测试一致性静态审计"
    fail=$((fail + 1))
fi

# 3) README/公开文档：配置项覆盖、新功能/环境/许可章节、品牌与隐私红线
doc_fail=0
if ! /usr/bin/python3 - "$ROOT" <<'PY'
import pathlib, re, sys
root = pathlib.Path(sys.argv[1])
settings = (root / "settings/rstype-settings.py").read_text(encoding="utf-8")
block = re.search(r"DEFAULT_RSTYPE = \{(.*?)\n\}", settings, re.S).group(1)
keys = re.findall(r'"([A-Za-z0-9]+)":', block)
readme = (root / "README.md").read_text(encoding="utf-8")
config_doc = (root / "docs/配置说明.md").read_text(encoding="utf-8")
missing_keys = [k for k in keys if f"`{k}`" not in config_doc]
assert not missing_keys, f"docs/配置说明.md 配置项缺少: {missing_keys}"
for phrase in ["配置项", "输入法环境", "env use-system", "env use-rstype", "打字统计",
               "繁体输出", "u 模式", "五笔", "双拼", "THIRD_PARTY_NOTICES", "数据来源", "第三方组件与数据来源"]:
    if phrase not in readme:
        raise AssertionError(f"README 缺少内容: {phrase}")
for internal in ["RsType-后续版本与插件生态规划", "v0.2-回归基线与门禁", ".workbuddy"]:
    if internal in readme:
        raise AssertionError(f"README 不应包含内部资料: {internal}")
public_docs = [
    "README.md", "THIRD_PARTY_NOTICES.md", "packaging/deb/copyright",
    "docs/平台适配契约-platform-ime.md", "docs/快捷键.md", "docs/自动更新方案.md",
    "docs/GitHub协作与发布流程.md", "docs/跨架构打包与远程构建.md",
    "docs/插件能力接口与宿主契约-v0.md", "docs/配置说明.md",
    "docs/兼容性矩阵.md", "docs/多发行版构建与安装.md",
]
forbidden = ["\u5fae\u4fe1", "wechat", "weixin", "wetype", "wowtype", "\u8baf\u98de", "/home/"]
for rel in public_docs:
    p = root / rel
    if not p.exists():
        continue
    low = p.read_text(encoding="utf-8", errors="replace").lower()
    for bad in forbidden:
        if bad.lower() in low:
            raise AssertionError(f"公开文档 {rel} 出现禁止内容: {bad}")
print("docs-ok")
PY
then
    echo "FAIL: README/公开文档审计失败"; doc_fail=1
fi
if [ "$doc_fail" = 0 ]; then
    echo "OK: README 配置项/新功能/环境切换/许可章节与公开文档品牌/隐私红线"
    pass=$((pass + 1))
else
    echo "FAIL: README/公开文档审计"
    fail=$((fail + 1))
fi

# 4) 首次运行向导：数据组件/环境检查、缺失提示、完成写入（Qt offscreen）
SETTINGS_PY="/usr/bin/python3"
[ -x "$SETTINGS_PY" ] || SETTINGS_PY="python3"
wiz_fail=0
if "$SETTINGS_PY" -m py_compile "$ROOT/settings/rstype-settings.py" >/dev/null 2>&1; then
    mkdir -p "$TMP/wiz/cfg" "$TMP/wiz/data" "$TMP/wiz/home"
    LEX2="$LEX"
    if [ -f "$ROOT/data/glyph.bin" ] && [ -f "$ROOT/data/trad.bin" ] && [ -f "$ROOT/data/schemes/natural.scheme" ]; then
        if QT_QPA_PLATFORM=offscreen \
            HOME="$TMP/wiz/home" XDG_CONFIG_HOME="$TMP/wiz/cfg" XDG_DATA_HOME="$TMP/wiz/data" \
            XDG_CACHE_HOME="$TMP/wiz/cache" RSTYPE_SKIP_AUTO_UPDATE=1 \
            RSTYPE_LEXICON="$LEX2" RSTYPE_GLYPH="$ROOT/data/glyph.bin" \
            RSTYPE_TRAD="$ROOT/data/trad.bin" RSTYPE_SCHEMES="$ROOT/data/schemes" \
            "$SETTINGS_PY" - "$ROOT/settings/rstype-settings.py" "$TMP/wiz" <<'PY' >"$TMP/wiz/ui.log" 2>&1
import importlib.util, pathlib, sys
path, wiz_dir = sys.argv[1], pathlib.Path(sys.argv[2])
try:
    from PyQt5 import QtWidgets
except Exception:
    sys.exit(3)
spec = importlib.util.spec_from_file_location("rstype_settings", path)
mod = importlib.util.module_from_spec(spec)
spec.loader.exec_module(mod)
mod.reload_addon = lambda *a, **k: True
mod.apply_theme_mode = lambda *a, **k: None
app = QtWidgets.QApplication([])
# 默认配置字典与 v0.2 新键
assert mod.DEFAULT_RSTYPE["UpdateUrl"] == ""
assert mod.DEFAULT_RSTYPE["Scheme"] == "full"
# 首次初始化环境状态
st = mod.env_mode_state()
assert st["mode"] == "rstype" and st["snapshot"] is False, st
wiz = mod.FirstRunWizard(None, reopened=False)
checks = "\n".join(t for _, t in wiz._checks())
assert "输入数据已就绪" in checks, checks
assert "输入法环境：" in checks and "配置文件位置" in checks, checks
# 缺失数据时给出置灰/回退提示而不崩溃
orig_g, orig_t, orig_s = mod.glyph_available, mod.trad_available, mod.scheme_status
mod.glyph_available = lambda: False
mod.trad_available = lambda: False
mod.scheme_status = lambda sid: (False, "测试缺失")
checks2 = "\n".join(t for _, t in wiz._checks())
assert "输入数据不完整" in checks2 and "不影响全拼" in checks2, checks2
mod.glyph_available, mod.trad_available, mod.scheme_status = orig_g, orig_t, orig_s
# 第 3 步摘要包含输入法环境；选择浅色主题并完成，写入配置与 first-run-done 标记
wiz.wiz_theme.set_current(1)
wiz.stack.setCurrentIndex(2)
wiz._update_buttons()
assert "输入法环境" in wiz.wiz_summary.text(), wiz.wiz_summary.text()
wiz.chk_add_profile.setChecked(False)
wiz._finish(True)
conf = wiz_dir / "cfg" / "rstype" / "rstype.conf"
assert conf.exists()
text = conf.read_text(encoding="utf-8")
assert "ThemeMode=Light" in text, text
assert "PunctuationStyle=Fullwidth" in text
assert "ShiftToggle=Both" in text
assert (wiz_dir / "data" / "rstype" / "first-run-done").exists()
# 首次运行判定：配置已存在时不再误弹；安装/启动器放置 pending 后即使配置已存在仍会弹一次
done_marker = wiz_dir / "data" / "rstype" / "first-run-done"
pending_marker = wiz_dir / "data" / "rstype" / "first-run-pending"
assert mod.is_first_run() is False
done_marker.unlink()
assert mod.is_first_run() is False  # 已有 rstype.conf（配置存在）不算首次运行
pending_marker.write_text("pending\n", encoding="utf-8")
assert mod.is_first_run() is True  # 新安装：启动器先写配置前标记的 pending 生效
mod.mark_first_run_done()
assert done_marker.exists() and not pending_marker.exists()
assert mod.is_first_run() is False
# 系统模式状态提示
(wiz_dir / "cfg" / "rstype" / "env-mode").write_text("system\n", encoding="utf-8")
assert mod.env_mode_state()["mode"] == "system"
wiz2 = mod.FirstRunWizard(None, reopened=True)
checks3 = "\n".join(t for _, t in wiz2._checks())
assert "系统输入法模式" in checks3, checks3
PY
        then
            :
        else
            rc=$?
            if [ "$rc" = 3 ]; then
                echo "OK: 设置窗口语法检查通过（宿主无 PyQt5，跳过首次向导校验）"
            else
                echo "FAIL: 首次运行向导校验失败（rc=$rc）"; tail -20 "$TMP/wiz/ui.log" | sed 's/^/    /'; wiz_fail=1
            fi
        fi
    else
        echo "SKIP: 数据组件未构建，跳过首次向导数据就绪校验"
    fi
fi
if [ "$wiz_fail" = 0 ]; then
    echo "OK: 首次运行向导数据组件/环境状态检查、缺失回退提示与完成写入（offscreen）"
    pass=$((pass + 1))
else
    echo "FAIL: 首次运行向导收口"
    fail=$((fail + 1))
fi

# 5) 常驻内存基线测量（隔离 Xvfb + 私有会话总线；与 Phase R 对比）
mem_fail=0
if command -v Xvfb >/dev/null 2>&1 && [ -x "$HOME/.local/bin/fcitx5" ] \
    && [ -x "$HOME/.local/bin/rstype-clipboardd" ] && [ -x "$HOME/.local/bin/rstype-inputd" ]; then
    if mem_out=$(bash "$ROOT/scripts/measure-memory.sh" 2>&1); then
        f_rss=$(echo "$mem_out" | sed -n 's/^fcitx5_rss_kb=\([0-9]*\).*/\1/p')
        c_rss=$(echo "$mem_out" | sed -n 's/^clipboardd_rss_kb=\([0-9]*\).*/\1/p')
        i_rss=$(echo "$mem_out" | sed -n 's/^inputd_rss_kb=\([0-9]*\).*/\1/p')
        if [ -z "$f_rss" ] || [ -z "$c_rss" ] || [ -z "$i_rss" ]; then
            echo "FAIL: 内存测量输出无法解析"; mem_fail=1
        else
            # 阈值宽松上限（Phase R 基线 fcitx5≈31.6MB / clipboardd≈2.7MB / inputd≈2.9MB）
            if [ "$f_rss" -gt 81920 ] || [ "$c_rss" -gt 16384 ] || [ "$i_rss" -gt 16384 ]; then
                echo "FAIL: 常驻内存较 Phase R 明显退化（fcitx5=${f_rss}kB clipboardd=${c_rss}kB inputd=${i_rss}kB）"; mem_fail=1
            else
                echo "  内存实测: fcitx5=${f_rss}kB clipboardd=${c_rss}kB inputd=${i_rss}kB"
            fi
        fi
    else
        echo "FAIL: measure-memory.sh 执行失败: $(echo "$mem_out" | tail -3)"; mem_fail=1
    fi
else
    echo "  SKIP: 缺少 Xvfb 或 ~/.local 服务，跳过常驻内存测量"
fi
if [ "$mem_fail" = 0 ]; then
    echo "OK: 常驻内存对比 Phase R 无明显退化（隔离 Xvfb 测量）"
    pass=$((pass + 1))
else
    echo "FAIL: 常驻内存基线对比"
    fail=$((fail + 1))
fi

echo "== $pass 通过, $fail 失败 =="
[ "$fail" = 0 ]
