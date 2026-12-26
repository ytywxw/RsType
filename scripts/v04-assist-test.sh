#!/usr/bin/env bash
# v0.4 内置智能助手（AM-01/AM-03/AM-04 后端切片）测试：
# 默认全关、开启需同意、BYOK 0600 与掩码、翻译与 AI 润色（语音整理）经假 curl 验证请求/响应、
# 未启用时绝不启动 curl；仅验证本机逻辑，不联网。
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

# 每次使用独立临时目录（避免与历史运行残留配置互相影响）
TMP="$(mktemp -d "${TMPDIR:-/tmp}/rstype-v04-assist.XXXXXX")" || exit 1
mkdir -p "$TMP/home" "$TMP/cfg/rstype" "$TMP/data"
export HOME="$TMP/home"
export XDG_CONFIG_HOME="$TMP/cfg"
export XDG_DATA_HOME="$TMP/data"
export XDG_CACHE_HOME="$TMP/cache"
export RSTYPE_TRANSLATE_LOCAL_CONFIG="$TMP/cfg/rstype/translate-local.conf"
unset RSTYPE_BYOK_KEY RSTYPE_ASSIST_BYOK RSTYPE_ASSIST_CURL || true

pass=0; fail=0
ok()  { echo "OK: $1"; pass=$((pass + 1)); }
bad() { echo "FAIL: $1"; fail=$((fail + 1)); }

CURL_LOG="$TMP/curl-config.log"
cat > "$TMP/fake-curl.sh" <<EOF
#!/bin/sh
cfg=""; prev=""
for a in "\$@"; do
  if [ "\$prev" = "--config" ]; then cfg="\$a"; fi
  prev="\$a"
done
cp "\$cfg" "$CURL_LOG" 2>/dev/null || true
printf '{"choices":[{"message":{"content":"Fake Result"}}]}'
printf '\\n200'
EOF
chmod +x "$TMP/fake-curl.sh"
export RSTYPE_ASSIST_CURL="$TMP/fake-curl.sh"
CONF="$TMP/cfg/rstype/rstype.conf"
BYOK="$TMP/cfg/rstype/assist-byok.conf"

# 1) 默认状态：全关、未同意、BYOK 未配置
out="$("$BIN" status 2>&1)"
echo "$out" | grep -q "已关闭；未同意；不可用" && ok "默认状态全部关闭/未同意/不可用" || bad "默认状态输出异常: $out"
echo "$out" | grep -q "BYOK：未配置" && ok "默认 BYOK 未配置" || bad "默认 BYOK 状态异常"
echo "$out" | "$PY" -c "import json,sys; d=json.load(sys.stdin)" 2>/dev/null && bad "非 --json 输出不应是 JSON" || ok "人类可读输出"
"$BIN" status --json | "$PY" -c "
import json,sys
d=json.load(sys.stdin)
assert [m['id'] for m in d['modules']]==['voice','translate','polish'], d
assert all(not m['enabled'] and not m['consented'] and not m['available'] for m in d['modules'])
assert d['byok']['configured'] is False
" && ok "status --json 默认全关且字段完整" || bad "status --json 异常"

# 2) 开启需同意；--consent 后写入配置；关闭保留同意
"$BIN" enable translate >/dev/null 2>&1 && bad "未同意不应允许开启翻译" || ok "未确认同意拒绝开启翻译"
"$BIN" enable voice --consent >/dev/null 2>&1 && bad "语音模块本轮不应可启用" || ok "语音模块本轮拒绝启用（AM-02 未实现）"
"$BIN" enable translate --consent >/dev/null 2>&1 && ok "同意后开启翻译" || bad "同意后开启翻译失败"
grep -q "^AssistTranslateEnabled=True$" "$CONF" && ok "配置写入 AssistTranslateEnabled=True" || bad "配置缺少 AssistTranslateEnabled"
grep -q "^AssistTranslateConsent=True$" "$CONF" && ok "配置写入 AssistTranslateConsent=True" || bad "配置缺少 AssistTranslateConsent"
grep -q "^AssistPolishEnabled=False$" "$CONF" && ok "其他模块保持默认关闭" || bad "AssistPolishEnabled 默认值异常"
"$BIN" disable translate >/dev/null 2>&1
grep -q "^AssistTranslateEnabled=False$" "$CONF" && grep -q "^AssistTranslateConsent=True$" "$CONF" \
    && ok "关闭翻译保留同意记录" || bad "关闭后配置状态异常"

# 3) 未启用时 translate/polish 直接失败且不启动 curl
[ ! -e "$CURL_LOG" ] || "$PY" -c "import os; os.remove('$CURL_LOG')"
"$BIN" translate "你好" >/dev/null 2>&1 && bad "关闭状态 translate 应失败" || ok "关闭状态 translate 失败"
"$BIN" polish "你好" >/dev/null 2>&1 && bad "关闭状态 polish 应失败" || ok "关闭状态 polish 失败"
[ ! -e "$CURL_LOG" ] && ok "关闭状态未启动 curl" || bad "关闭状态不应调用 curl"

# 4) BYOK：密钥经 stdin 写入，0600，不回显完整密钥；权限过宽拒绝
KEY="sk-test-cli-12345678"
printf '%s\n' "$KEY" | "$BIN" byok set --base-url "https://api.example.test/v1/" --model "demo-model" --api-key-stdin --timeout 15 > "$TMP/byok-set.out" 2>&1
rc=$?
[ "$rc" = 0 ] && ok "BYOK 保存成功（密钥经 stdin）" || bad "BYOK 保存失败: $(cat "$TMP/byok-set.out")"
! grep -q "$KEY" "$TMP/byok-set.out" && ok "BYOK 保存输出不含完整密钥" || bad "BYOK 保存输出泄露密钥"
mode="$(stat -c '%a' "$BYOK" 2>/dev/null || echo none)"
[ "$mode" = "600" ] && ok "BYOK 配置文件权限 0600" || bad "BYOK 文件权限异常: $mode"
grep -q "^BaseUrl=https://api.example.test/v1$" "$BYOK" && ok "BYOK 端点规范化去掉末尾斜杠" || bad "BYOK 端点内容异常"
bst="$("$BIN" byok status 2>&1; "$BIN" status 2>&1)"
echo "$bst" | grep -q "sk…5678" && ok "状态只显示密钥掩码" || bad "密钥掩码异常: $bst"
! echo "$bst" | grep -q "$KEY" && ok "状态输出不含完整密钥" || bad "状态输出泄露密钥"
"$BIN" byok status --json | "$PY" -c "
import json,sys
d=json.load(sys.stdin)
assert d['configured'] is True and d['model']=='demo-model' and d['timeout_secs']==15
assert 'api_key' not in d and d['key_hint']=='sk…5678'
" && ok "byok status --json 不含密钥且字段正确" || bad "byok status --json 异常"
chmod 644 "$BYOK"
"$BIN" byok status >/dev/null 2>&1 && bad "权限 0644 时应拒绝读取 BYOK" || ok "BYOK 权限过宽被拒绝"
! "$BIN" byok status 2>&1 | grep -q "$KEY" && ok "权限错误提示不泄露密钥" || bad "权限错误提示泄露密钥"
chmod 600 "$BYOK"

# 5) 翻译请求（假 curl）：开启后请求包含系统提示/原文/模型，输出不含密钥
"$BIN" enable translate --consent >/dev/null 2>&1
"$PY" -c "import os; os.path.exists('$CURL_LOG') and os.remove('$CURL_LOG')"
out="$("$BIN" translate "你好，世界" 2>&1)"
[ "$out" = "Fake Result" ] && ok "翻译经假 curl 返回结果" || bad "翻译输出异常: $out"
grep -q 'url = "https://api.example.test/v1/chat/completions"' "$CURL_LOG" && ok "翻译请求 URL 正确" || bad "请求 URL 异常"
grep -q "Authorization: Bearer $KEY" "$CURL_LOG" && ok "请求头携带 BYOK 密钥（经 0600 临时配置）" || bad "请求头缺少密钥"
grep -q "翻译成英文" "$CURL_LOG" && grep -q "你好，世界" "$CURL_LOG" && grep -q "demo-model" "$CURL_LOG" \
    && ok "翻译请求体含系统提示/原文/模型" || bad "翻译请求体异常"
! echo "$out" | grep -q "$KEY" && ok "翻译输出不含密钥" || bad "翻译输出泄露密钥"
echo "Hello world" | "$BIN" translate - >/dev/null 2>&1
grep -q "翻译成简体中文" "$CURL_LOG" && ok "非中文文本→译成简体中文（stdin 输入）" || bad "英译中提示异常"

# 6) AI 润色（仅语音转文字整理）：需单独开启并确认；提示词去口水话/补标点/不问答
"$BIN" polish "你好" >/dev/null 2>&1 && bad "润色未开启时应失败" || ok "润色未开启时失败"
"$BIN" enable polish --consent >/dev/null 2>&1
"$PY" -c "import os; os.path.exists('$CURL_LOG') and os.remove('$CURL_LOG')"
out="$("$BIN" polish "嗯那个 我今天就是想说 那个 明天开会吧" 2>&1)"
[ "$out" = "Fake Result" ] && ok "语音整理经假 curl 返回结果" || bad "语音整理输出异常: $out"
grep -q "语音转文字" "$CURL_LOG" && grep -q "口水话" "$CURL_LOG" && grep -q "语气词\|标点" "$CURL_LOG" \
    && ok "语音整理提示词（语音转文字/去口水话/补标点）正确" || bad "语音整理提示词异常"
grep -q "不回答问题" "$CURL_LOG" && ok "语音整理声明不做问答" || bad "语音整理缺少不做问答约束"
grep -q "嗯那个 我今天就是想说" "$CURL_LOG" && ok "请求体包含语音转写原文" || bad "请求体缺少原文"
printf '嗯 那个 测试' | "$BIN" polish - >/dev/null 2>&1
grep -q "嗯 那个 测试" "$CURL_LOG" && ok "语音整理支持标准输入" || bad "语音整理 stdin 异常"
BIG="$(python3 -c "print('字'*2001)")"
"$BIN" translate "$BIG" >/dev/null 2>&1 && bad "超长文本应失败" || ok "超过 2000 字被拒绝"
"$BIN" polish "$BIG" >/dev/null 2>&1 && bad "语音整理超长文本应失败" || ok "语音整理超过 2000 字被拒绝"

# 7) HTTP 错误处理（假 curl 返回 401 error.message）
cat > "$TMP/fake-curl-401.sh" <<'EOF'
#!/bin/sh
printf '{"error":{"message":"invalid api key"}}'
printf '\n401'
EOF
chmod +x "$TMP/fake-curl-401.sh"
RSTYPE_ASSIST_CURL="$TMP/fake-curl-401.sh" "$BIN" translate "你好" > "$TMP/err401.out" 2>&1 && bad "HTTP 401 应失败" || ok "HTTP 401 报错"
grep -q "HTTP 401" "$TMP/err401.out" && grep -q "invalid api key" "$TMP/err401.out" && ok "HTTP 错误包含状态与接口错误信息" || bad "HTTP 错误信息异常: $(cat "$TMP/err401.out")"

# 7b) 本地翻译后端：配置 0600/状态/翻译（不启动 curl、不读 BYOK、原文经 stdin、目标/语气经参数）
LT_ARGS="$TMP/lt-args.log"; LT_STDIN="$TMP/lt-stdin.log"
cat > "$TMP/fake-translator.sh" <<EOF
#!/bin/sh
printf '%s\n' "\$@" > "$LT_ARGS"
cat > "$LT_STDIN"
printf 'Local Translate Result'
EOF
chmod +x "$TMP/fake-translator.sh"
LT_MODEL="$TMP/lt-model"; mkdir -p "$LT_MODEL"; printf 'weights' > "$LT_MODEL/w.bin"
LT_CONF="$TMP/cfg/rstype/translate-local.conf"
"$BIN" translate-local status --json | "$PY" -c "import json,sys; d=json.load(sys.stdin); assert d['configured'] is False and d['usable'] is False" \
    && ok "本地翻译未配置时 status --json 正确" || bad "本地翻译初始状态异常"
"$BIN" translate-local configure --translator "$TMP/fake-translator.sh" --model-dir "$LT_MODEL" --timeout 25 >/dev/null 2>&1 \
    && ok "本地翻译配置保存成功" || bad "本地翻译配置保存失败"
[ "$(stat -c '%a' "$LT_CONF" 2>/dev/null)" = "600" ] && ok "本地翻译配置文件权限 0600" || bad "本地翻译配置权限异常"
"$BIN" translate-local status --json | "$PY" -c "
import json,sys
d=json.load(sys.stdin)
assert d['configured'] is True and d['usable'] is True and d['timeout_secs']==25, d
assert d['translator'].endswith('fake-translator.sh') and d['model_dir'].endswith('lt-model'), d
" && ok "本地翻译 status --json 字段正确且可用" || bad "本地翻译 status --json 异常"
"$BIN" translate-local configure --translator "$TMP/no-such" --model-dir "$LT_MODEL" >/dev/null 2>&1 \
    && bad "不存在的本地翻译器应拒绝保存" || ok "不存在的本地翻译器被拒绝"
"$BIN" translate-local configure --translator "$TMP/fake-translator.sh" --model-dir "$TMP/empty-lt" >/dev/null 2>&1 \
    && bad "空模型目录应拒绝保存" || ok "空本地翻译模型目录被拒绝"
sed -i '/^AssistTranslateBackend=/d' "$CONF"; printf 'AssistTranslateBackend=Local\n' >> "$CONF"
rm -f "$CURL_LOG" "$LT_ARGS" "$LT_STDIN"
out="$("$BIN" translate "你好世界" 2>&1)"
[ "$out" = "Local Translate Result" ] && ok "本地后端 translate 返回本地翻译器结果" || bad "本地翻译输出异常: $out"
[ ! -e "$CURL_LOG" ] && ok "本地后端不启动 curl" || bad "本地后端不应调用 curl"
grep -q "$LT_MODEL" "$LT_ARGS" && grep -q -- "--target" "$LT_ARGS" && grep -q "^en$" "$LT_ARGS" \
    && grep -q "^natural$" "$LT_ARGS" && ok "本地翻译参数：模型目录/--target en/--tone natural" || bad "本地翻译参数异常: $(cat "$LT_ARGS" 2>/dev/null)"
if ! grep -q "你好世界" "$LT_ARGS" && [ "$(cat "$LT_STDIN" 2>/dev/null)" = "你好世界" ]; then
    ok "本地翻译原文经 stdin 传入且不进入命令行参数"
else
    bad "本地翻译 stdin/参数异常: args=$(tr '\n' ' ' < "$LT_ARGS" 2>/dev/null) stdin=$(cat "$LT_STDIN" 2>/dev/null)"
fi
printf 'AssistTranslateTarget=Chinese\nAssistTranslateFormal=True\n' >> "$CONF"
"$BIN" translate "你好" >/dev/null 2>&1
grep -q "^zh$" "$LT_ARGS" && grep -q "^formal$" "$LT_ARGS" && ok "本地翻译遵循强制目标语言与正式语气" || bad "本地翻译目标/语气参数异常"
sed -i '/^AssistTranslateTarget=/d; /^AssistTranslateFormal=/d' "$CONF"
"$BIN" translate-local clear >/dev/null 2>&1 && [ ! -e "$LT_CONF" ] && ok "translate-local clear 删除配置" || bad "translate-local clear 失败"
"$BIN" translate "你好" >/dev/null 2>&1 && bad "本地后端无配置时应报错" || ok "本地后端未配置时报错"
lt_err="$("$BIN" translate "你好" 2>&1 || true)"
echo "$lt_err" | grep -q "translate-local configure" && ok "本地后端未配置提示配置命令" || bad "本地后端未配置提示异常: $lt_err"
sed -i 's/^AssistTranslateBackend=Local$/AssistTranslateBackend=Byok/' "$CONF"
out="$("$BIN" translate "你好" 2>&1)"
[ "$out" = "Fake Result" ] && ok "切回 Byok 后端恢复 BYOK 翻译" || bad "切回 Byok 失败: $out"

# 7c) 本地翻译模型资产：导入/清单校验/列表/使用中防护/删除/显式下载（断点续传/安全解压复用通用存储）
TR_ROOT="$TMP/data/rstype/models/translate"
"$BIN" translate-local models --json | "$PY" -c "
import json,sys
d=json.load(sys.stdin)
assert d['models']==[] and d['models_root'].endswith('/rstype/models/translate'), d
" && ok "本地翻译模型初始为空且根目录为 models/translate" || bad "本地翻译模型初始状态异常"
mkdir -p "$TMP/tr-model-src/tm/sub"
printf 'weights' > "$TMP/tr-model-src/tm/weights.bin"
printf 'tokens' > "$TMP/tr-model-src/tm/sub/tok.txt"
"$BIN" translate-local import-model "$TMP/tr-model-src/tm" --name tm >/dev/null 2>&1 \
    && ok "本地翻译模型离线导入成功" || bad "本地翻译模型导入失败"
TR_MDIR="$TR_ROOT/tm"
[ -f "$TR_MDIR/weights.bin" ] && [ -f "$TR_MDIR/sub/tok.txt" ] && [ -f "$TR_MDIR/manifest.sha256" ] \
    && ok "本地翻译模型文件与 SHA256 清单落盘 models/translate/tm" || bad "本地翻译模型落盘异常"
"$BIN" translate-local import-model "$TMP/tr-model-src/tm" --name tm >/dev/null 2>&1 \
    && bad "重复导入翻译模型应失败" || ok "本地翻译模型重复导入被拒绝"
"$BIN" translate-local import-model "$TMP/tr-model-src/tm" --name "../evil" >/dev/null 2>&1 \
    && bad "翻译模型路径穿越名应拒绝" || ok "本地翻译模型路径穿越名被拒绝"
"$BIN" translate-local models --json | "$PY" -c "
import json,sys
d=json.load(sys.stdin)
ms=d['models']
assert len(ms)==1 and ms[0]['name']=='tm' and ms[0]['manifest'] is True and ms[0]['active'] is False and ms[0]['files']==3, ms
" && ok "本地翻译模型列表 JSON 字段正确" || bad "本地翻译模型列表 JSON 异常"
"$BIN" translate-local models --json --verify | "$PY" -c "
import json,sys
m=json.load(sys.stdin)['models'][0]
assert m['verified'] is True, m
" && ok "本地翻译模型 --verify 复校通过" || bad "本地翻译模型 --verify 异常"
"$BIN" translate-local models | grep -q "tm" && "$BIN" translate-local models | grep -q "SHA256 清单" \
    && ok "本地翻译模型文本列表正常" || bad "本地翻译模型文本列表异常"
"$BIN" translate-local models --bad-flag >/dev/null 2>&1 && bad "翻译模型未知参数应拒绝" || ok "本地翻译模型未知参数被拒绝"
"$BIN" translate-local configure --translator "$TMP/fake-translator.sh" --model-dir "$TR_MDIR" --timeout 25 >/dev/null 2>&1
"$BIN" translate-local models --json | "$PY" -c "
import json,sys
m=json.load(sys.stdin)['models'][0]
assert m['active'] is True, m
" && ok "正在被本地翻译配置使用的模型标记 active" || bad "本地翻译模型 active 标记异常"
"$BIN" translate-local remove-model tm >/dev/null 2>"$TMP/err.log" && bad "使用中的本地翻译模型应拒绝删除" || ok "使用中本地翻译模型拒绝删除"
grep -q "正在被翻译配置使用" "$TMP/err.log" && [ -f "$TR_MDIR/weights.bin" ] \
    && ok "使用中拒绝删除提示明确且模型完整" || bad "使用中拒绝删除提示异常: $(cat "$TMP/err.log")"
"$BIN" translate-local clear >/dev/null 2>&1
"$BIN" translate-local remove-model ../evil >/dev/null 2>&1 && bad "翻译模型路径穿越删除应拒绝" || ok "本地翻译模型路径穿越删除被拒绝"
"$BIN" translate-local remove-model nope >/dev/null 2>&1 && bad "不存在翻译模型删除应拒绝" || ok "不存在本地翻译模型删除被拒绝"
"$BIN" translate-local remove-model tm >/dev/null 2>&1 && [ ! -e "$TR_MDIR" ] \
    && ok "本地翻译模型删除成功" || bad "本地翻译模型删除失败"
# 显式下载（假 curl：按 --config 的 output 写出 tar 归档）
mkdir -p "$TMP/tr-dl-build/tmodel/sub"
printf 'w2' > "$TMP/tr-dl-build/tmodel/model.bin"
printf 'tok2' > "$TMP/tr-dl-build/tmodel/sub/b.txt"
printf 'old' > "$TMP/tr-dl-build/tmodel/manifest.sha256"
tar -czf "$TMP/tr-dl.tar.gz" -C "$TMP/tr-dl-build" tmodel
TR_DL_HASH="$(sha256sum "$TMP/tr-dl.tar.gz" | awk '{print $1}')"
cat > "$TMP/tr-dl-curl.sh" <<EOF
#!/bin/sh
cfg=""; prev=""
for a in "\$@"; do
  if [ "\$prev" = "--config" ]; then cfg="\$a"; fi
  prev="\$a"
done
out="\$(sed -n 's/^output = "\(.*\)"\$/\1/p' "\$cfg" | head -1)"
mkdir -p "\$(dirname "\$out")"
cp "$TMP/tr-dl.tar.gz" "\$out"
EOF
chmod +x "$TMP/tr-dl-curl.sh"
out="$(RSTYPE_ASSIST_CURL="$TMP/tr-dl-curl.sh" "$BIN" translate-local download-model "https://example.test/tr.tar.gz" --name td --sha256 "$TR_DL_HASH" 2>&1)"
[ "$(ls -d "$TR_ROOT/td" 2>/dev/null)" = "$TR_ROOT/td" ] && [ -f "$TR_ROOT/td/model.bin" ] && [ -f "$TR_ROOT/td/manifest.sha256" ] \
    && ! grep -q "^manifest.sha256$" "$TR_ROOT/td/manifest.sha256" 2>/dev/null \
    && ok "本地翻译模型显式下载 tar 并校验导入（剥离旧清单）" || bad "本地翻译模型下载导入异常: $out"
RSTYPE_ASSIST_CURL="$TMP/tr-dl-curl.sh" "$BIN" translate-local download-model "https://example.test/tr.tar.gz" --name td --sha256 "$TR_DL_HASH" >/dev/null 2>&1 \
    && bad "已存在本地翻译模型同名下载应拒绝" || ok "已存在本地翻译模型同名下载被拒绝"
"$BIN" translate-local remove-model td >/dev/null 2>&1 && [ ! -e "$TR_ROOT/td" ] \
    && ok "下载导入的本地翻译模型可删除" || bad "下载导入的本地翻译模型删除失败"

# 7d) 内置模型清单 + 内置运行时适配：catalog 列出/校验、install-catalog 下载并自动配置运行时/启用
CAT_VOICE_RT="$TMP/cat-rt-voice.sh"
cat > "$CAT_VOICE_RT" <<EOF
#!/bin/sh
printf '%s\n' "\$@" > "$TMP/cat-voice-args.log"
printf 'CAT_RUNTIME_VOICE_TEXT\n'
EOF
chmod +x "$CAT_VOICE_RT"
CAT_TR_RT="$TMP/cat-rt-translate.sh"
cat > "$CAT_TR_RT" <<EOF
#!/bin/sh
printf '%s\n' "\$@" > "$TMP/cat-tr-args.log"
cat > "$TMP/cat-tr-stdin.log"
printf 'CAT_RUNTIME_TRANSLATE_TEXT'
EOF
chmod +x "$CAT_TR_RT"
mkdir -p "$TMP/cat-build/vmodel" "$TMP/cat-build/tmodel"
printf 'vm' > "$TMP/cat-build/vmodel/v.bin"
printf 'tm' > "$TMP/cat-build/tmodel/t.bin"
tar -czf "$TMP/cat-voice.tar.gz" -C "$TMP/cat-build" vmodel
tar -czf "$TMP/cat-tr.tar.gz" -C "$TMP/cat-build" tmodel
CV_HASH="$(sha256sum "$TMP/cat-voice.tar.gz" | awk '{print $1}')"
CT_HASH="$(sha256sum "$TMP/cat-tr.tar.gz" | awk '{print $1}')"
cat > "$TMP/cat-curl.sh" <<EOF
#!/bin/sh
cfg=""; prev=""
for a in "\$@"; do
  if [ "\$prev" = "--config" ]; then cfg="\$a"; fi
  prev="\$a"
done
url="\$(sed -n 's/^url = "\(.*\)"\$/\1/p' "\$cfg" | head -1)"
out="\$(sed -n 's/^output = "\(.*\)"\$/\1/p' "\$cfg" | head -1)"
mkdir -p "\$(dirname "\$out")"
case "\$url" in
  *voice-cat*) cp "$TMP/cat-voice.tar.gz" "\$out" ;;
  *) cp "$TMP/cat-tr.tar.gz" "\$out" ;;
esac
EOF
chmod +x "$TMP/cat-curl.sh"
CAT_JSON="$TMP/cfg/model-catalog.json"
"$PY" - "$CAT_JSON" "$CV_HASH" "$CT_HASH" "$CAT_VOICE_RT" "$CAT_TR_RT" <<'PY'
import json, sys
path, vh, th, vrt, trt = sys.argv[1:6]
doc = {"schema": 1, "models": [
    {"id": "cat-voice", "module": "voice", "name": "cat-voice-model",
     "url": "https://example.test/voice-cat.tar.gz", "sha256": vh, "size_bytes": 100,
     "license": "MIT", "description": "voice catalog demo",
     "runtime": {"command": vrt, "args": ["{model_dir}", "{wav}"]}},
    {"id": "cat-tr", "module": "translate", "name": "cat-tr-model",
     "url": "https://example.test/tr-cat.tar.gz", "sha256": th, "size_bytes": 200,
     "license": "Apache-2.0", "description": "translate catalog demo",
     "runtime": {"command": trt, "args": ["{model_dir}", "--target", "{target}", "--tone", "{tone}"]}},
]}
open(path, "w", encoding="utf-8").write(json.dumps(doc, ensure_ascii=False))
PY
export RSTYPE_MODEL_CATALOG="$CAT_JSON"
"$BIN" voice catalog --json | "$PY" -c "
import json,sys
es=json.load(sys.stdin)['entries']
assert len(es)==1 and es[0]['id']=='cat-voice' and es[0]['runtime'] is True and es[0]['name']=='cat-voice-model', es
" && ok "voice catalog --json 列出语音清单条目（含内置运行时标记）" || bad "voice catalog --json 异常"
"$BIN" translate-local catalog --json | "$PY" -c "
import json,sys
es=json.load(sys.stdin)['entries']
assert len(es)==1 and es[0]['id']=='cat-tr' and es[0]['runtime'] is True and es[0]['license']=='Apache-2.0', es
" && ok "translate-local catalog --json 列出翻译清单条目" || bad "translate-local catalog --json 异常"
"$BIN" voice catalog | grep -q "cat-voice" && "$BIN" voice catalog | grep -q "内置运行时" \
    && ok "voice catalog 文本输出正常" || bad "voice catalog 文本输出异常"
"$BIN" translate-local catalog --bad-flag >/dev/null 2>&1 && bad "catalog 未知参数应拒绝" || ok "catalog 未知参数被拒绝"
# 无效运行时描述符在配置阶段被拒绝
"$BIN" voice configure --runtime '{}' --model-dir "$TMP/cat-build/vmodel" >/dev/null 2>&1 \
    && bad "无效 voice --runtime 应拒绝" || ok "无效 voice --runtime 被拒绝"
"$BIN" translate-local configure --runtime '{"command":"/bin/echo","args":["{wav}"]}' --model-dir "$TMP/cat-build/tmodel" >/dev/null 2>&1 \
    && bad "翻译 runtime 使用不支持的占位符应拒绝" || ok "翻译 runtime 占位符校验拒绝 {wav}"
# 语音清单安装：未记录同意且无 --consent 时先拒绝且不下载
"$BIN" voice install-catalog cat-voice >/dev/null 2>&1 && bad "未同意安装会启用语音的清单模型应拒绝" || ok "未同意安装语音清单模型被拒绝"
[ ! -e "$TMP/data/rstype/models/voice/cat-voice-model" ] && ok "同意前未下载语音清单模型" || bad "拒绝时仍下载了语音清单模型"
out="$(RSTYPE_ASSIST_CURL="$TMP/cat-curl.sh" "$BIN" voice install-catalog cat-voice --consent 2>&1)"
[ -f "$TMP/data/rstype/models/voice/cat-voice-model/v.bin" ] && [ -f "$TMP/data/rstype/models/voice/cat-voice-model/manifest.sha256" ] \
    && ok "语音清单安装：下载 tar 并导入模型" || bad "语音清单安装失败: $out"
grep -q '^Runtime={' "$TMP/cfg/rstype/voice-recognizer.conf" 2>/dev/null \
    && grep -q "cat-voice-model" "$TMP/cfg/rstype/voice-recognizer.conf" \
    && ok "语音清单安装：自动写入内置运行时与模型目录（0600）" || bad "语音清单安装未写入运行时配置: $(cat "$TMP/cfg/rstype/voice-recognizer.conf" 2>/dev/null)"
[ "$(stat -c '%a' "$TMP/cfg/rstype/voice-recognizer.conf" 2>/dev/null)" = "600" ] && ok "语音运行时配置权限 0600" || bad "语音运行时配置权限异常"
"$BIN" voice status --json | "$PY" -c "
import json,sys
d=json.load(sys.stdin)
assert d['configured'] is True and d['runtime'] is True and d['ready'] is True and d['enabled'] is True, d
" && ok "语音清单安装后自动配置并启用语音（ready=true, runtime=true）" || bad "语音清单安装后状态异常"
"$BIN" disable polish >/dev/null 2>&1
printf 'RIFF0000WAVEfmt ' > "$TMP/cat.wav"
rm -f "$TMP/cat-voice-args.log" "$CURL_LOG" "$LT_ARGS" "$LT_STDIN"
out="$("$BIN" voice transcribe --wav "$TMP/cat.wav" 2>&1)"
echo "$out" | grep -q "CAT_RUNTIME_VOICE_TEXT" && ok "内置语音运行时按模板执行并输出识别文本" || bad "内置语音运行时执行异常: $out"
[ "$(sed -n '1p' "$TMP/cat-voice-args.log")" = "$TMP/data/rstype/models/voice/cat-voice-model" ] \
    && [ "$(sed -n '2p' "$TMP/cat-voice-args.log")" = "$TMP/cat.wav" ] \
    && ok "内置语音运行时参数占位符 {model_dir}/{wav} 展开正确" || bad "语音运行时参数异常: $(tr '\n' ' ' < "$TMP/cat-voice-args.log" 2>/dev/null)"
[ ! -e "$CURL_LOG" ] && ok "内置语音运行时识别不联网（关闭润色时不启 curl）" || bad "内置语音运行时误启 curl"
# 翻译清单安装：下载→内置运行时→后端切 Local；启用后走本地运行时
out="$(RSTYPE_ASSIST_CURL="$TMP/cat-curl.sh" "$BIN" translate-local install-catalog cat-tr 2>&1)"
[ -f "$TMP/data/rstype/models/translate/cat-tr-model/t.bin" ] && [ -f "$TMP/data/rstype/models/translate/cat-tr-model/manifest.sha256" ] \
    && ok "翻译清单安装：下载 tar 并导入模型" || bad "翻译清单安装失败: $out"
grep -q '^Runtime={' "$TMP/cfg/rstype/translate-local.conf" 2>/dev/null \
    && grep -q "cat-tr-model" "$TMP/cfg/rstype/translate-local.conf" \
    && ok "翻译清单安装：自动写入内置运行时与模型目录" || bad "翻译清单安装未写入运行时配置"
grep -q '^AssistTranslateBackend=Local$' "$CONF" && ok "翻译清单安装：自动切换翻译后端为 Local" || bad "翻译清单安装未切换 Local 后端"
"$BIN" translate-local status --json | "$PY" -c "
import json,sys
d=json.load(sys.stdin)
assert d['configured'] is True and d['usable'] is True and d['runtime'] is True, d
" && ok "翻译清单安装后状态 JSON：configured/usable/runtime 为真" || bad "翻译清单安装后状态异常"
rm -f "$CURL_LOG" "$TMP/cat-tr-args.log" "$TMP/cat-tr-stdin.log"
out="$("$BIN" translate "你好" 2>&1)"
[ "$out" = "CAT_RUNTIME_TRANSLATE_TEXT" ] && ok "内置翻译运行时按模板执行并输出译文" || bad "内置翻译运行时执行异常: $out"
[ ! -e "$CURL_LOG" ] && ok "内置本地翻译运行时离线执行不启 curl" || bad "内置翻译运行时误启 curl"
grep -q "cat-tr-model" "$TMP/cat-tr-args.log" && grep -q "^en$" "$TMP/cat-tr-args.log" \
    && grep -q "^natural$" "$TMP/cat-tr-args.log" && [ "$(cat "$TMP/cat-tr-stdin.log")" = "你好" ] \
    && ok "内置翻译运行时参数占位符与 stdin 原文正确" || bad "翻译运行时参数/stdin 异常: $(tr '\n' ' ' < "$TMP/cat-tr-args.log" 2>/dev/null)"
"$BIN" translate-local install-catalog no-such-entry >/dev/null 2>&1 && bad "不存在的清单条目应报错" || ok "不存在的清单条目被拒绝"
# 清理 7d 状态，恢复后续断言前提（Byok + 无本地配置/无语音）
unset RSTYPE_MODEL_CATALOG
"$BIN" voice clear >/dev/null 2>&1; "$BIN" disable voice >/dev/null 2>&1
"$BIN" translate-local clear >/dev/null 2>&1
sed -i 's/^AssistTranslateBackend=Local$/AssistTranslateBackend=Byok/' "$CONF"

# 8) 清除 BYOK
"$BIN" byok clear >/dev/null 2>&1 && [ ! -e "$BYOK" ] && ok "byok clear 删除配置" || bad "byok clear 失败"
"$BIN" translate "你好" >/dev/null 2>&1 && bad "无 BYOK 时应报错" || ok "无 BYOK 时翻译失败"
"$BIN" byok status --json | "$PY" -c "import json,sys; assert json.load(sys.stdin)['configured'] is False" \
    && ok "清除后 byok status 显示未配置" || bad "清除后状态异常"

echo "== v0.4 智能助手后端：$pass 通过, $fail 失败 =="
[ "$fail" = 0 ]
