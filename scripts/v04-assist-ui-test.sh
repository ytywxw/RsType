#!/usr/bin/env bash
# v0.4 设置窗口「智能助手」页离屏测试：
# 导航位置、三模块默认关、无 BYOK 引导、BYOK 保存（0600/掩码/回显清空/留空保持密钥）、
# 开启翻译/润色需确认同意（独立开关、关闭保留同意）、清除 BYOK 后状态引导、错误不含密钥。
set -uo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT" || exit 1
export PATH="$HOME/.cargo/bin:$PATH"
PY="/usr/bin/python3"
[ -x "$PY" ] || PY="python3"
ASSIST_BIN="$ROOT/target/release/rstype-assist"
if [ ! -x "$ASSIST_BIN" ]; then
    cargo build --release -p rstype-assist >/dev/null 2>&1 || true
fi
if [ ! -x "$ASSIST_BIN" ]; then
    echo "SKIP: 未构建 rstype-assist"
    exit 0
fi
if ! "$PY" -c "from PyQt5 import QtWidgets" >/dev/null 2>&1; then
    echo "SKIP: 缺少 PyQt5（$PY）"
    exit 0
fi

TMP="$(mktemp -d "${TMPDIR:-/tmp}/rstype-v04-assist-ui.XXXXXX")" || exit 1
trap 'rm -rf "$TMP"' EXIT
mkdir -p "$TMP/cfg/rstype" "$TMP/data/rstype" "$TMP/glyph" "$TMP/trad" "$TMP/home"
"$PY" - "$TMP" <<'PY'
import pathlib, sys
t = pathlib.Path(sys.argv[1])
(t/"glyph"/"glyph.bin").write_bytes(b"RSGL"+(1).to_bytes(4,"little")+b"\x00"*16)
(t/"trad"/"trad.bin").write_bytes(b"RSTRAD01"+(1).to_bytes(4,"little")+b"\x00"*16)
(t/"cfg"/"rstype"/"rstype.conf").write_text("Scheme=full\nStatsEnabled=False\nDeveloperMode=False\n", encoding="utf-8")
PY

QT_QPA_PLATFORM=offscreen HOME="$TMP/home" XDG_CONFIG_HOME="$TMP/cfg" XDG_DATA_HOME="$TMP/data" \
    RSTYPE_ASSIST_BIN="$ASSIST_BIN" RSTYPE_SCHEMES="$ROOT/data/schemes" \
    RSTYPE_GLYPH="$TMP/glyph/glyph.bin" RSTYPE_TRAD="$TMP/trad/trad.bin" \
    RSTYPE_SKIP_AUTO_UPDATE=1 RSTYPE_NO_UPDATE_CHECK=1 \
    RSTYPE_TRANSLATE_LOCAL_CONFIG="$TMP/cfg/rstype/translate-local.conf" \
    RSTYPE_MODEL_CATALOG="$TMP/cfg/model-catalog.json" \
    "$PY" - "$ROOT/settings/rstype-settings.py" "$TMP" >"$TMP/ui.log" 2>&1 <<'PY'
import hashlib, importlib.util, os, pathlib, stat, sys, tarfile, time
path, tmp = sys.argv[1], pathlib.Path(sys.argv[2])
from PyQt5 import QtCore, QtWidgets
spec = importlib.util.spec_from_file_location("rstype_settings", path)
mod = importlib.util.module_from_spec(spec); spec.loader.exec_module(mod)

keys = [k for k, _ in mod.NAV_ITEMS]
assert keys[:6] == ["input", "shortcuts", "appearance", "phrases", "stats", "assist"], keys
assert [label for k, label in mod.NAV_ITEMS if k == "assist"] == ["智能助手"]
assert keys.index("advanced") == 6 and keys.index("about") == 7

app = QtWidgets.QApplication([])
calls = []
mod.reload_addon = lambda *a, **k: (calls.append(a[0] if a else "rstype"), True)[1]
asks = []
ask_answer = {"v": False}
def fake_ask(*a, **k):
    asks.append((a, k))
    return ask_answer["v"]
mod.ConfirmDialog.ask = staticmethod(fake_ask)

w = mod.SettingsWindow()
assert w.pages.count() == 8, w.pages.count()
assert w.nav_buttons[5].text() == "智能助手"
assert hasattr(w, "chk_assist_translate") and hasattr(w, "chk_assist_polish")
assert hasattr(w, "chk_assist_voice") and not w.chk_assist_voice.isChecked()
# 默认全关且未配置 BYOK：清晰引导
assert not w.chk_assist_translate.isChecked() and not w.chk_assist_polish.isChecked()
assert "尚未配置本地语音识别器" in w.lbl_assist_voice_status.text(), w.lbl_assist_voice_status.text()
assert "尚未配置 BYOK" in w.lbl_byok_status.text(), w.lbl_byok_status.text()
# 模型管理入口：初始为空列表并提示导入方式
assert hasattr(w, "voice_models_layout") and hasattr(w, "btn_voice_models_refresh")
assert w._voice_models == [] and w.lbl_voice_models_count.text() == ""
def _model_labels():
    return [l.text() for l in w.voice_models_host.findChildren(QtWidgets.QLabel)]
assert any("尚未导入语音模型" in t for t in _model_labels()), _model_labels()
# 翻译目标语言/正式语气选项：默认自动/自然，写回配置并回显
assert hasattr(w, "seg_translate_target") and w.seg_translate_target.current() == 0
assert hasattr(w, "chk_translate_formal") and not w.chk_translate_formal.isChecked()
w.seg_translate_target.set_current(1)
w.chk_translate_formal.blockSignals(True)
w.chk_translate_formal.setChecked(True)
w.chk_translate_formal.blockSignals(False)
w._on_translate_options_changed()
assert mod.read_ini_value(mod.rstype_conf_path(), "AssistTranslateTarget", "Auto") == "English"
assert mod.read_ini_value(mod.rstype_conf_path(), "AssistTranslateFormal", "False") == "True"
w.cfg = mod.load_settings()
w._refresh_assist()
assert w.seg_translate_target.current() == 1 and w.chk_translate_formal.isChecked()
w.seg_translate_target.set_current(2)
w.chk_translate_formal.blockSignals(True)
w.chk_translate_formal.setChecked(False)
w.chk_translate_formal.blockSignals(False)
w._on_translate_options_changed()
assert mod.read_ini_value(mod.rstype_conf_path(), "AssistTranslateTarget", "Auto") == "Chinese"
assert mod.read_ini_value(mod.rstype_conf_path(), "AssistTranslateFormal", "False") == "False"
w.seg_translate_target.set_current(0)
w._on_translate_options_changed()
assert mod.read_ini_value(mod.rstype_conf_path(), "AssistTranslateTarget", "Auto") == "Auto"
# 互译快捷键：默认单按 Shift；按钮切换 Shift/off；自定义 F9/Control_R；非法键拒绝且不覆盖
assert hasattr(w, "btn_translate_key") and w._translate_key_value == "Shift"
assert "单按 Shift" in w.btn_translate_key.text(), w.btn_translate_key.text()
assert hasattr(w, "edit_translate_key") and w.edit_translate_key.text() == ""
w._cycle_translate_key()
assert mod.read_ini_value(mod.rstype_conf_path(), "AssistTranslateKey", "Shift") == "off"
assert "关闭" in w.btn_translate_key.text(), w.btn_translate_key.text()
w._cycle_translate_key()
assert mod.read_ini_value(mod.rstype_conf_path(), "AssistTranslateKey", "Shift") == "Shift"
w.edit_translate_key.setText("ctrl_r")
w._on_apply_translate_key()
assert mod.read_ini_value(mod.rstype_conf_path(), "AssistTranslateKey", "Shift") == "Control_R"
assert "Control_R（自定义" in w.btn_translate_key.text(), w.btn_translate_key.text()
assert w.edit_translate_key.text() == "Control_R"
w.edit_translate_key.setText("Escape")
w._on_apply_translate_key()
assert mod.read_ini_value(mod.rstype_conf_path(), "AssistTranslateKey", "Shift") == "Control_R"
assert "无效" in w.lbl_assist_translate_status.text(), w.lbl_assist_translate_status.text()
w.edit_translate_key.setText("a")
w._on_apply_translate_key()
assert mod.read_ini_value(mod.rstype_conf_path(), "AssistTranslateKey", "Shift") == "Control_R"
w.edit_translate_key.setText("Control_R")
w._cycle_translate_key()
assert mod.read_ini_value(mod.rstype_conf_path(), "AssistTranslateKey", "Shift") == "Shift"
assert "单按 Shift" in w.btn_translate_key.text()
w.edit_translate_key.setText("f9")
w._on_apply_translate_key()
assert mod.read_ini_value(mod.rstype_conf_path(), "AssistTranslateKey", "Shift") == "F9"
assert "F9（自定义" in w.btn_translate_key.text(), w.btn_translate_key.text()
w.cfg = mod.load_settings()
w._refresh_assist()
assert w.edit_translate_key.text() == "F9" and "F9（自定义" in w.btn_translate_key.text()
w._cycle_translate_key()
assert mod.read_ini_value(mod.rstype_conf_path(), "AssistTranslateKey", "Shift") == "Shift"
assert w.edit_translate_key.text() == "" and "单按 Shift" in w.btn_translate_key.text()
# 翻译后端：默认 BYOK；切换为本地翻译器写回配置并可回显；本地翻译配置表单保存/回显/错误提示
assert hasattr(w, "seg_translate_backend") and w.seg_translate_backend.current() == 0
assert hasattr(w, "edit_translate_local_translator") and hasattr(w, "lbl_translate_local_status")
assert "尚未配置本地翻译器" in w.lbl_translate_local_status.text(), w.lbl_translate_local_status.text()
w.seg_translate_backend.set_current(1)
w._on_translate_backend_changed()
assert mod.read_ini_value(mod.rstype_conf_path(), "AssistTranslateBackend", "Byok") == "Local"
assert w.seg_translate_backend.current() == 1
w.seg_translate_backend.set_current(0)
w._on_translate_backend_changed()
assert mod.read_ini_value(mod.rstype_conf_path(), "AssistTranslateBackend", "Byok") == "Byok"
tr_bin = tmp / "fake-local-translator.sh"
tr_bin.write_text("#!/bin/sh\ncat\n", encoding="utf-8")
tr_bin.chmod(0o755)
tr_model = tmp / "translate-model"
tr_model.mkdir()
(tr_model / "weights.bin").write_text("model-bytes", encoding="utf-8")
w.edit_translate_local_translator.setText(str(tr_bin))
w.edit_translate_local_model_dir.setText(str(tr_model))
w.edit_translate_local_timeout.setText("30")
w._on_save_translate_local()
local_conf = pathlib.Path(os.environ["RSTYPE_TRANSLATE_LOCAL_CONFIG"])
assert local_conf.is_file() and (os.stat(local_conf).st_mode & 0o777) == 0o600
txt = local_conf.read_text(encoding="utf-8")
assert f"Translator={tr_bin}" in txt and f"ModelDir={tr_model}" in txt and "TimeoutSecs=30" in txt, txt
assert "可用" in w.lbl_translate_local_status.text(), w.lbl_translate_local_status.text()
# 清除回显字段后刷新可重新回填
w.edit_translate_local_translator.clear()
w.edit_translate_local_model_dir.clear()
w._refresh_assist()
assert w.edit_translate_local_translator.text() == str(tr_bin)
assert w.edit_translate_local_model_dir.text() == str(tr_model)
# 保存非法路径失败并提示，不覆盖已有配置
old_txt = local_conf.read_text(encoding="utf-8")
w.edit_translate_local_translator.setText("/no/such/translator")
w._on_save_translate_local()
assert "保存本地翻译配置失败" in w.lbl_translate_local_status.text(), w.lbl_translate_local_status.text()
assert local_conf.read_text(encoding="utf-8") == old_txt
# 恢复本地翻译配置并删除（测试隔离）
local_conf.unlink()

# 语音：未配置时勾选开启回弹、不弹确认
asks.clear()
w._on_toggle_assist_module("voice", QtCore.Qt.Checked)
assert not w.chk_assist_voice.isChecked() and not asks
# 语音配置表单：保存（0600）后可开启，开启需确认同意（麦克风/不上传）
vrec = tmp / "fake-rec.sh"
vrec.write_text("#!/bin/sh\necho 语音测试\n", encoding="utf-8")
vrec.chmod(0o755)
vmodel = tmp / "voice-model"
vmodel.mkdir()
(vmodel / "m.bin").write_text("model-bytes", encoding="utf-8")
assert hasattr(w, "btn_voice_key") and w._voice_key_value == "alt" and "Alt（左 / 右均可" in w.btn_voice_key.text()
assert hasattr(w, "chk_voice_copy_result") and not w.chk_voice_copy_result.isChecked()
w.edit_voice_recognizer.setText(str(vrec))
w.edit_voice_model_dir.setText(str(vmodel))
w.edit_voice_timeout.setText("30")
w._on_save_voice_config()
vst = w.lbl_assist_voice_status.text()
assert "已配置（0600）" in vst and "fake-rec.sh" in vst and "Alt（左/右均可）" in vst, vst
# 切换语音键（点击循环 alt→left）：保存写入 Key=left，状态回显左 Alt
w._cycle_voice_key()
assert w._voice_key_value == "left"
w._on_save_voice_config()
vconf = mod.config_dir() / "rstype" / "voice-recognizer.conf"
assert "Key=left" in vconf.read_text(encoding="utf-8"), vconf.read_text(encoding="utf-8")
assert "左 Alt" in w.lbl_assist_voice_status.text(), w.lbl_assist_voice_status.text()
w._set_voice_key_ui("alt")
w.chk_voice_copy_result.setChecked(True)
w._on_save_voice_config()
assert "CopyResult=True" in vconf.read_text(encoding="utf-8"), vconf.read_text(encoding="utf-8")
assert "上屏同时复制 开" in w.lbl_assist_voice_status.text(), w.lbl_assist_voice_status.text()
w.chk_voice_copy_result.setChecked(False)
w._on_save_voice_config()
assert "CopyResult=False" in vconf.read_text(encoding="utf-8"), vconf.read_text(encoding="utf-8")

# 自定义语音键：输入 f9 规范化为 F9，按钮/状态回显；点击预设按钮切回 Alt；保留键被拒绝
assert hasattr(w, "edit_voice_key")
w.edit_voice_key.setText("f9")
w._on_save_voice_config()
assert "Key=F9" in vconf.read_text(encoding="utf-8"), vconf.read_text(encoding="utf-8")
assert "自定义键 F9" in w.lbl_assist_voice_status.text(), w.lbl_assist_voice_status.text()
assert "F9" in w.btn_voice_key.text() and w.edit_voice_key.text() == "F9", \
    (w.btn_voice_key.text(), w.edit_voice_key.text())
w._cycle_voice_key()
assert w.edit_voice_key.text() == "" and w._voice_key_value == "alt"
w._on_save_voice_config()
assert "Key=alt" in vconf.read_text(encoding="utf-8"), vconf.read_text(encoding="utf-8")
w.edit_voice_key.setText("Shift_L")
w._on_save_voice_config()
assert "保存语音配置失败" in w.lbl_assist_voice_status.text(), w.lbl_assist_voice_status.text()
assert "Key=alt" in vconf.read_text(encoding="utf-8"), vconf.read_text(encoding="utf-8")
w.edit_voice_key.clear()
w._on_save_voice_config()
assert "已配置（0600）" in w.lbl_assist_voice_status.text(), w.lbl_assist_voice_status.text()

# 模型列表与删除管理：离线导入两个模型 → 列表展示大小/文件数/清单状态
src_a = tmp / "model-src-a"
(src_a / "sub").mkdir(parents=True)
(src_a / "m.onnx").write_bytes(b"model-a-bytes")
(src_a / "sub" / "tokens.txt").write_text("tok\n", encoding="utf-8")
src_b = tmp / "model-src-b"
src_b.mkdir()
(src_b / "m.onnx").write_bytes(b"model-b-bytes" * 1024)
for mname, msrc in [("model-a", src_a), ("model-b", src_b)]:
    ok_i, out_i, err_i = w._run_assist_cmd(["voice", "import-model", str(msrc), "--name", mname])
    assert ok_i, (mname, out_i, err_i)
w._refresh_assist()
assert [m["name"] for m in w._voice_models] == ["model-a", "model-b"], w._voice_models
assert w.lbl_voice_models_count.text() == "共 2 个", w.lbl_voice_models_count.text()
labels = _model_labels()
assert "model-a" in labels and "model-b" in labels, labels
assert any("SHA256 清单正常" in t and "个文件" in t for t in labels), labels
assert all(btn.isEnabled() for btn in w._voice_model_delete_btns.values())
# 切到已导入模型 model-a：列表标记使用中，删除按钮禁用且点击不弹确认不删除
model_a_dir = tmp / "data" / "rstype" / "models" / "voice" / "model-a"
model_b_dir = tmp / "data" / "rstype" / "models" / "voice" / "model-b"
w.edit_voice_model_dir.setText(str(model_a_dir))
w._on_save_voice_config()
assert any(m["name"] == "model-a" and m["active"] for m in w._voice_models), w._voice_models
assert not any(m["name"] == "model-b" and m["active"] for m in w._voice_models), w._voice_models
assert any("使用中" in t for t in _model_labels()), _model_labels()
assert not w._voice_model_delete_btns["model-a"].isEnabled()
assert w._voice_model_delete_btns["model-b"].isEnabled()
asks.clear()
ask_answer["v"] = True
w._on_remove_voice_model("model-a")
assert not asks and model_a_dir.exists()
assert "正在使用中" in w.status_label.text(), w.status_label.text()
# 删除未使用模型：确认框取消不删，确认后移除目录与列表条目
ask_answer["v"] = False
asks.clear()
w._on_remove_voice_model("model-b")
assert asks and "model-b" in asks[0][0][2] and "不可恢复" in asks[0][0][2], asks
assert model_b_dir.exists()
ask_answer["v"] = True
asks.clear()
w._on_remove_voice_model("model-b")
assert not model_b_dir.exists()
assert [m["name"] for m in w._voice_models] == ["model-a"], w._voice_models
assert "已删除语音模型" in w.status_label.text(), w.status_label.text()
assert w.lbl_voice_models_count.text() == "共 1 个", w.lbl_voice_models_count.text()
# 切回临时模型目录后 model-a 不再使用，可删除；列表回到空态
w.edit_voice_model_dir.setText(str(vmodel))
w._on_save_voice_config()
assert not any(m["active"] for m in w._voice_models), w._voice_models
w._on_remove_voice_model("model-a")
assert not model_a_dir.exists()
assert w._voice_models == [] and "尚未导入语音模型" in " ".join(_model_labels()), _model_labels()
assert w.lbl_voice_models_count.text() == ""
ask_answer["v"] = False
asks.clear()
w._on_toggle_assist_module("voice", QtCore.Qt.Checked)
assert asks and "麦克风" in asks[0][0][2] and "不上传" in asks[0][0][2], asks
assert not w.chk_assist_voice.isChecked()
assert mod.read_ini_value(mod.rstype_conf_path(), "AssistVoiceEnabled", "False") == "False"
ask_answer["v"] = True
w._on_toggle_assist_module("voice", QtCore.Qt.Checked)
assert w.chk_assist_voice.isChecked()
assert mod.read_ini_value(mod.rstype_conf_path(), "AssistVoiceEnabled", "False") == "True"
assert mod.read_ini_value(mod.rstype_conf_path(), "AssistVoiceConsent", "False") == "True"
assert "已启用" in w.lbl_assist_voice_status.text(), w.lbl_assist_voice_status.text()
w._on_toggle_assist_module("voice", QtCore.Qt.Unchecked)
assert mod.read_ini_value(mod.rstype_conf_path(), "AssistVoiceEnabled", "True") == "False"
assert mod.read_ini_value(mod.rstype_conf_path(), "AssistVoiceConsent", "True") == "True"
ask_answer["v"] = False
asks.clear()
assert "请先在上方保存 BYOK" in w.lbl_assist_translate_status.text(), w.lbl_assist_translate_status.text()
assert "请先在上方保存 BYOK" in w.lbl_assist_polish_status.text(), w.lbl_assist_polish_status.text()

# 无 BYOK 时勾选开启：回弹、不弹确认、不写配置
w._on_toggle_assist_module("translate", QtCore.Qt.Checked)
assert not w.chk_assist_translate.isChecked()
assert mod.read_ini_value(mod.rstype_conf_path(), "AssistTranslateEnabled", "False") == "False"
assert not asks
assert "BYOK" in w.status_label.text(), w.status_label.text()

# 保存 BYOK：密钥经 stdin 写入 0600，状态只显示掩码，输入框清空
w.edit_byok_url.setText("https://api.example.test/v1")
w.edit_byok_model.setText("demo-model")
w.edit_byok_key.setEchoMode(QtWidgets.QLineEdit.Password)
assert w.edit_byok_key.echoMode() == QtWidgets.QLineEdit.Password
KEY = "sk-ui-secret-12345678"
w.edit_byok_key.setText(KEY)
w.edit_byok_timeout.setText("45")
w._on_save_byok()
byok = mod.assist_byok_path()
assert byok.exists(), byok
assert stat.S_IMODE(byok.stat().st_mode) == 0o600, oct(stat.S_IMODE(byok.stat().st_mode))
txt = byok.read_text(encoding="utf-8")
assert "BaseUrl=https://api.example.test/v1" in txt and "Model=demo-model" in txt and "TimeoutSecs=45" in txt, txt
assert f"ApiKey={KEY}" in txt
st = w.lbl_byok_status.text()
assert "已保存（0600）" in st and "api.example.test" in st and "demo-model" in st, st
assert "sk…5678" in st and KEY not in st, st
assert w.edit_byok_key.text() == "", "保存后密钥输入框应清空"
assert "未启用 · 已保存 BYOK" in w.lbl_assist_translate_status.text(), w.lbl_assist_translate_status.text()

# 留空密钥修改模型：保持原密钥（不要求重输）
w.edit_byok_model.setText("demo-model-2")
w.edit_byok_key.clear()
w._on_save_byok()
txt2 = byok.read_text(encoding="utf-8")
assert "Model=demo-model-2" in txt2 and f"ApiKey={KEY}" in txt2, txt2
assert "demo-model-2" in w.lbl_byok_status.text()

# 开启翻译：取消确认 -> 回弹；确认 -> 写 Enabled+Consent，独立于润色
asks.clear()
ask_answer["v"] = False
w._on_toggle_assist_module("translate", QtCore.Qt.Checked)
assert asks and "BYOK" in asks[0][0][2] and "不做 AI 问答" in asks[0][0][2]
assert not w.chk_assist_translate.isChecked()
assert mod.read_ini_value(mod.rstype_conf_path(), "AssistTranslateEnabled", "False") == "False"
assert mod.read_ini_value(mod.rstype_conf_path(), "AssistTranslateConsent", "False") == "False"
ask_answer["v"] = True
w._on_toggle_assist_module("translate", QtCore.Qt.Checked)
assert w.chk_assist_translate.isChecked()
assert mod.read_ini_value(mod.rstype_conf_path(), "AssistTranslateEnabled", "False") == "True"
assert mod.read_ini_value(mod.rstype_conf_path(), "AssistTranslateConsent", "False") == "True"
assert mod.read_ini_value(mod.rstype_conf_path(), "AssistPolishEnabled", "False") == "False"
assert "已启用" in w.lbl_assist_translate_status.text(), w.lbl_assist_translate_status.text()
# 关闭翻译：保留同意；不弹确认
asks.clear()
w._on_toggle_assist_module("translate", QtCore.Qt.Unchecked)
assert not asks
assert mod.read_ini_value(mod.rstype_conf_path(), "AssistTranslateEnabled", "True") == "False"
assert mod.read_ini_value(mod.rstype_conf_path(), "AssistTranslateConsent", "True") == "True"
# 润色独立开启
w._on_toggle_assist_module("polish", QtCore.Qt.Checked)
assert mod.read_ini_value(mod.rstype_conf_path(), "AssistPolishEnabled", "False") == "True"
assert mod.read_ini_value(mod.rstype_conf_path(), "AssistPolishConsent", "False") == "True"
assert mod.read_ini_value(mod.rstype_conf_path(), "AssistTranslateEnabled", "False") == "False"

# 清除 BYOK：取消不删；确认删除并清空表单、给出引导
ask_answer["v"] = False
w._on_clear_byok()
assert byok.exists()
ask_answer["v"] = True
w._on_clear_byok()
assert not byok.exists()
assert w.edit_byok_url.text() == "" and w.edit_byok_model.text() == ""
assert "尚未配置 BYOK" in w.lbl_byok_status.text(), w.lbl_byok_status.text()
assert "缺少有效 BYOK" in w.lbl_assist_polish_status.text(), w.lbl_assist_polish_status.text()

# 无效端点保存失败：错误信息不含完整密钥，文件不生成
w.edit_byok_url.setText("ftp://bad-endpoint")
w.edit_byok_model.setText("m")
BAD_KEY = "sk-bad-secret-987654321"
w.edit_byok_key.setText(BAD_KEY)
w._on_save_byok()
assert not byok.exists()
assert "保存 BYOK 失败" in w.lbl_byok_status.text(), w.lbl_byok_status.text()
assert BAD_KEY not in w.lbl_byok_status.text()
assert BAD_KEY not in w.status_label.text()

# 页切换索引：5 智能助手 / 6 高级 / 7 关于
w._switch_page(5); assert w.pages.currentIndex() == 5
assert hasattr(w, "chk_developer_mode")
w._switch_page(6); assert w.pages.currentIndex() == 6
w._switch_page(7); assert w.pages.currentIndex() == 7

# 模型下载/离线导入入口：目录选择模式 + 完成后自动配置并启用语音
fp = mod.FilePickerDialog(None, "选择离线模型目录", "dir", str(tmp))
assert hasattr(fp, "_name_row") and fp._name_row.isHidden()
fp._confirm()
assert fp.selected_path == str(tmp), fp.selected_path

def _wait_model_task(limit=12):
    deadline = time.time() + limit
    while time.time() < deadline:
        app.processEvents()
        time.sleep(0.02)
        if getattr(w, "_model_task", None) is None and not w._model_task_timer.isActive():
            return True
    return False

# 复位为未启用/未同意，表单识别器有效
mod.write_ini_keys(mod.rstype_conf_path(), {"AssistVoiceEnabled": "False", "AssistVoiceConsent": "False"})
w.edit_voice_recognizer.setText(str(vrec))
w.edit_voice_model_dir.setText(str(vmodel))
w.edit_voice_timeout.setText("30")
w.edit_voice_key.clear()
w._set_voice_key_ui("alt")
w.chk_voice_copy_result.setChecked(False)
w._refresh_assist()
assert not w.chk_assist_voice.isChecked()
assert hasattr(w, "edit_model_url") and hasattr(w, "edit_model_sha") and hasattr(w, "edit_model_name")
assert hasattr(w, "btn_model_download") and hasattr(w, "btn_model_import")
assert "下载后将启用语音" in w.btn_model_download.text()
assert "导入后将启用语音" in w.btn_model_import.text()
assert w.btn_voice_model_cancel.isHidden() and w.lbl_voice_model_progress.isHidden()

# 准备模型归档与假 curl
dl_src = tmp / "ui-dl-src" / "root"
(dl_src / "sub").mkdir(parents=True)
(dl_src / "m.onnx").write_bytes(b"ui-model-bytes")
(dl_src / "sub" / "tokens.txt").write_text("tok\n", encoding="utf-8")
(dl_src / "manifest.sha256").write_text("old", encoding="utf-8")
tar_path = tmp / "ui-model.tar.gz"
with tarfile.open(tar_path, "w:gz") as tf:
    tf.add(dl_src, arcname="root")
dl_hash = hashlib.sha256(tar_path.read_bytes()).hexdigest()
curl_log = tmp / "ui-curl.log"
curl_log.write_text("", encoding="utf-8")
fake_curl = tmp / "ui-curl.sh"
fake_curl.write_text(
    "#!/bin/sh\n"
    "cfg=\"\"; prev=\"\"\n"
    "for a in \"$@\"; do\n"
    "  if [ \"$prev\" = \"--config\" ]; then cfg=\"$a\"; fi\n"
    "  prev=\"$a\"\n"
    "done\n"
    "url=\"$(sed -n 's/^url = \"\\(.*\\)\"$/\\1/p' \"$cfg\" | head -1)\"\n"
    "out=\"$(sed -n 's/^output = \"\\(.*\\)\"$/\\1/p' \"$cfg\" | head -1)\"\n"
    "echo \"$url\" >> \"" + str(curl_log) + "\"\n"
    "mkdir -p \"$(dirname \"$out\")\"\n"
    "case \"$url\" in\n"
    "  *slow*) sleep 5; cp \"" + str(tar_path) + "\" \"$out\" ;;\n"
    "  *) cp \"" + str(tar_path) + "\" \"$out\" ;;\n"
    "esac\n",
    encoding="utf-8")
fake_curl.chmod(0o755)
old_curl = os.environ.get("RSTYPE_ASSIST_CURL")
os.environ["RSTYPE_ASSIST_CURL"] = str(fake_curl)

# 前置校验：识别器无效/IP/URL/SHA256/模型名错误都在启动前拒绝且不弹确认
w.edit_voice_recognizer.setText("")
asks.clear()
w._on_download_model()
assert not asks and getattr(w, "_model_task", None) is None
assert "识别器" in w.lbl_voice_model_progress.text(), w.lbl_voice_model_progress.text()
w.edit_voice_recognizer.setText(str(vrec))
w.edit_model_url.setText("ftp://bad/ui.tar.gz")
w.edit_model_sha.setText(dl_hash)
w.edit_model_name.setText("ui-dl")
asks.clear()
w._on_download_model()
assert not asks and w._model_task is None
assert "http" in w.lbl_voice_model_progress.text(), w.lbl_voice_model_progress.text()
w.edit_model_url.setText("https://example.test/ui.tar.gz")
w.edit_model_sha.setText("short")
w._on_download_model()
assert w._model_task is None and "SHA256" in w.lbl_voice_model_progress.text()
w.edit_model_sha.setText(dl_hash)
w.edit_model_name.setText("bad/name")
w._on_download_model()
assert w._model_task is None and "模型名" in w.lbl_voice_model_progress.text()
w.edit_model_name.setText("ui-dl")

# 未记录同意：取消确认不开始；确认后下载、校验、配置模型目录并自动启用语音
asks.clear()
ask_answer["v"] = False
w._on_download_model()
assert asks and "下载模型归档" in asks[0][0][2] and "启用语音" in asks[0][0][2] and "麦克风" in asks[0][0][2], asks
assert w._model_task is None and not (mod.voice_models_dir() / "ui-dl").exists()
ask_answer["v"] = True
asks.clear()
w._on_download_model()
assert w._model_task is not None
assert not w.btn_model_download.isEnabled() and not w.btn_model_import.isEnabled()
assert not w.btn_voice_model_cancel.isHidden() and w.btn_voice_model_cancel.isEnabled()
assert _wait_model_task(12), w.lbl_voice_model_progress.text()
dl_dir = mod.voice_models_dir() / "ui-dl"
assert (dl_dir / "m.onnx").is_file() and (dl_dir / "sub" / "tokens.txt").is_file() and (dl_dir / "manifest.sha256").is_file()
assert w.edit_voice_model_dir.text() == str(dl_dir), w.edit_voice_model_dir.text()
assert mod.read_ini_value(mod.rstype_conf_path(), "AssistVoiceEnabled", "False") == "True"
assert mod.read_ini_value(mod.rstype_conf_path(), "AssistVoiceConsent", "False") == "True"
assert w.chk_assist_voice.isChecked()
assert w._assist_voice_status.get("ready") is True, w._assist_voice_status
assert "已启用" in w.lbl_assist_voice_status.text(), w.lbl_assist_voice_status.text()
assert any(m["name"] == "ui-dl" and m["active"] for m in w._voice_models), w._voice_models
assert not w._voice_model_delete_btns["ui-dl"].isEnabled()
assert w.btn_model_download.isEnabled() and w.btn_model_import.isEnabled()
assert w.btn_voice_model_cancel.isHidden()
assert "已导入并启用语音" in w.lbl_voice_model_progress.text(), w.lbl_voice_model_progress.text()
assert "已导入并启用语音" in w.status_label.text(), w.status_label.text()
vconf_text = vconf.read_text(encoding="utf-8")
assert "Key=alt" in vconf_text and f"ModelDir={dl_dir}" in vconf_text, vconf_text

# 离线导入目录（已记录同意无需再确认）：完成后自动切换模型目录并启用
imp_src = tmp / "ui-import-src"
(imp_src / "sub").mkdir(parents=True)
(imp_src / "m.onnx").write_bytes(b"ui-import-bytes")
(imp_src / "sub" / "tok.txt").write_text("x", encoding="utf-8")
orig_pick = mod.FilePickerDialog.get_existing_directory
mod.FilePickerDialog.get_existing_directory = staticmethod(lambda *a, **k: (str(imp_src), ""))
try:
    asks.clear()
    ask_answer["v"] = False
    w._on_import_model_dir()
    assert not asks
    assert w._model_task is not None
    assert _wait_model_task(12), w.lbl_voice_model_progress.text()
finally:
    mod.FilePickerDialog.get_existing_directory = orig_pick
imp_dir = mod.voice_models_dir() / "ui-import-src"
assert (imp_dir / "m.onnx").is_file() and (imp_dir / "manifest.sha256").is_file()
assert w.edit_voice_model_dir.text() == str(imp_dir)
assert w._assist_voice_status.get("ready") is True
assert w.chk_assist_voice.isChecked()
names_now = {m["name"]: m for m in w._voice_models}
assert names_now["ui-import-src"]["active"] is True
assert names_now["ui-dl"]["active"] is False
assert w._voice_model_delete_btns["ui-dl"].isEnabled()
assert "已导入并启用语音「ui-import-src」" in w.lbl_voice_model_progress.text()

# 下载中取消：终止子进程与同组 curl，不导入模型、不动已启用配置
w.edit_model_url.setText("https://example.test/slow.tar.gz")
w.edit_model_name.setText("ui-slow")
w.edit_model_sha.setText("0" * 64)
asks.clear()
w._on_download_model()
assert w._model_task is not None and not asks
t0 = time.time() + 2.0
while time.time() < t0 and not str(w.lbl_voice_model_progress.text()).startswith("下载中"):
    app.processEvents(); time.sleep(0.02)
w._on_cancel_model_task()
assert _wait_model_task(8), w.lbl_voice_model_progress.text()
assert not (mod.voice_models_dir() / "ui-slow").exists()
assert "已取消下载" in w.lbl_voice_model_progress.text(), w.lbl_voice_model_progress.text()
assert "已取消下载" in w.status_label.text(), w.status_label.text()
assert w.btn_model_download.isEnabled() and w.btn_voice_model_cancel.isHidden()
assert w.edit_voice_model_dir.text() == str(imp_dir)

# 本地翻译模型管理：空态/离线导入/下载导入/非法前置校验/使用中禁用删除/清除后删除
assert hasattr(w, "translate_models_layout") and hasattr(w, "btn_translate_models_refresh")
assert w._translate_models == [] and w.lbl_translate_models_count.text() == ""
def _tr_model_labels():
    return [l.text() for l in w.translate_models_host.findChildren(QtWidgets.QLabel)]
assert any("尚未导入翻译模型" in t for t in _tr_model_labels()), _tr_model_labels()

def _wait_tr_model_task(limit=12):
    deadline = time.time() + limit
    while time.time() < deadline:
        app.processEvents()
        time.sleep(0.02)
        if getattr(w, "_translate_model_task", None) is None and not w._translate_model_task_timer.isActive():
            return True
    return False

tr_src = tmp / "tr-ui-model-src"
tr_src.mkdir()
(tr_src / "weights.bin").write_bytes(b"tr-model-bytes")
orig_pick = mod.FilePickerDialog.get_existing_directory
mod.FilePickerDialog.get_existing_directory = staticmethod(lambda *a, **k: (str(tr_src), ""))
try:
    w._on_translate_import_model_dir()
    assert w._translate_model_task is not None
    assert _wait_tr_model_task(12), w.lbl_translate_model_progress.text()
finally:
    mod.FilePickerDialog.get_existing_directory = orig_pick
tr_dir = mod.translate_models_dir() / "tr-ui-model-src"
assert (tr_dir / "weights.bin").is_file() and (tr_dir / "manifest.sha256").is_file()
assert [m["name"] for m in w._translate_models] == ["tr-ui-model-src"], w._translate_models
assert w.lbl_translate_models_count.text() == "共 1 个", w.lbl_translate_models_count.text()
assert w.edit_translate_local_model_dir.text() == str(tr_dir)
assert "已导入翻译模型" in w.lbl_translate_model_progress.text(), w.lbl_translate_model_progress.text()
assert not mod.Path(os.environ["RSTYPE_TRANSLATE_LOCAL_CONFIG"]).exists()
# 下载导入（复用假 curl 与 ui 模型归档）
w.edit_tr_model_url.setText("https://example.test/ui-tr.tar.gz")
w.edit_tr_model_sha.setText(dl_hash)
w.edit_tr_model_name.setText("tr-ui-dl")
w._on_translate_download_model()
assert w._translate_model_task is not None
assert _wait_tr_model_task(12), w.lbl_translate_model_progress.text()
assert (mod.translate_models_dir() / "tr-ui-dl" / "manifest.sha256").is_file()
assert [m["name"] for m in w._translate_models] == ["tr-ui-dl", "tr-ui-model-src"], w._translate_models
# 前置校验：非法地址/校验值/模型名在启动前拒绝
w.edit_tr_model_url.setText("ftp://bad/tr.tar.gz")
w.edit_tr_model_sha.setText(dl_hash)
w.edit_tr_model_name.setText("bad")
w._on_translate_download_model()
assert "下载地址" in w.lbl_translate_model_progress.text() and w._translate_model_task is None
w.edit_tr_model_url.setText("https://example.test/ok.tar.gz")
w.edit_tr_model_sha.setText("short")
w._on_translate_download_model()
assert "SHA256" in w.lbl_translate_model_progress.text() and w._translate_model_task is None
# 使用中模型拒绝删除（禁用按钮且调用也不弹确认）
ok, out, err = w._run_assist_cmd([
    "translate-local", "configure", "--translator", str(tr_bin),
    "--model-dir", str(tr_dir), "--timeout", "30"])
assert ok, (out, err)
w._refresh_assist()
assert any(m["name"] == "tr-ui-model-src" and m["active"] for m in w._translate_models), w._translate_models
assert not any(m["name"] == "tr-ui-dl" and m["active"] for m in w._translate_models), w._translate_models
assert not w._translate_model_delete_btns["tr-ui-model-src"].isEnabled()
asks.clear()
w._on_remove_translate_model("tr-ui-model-src")
assert not asks and (tr_dir / "weights.bin").is_file()
# 清除本地翻译配置后：取消确认保留、确认后删除
ok, out, err = w._run_assist_cmd(["translate-local", "clear"])
assert ok, (out, err)
w._refresh_assist()
ask_answer["v"] = False
w._on_remove_translate_model("tr-ui-dl")
assert (mod.translate_models_dir() / "tr-ui-dl").is_dir()
ask_answer["v"] = True
w._on_remove_translate_model("tr-ui-dl")
assert not (mod.translate_models_dir() / "tr-ui-dl").exists()
assert not any(m["name"] == "tr-ui-dl" for m in w._translate_models)
local_conf = pathlib.Path(os.environ["RSTYPE_TRANSLATE_LOCAL_CONFIG"])
if local_conf.exists():
    local_conf.unlink()

# 内置模型清单（catalog）：空态提示、清单条目展示、语音/翻译一键安装（含内置运行时）
assert hasattr(w, "voice_catalog_layout") and hasattr(w, "translate_catalog_layout")
assert w._voice_catalog == [] and w._translate_catalog == []
def _vc_labels():
    return [l.text() for l in w.voice_catalog_host.findChildren(QtWidgets.QLabel)]
def _tc_labels():
    return [l.text() for l in w.translate_catalog_host.findChildren(QtWidgets.QLabel)]
assert any("暂无语音模型清单条目" in t for t in _vc_labels()), _vc_labels()
assert any("暂无翻译模型清单条目" in t for t in _tc_labels()), _tc_labels()
cat_path = pathlib.Path(os.environ["RSTYPE_MODEL_CATALOG"])
cat_doc = {
    "schema": 1,
    "models": [
        {"id": "ui-cat-voice", "module": "voice", "name": "ui-cat-voice-model",
         "url": "https://example.test/cat-voice.tar.gz", "sha256": dl_hash, "size_bytes": 1024,
         "license": "MIT", "description": "voice catalog ui",
         "runtime": {"command": str(vrec), "args": ["{model_dir}", "{wav}"]}},
        {"id": "ui-cat-tr", "module": "translate", "name": "ui-cat-tr-model",
         "url": "https://example.test/cat-tr.tar.gz", "sha256": dl_hash, "size_bytes": 2048,
         "license": "Apache-2.0", "description": "translate catalog ui",
         "runtime": {"command": str(tr_bin), "args": ["{model_dir}", "--target", "{target}", "--tone", "{tone}"]}},
    ],
}
cat_path.write_text(__import__("json").dumps(cat_doc, ensure_ascii=False), encoding="utf-8")
w._refresh_voice_catalog()
w._refresh_translate_catalog()
assert [e["id"] for e in w._voice_catalog] == ["ui-cat-voice"], w._voice_catalog
assert [e["id"] for e in w._translate_catalog] == ["ui-cat-tr"], w._translate_catalog
assert w.lbl_voice_catalog_count.text() == "共 1 个" and w.lbl_translate_catalog_count.text() == "共 1 个"
assert any("内置运行时" in t for t in _vc_labels()), _vc_labels()
assert any("内置运行时" in t for t in _tc_labels()), _tc_labels()
# 语音清单安装：未同意先确认（取消不下载）；确认后下载、写运行时配置并自动启用
mod.write_ini_keys(mod.rstype_conf_path(), {"AssistVoiceEnabled": "False", "AssistVoiceConsent": "False"})
w._refresh_assist()
asks.clear()
ask_answer["v"] = False
w._on_install_voice_catalog("ui-cat-voice")
assert asks and getattr(w, "_model_task", None) is None
assert not (mod.voice_models_dir() / "ui-cat-voice-model").exists()
asks.clear()
ask_answer["v"] = True
w._on_install_voice_catalog("ui-cat-voice")
assert w._model_task is not None
assert _wait_model_task(15), w.lbl_voice_model_progress.text()
vcat_dir = mod.voice_models_dir() / "ui-cat-voice-model"
assert (vcat_dir / "manifest.sha256").is_file()
vconf_txt = vconf.read_text(encoding="utf-8")
assert "Runtime={" in vconf_txt and f"ModelDir={vcat_dir}" in vconf_txt, vconf_txt
assert w._assist_voice_status.get("runtime") is True and w._assist_voice_status.get("ready") is True, w._assist_voice_status
assert w.chk_assist_voice.isChecked()
assert any(m["name"] == "ui-cat-voice-model" and m["active"] for m in w._voice_models), w._voice_models
assert "内置运行时" in w.lbl_voice_model_progress.text(), w.lbl_voice_model_progress.text()
assert "内置运行时" in w.lbl_assist_voice_status.text(), w.lbl_assist_voice_status.text()
# 翻译清单安装：下载、写内置翻译运行时、后端自动切 Local；启用互译不自动修改
mod.write_ini_keys(mod.rstype_conf_path(), {
    "AssistTranslateBackend": "Byok", "AssistTranslateEnabled": "False"})
w._refresh_assist()
assert w.seg_translate_backend.current() == 0
w._on_install_translate_catalog("ui-cat-tr")
assert w._translate_model_task is not None
assert _wait_tr_model_task(15), w.lbl_translate_model_progress.text()
tcat_dir = mod.translate_models_dir() / "ui-cat-tr-model"
assert (tcat_dir / "manifest.sha256").is_file()
tconf = pathlib.Path(os.environ["RSTYPE_TRANSLATE_LOCAL_CONFIG"])
tconf_txt = tconf.read_text(encoding="utf-8")
assert "Runtime={" in tconf_txt and f"ModelDir={tcat_dir}" in tconf_txt, tconf_txt
assert mod.read_ini_value(mod.rstype_conf_path(), "AssistTranslateBackend", "Byok") == "Local"
assert w.seg_translate_backend.current() == 1
assert w.seg_translate_backend.current() == 1
tlst = w._assist_translate_local_status or {}
assert tlst.get("configured") is True and tlst.get("runtime") is True and tlst.get("usable") is True, tlst
assert "内置运行时" in w.lbl_translate_local_status.text(), w.lbl_translate_local_status.text()
assert "内置翻译运行时" in w.lbl_translate_model_progress.text(), w.lbl_translate_model_progress.text()
assert not w.chk_assist_translate.isChecked()
assert any(m["name"] == "ui-cat-tr-model" and m["active"] for m in w._translate_models), w._translate_models

if old_curl is None:
    os.environ.pop("RSTYPE_ASSIST_CURL", None)
else:
    os.environ["RSTYPE_ASSIST_CURL"] = old_curl
print("assist-ui ok")
PY
rc=$?
if [ $rc -eq 0 ]; then
    echo "== v0.4 设置智能助手页：全部通过 =="
    exit 0
fi
echo "FAIL: 设置智能助手页测试失败（见 $TMP/ui.log）"
tail -20 "$TMP/ui.log"
exit 1
