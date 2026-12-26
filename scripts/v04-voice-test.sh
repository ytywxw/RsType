#!/usr/bin/env bash
# v0.4 语音转文字（AM-02 本地离线后端）测试：
# 默认关闭不录音/不识别；需配置本地识别器+离线导入模型+同意才能开启；
# 模型导入与 SHA256 校验；识别器协议（Recognizer <ModelDir> <wav>，stdout 文本）；
# 识别完成后按 AI 润色开关自动整理（开关关不启 curl、失败保留原文）；临时录音文件清理。
# 全部本机假识别器/假录音/假 curl，不联网、不访问真实麦克风。
set -uo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT" || exit 1
BIN="$ROOT/target/release/rstype-assist"
if [ ! -x "$BIN" ]; then
    echo "SKIP: 未构建 rstype-assist（先 cargo build --release -p rstype-assist）"
    exit 0
fi
PY="/usr/bin/python3"
[ -x "$PY" ] || PY="python3"

TMP="$(mktemp -d "${TMPDIR:-/tmp}/rstype-v04-voice.XXXXXX")" || exit 1
mkdir -p "$TMP/home" "$TMP/cfg/rstype" "$TMP/data" "$TMP/cache" "$TMP/models-src" "$TMP/tmpdir"
export TMPDIR="$TMP/tmpdir"
export HOME="$TMP/home"
export XDG_CONFIG_HOME="$TMP/cfg"
export XDG_DATA_HOME="$TMP/data"
export XDG_CACHE_HOME="$TMP/cache"
unset RSTYPE_BYOK_KEY RSTYPE_ASSIST_BYOK RSTYPE_ASSIST_CURL RSTYPE_VOICE_CONFIG RSTYPE_VOICE_MODELS RSTYPE_VOICE_RECORDER || true

pass=0; fail=0
ok()  { echo "OK: $1"; pass=$((pass + 1)); }
bad() { echo "FAIL: $1"; fail=$((fail + 1)); }

CONF="$TMP/cfg/rstype/rstype.conf"
VOICE_CONF="$TMP/cfg/rstype/voice-recognizer.conf"
WAV="$TMP/sample.wav"
"$PY" -c "open('$WAV','wb').write(b'RIFF' + b'\\x00'*48 + b'WAVEfmt ' + b'\\x00'*32)"

# 1) 默认关闭：未配置时不能启用、不录音、不识别
out="$("$BIN" voice status --json 2>&1)"
echo "$out" | "$PY" -c "
import json,sys
d=json.load(sys.stdin)
assert d['configured'] is False and d['enabled'] is False and d['consented'] is False and d['ready'] is False, d
" && ok "voice 默认关闭/未配置/不可用" || bad "voice 默认状态异常: $out"
"$BIN" enable voice >/dev/null 2>&1 && bad "未同意且未配置不应允许开启语音" || ok "语音未同意/未配置拒绝开启"
"$BIN" voice transcribe --wav "$WAV" >/dev/null 2>&1 && bad "关闭状态 transcribe 应失败" || ok "关闭状态 transcribe 失败"
"$BIN" voice models --json | "$PY" -c "
import json,sys
d=json.load(sys.stdin)
assert d['models']==[] and d['models_root'].endswith('models/voice'), d
" && ok "未导入模型时列表为空" || bad "空模型列表输出异常"

# 2) 模型目录为空/不存在时 configure 失败；导入模型并生成清单
"$BIN" voice import-model "$TMP/no-such-dir" --name demo >/dev/null 2>&1 && bad "不存在目录导入应失败" || ok "不存在的模型目录被拒绝"
mkdir -p "$TMP/models-src/demo/sub"
printf 'model-bytes' > "$TMP/models-src/demo/model.onnx"
printf 'tokens\n' > "$TMP/models-src/demo/sub/tokens.txt"
"$BIN" voice import-model "$TMP/models-src/demo" --name demo >/dev/null 2>&1 && ok "目录模型离线导入成功" || bad "模型离线导入失败"
MODEL_DIR="$TMP/data/rstype/models/voice/demo"
[ -f "$MODEL_DIR/model.onnx" ] && [ -f "$MODEL_DIR/sub/tokens.txt" ] && [ -f "$MODEL_DIR/manifest.sha256" ] \
    && ok "模型文件与 SHA256 清单已落盘" || bad "模型导入结果不完整: $MODEL_DIR"
"$BIN" voice import-model "$TMP/models-src/demo" --name "../evil" >/dev/null 2>&1 && bad "路径穿越模型名应被拒绝" || ok "路径穿越模型名被拒绝"
"$BIN" voice import-model "$TMP/models-src/demo" --name demo >/dev/null 2>&1 && bad "重复导入应失败" || ok "重复导入模型被拒绝"

# 2.1) 模型列表与删除管理入口
"$BIN" voice models --json | "$PY" -c "
import json,sys
d=json.load(sys.stdin)
ms=d['models']
assert len(ms)==1, ms
m=ms[0]
assert m['name']=='demo' and m['files']==3 and m['size_bytes']>0 and m['manifest'] is True, m
assert m['active'] is False and m['verified'] is None, m
" && ok "voice models --json 列出已导入模型（大小/文件数/清单/未使用）" || bad "voice models JSON 异常"
"$BIN" voice models --json --verify | "$PY" -c "
import json,sys
d=json.load(sys.stdin)
m=d['models'][0]
assert m['name']=='demo' and m['verified'] is True, m
" && ok "voice models --verify 复校 SHA256 通过" || bad "voice models --verify 异常"
"$BIN" voice models | grep -q "demo" && "$BIN" voice models | grep -q "SHA256 清单" \
    && "$BIN" voice models | grep -q "个文件" \
    && ok "voice models 文本输出含名称/大小/清单状态" || bad "voice models 文本输出异常"
"$BIN" voice models --bad-flag >/dev/null 2>&1 && bad "未知参数应被拒绝" || ok "voice models 未知参数被拒绝"
"$BIN" voice remove-model >/dev/null 2>&1 && bad "缺少模型名应报错" || ok "remove-model 缺少名称被拒绝"
"$BIN" voice remove-model "../evil" >/dev/null 2>&1 && bad "路径穿越模型名删除应失败" || ok "remove-model 路径穿越被拒绝"
"$BIN" voice remove-model no-such-model >/dev/null 2>&1 && bad "不存在模型删除应失败" || ok "remove-model 不存在模型被拒绝"

# 2.2) 模型在线下载：断点续传/.part 保留、来源一致性、SHA256 校验、安全解压
command -v tar >/dev/null 2>&1 || bad "缺少 tar（模型归档下载测试需要）"
mkdir -p "$TMP/dl-build/modelroot/sub"
printf 'model-weights' > "$TMP/dl-build/modelroot/model.onnx"
printf 'tokens\n' > "$TMP/dl-build/modelroot/sub/tokens.txt"
printf 'old-manifest' > "$TMP/dl-build/modelroot/manifest.sha256"
tar -czf "$TMP/dl-src.tar.gz" -C "$TMP/dl-build" modelroot
DL_HASH="$(sha256sum "$TMP/dl-src.tar.gz" | awk '{print $1}')"
printf 'garbage-bytes' > "$TMP/dl-badhash.bin"
printf 'not a tar archive\n' > "$TMP/dl-badarchive.tar.gz"
BAD_ARCH_HASH="$(sha256sum "$TMP/dl-badarchive.tar.gz" | awk '{print $1}')"
"$PY" - "$TMP/dl-evil.tar.gz" <<'PY'
import io, sys, tarfile
with tarfile.open(sys.argv[1], "w:gz") as tf:
    data = b"escaped"
    ti = tarfile.TarInfo("../escaped.txt")
    ti.size = len(data)
    tf.addfile(ti, io.BytesIO(data))
PY
EVIL_HASH="$(sha256sum "$TMP/dl-evil.tar.gz" | awk '{print $1}')"
DL_CURL="$TMP/dl-curl.sh"
cat > "$DL_CURL" <<EOF
#!/bin/sh
cfg=""; prev=""
for a in "\$@"; do
  if [ "\$prev" = "--config" ]; then cfg="\$a"; fi
  prev="\$a"
done
[ -n "\$cfg" ] && cp "\$cfg" "$TMP/dl-last.conf"
grep '^continue-at' "\$cfg" 2>/dev/null >> "$TMP/dl-mode.log" || true
url="\$(sed -n 's/^url = "\(.*\)"\$/\1/p' "\$cfg" | head -1)"
out="\$(sed -n 's/^output = "\(.*\)"\$/\1/p' "\$cfg" | head -1)"
echo "\$url" >> "$TMP/dl-url.log"
mkdir -p "\$(dirname "\$out")"
case "\$url" in
  *bad-hash*) src="$TMP/dl-badhash.bin" ;;
  *bad-archive*) src="$TMP/dl-badarchive.tar.gz" ;;
  *evil*) src="$TMP/dl-evil.tar.gz" ;;
  *) src="$TMP/dl-src.tar.gz" ;;
esac
if [ -e "$TMP/dl-interrupt" ] && [ ! -e "$TMP/dl-was-interrupted" ]; then
  head -c 40 "\$src" > "\$out"
  : > "$TMP/dl-was-interrupted"
  echo "simulated network interrupt" >&2
  exit 18
fi
if [ -e "$TMP/dl-was-interrupted" ] && [ "\$src" = "$TMP/dl-src.tar.gz" ]; then
  tail -c +41 "\$src" >> "\$out"
else
  cp "\$src" "\$out"
fi
EOF
chmod +x "$DL_CURL"
export RSTYPE_ASSIST_CURL="$DL_CURL"
: > "$TMP/dl-url.log"
"$BIN" voice download-model >/dev/null 2>&1 && bad "缺少 URL/参数应报错" || ok "download-model 缺少参数被拒绝"
"$BIN" voice download-model "https://example.test/dl.tar.gz" --name dl --sha256 short >/dev/null 2>&1 \
    && bad "非法 SHA256 应被拒绝" || ok "download-model 非法 --sha256 被拒绝"
"$BIN" voice download-model "ftp://example.test/dl.tar.gz" --name dl --sha256 "$DL_HASH" >/dev/null 2>&1 \
    && bad "非 http(s) 地址应被拒绝" || ok "download-model 非 http(s) 地址被拒绝"
"$BIN" voice download-model "https://example.test/demo.tar.gz" --name demo --sha256 "$DL_HASH" >/dev/null 2>&1 \
    && bad "已存在模型同名下载应拒绝" || ok "download-model 已存在模型被拒绝"
[ ! -s "$TMP/dl-url.log" ] && ok "参数/同名拒绝时不启动下载" || bad "参数错误仍启动了 curl: $(cat "$TMP/dl-url.log")"

DL_DIR="$TMP/data/rstype/models/voice/dl"
DL_PART="$TMP/data/rstype/models/voice/.dl.part"
DL_META="$TMP/data/rstype/models/voice/.dl.part.meta"
: > "$TMP/dl-mode.log"
touch "$TMP/dl-interrupt"; rm -f "$TMP/dl-was-interrupted"
out="$("$BIN" voice download-model "https://example.test/voice.tar.gz" --name dl --sha256 "$DL_HASH" 2>"$TMP/err.log")" \
    && bad "中断下载应失败" || ok "首次下载中断返回失败"
grep -q "下载失败" "$TMP/err.log" && grep -q "断点续传" "$TMP/err.log" \
    && ok "中断提示保留未完成文件并可续传" || bad "中断错误提示异常: $(cat "$TMP/err.log")"
[ ! -e "$DL_DIR" ] && [ -s "$DL_PART" ] && [ -f "$DL_META" ] \
    && ok "中断后保留 .part 与来源记录且未导入模型" || bad "中断后文件状态异常"
[ "$(stat -c '%a' "$DL_META" 2>/dev/null)" = "600" ] && ok "下载来源记录权限 0600" || bad "来源记录权限异常"
CALLS_BEFORE="$(wc -l < "$TMP/dl-url.log")"
"$BIN" voice download-model "https://example.test/other.tar.gz" --name dl --sha256 "$DL_HASH" >/dev/null 2>"$TMP/err.log" \
    && bad "来源不一致续传应拒绝" || ok "未完成下载来源不一致被拒绝"
grep -q "不一致" "$TMP/err.log" && ok "来源不一致提示明确" || bad "来源不一致错误异常: $(cat "$TMP/err.log")"
[ "$(wc -l < "$TMP/dl-url.log")" = "$CALLS_BEFORE" ] && ok "来源不一致不启动下载" || bad "来源不一致仍启动了 curl"
out="$("$BIN" voice download-model "https://example.test/voice.tar.gz" --name dl --sha256 "$DL_HASH" 2>"$TMP/err.log")" \
    && ok "断点续传完成下载导入" || bad "续传失败: $(cat "$TMP/err.log")"
echo "$out" | grep -q "断点续传" && echo "$out" | grep -q "$DL_DIR" \
    && ok "续传成功提示包含断点续传与模型路径" || bad "续传成功输出异常: $out"
grep -q '^continue-at = "-"' "$TMP/dl-mode.log" && grep -q '^fail$' "$TMP/dl-last.conf" \
    && ok "下载请求使用 continue-at=- 与 fail" || bad "curl 配置缺少续传/失败选项"
[ -f "$DL_DIR/model.onnx" ] && [ -f "$DL_DIR/sub/tokens.txt" ] && [ -f "$DL_DIR/manifest.sha256" ] \
    && ok "续传归档解压并导入模型（含清单）" || bad "下载模型落盘不完整"
[ ! -e "$DL_PART" ] && [ ! -e "$DL_META" ] && ok "成功后清理 .part 与来源记录" || bad "成功后残留下载临时文件"
"$BIN" voice models --json --verify | "$PY" -c "
import json,sys
ms={m['name']:m for m in json.load(sys.stdin)['models']}
m=ms['dl']
assert m['manifest'] is True and m['verified'] is True and m['files']==3 and m['active'] is False, m
" && ok "下载导入模型通过 SHA256 清单复校（旧清单已剥离）" || bad "下载导入模型校验状态异常"
"$BIN" voice remove-model dl >/dev/null 2>&1 && [ ! -e "$DL_DIR" ] \
    && ok "下载导入的模型可正常删除" || bad "删除下载模型失败"

"$BIN" voice download-model --url "https://example.test/bad-hash.tar.gz" --name badhash --sha256 "$(printf '%064d' 0)" \
    >/dev/null 2>"$TMP/err.log" && bad "SHA256 不符应拒绝" || ok "下载 SHA256 不符被拒绝"
grep -q "SHA256 校验失败" "$TMP/err.log" && [ ! -e "$TMP/data/rstype/models/voice/badhash" ] \
    && [ ! -e "$TMP/data/rstype/models/voice/.badhash.part" ] && [ ! -e "$TMP/data/rstype/models/voice/.badhash.part.meta" ] \
    && ok "校验失败时清理未完成文件且不导入" || bad "SHA256 失败处理异常: $(cat "$TMP/err.log")"

"$BIN" voice download-model "https://example.test/bad-archive.tar.gz" --name badarch --sha256 "$BAD_ARCH_HASH" \
    >/dev/null 2>"$TMP/err.log" && bad "非 tar 归档应报错" || ok "非 tar 归档下载被拒绝"
grep -q "读取模型归档目录失败" "$TMP/err.log" && [ ! -e "$TMP/data/rstype/models/voice/badarch" ] \
    && [ ! -e "$TMP/data/rstype/models/voice/.badarch.part" ] \
    && ok "非 tar 归档报错并清理临时文件" || bad "非 tar 归档处理异常: $(cat "$TMP/err.log")"

"$BIN" voice download-model "https://example.test/evil.tar.gz" --name evil --sha256 "$EVIL_HASH" \
    >/dev/null 2>"$TMP/err.log" && bad "含 .. 归档应拒绝" || ok "归档路径穿越被拒绝"
grep -q "不安全的路径" "$TMP/err.log" && [ -z "$(find "$TMP" -name escaped.txt -print -quit)" ] \
    && [ ! -e "$TMP/data/rstype/models/voice/evil" ] && [ ! -e "$TMP/data/rstype/models/voice/.evil.part" ] \
    && ok "路径穿越归档未解压落盘且临时文件清理" || bad "路径穿越处理异常: $(cat "$TMP/err.log")"

unset RSTYPE_ASSIST_CURL
"$BIN" voice models --json | "$PY" -c "
import json,sys
names=[m['name'] for m in json.load(sys.stdin)['models']]
assert names==['demo'], names
" && ok "下载测试后仅保留既有模型 demo" || bad "下载测试后模型列表异常"

# 3) 假识别器（记录调用并输出固定文本；可在失败时返回非 0）
REC="$TMP/rec.sh"
REC_LOG="$TMP/rec.log"
cat > "$REC" <<EOF
#!/bin/sh
echo "args:\$1|\$2" >> "$REC_LOG"
if [ -e "$TMP/rec-fail" ]; then echo "boom" >&2; exit 3; fi
if [ -e "$TMP/rec-empty" ]; then exit 0; fi
printf '嗯那个 明天下午开会\n'
EOF
chmod +x "$REC"
"$BIN" voice configure --recognizer "$REC" --model-dir "$TMP/models-src" >/dev/null 2>&1 && ok "配置本地识别器成功" || bad "配置识别器失败"
MODE="$(stat -c '%a' "$VOICE_CONF" 2>/dev/null)"
[ "$MODE" = "600" ] && ok "语音配置权限 0600" || bad "语音配置权限异常: $MODE"
grep -q "^Key=alt$" "$VOICE_CONF" && ok "默认语音键为 Alt（左右均可）" || bad "默认语音键配置异常: $(cat "$VOICE_CONF")"
grep -q "^CopyResult=False$" "$VOICE_CONF" && ok "默认关闭上屏同时复制结果" || bad "默认 CopyResult 配置异常"
"$BIN" voice configure --recognizer "$REC" --model-dir "$TMP/models-src" --copy-result on >/dev/null 2>&1 && ok "可开启上屏同时复制结果" || bad "配置 --copy-result on 失败"
"$BIN" voice status --json | "$PY" -c "
import json,sys
d=json.load(sys.stdin)
assert d['configured'] is True and d['copy_result'] is True, d
" && ok "status --json 回显 copy_result=true" || bad "copy_result 状态异常"
"$BIN" voice configure --recognizer "$REC" --model-dir "$TMP/models-src" --copy-result maybe >/dev/null 2>&1 && bad "非法 --copy-result 应被拒绝" || ok "非法 --copy-result 被拒绝"
"$BIN" voice configure --recognizer "$REC" --model-dir "$TMP/models-src" --key Shift_L >/dev/null 2>&1 && bad "保留语音键应被拒绝" || ok "保留语音键（Shift_L）被拒绝"
"$BIN" voice configure --recognizer "$REC" --model-dir "$TMP/models-src" --key NotAKey >/dev/null 2>&1 && bad "非法语音键应被拒绝" || ok "非法语音键被拒绝"
"$BIN" voice configure --recognizer "$REC" --model-dir "$TMP/models-src" --key left >/dev/null 2>&1 && ok "可配置语音键为左 Alt" || bad "配置语音键失败"
"$BIN" voice status --json | "$PY" -c "
import json,sys
d=json.load(sys.stdin)
assert d['configured'] is True and d['ready'] is False and d['key']=='left', d
" && ok "语音键配置回显（left）" || bad "语音键状态异常"
# 任意键作语音键：F9 / Control_R / 单字符 / 0x keysym（规范化保存）
"$BIN" voice configure --recognizer "$REC" --model-dir "$TMP/models-src" --key f9 >/dev/null 2>&1 && ok "可配置自定义语音键 F9" || bad "配置自定义语音键失败"
grep -q "^Key=F9$" "$VOICE_CONF" && ok "自定义语音键规范化为 F9" || bad "自定义语音键保存异常: $(grep '^Key=' "$VOICE_CONF")"
"$BIN" voice status --json | "$PY" -c "
import json,sys
d=json.load(sys.stdin)
assert d['key']=='F9' and d['key_label']=='自定义键 F9', d
" && ok "status --json 回显自定义键 F9" || bad "自定义键状态回显异常"
"$BIN" voice configure --recognizer "$REC" --model-dir "$TMP/models-src" --key 0xffc6 >/dev/null 2>&1 && grep -q "^Key=F9$" "$VOICE_CONF" \
    && ok "0x keysym 规范化为 F9" || bad "keysym 规范化异常"
"$BIN" voice configure --recognizer "$REC" --model-dir "$TMP/models-src" --key ctrl_r >/dev/null 2>&1 && grep -q "^Key=Control_R$" "$VOICE_CONF" \
    && ok "修饰键 ctrl_r 规范化为 Control_R" || bad "Control_R 配置异常: $(grep '^Key=' "$VOICE_CONF")"
"$BIN" voice configure --recognizer "$REC" --model-dir "$TMP/models-src" --key a >/dev/null 2>&1 && grep -q "^Key=a$" "$VOICE_CONF" \
    && ok "单字符语音键可配置" || bad "单字符语音键配置异常"
"$BIN" voice configure --recognizer "$REC" --model-dir "$TMP/models-src" >/dev/null 2>&1
"$BIN" voice status --json | "$PY" -c "
import json,sys
d=json.load(sys.stdin)
assert d['configured'] is True and d['ready'] is False and d['key']=='alt', d
" && ok "已配置但未启用时 ready=false" || bad "已配置状态异常"

# 3.1) 使用中的模型在列表标记 active 且拒绝删除
"$BIN" voice configure --recognizer "$REC" --model-dir "$MODEL_DIR" >/dev/null 2>&1
"$BIN" voice models --json | "$PY" -c "
import json,sys
d=json.load(sys.stdin)
m=d['models'][0]
assert m['name']=='demo' and m['active'] is True, m
" && ok "使用中的模型在列表中标记 active" || bad "active 标记异常"
"$BIN" voice remove-model demo >/dev/null 2>"$TMP/err.log" && bad "使用中的模型应拒绝删除" || ok "使用中的模型拒绝删除"
grep -q "正在被语音配置使用" "$TMP/err.log" && [ -f "$MODEL_DIR/model.onnx" ] && [ -f "$MODEL_DIR/manifest.sha256" ] \
    && ok "拒绝删除提示明确且模型目录保持完整" || bad "使用中删除错误信息异常: $(cat "$TMP/err.log")"
"$BIN" voice configure --recognizer "$REC" --model-dir "$TMP/models-src" >/dev/null 2>&1

# 4) 开启语音需同意；开启后无需 BYOK 即可离线识别（不联网）
"$BIN" enable voice >/dev/null 2>&1 && bad "未确认同意不应开启语音" || ok "语音开启需确认同意"
"$BIN" enable voice --consent >/dev/null 2>&1 && ok "配置后同意并开启语音" || bad "同意后开启语音失败"
grep -q "^AssistVoiceEnabled=True$" "$CONF" && grep -q "^AssistVoiceConsent=True$" "$CONF" \
    && ok "语音开关与同意写入配置" || bad "语音配置键异常"
"$BIN" voice status --json | "$PY" -c "
import json,sys
d=json.load(sys.stdin)
assert d['enabled'] is True and d['consented'] is True and d['ready'] is True, d
" && ok "开启后 ready=true" || bad "开启后状态异常"

# 5) transcribe：识别器协议参数、原文输出、AI 润色关闭时不启 curl
CURL_LOG="$TMP/curl.log"
cat > "$TMP/fake-curl.sh" <<EOF
#!/bin/sh
cfg=""; prev=""
for a in "\$@"; do
  if [ "\$prev" = "--config" ]; then cfg="\$a"; fi
  prev="\$a"
done
cp "\$cfg" "$CURL_LOG" 2>/dev/null || true
if [ -e "$TMP/curl-fail" ]; then printf '{"error":{"message":"bad key"}}'; printf '\\n401'; exit 0; fi
printf '{"choices":[{"message":{"content":"明天下午开会。"}}]}'
printf '\\n200'
EOF
chmod +x "$TMP/fake-curl.sh"
export RSTYPE_ASSIST_CURL="$TMP/fake-curl.sh"
out="$("$BIN" voice transcribe --wav "$WAV" 2>"$TMP/err.log")"
[ "$out" = "嗯那个 明天下午开会" ] && ok "离线识别输出原文" || bad "识别输出异常: $out"
[ ! -e "$CURL_LOG" ] && ok "AI 润色关闭时不启动 curl" || bad "AI 润色关闭却调用了 curl"
grep -q "args:$TMP/models-src|$WAV" "$REC_LOG" && ok "识别器协议参数为 <ModelDir> <wav>" || bad "识别器参数异常: $(cat "$REC_LOG")"

# 6) 开启 AI 润色+同意+BYOK：识别完成自动整理，请求含提示词与原文
"$BIN" enable polish --consent >/dev/null 2>&1
"$BIN" byok set --base-url "https://api.example.com/v1" --model "test-model" --api-key-stdin <<'EOF' >/dev/null 2>&1
sk-voice-secret-123456
EOF
out="$("$BIN" voice transcribe --wav "$WAV" 2>"$TMP/err.log")"
echo "$out" | grep -q "嗯那个 明天下午开会" && echo "$out" | grep -q "\[整理\] 明天下午开会。" \
    && ok "语音识别完成后按开关自动整理" || bad "自动整理输出异常: $out"
grep -q "语音转文字" "$CURL_LOG" && grep -q "口水话" "$CURL_LOG" && grep -q "嗯那个 明天下午开会" "$CURL_LOG" \
    && ok "自动整理请求含语音整理提示词与转写原文" || bad "自动整理请求内容异常"
echo "$out" | grep -q "sk-voice-secret" && bad "输出泄露密钥" || ok "输出不含密钥"

# 7) 自动整理失败：保留原文并提示，不影响识别
printf 'fail\n' > "$TMP/curl-fail"
out="$("$BIN" voice transcribe --wav "$WAV" 2>"$TMP/err.log")"
[ "$out" = "嗯那个 明天下午开会" ] && grep -q "自动整理失败" "$TMP/err.log" \
    && ok "整理失败保留原文并提示" || bad "整理失败处理异常: out=$out err=$(cat "$TMP/err.log")"
rm -f "$TMP/curl-fail"
"$BIN" disable polish >/dev/null 2>&1

# 8) 识别器失败/空输出：报错不伪装成功
printf 'x\n' > "$TMP/rec-fail"
"$BIN" voice transcribe --wav "$WAV" >/dev/null 2>"$TMP/err.log" && bad "识别器失败应报错" || ok "识别器失败时报错"
grep -q "本地识别失败" "$TMP/err.log" && ok "识别失败错误信息明确" || bad "识别失败信息异常: $(cat "$TMP/err.log")"
rm -f "$TMP/rec-fail"
printf 'x\n' > "$TMP/rec-empty"
"$BIN" voice transcribe --wav "$WAV" >/dev/null 2>"$TMP/err.log" && bad "识别器空输出应报错" || ok "识别器空输出时报错"
rm -f "$TMP/rec-empty"

# 9) 录制路径：假录音写 WAV、识别后清理临时文件
RECORDER="$TMP/recorder.sh"
cat > "$RECORDER" <<EOF
#!/bin/sh
# \$1=秒数 \$2=输出路径
echo "record:\$1" > "$TMP/record.log"
"$PY" -c "open('\$2','wb').write(b'RIFF' + b'\\x00'*48 + b'WAVEfmt ' + b'\\x00'*32)"
EOF
chmod +x "$RECORDER"
export RSTYPE_VOICE_RECORDER="$RECORDER"
out="$("$BIN" voice transcribe --seconds 2 2>"$TMP/err.log")"
[ "$out" = "嗯那个 明天下午开会" ] && grep -q "record:2" "$TMP/record.log" \
    && ok "录音→识别路径可用（--seconds 透传）" || bad "录音识别异常: $out $(cat "$TMP/err.log")"
LEFT="$("$PY" -c "import glob; print(len(glob.glob('$TMP/tmpdir/rstype-voice-*.wav')))")"
[ "$LEFT" = "0" ] && ok "临时录音文件已清理" || bad "残留临时录音文件: $LEFT"
unset RSTYPE_VOICE_RECORDER

# 10) 关闭语音后不再识别（不调识别器）
COUNT_BEFORE="$(grep -c 'args:' "$REC_LOG" 2>/dev/null || echo 0)"
"$BIN" disable voice >/dev/null 2>&1
"$BIN" voice transcribe --wav "$WAV" >/dev/null 2>&1 && bad "关闭语音后 transcribe 应失败" || ok "关闭语音后拒绝识别"
COUNT_AFTER="$(grep -c 'args:' "$REC_LOG" 2>/dev/null || echo 0)"
[ "$COUNT_BEFORE" = "$COUNT_AFTER" ] && ok "关闭语音后未调用识别器" || bad "关闭语音后仍调用了识别器"

# 11) 不再使用后可删除模型（目录与校验清单一并移除）
"$BIN" voice remove-model demo >/dev/null 2>&1 && [ ! -e "$MODEL_DIR" ] \
    && ok "未使用的模型可删除（目录与校验清单一并移除）" || bad "删除已导入模型失败"
"$BIN" voice models --json | "$PY" -c "
import json,sys
d=json.load(sys.stdin)
assert d['models']==[], d
" && ok "删除后模型列表为空" || bad "删除后模型列表异常"
"$BIN" voice remove-model demo >/dev/null 2>&1 && bad "重复删除应失败" || ok "重复删除不存在的模型报错"

echo "== v04 语音转文字测试：$pass 通过 / $fail 失败 =="
[ "$fail" -eq 0 ]
