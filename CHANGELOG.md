# 更新记录

本项目遵循 [Keep a Changelog](https://keepachangelog.com/zh-CN/1.1.0/) 风格，
版本号遵循语义化版本。

## [Unreleased]

### 新增

- **内置模型清单与内置运行时适配（AM-02 / AM-03 收尾）**：新增通用模块 `runtime`（`RuntimeSpec` 运行时描述符 JSON `{"command","args"}`：安全展开 argv、不经 shell、命令须绝对路径可执行文件或 PATH 命令名；语音占位符 `{model_dir}`/`{wav}`，翻译占位符 `{model_dir}`/`{target}`/`{tone}`，拒绝未知/未闭合占位符）与 `model_catalog`（`model-catalog.json` 条目解析校验：id/module/name/url/sha256/license/description/runtime；查找顺序 `RSTYPE_MODEL_CATALOG` → 用户 `~/.config/rstype/model-catalog.json` → 系统 `/usr/share/rstype/model-catalog.json` → 内置 `data/model-catalog.json` 默认空清单；按模块过滤与 id 去重）；语音配置 `voice-recognizer.conf` 与本地翻译配置 `translate-local.conf` 支持可选 `Runtime=<JSON>`（`Recognizer`/`Translator` 可留空），`voice configure`/`translate-local configure` 支持 `--runtime` 且已有内置运行时仅更新其它参数不覆盖运行时；CLI 新增 `voice catalog/install-catalog`、`translate-local catalog/install-catalog`（显式下载 tar 并校验导入；带运行时条目：语音写入运行时配置并自动启用（未同意需 `--consent` 否则先拒绝不下载）、翻译写入运行时配置并将 `AssistTranslateBackend` 切为 `Local`（带 `--consent` 同时开启翻译）；无运行时条目仅下载并提示）；设置页语音/翻译卡片新增「内置模型清单」列表（刷新、条目元数据/许可/运行时标记、下载并安装；语音自动确认同意并自动配置启用，翻译自动写配置切本地后端且不自动开启互译），状态显示内置运行时信息，语音/翻译配置保存兼容内置运行时；`package-deb.sh` 安装 `/usr/share/rstype/model-catalog.json`。单测新增 runtime 规格解析/展开/占位符校验、清单解析/过滤/去重/拒绝非法条目；`scripts/v04-assist-test.sh` 扩至 **98 项**（catalog 列出/文本/未知参数、无效运行时拒绝、清单安装同意保护与不下载、语音/翻译清单安装自动配置运行时、占位符展开与 stdin、离线不启 curl、未知条目拒绝）、`scripts/v04-assist-ui-test.sh` 增清单空态/条目展示/语音确认与安装自动启用/翻译安装切本地后端断言全部通过。

- **设置页本地翻译模型管理（AM-03）**：设置「智能助手 → 翻译」页新增「已导入翻译模型」列表（刷新、计数、空态引导、使用中标记、删除前确认且使用中的条目禁用删除并拦截）与「添加翻译模型」区（下载地址/64 位 SHA256/模型名 + 下载并导入，或经自绘目录选择器离线导入；后台线程执行、实时进度、取消时终止子进程并保留 `.part` 供续传；导入/下载完成后仅把模型目录填入本地翻译配置表单并提示点击「保存本地翻译配置」，不自动修改配置或启用互译；关闭窗口取消进行中的任务）；`translate_models_dir()` 与 `translate-local models/remove-model/download-model/import-model` 对应。`scripts/v04-assist-ui-test.sh` 增翻译模型空态/离线导入/下载导入/前置校验/使用中禁用删除/确认删除断言，全部通过。

- **本地翻译模型资产管理与通用模型存储（AM-03）**：抽取通用模型存储模块 `rstype-assist::model_store`（离线导入并生成/复校 `manifest.sha256`、校验、列表、使用中防护删除、显式下载 tar 归档的断点续传/来源记录/SHA256/归档路径安全校验/安全解压），语音模型既有函数改为薄封装（行为与提示文案不变）；本地翻译模型存放在 `~/.local/share/rstype/models/translate/<名字>/`（`RSTYPE_TRANSLATE_MODELS` 可覆盖路径），新增 `rstype-assist translate-local import-model <目录> [--name 名字]`、`download-model <URL> --name 名字 --sha256 <SHA256>`、`models [--json] [--verify]`、`remove-model <名字>`（正在被本地翻译配置使用的模型拒绝删除，`translate-local clear` 后可删；`translate-local status --json` 增 `models_root`）；设置页本地翻译未配置提示补充模型根目录与导入命令。`scripts/v04-assist-test.sh` 扩至 **75 项**（翻译模型导入/清单/重复与路径穿越拒绝/列表 JSON 与 --verify/active 标记/使用中拒绝删除/删除/显式下载导入与同名拒绝）；语音 CLI 84 项、互译端到端 42 项、设置页测试保持通过。

- **本地翻译后端（AM-03，可选，默认仍为 BYOK）**：`rstype.conf` 新增 `AssistTranslateBackend`（默认 `Byok`；`Local`/`offline` 切换为本机离线本地翻译器；共 55 项配置）；新增 `~/.config/rstype/translate-local.conf`（0600；`Translator`/`ModelDir`/`TimeoutSecs=5–300`，权限过宽/路径不可执行/目录为空拒绝）与本地翻译器协议（`<Translator> <ModelDir> --target en|zh --tone natural|formal`，**原文经 stdin 传入**、不进入命令行参数/环境变量，stdout 取译文，不经 shell，超时终止，失败/空输出报错且不回显原文）；`service::translate_with` 按后端选择 BYOK 或本地翻译器（本地模式不读 BYOK、不启动 `curl`、不联网，目标/语气遵循 `AssistTranslateTarget`/`AssistTranslateFormal`；AI 润色仍仅 BYOK）；FFI 互译可用性（`translate_ready_now`）与后台翻译 worker 按后端切换（无新增导出，ABI 仍 8）；新增 CLI `rstype-assist translate-local configure/status/clear`（`status --json`；`status --json` 增 `translate_backend`）；设置「智能助手 → 翻译」页新增「翻译后端」分段按钮（BYOK/本地翻译器）与本地翻译器配置表单（路径/模型目录/超时、保存 0600、状态引导），切换后端写回配置并重载 addon；模块状态与启用确认文案按后端区分。单测覆盖本地配置读写/权限/校验、协议参数与 stdin 隔离、目标/语气、失败/空输出/超时、服务层本地模式不触 BYOK/curl；`scripts/v04-assist-test.sh` 扩至 **57 项**、`scripts/v04-translate-test.sh` 扩至 **42 项**（本地后端译模式离线翻译、不启动 curl、参数与 stdin 正确、译文上屏）、`scripts/v04-assist-ui-test.sh` 增后端切换/本地表单保存/回显/非法路径断言、`scripts/v02-final-test.sh` 配置键计数更新为 55。

- **互译快捷键可配置（AM-03）**：`rstype.conf` 新增 `AssistTranslateKey`（默认 `Shift`：单按 Shift 在 中→英→译→中 循环；`off` 关闭单按 Shift 进入互译、仅中↔英；或自定义 `F1`–`F24`/`Control`/`Alt`/`Super`/`Meta`/`Caps_Lock` 等不参与文字输入的按键，别名与 `0x` keysym 规范化，非法值或保留键回退 `Shift`；共 54 项配置）；自定义键仅在互译可用时生效、密码框不触发，按下直接进入「译」模式（再次按下离开并上屏原文），非修饰键在 Ctrl/Alt/Shift/Super 组合下不触发、修饰键不与其他主修饰键组合；自定义键/`off` 下单按 Shift 只切中英；FFI 新增 `rstype_translate_hotkey` 与 `rstype_translate_shift_enabled`（ABI 仍为 8），addon 仅增拦截条件与薄调用（`rstype.cpp=1599/1600`、`rstype.h=160/160`）；设置「智能助手 → 翻译」页新增互译快捷键行（按钮切换单按 Shift/关闭、自定义键输入与应用、非法键拒绝且不覆盖配置）；`scripts/v04-translate-test.sh` 扩至 **35 项**（自定义 F9：单按 Shift 不进译、F9 进入/离开译并正常请求/上屏；`off`：Shift 只切中英不请求）、`scripts/v04-assist-ui-test.sh` 增快捷键切换/自定义/回显/非法拒绝断言、`scripts/v02-final-test.sh` 配置键计数更新为 54；单测覆盖配置解析/回退与快捷键修饰键匹配。

- **内置智能助手模块（v0.4：后端与设置起步，默认关）**：新增 `rstype-assist` crate 与联调 CLI 及 6 个默认关闭配置键（`AssistVoiceEnabled`/`AssistTranslateEnabled`/`AssistPolishEnabled` 与对应 `Assist*Consent`，共 51 项配置）；翻译（中↔英，供后续输入框/候选条内联「译」模式调用）与 **AI 润色（仅语音转文字后的整理：去口水话、语气词、重复与明显口误，补标点与分段，保留原意；不做键入文字润色、不做问答/聊天）** 共用 BYOK（OpenAI 兼容 `/chat/completions`，`~/.config/rstype/assist-byok.conf` 0600、读取时校验权限、状态仅显示掩码）；未启用/未同意时直接报错且不读 BYOK、不启动 `curl`；请求经系统 `curl` + 临时 0600 配置文件发送、用后即删，密钥不进命令行参数/日志，错误信息不含密钥；单次输入上限 2000 字、超时 5–120 秒；新增公开 `docs/内置智能助手模块.md` 与 `scripts/v04-assist-test.sh`（42 项，纳入门禁自动发现 `v04-*-test.sh`）；`scripts/install-dev.sh` 构建并安装 `rstype-assist`。**设置窗口新增「智能助手」页**（位于统计之后）：三模块状态、BYOK 表单（保存/清除、密钥输入不回显、已保存时留空保持原密钥、状态仅显示掩码）、无 BYOK/未同意时的引导；开启翻译/语音整理需二次确认记录同意（关闭保留同意、分别独立开关）；新增离屏 UI 测试 `scripts/v04-assist-ui-test.sh`。交互按输入框/候选条内联设计（互译「译」模式、语音转文字与自动整理见后续条目）。

- **内置智能助手：输入框/候选条内联互译「译」模式（AM-03，默认关）**：启用互译并配置 BYOK 后，单按 `Shift` 在 **中→英→译→中** 循环（互译不可用时仅中↔英，密码框不进入、不翻译）；「译」模式下照常拼音选词，原文先攒在编辑区/候选区不上屏、不写用户词库；停顿 0.5 秒或句末标点触发异步翻译（FFI 后台线程 + 系统 `curl`，不阻塞键入；每输入框独立，50ms 定时轮询仅在「译」模式有内容时运行）；候选窗上方显示方向与原文+当前拼音，输入框内联预编辑显示译文（新译文到达前保留上一句），候选条下方显示「翻译中…」/操作提示/错误原因；`回车`/`空格` 上屏译文（未译完按回车则译好后自动上屏；仍在「译」模式继续下一句）、`Shift+回车` 上屏原文并退出、`Esc` 先清原文/退出、单按 `Shift` 退出并上屏原文；出错回车立即重试、乐观丢弃过期异步结果；`rstype-assist service::translate` 与 FFI 新增 `rstype_translate_*` 接口，addon 仅薄桥接（`rstype.cpp=1587/1600`、`rstype.h=160/160`）。新增隔离 Xvfb + 私有 fcitx5 + GTK 输入框 + 假 curl 端到端测试 `scripts/v04-translate-test.sh`（17 项）。
- **内置智能助手：语音整理改为开关打开后自动触发（AM-04 语义）**：`AssistPolishEnabled` 打开并同意后，每次语音转文字识别完成自动整理（无需点击），关闭则不请求；新增 `rstype-assist service::auto_polish_voice_transcript` 自动整理辅助与单测，设置页文案/确认框/状态、公开与规划文档同步（语音识别见 AM-02 条目）。
- **语音转文字本地离线后端（AM-02，默认关）**：`rstype-assist` 新增 `voice` 模块与 CLI（`voice status/configure/import-model/clear/transcribe`）：本地识别器协议 `<Recognizer> <ModelDir> <wav>`（不经 shell、stdout 取文本、超时终止），配置 `~/.config/rstype/voice-recognizer.conf`（0600、权限过宽拒绝）；模型离线导入 `voice import-model <目录> --name <名字>` 复制到 `~/.local/share/rstype/models/voice/<名字>` 并用系统 `sha256sum` 生成/复校 `manifest.sha256`（拒绝符号链接、重复导入、路径穿越）；录音优先 `arecord` 回退 `parecord`（16 kHz 单声道 WAV，默认 10 秒/最长 30 秒），临时文件 0600 且识别后即删，无麦克风时明确报错并支持 `--wav`；未开启/未同意/未配置时拒绝且不录音、不调识别器；识别完成且 AI 润色开关+同意打开时自动整理转写文本（关闭不读 BYOK、不启 `curl`；整理失败保留原文并提示）；设置「智能助手」页改为语音配置表单（识别器/模型目录/超时，0600）+ 启用确认（说明访问麦克风、录音不上传、本地离线识别）；deb `Recommends` 增加 `alsa-utils | pulseaudio-utils`；新增 `scripts/v04-voice-test.sh`（29 项，假识别器/假录音/假 curl，不联网不访问真实麦克风）。输入法内联交互见下条。

- **语音转文字输入法内联交互（AM-02）**：启用语音并配置本地识别器/模型后，**按住 `Alt`（左右均可，默认；可配左 Alt / 右 Alt / 关闭）说话、松开识别**；短按（<200ms）静默取消，按住 Alt 时按其它键按组合键取消录音并把按键交还应用；候选条/编辑区显示「正在听… 松开 Alt 结束 · Esc 取消」「识别中…（本地离线）」，识别结果在编辑区作带下划线内联预览（不自动上屏），`回车`/`空格` 上屏、`Esc` 取消（可选 `CopyResult=True`：上屏同时把结果写入剪贴板，由剪贴板服务 `COPY_TEXT` 持有所有权、不写历史、关闭时不改动剪贴板）；AI 润色开关打开时识别完成自动整理并预览整理结果；识别失败只提示、不误上屏；密码框与关闭语音后 Alt 不录音、不识别、不改变输入；录音临时 WAV 0600 且识别后即删/取消即删。语音键配置写入 `voice-recognizer.conf` 的 `Key=alt|left|right|off`（`voice configure --key` 与设置「智能助手」页按钮可改，状态 JSON 回显）；`CopyResult` 同样可经 `--copy-result on|off` 与设置页勾选配置；`rstype-clipboardd` 新增 `COPY_TEXT`（文本设为 CLIPBOARD 所有者、仅内存持有、不写剪贴板历史、≤64 KiB）。FFI 新增 `rstype_voice_ready/active/key/tick/preview/text/abort`（录音会话、异步识别、过期/取消处理、预览状态），addon 仅做按键拦截与预览/提示呈现（`rstype.cpp=1597/1600`、`rstype.h=160/160`）；新增 `scripts/v04-voice-ime-test.sh`（隔离 Xvfb+私有 fcitx5+GTK 输入框+剪贴板服务+假录音/假识别器/假 curl，22 项）。

- **语音模型列表与删除管理（AM-02）**：`rstype-assist voice models [--json] [--verify]` 列出已导入模型（名称、路径、大小、文件数、是否含 SHA256 清单、是否正被语音配置使用；`--verify` 复校哈希）；`voice remove-model <名字>` 删除模型目录与校验清单（拒绝符号链接、路径穿越、不存在及正在被语音配置使用的模型，使用中需先切换模型目录或 `voice clear`）；设置「智能助手」页语音卡片内新增「已导入模型」列表（刷新、使用中标记并禁用删除、删除前确认、删除后即时刷新），不增加在线下载或独立窗口；单测新增模型列表/删除护栏，`scripts/v04-voice-test.sh` 扩至 51 项、`scripts/v04-assist-ui-test.sh` 增模型管理断言。
- **语音模型在线下载与断点续传（AM-02）**：新增 `rstype-assist voice download-model <URL> --name <名字> --sha256 <SHA256>`（仅 `http(s)://`，显式触发、无内置下载源、不静默下载）：经系统 `curl`（0600 临时配置传地址/输出，不进入命令行参数）下载 tar 归档（`.tar`/`.tar.gz`/`.tar.xz` 等）到模型目录隐藏文件 `.<名字>.part`，支持 `continue-at=-` 断点续传并保留 0600 来源记录 `.<名字>.part.meta`（地址或校验值变化拒绝混用）；必须校验预期 64 位 SHA256（不符则删除未完成文件并拒绝导入）；通过后先校验归档成员（拒绝绝对路径与 `..`）、`--touch --no-same-owner --no-same-permissions --no-overwrite-dir` 安全解压到临时目录、剥离归档旧清单并复用离线导入生成 SHA256 清单后原子落盘并清理临时文件；下载失败/取消保留 `.part` 可续传。单测增下载参数/归档成员校验；`scripts/v04-voice-test.sh` 扩至 77 项（模拟中断→来源不一致拒绝→同参数续传、SHA256 不符清理、非 tar 归档、路径穿越归档拒绝、旧清单剥离后复校、下载模型删除）。
- **语音键支持任意键（AM-02）**：`voice-recognizer.conf` 的 `Key`/`voice configure --key` 除 `alt`（左右均可，默认）/`left`/`right`/`off` 外，支持任意键名（如 `F9`、`Control_R`、`Page_Down`，含 `ctrl_r`/`pageup` 等别名）、单个可打印 ASCII 字符或 `0x` keysym；保存/加载规范化（如 `f9`/`0xffc6` → `F9`、`ctrl_r` → `Control_R`），状态回显 `自定义键 F9`；`Shift`/`Esc`/`Enter`/`空格` 保留不可设为语音键；FFI 新增 `rstype_voice_key_mods(e, sym, release, modifiers)`（Ctrl/Alt/Shift/Super 位；旧 `rstype_voice_key` 保留，ABI 仍为 8），非修饰键在 Ctrl/Alt/Super 组合下不触发、修饰键不与其他主修饰键组合，addon 薄桥接仅改条件与调用参数（`rstype.cpp=1597/1600`、`rstype.h=160/160`）；设置「智能助手」页语音键行新增自定义键输入框（预设按钮可切回 Alt），保存失败保留原配置并提示。单测增规范化/匹配/保留键；`scripts/v04-voice-test.sh` 扩至 84 项、`scripts/v04-voice-ime-test.sh` 扩至 29 项（F9 按住触发/Esc 取消、Alt 与 Ctrl+F9 不触发、Control_R 触发且左 Ctrl 不触发）、`scripts/v04-assist-ui-test.sh` 增自定义键保存/切回/保留键拒绝断言。
- **互译「译」模式纯外文键入入口（AM-03）**：在「译」模式且无未选拼音时按 `Tab` 在「拼音选词」与「外文直录」之间切换；外文直录中字母/数字/符号直接攒入原文（保留空格与 ASCII 标点，`Shift+字母` 保留大写），`回车` 上屏译文、`Shift+回车` 上屏原文、`Esc` 清空/退出、`Tab` 切回拼音；候选窗方向标题在空原文时显示「外文→中 互译：」，提示显示「外文直录…Tab 切回拼音」/「Tab 外文直录」；离开「译」复位直录状态。引擎新增 `translate_foreign`/`translate_foreign_active`/`translate_toggle_foreign`，FFI `rstype_translate_key` 处理 Tab/外文可打印字符/空格/大写（ABI 仍为 8，addon 无需改动）；`scripts/v04-translate-test.sh` 扩至 28 项（Tab 切外文直录→直接输入 `hello world` 触发非中文→简体中文翻译→回车上屏→Tab 切回拼音恢复中文→英文），引擎单测覆盖；设置页互译说明与公开文档同步。
- **互译目标语言与正式语气配置（AM-03）**：`rstype.conf` 新增 2 项配置（共 53 项）：`AssistTranslateTarget`（默认 `Auto`：中文→英文、非中文→简体中文；可设 `English` 始终英文 / `Chinese` 始终简体中文；未知值回退 `Auto`）与 `AssistTranslateFormal`（默认 `False`：自然流畅；`True` 要求正式、得体的书面语气）；设置「智能助手 → 翻译」页新增目标语言分段按钮与正式语气复选框，切换后写回配置并重载 addon；`service::translate` 提示词按目标语言/语气生成，仍只在「译」模式显式触发时发送；候选窗方向标题随配置显示（如「译为英文 互译（正式）：」「译为简体中文 互译：」，默认仍为「中→英/英→中 互译：」）；配置、服务与 FFI 标题单测增补；`scripts/v04-translate-test.sh` 扩至 20 项（强制简体中文 + 正式语气请求提示词校验）、`scripts/v04-assist-ui-test.sh` 增选项写回/回显断言、`scripts/v02-final-test.sh` 配置键计数更新为 53。
- **设置页模型下载/离线导入入口与完成后自动启用语音（AM-02）**：设置「智能助手」页模型区新增「添加模型（完成后自动配置并启用语音）」：填写 tar 归档地址（仅 `http(s)://`）、64 位 SHA256、模型名后点「下载并导入（下载后将启用语音）」，或经新增自绘目录选择模式（`FilePickerDialog` `dir` / `get_existing_directory`，取所选目录名为模型名）点「离线导入目录…（导入后将启用语音）」；开始前校验可执行识别器绝对路径、超时、模型名/地址/SHA256/同名模型，未记录同意先弹确认（说明本地离线识别、录音不上传、首次录音请求麦克风权限）；下载/导入经后台线程 + 子进程（独立进程组，输出实时解析进度）执行，可取消（终止 CLI 与同组 `curl`，保留 `.part` 供续传，不改既有配置），失败显示 CLI 错误且不误启用；成功后自动 `voice configure` 到新模型目录（保留识别器/超时/语音键/复制结果）并 `enable voice --consent` 启用语音，刷新语音状态与模型列表（新模型标记使用中），窗口关闭时自动取消进行中的任务。`scripts/v04-assist-ui-test.sh` 增目录选择模式、前置校验、同意取消/确认、下载自动配置启用、离线导入切换模型、下载中取消等断言全过。

### 修复

- **多发行版构建与打包修复（2026-12-26 VM 验证后，待干净 VM 复跑确认）**：`scripts/build-fcitx5-dev.sh` 改为递归解析 dev 包 `Depends`/`Pre-Depends` 补齐运行库（保留精确版本约束、跳过 libc 核心包）、`tar --touch` 解包、校验关键 `.pc` 与 `pkg-config --exists`，补全 glib/xft/png/brotli/webp/uuid/xorgproto/iso-codes/xkb-data/shared-mime-info 等，新增 `--deps-only` 与 `RSTYPE_CACHE`；新增 `scripts/build-fcitx5-qt5.sh`（固定 fcitx5-qt 5.1.12 源码 SHA256，`BUILD_ONLY_PLUGIN=ON`）随 deb 构建并携带 Qt5 platforminputcontext 插件（`package-deb.sh` 安装到 multiarch `qt5/plugins/platforminputcontexts/`，`Conflicts`/`Provides` 增补 `fcitx5-frontend-qt5`，附 BSD-3-Clause 许可全文并登记 `THIRD_PARTY_NOTICES.md`/`copyright`）；新增 `scripts/build-data.sh`（幂等构建词库/字形/方案/topwords，`install-dev.sh` 与 `package-deb.sh` 共用，打包不再依赖先跑 `install-dev.sh`）；`install-dev.sh` cargo 目标补入 `rstype-platform-x11`；`scripts/fetch-lexicon.sh` 支持 `RIME_ICE_BASE`/`LEXICON_BASE`/`RIME_ICE_TIMEOUT`，`scripts/fetch-glyph-data.sh` 索引先落盘再解析；`scripts/deb-deps.py` 新增 SONAME 兜底映射（`--soname`/`--list-sonames`，含 `libxcb-ewmh.so.2` 与 Qt5 t64 备选），`package-deb.sh` 完整性检查放行已知系统 soname；新增 `tools/eval/baseline.json` 绑定词库快照 SHA256，门禁输出 `lexicon_snapshot` 并把失败用例写入 `.cache/gate/failures.txt`。`scripts/v03-multi-distro-pkg-test.sh` 扩至 54 项断言；本机门禁通过，VM 复跑口径 A 通过前仍不宣称 Ubuntu/Debian 开箱可用。
- **候选排序修复（用户反馈）**：单音节完整拼音输入优先单字正选，学习词的歧义缩写（如 `huange` → `huang+e` 匹配 `he` 出「换个」）不再参与完整音节输入的缩写召回；多音字的用户学习加成按该字在当前读音节点的权重占比缩放，避免「和」在低频读音 `huo` 上靠学习加成压过「或」（主读音 `he` 仍保留加成）；`meiwent` 这类「完整音节 + 末尾声母/半成品且命中词库中文词」的输入不再被「拼音 + 英文词」混输（`没went`）抢走，优先中文整句/词（`没问题`）；新增 3 个核心单测与 `data/lexicon.bin` 下 `he`/`huo`/`meiwent` 回归验证，评测保持 519/520。

## [0.3.0] - 2026-12-23

### 新增

- **多发行版打包兼容（N-02）**：deb `Depends` 改为仅统计包内 ELF 的直接 `NEEDED`（不再带入构建机传递依赖），由新增 `scripts/deb-deps.py` 生成跨发行版备选（`libgdk-pixbuf-2.0-0 | libgdk-pixbuf2.0-0`、`libglib2.0-0t64 | libglib2.0-0`、`libuv1t64 | libuv1`）；在只提供 `libjson-c4` 的系统上构建 fcitx5 时，随包内置 `libjson-c.so.4`（`usr/lib/<multiarch>/fcitx5/`）并以 `$ORIGIN` 相对 RUNPATH 加载，解决 Ubuntu 22.04+/Debian 12+ 只有 `libjson-c.so.5` 导致 fcitx5 无法运行的问题；新增 `libjson-c-Expat.txt` 许可并入 copyright/THIRD_PARTY_NOTICES；新增 `docs/多发行版构建与安装.md` 与离线门禁 `scripts/v03-multi-distro-pkg-test.sh`；`scripts/build-fcitx5-dev.sh` 的构建开发库下载兼容新发行版改名（`libfreetype-dev`、`libgdk-pixbuf-2.0-dev`）。已按 Ubuntu 22.04/24.04、Debian 12/13 官方包索引核对依赖全部可满足（实机/容器安装矩阵待验证）。
- **兼容性矩阵（N-03，X11 部分）**：新增 `scripts/v03-compat-test.sh` 与 `docs/兼容性矩阵.md`——隔离环境自动化验证 GTK3、Qt5、Tk(XIM)、Electron 编辑器共 13 项（预编辑候选窗、全拼上屏、中文标点、Esc 取消、Shift 大写混输、单按/双击 Shift 切换、Qt 回车原样上屏）；终端/浏览器/办公套件/IDE 与升级回滚列真机人工验证清单；Kylin V11 / Wayland 行标注待验证。
- **Wayland / Kylin V11 代码侧准备（N-01 B 轨）**：会话启动器回退系统 fcitx5 时自动把用户级插件目录并入 `FCITX_ADDON_DIRS`（并保留系统插件目录，内置 fcitx5 分支不变）；X11 平台辅助与剪贴板服务移除无 `DISPLAY` 时硬编码回退 `:0`，纯 Wayland 无 XWayland 时方向键注入退回 `forwardKey`、UKUI 点击跳过、剪贴板 READ/写回明确报 X11 错误而历史列表仍可用；新增只读自检脚本 `scripts/v11-verify.sh` 与 `scripts/v03-wayland-prep-test.sh`。V11/Wayland 实机验证仍为阻塞项，当前不宣称支持。
- **R-EVAL 排序专项第一轮（R-LM-01 / R-LM-02）**：评测集 `tools/eval/cases.tsv` 由 196 扩充至 **520 条**（新增 240 常用词 + 84 常用短语，隔离口径基线 517/520，门禁 `EVAL_MIN=517`）；`rstype-cli` 新增 `eval <cases.tsv>` 批量评测与 `dump <cases.tsv> [N]` 候选导出（`scripts/eval-cases.sh` 改用批量入口）；新增 `tools/eval/ngram_baseline.py` 字符级 n-gram 离线重排基线（3–8M 字本地语料，结论：无增益、不集成，Q18 建议暂缓轻量神经 LM）；错误归因与复现见内部报告。
- **R-EVAL 词频修正表（第二轮修复）**：`rstype-dict build` 新增可选 `--overrides <词频修正表.tsv>`，在校准后的 unigram 权重上按倍率修正语料领域偏差；仓库新增 `data/lexicon-overrides.tsv`（随仓库提交，逐条注明原因：`登录 ×2.0`、`会议 ×2.0`），构建脚本/安装脚本自动传入；重建词库后评测 **519/520**（`登录qq` 首选 `登录QQ`、`会议改到明天下午两点` 首选「会议」；`登录qq` 期望改为 `登录QQ|登录qq`），门禁 `EVAL_MIN` 上调为 519。
- **候选条下拉箭头错位**：展开提示箭头原先沿用「内容区平移后」的坐标假设计算位置，但绘制块位于 `cairo_restore()` 之后（坐标原点已是窗口左上角），导致箭头整体向左上偏移一个 `ContentMargin`（跑到右上角并被圆角裁切）；现按窗口绝对坐标定位（右边距取 `ContentMargin.Right`，纵向按 `PageButtonAlignment` 居中于内容区，含 `ContentMargin.Top` 偏移），`nextRegion_` 与实际图标矩形一致，点击/悬浮命中正常；同步更新 fcitx5 classicui 网格补丁。
- **性能与资源门禁（N-04）**：新增 `scripts/v03-perf-memory-test.sh` 并纳入门禁——隔离测量词库加载/首次联想/整串长句 P50/单键 P50/P99 延迟回归、`rstype-cli` 引擎峰值 RSS（≤200 MB）、常驻服务 `fcitx5`/`rstype-clipboardd`/`rstype-inputd` VmRSS（80/16/16 MB）；发布门禁 `phase-r-gate.sh --bench` 的严格阈值保持不变。
- **发行版/桌面探测与更新清单兼容（N-02 / N-05）**：`rstype-config doctor` 显示系统发行版（`/etc/os-release` 的 `PRETTY_NAME`/`ID`/`VERSION_ID` 与 deb/rpm/Arch 包格式家族，含 `RSTYPE_OS_RELEASE` 覆盖仅用于测试）及桌面/会话类型；更新清单新增可选 `distro` 字段，客户端按 `update-<distro>-<arch>.json` → `update-<arch>.json` 顺序尝试并回退（含「已回退到通用更新清单」提示；全部失败时错误含已尝试地址数与原因）；`--url` 以 `/` 结尾可作镜像/本地目录基址；`scripts/make-update-manifest.sh` 支持可选 `distro` 参数；`rstype-config update` 与 `check-update` 共用上述选择逻辑。
- **开发者模式（N-06，`DeveloperMode` 默认关）**：设置「高级 → 开发者模式」开启需二次确认；开启后仅将**上屏事件**以明文 JSONL 写入本机 `~/.local/share/rstype/devlog.jsonl`（0600，字段封闭：版本、时间、应用名、方案 id、原始按键、转换全拼、上屏文本、上文 ≤20 字、当时候选前 10 及分数、选中序号）；不记录未上屏按键与剪贴板内容，密码框不记录（适配层透传 `CapabilityFlag::Password`），记录失败不影响打字；达到 2 MB 自动轮转到 `.1`；设置页显示条数/占用，支持导出（0600）与一键清空；`rstype-config logs` / 诊断导出不含 devlog，不上传、不参与同步与插件；关闭时不建文件、零开销。适配层新增透传导出 `rstype_set_context_info`（ABI 仍为 8）。

## [0.2.0] - 2026-12-22

### 新增

- **内置输入方案**：`Scheme` 配置键与设置窗口「输入 → 键盘方案」；内置双拼 7 套（自然码 `natural`、小鹤 `flypy`、微软 `mspy`、搜狗 `sogou`、智能ABC `abc`、紫光 `ziguang`、拼音加加 `jiajia`）与五笔 86（`wubi86`），数据随包安装到 `share/rstype/schemes/`，缺失/损坏置灰并自动回退全拼；双拼下编辑区显示转换后的全拼、`v` 为声母键、大写 `V` 打开工具栏/计算器；各双拼方案使用独立用户词频 `user-<id>.tsv`。
- **五笔 86 / 98 方案**：新增内置五笔 98（`Scheme=wubi98`，码表来自 `Lxsbw/wubi98` LGPL-3.0，条目 91571 / 编码 73770），与五笔 86（`wubi86`）各自使用独立码表与用户词频（`user-wubi86.tsv` / `user-wubi98.tsv`）；两者共用四码唯一自动上屏（`WubiAutoCommit` 可关）、第五码顶字、标点顶字、空码提示、候选余码提示（`WubiShowRemaining` 可关）、`z` 临时拼音反查五笔编码；不写入拼音用户词库与联想。
- **繁体输出**（`TraditionalOutput`，默认关）：候选与上屏统一简→繁转换（内置 OpenCC 映射表 `trad.bin`，缺失/损坏自动回退简体），不影响用户学习与常用语。
- **u 模式**（`UmodeEnabled`，默认开）：笔画 `h/s/p/n/z` 与 `*` 通配、2–4 部件拆字（如 `uriyue` → 明、`uririri` → 晶、`ushuishuishui` → 淼），字库 `glyph.bin` 缺失/损坏自动禁用且不影响全拼；首键候选延迟 < 50 ms；输入 `u`/`v` 时编辑区先显示触发字母，u 模式提示精简为两行，部件未拼完时保持引导提示不消失；单打 `u` 后回车/空格可原样输出字母 `u`（如 `usb` 可整串输出）。
- **Shift 大写进入候选**：全拼中文状态下 Shift+字母不再直接上屏，而是进入组合并在候选中给出保留原始大小写的字面词（如输入 `RsType`：预编辑原样显示、首项 `RsType`，空格选词、回车原样上屏）；英文模式直出大写，双拼/五笔保持原有直出。
- **英文自造词学习**：全拼模式下中文状态回车原样上屏的未知英文词（如 `gerrit`，非合法拼音且词库未收录）经两次确认写入用户词库，后续输入该词或前缀时在候选中推荐；纯拼音串不误记。
- **输入交互增强**：分音节显示 `PreSegment` 与分隔符 `SyllableSeparator`（撇号/空格）、组合内光标移动 `CursorMoveMode`（←/→ 编辑拼音，翻页用 `PgUp`/`PgDn`）、分号/引号选词 `SemicolonSelect`、汉字与字母/数字间自动空格 `AutoSpaceCJKAlpha` / `AutoSpaceCJKDigit`（默认关）。
- **托盘/状态栏右键菜单**：按功能分组并加分割线（中英、全半角标点｜繁体输出｜切换输入法环境）；新增可勾选的「繁体输出」快捷开关（写回 `TraditionalOutput` 并同步全部输入框）；不再放置「剪贴板」「常用语」项（仍从 `v` 工具栏打开）。
- **设置窗口重设计**：输入页拆为「基础」「输入方式」「辅助功能」「词库」四个子页签，逐项附精简用途说明；原「输入法环境」卡片移至「高级」页，并把互斥的「切换到系统输入法」「切换回 RsType」合并为单个按钮（按当前模式显示文案并点击切换）；统计页精简副标题与说明文字，新增「刷新」按钮（先让运行中统计落盘再读取）。
- **首次运行向导自动弹出**：以 `~/.local/share/rstype/first-run-pending` / `first-run-done` 判定首次运行，会话启动器与用户级安装脚本在新装后图形会话中自动弹出独立向导（`rstype-settings --wizard-only`，`RSTYPE_SKIP_WIZARD=1` 可跳过）；修复 `rstype-config setup` 生成配置文件导致向导不再弹出的问题。
- **候选条宽度自适应**：经典界面候选条按候选内容自适应宽度，候选少时紧凑不撑满整条、不再出现大片空白；候选多时上限约 22 个行高，展开网格保持固定总宽。
- **打字统计**（`StatsEnabled` 默认关、`StatsRetentionDays` 默认 90）：仅本机按天聚合按键数、上屏字数、活跃时长、速度与各键次数，不记录输入文本、候选、应用名或按键顺序；设置新增「统计」页（今日摘要、最近 7 天、保留期、一键清空）与按键热力图（今日/近 7 天/近 30 天/全部，悬停显示次数与占比），新增 `rstype-config stats [summary] [--json] | stats clear` 与 `doctor` 检查。
- **输入法环境一键切换（仅当前用户）**：安装时记录只读系统基准 `/usr/share/rstype/env-baseline.json`；首次启用生成 `~/.config/rstype/env-snapshot.json`（0600，仅配置与路径）；`rstype-config env status|use-system|use-rstype|toggle|redetect`、设置窗口「高级 → 输入法环境」与托盘菜单「切换输入法环境」可切回原输入法框架（fcitx4 / 系统 fcitx5 / ibus / 无框架）并再切回 RsType；不调用 `pkexec`、不改系统配置、不影响其他用户；原用户配置备份并在切回时恢复。
- **D-Bus 与设置窗口**：`org.rstype.Input.SetMode` 支持 `zh`/`en`/`toggle` 别名与模式联动；设置窗口新增「统计」页、输入增强开关、方案选择与环境切换入口，字库/映射表/方案缺失或损坏时对应项置灰并提示；首次运行向导显示数据组件与输入法环境检查结果。
- **打包与数据**：deb 与用户级安装随包提供 `trad.bin`、`glyph.bin`、`schemes/*.scheme`（含 `wubi86.scheme`、`wubi98.scheme`）、启动器与许可/版权文件；`THIRD_PARTY_NOTICES.md` 与 `packaging/deb/copyright` 补充全部数据来源与许可声明；各上游许可全文随包安装到 `docs/rstype/licenses/`（仓库内 `packaging/deb/licenses/`）。
- **方案下 `Shift+U` 进入 u 模式**：双拼/五笔下小写 `u` 仍为方案键（声母/编码键），输入为空时按 `Shift+U`（大写 `U`）进入 u 模式，笔画/部件沿用全拼；`UmodeEnabled=False` 或字库缺失时回退直出大写 `U`；全拼 `Shift+U` 保持直出大写。
- **设置窗口体验整理**：左侧导航保留简短的「常用语」入口，进入「常用语和剪贴板」页后用页签切换常用语列表与剪贴板历史（整页滚动展示全部条目、单行省略显示；列表去掉日期显示、图片项只显示文件名不重复「图片」、列表项去掉右键菜单；行内操作按钮只保留图标且鼠标悬停才显示——图钉置顶/取消置顶、垃圾桶删除，已置顶条目常显置顶图钉不再另起「★ 已置顶」文案；接入 `rstype-clipboardd` 并支持服务不可达时只读回退本地历史文件）；「输入 → 基础」按「方案类型（全拼 / 双拼 / 五笔）」+「双拼方案」/「五笔方案（五笔 86 / 五笔 98）」选择，不再把全拼、双拼与五笔混在一个列表；「快捷键」页改为功能开关与修改入口（u 模式、v 工具栏、计算器、繁体输出、分号/引号选词、光标移动、联想、状态栏开关，中英文切换方式可改，固定键位展示键帽并标注「固定」，保留搜索）；卡片内操作按钮统一左对齐紧凑排列，顶栏/状态区不再出现大片空白。
- **托盘图标与切换提示**：托盘/状态栏图标固定为品牌圆形镂空徽标（按 UKUI「窗口外观」选择：浅色用深底镂空 `rstype-tray-dark`，深浅/深色用浅底镂空 `rstype-tray-light`，自动等其余值默认浅底；随包安装 16–256 多尺寸透明 PNG 与无遮罩兼容 SVG），不随中英文切换；单按 Shift、托盘菜单或 `SetMode` 切换时在输入框附近弹出「中文」/「英文」提示；不新增配置键与 FFI 导出，ABI 仍为 8。
- **ABI**：`ABI_VERSION` 7→8，新增 `rstype_upper_v_mode`；`rstype_arrow_move`、`rstype_preedit_cursor`、`rstype_text_prefix`、`rstype_shortcut_action` 为 v0.2 新增导出（旧导出语义不变）。

### 修复

- **切回 RsType / 安装接管无需重启已打开应用**：内置 fcitx5 补丁版旧前端请求 D-Bus 名称时带排队等待（`patches/fcitx5-5.1.12-fcitx4-handover-queue.patch`），新实例接管名称后自动重写客户端地址文件触发重连；会话启动器先预热新实例再结束旧 fcitx4 进程并等待名称原子交接，`postinst` 通过 `loginctl` 自动触发当前活动的本地 X11 会话；切回系统输入法仍需重开应用或注销。
- 输入方案切换时清空未完成组合；五笔空码/`z` 临时拼音不污染拼音词库。
- 环境切换在无图形会话时降级为仅更新自启动/环境配置。
- u 模式拆字拼出前几个完整部件即逐步出现前缀候选（全部部件拼完的精确匹配排最前），无需等到所有部件拼完；只打部件首字母时仍显示简短引导提示且候选条不消失；中文模式单打 `u` 可按回车/空格输出字母 `u`。
- 设置窗口下拉框、环境切换/错误提示、导入导出文件选择改为统一主题自绘，不再使用框架原生样式；输入增强与交互各项补充用途说明。
- **统计页「刷新」生效**：重载输入法时把运行中尚未落盘的统计立即写盘，设置页先重载再读取，点击即可看到最新计数。
- **修复输入过程中偶发卡顿**：去掉上屏热路径与统计落盘中的同步 `fsync`（用户词频、最近表情、按天统计均改为临时文件 + 原子重命名），避免磁盘慢时阻塞按键处理。
- **候选条右侧箭头改为展开提示**：去掉左右翻页箭头，改为向下箭头提示可按 `↓` 展开（可点击，点击等同按 `↓`），翻页改用 PgUp/PgDn/滚轮。
- **设置窗口按钮统一右对齐**：输入/统计/高级/关于各卡片操作按钮与对话框、首次向导底部按钮统一排在右下角，不再有些左下、有些右侧。
- **托盘菜单缺少动作**：状态栏动作同时常驻到 dummy 输入上下文，托盘菜单在当前上下文无动作时回退显示完整菜单（中/英、标点、繁体、输入法环境），不再只剩「设置」。
- **剪贴板面板候选框优化**：剪贴板面板按约 8 个汉字宽预览长文本（超出以 … 截断，图片显示「图片 W×H」），常规候选条与展开网格每行约 3 条，不再一条长文本占满整行或在右侧留下大片空白；选中仍上屏完整剪贴板内容。
- **统计页默认范围**：按键热力图「统计范围」默认选中「今日」。
- **托盘图标显示成实心蓝色方块**：改为多尺寸透明 PNG（16/22/24/32/48/64/128/256），不再依赖部分面板 SVG 渲染器不支持的遮罩，深/浅任务栏均正常显示圆形镂空徽标。
- **Shift 切换与提示细节**：短按 Shift（≤400ms）才切换中英文，按住 Shift 后松手不再切换；无输入焦点时按 Shift 不再弹出「中文/英文」提示（仅 `hasFocus()` 的输入框才提示）。
- **大写英文前缀混合候选**：全拼中文状态下输入「大写英文前缀 + 小写拼音」时，除原样字面词外生成混合候选（如 `Upan` → 候选含 `U盘`、`Cyuyan` → `C语言`、`Bzhan` → `B站`），便于输入 U 盘、C 语言等中英混合词。
- **候选条右端被裁与右侧闪烁**：取消经典界面横排候选条按 22 个行高硬截断宽度，改用本页全部候选的实际自然宽度（极端超宽仅由屏幕宽兜底），右端候选不再被窗口裁掉；右侧向下展开箭头改按内容区尺寸定位并修正点击/悬浮命中区域，不再被右缘裁掉一截或错位；宽度稳定后右侧不再来回跳动闪烁。
- **热力图「其他」格**：未单列的按键（CapsLock、Ctrl/Alt、功能键、小键盘等）一直计入 `keys["other"]`，但热力图未绘制该格；现新增「其他」键格并在摘要说明其包含范围。
- **热力图按键单独统计与修饰键合并**：CapsLock 单独为 `capslock`；左右 Shift 合并为 `shift`，左右 Ctrl / Alt / Win（Super/Meta）分别合并为 `ctrl` / `alt` / `win`，Menu 为 `menu`（新增 `RSTYPE_STAT_KEY_CAPSLOCK/CTRL/WIN/ALT/MENU`；旧 `SHIFT_L/SHIFT_R` 仅兼容）；热力图补全底行 Ctrl / Win / Alt / Space / Alt / Win / Ctrl / Menu，左右修饰键两格共用合计计数；旧统计文件中的 `shift_l`/`shift_r` 展示时合并到 `shift`；反引号等可见 ASCII 键继续独立统计。
- **中英文切换不再区分左右 Shift**：设置「快捷键 → 状态切换」与首次向导的中英文切换改为「开启 / 关闭」两项（写入 `ShiftToggle=Both|Off`）；旧配置 `Left`/`Right` 兼容视为开启，左右 Shift 短按均可切换，仅 `Off` 关闭。
- **热力图右侧符号键按物理键归并**：核心 `key_label` 将 Shift 组合符号归并到物理底键（`!`→`1`、`@`→`2`、`?`→`/`、`"`→`'`、`:`→`;`、`+`→`=`、`_`→`-`、`{`→`[`、`}`→`]` 等），按 Shift+符号时底键格也会着色；设置页 `stats_key_counts` 对旧统计文件中的 Shift 符号标签同样归并（如旧的 `"`、`:`、`(` 分别计入 `'`、`;`、`9`），历史计数不丢。
- **托盘图标显示空白**：面板运行中会缓存图标目录（旧 SVG 已从目录移除后仍按缓存路径查找失败）；现同时安装不带 `mask` 的 `evenodd` 单路径 SVG 到 `scalable/apps` 作为兼容回退（Qt 等渲染器均可正确镂空），多尺寸 PNG 保持为主；安装脚本不再删除该路径，避免升级后托盘空白，若面板仍持旧缓存可按 Shift/重载输入法或注销重新登录刷新。
- **托盘图标在「深浅」窗口外观下颜色不对与主题切换延迟**：UKUI「窗口外观」分深浅（`ukui-default`）/深色（`ukui-dark`）/浅色（`ukui-light`）/自动四档；深浅与深色任务栏均为深色背景（应浅底图标），浅色任务栏为浅色背景（应深底图标），原按 `dark-mode`/样式名含 dark 判断把深浅误判为浅色任务栏而用了深蓝底，且深浅→深色需切换图标出现延迟；现仅 `ukui-light` 返回深底 `rstype-tray-dark`，其余返回浅底 `rstype-tray-light`（自动等其余值默认浅底），深浅↔深色不再切换图标、延迟消失。
- **剪贴板页面显示不全与列表操作**：常用语/剪贴板页去掉嵌套滚动区、改由外层页面统一滚动，单行省略列表行并加悬浮图标按钮，列表完整可达；已置顶改为图钉常显强调色，不再占一行文案。
- **首音节半成品拼音候选缺失**：输入某音节的真前缀但尚未构成完整音节时（如 `con` → `cong`、`zho` → `zhong`）也按半成品前缀给出中文候选，不再只剩原样字母。
- **展开候选面板改为 6 列等宽网格**：修正长候选与短词混排时每行候选数量、间距不一造成的凌乱；各行列对齐，单格约放 5 个汉字，长候选占多个相邻格、超过整行占满一行并截断，每页最多 6 行。
- **u 模式支持 u 开头英文**：`user`、`update`、`unix` 等英文整词与 `usb`、`upd` 等缩写/前缀像 `v` 模式一样给出英文补全候选，未知字母串（如 `uqqq`）给出原样字母候选，不再始终提示「继续输入部件」。
- 修复首次安装后不弹出首次运行向导的问题（`rstype-config setup` 生成 `rstype.conf` 后仍能正确判定首次运行）。

## [0.1.0] - 2026-12-20

### 新增

- Rust 输入引擎 `rstype-core`：全拼/简拼/半成品/隔音符切分，词网格束搜索整句解码，词二元语法与跳词 bigram，
  语料校准词频，候选组织与分页，用户词频学习（含整句分词学习），错键还原，16 组模糊音，中英混打，
  标点/配对动作，剪贴板历史，按天聚合的打字统计内核。
- fcitx5 薄适配层 `addon/` 与 8 个 fcitx5 5.1.12 补丁（候选网格、深色/1x 主题跟随、托盘菜单、输入窗定位等）。
- 候选窗主题：浅色/暗色及 1x 版本（`themes/`）；PyQt5 设置窗口（输入/快捷键/外观/常用语/高级/关于）。
- 独立服务：`rstype-clipboardd`（X11 剪贴板历史）、`rstype-inputd`（D-Bus `org.rstype.Input`）、
  `rstype-stats`（统计存储）、`rstype-platform-x11`（XTest 注入、UKUI 菜单辅助）。
- 自包含 deb 打包（内置补丁版 fcitx5 运行时）与自动更新（GitHub Releases 清单、SHA256 校验、系统授权安装）。
- 评测集（196 条）、e2e 脚本、Phase R 回归门禁与公开契约文档。

### 已知限制

- 仅支持 Linux（fcitx5 + X11；Wayland 仅基础可用，跨屏/注入等能力待后续版本）；
- 词库快照与 fcitx5 运行时不由仓库直接提供，需要按 README 的脚本获取并构建。
