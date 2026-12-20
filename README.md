# RsType

[![CI](https://github.com/ytywxw/RsType/actions/workflows/ci.yml/badge.svg)](https://github.com/ytywxw/RsType/actions/workflows/ci.yml)

> 顺手、安静的 Linux 中文输入法（fcitx5 + Rust）

RsType 是一款面向 Linux 桌面的拼音输入法：**Rust 引擎**（音节切分 / 词库 / 整句解码 / 候选组织 / 用户学习）+ **fcitx5 薄插件**（C++）+ **简约候选窗主题**。本地优先、无账号、无广告；仅自动更新检查会按更新源联网（可在设置中关闭）。

- 快捷键速查：[`docs/快捷键.md`](docs/快捷键.md)（设置窗口「快捷键」页可搜索，或终端 `rstype-config shortcuts`）

## 当前状态（v0.1-dev，2026-12-19）

M0 技术验证完成，v0.1 MVP 的"能日用"主干已跑通：**在银河麒麟 V10 SP1（x86_64 / X11）上，用 fcitx5 5.1.12 实际加载 RsType 插件并端到端上屏成功**。

| 模块 | 状态 |
|---|---|
| `crates/rstype-core`：音节切分（全拼 / 简拼 / 半成品 / 隔音符）、词网格束搜索整句解码（BOS/EOS + 词二元语法 + 跨轻量词跳词 bigram 重打分 + 上文词 bigram 上下文重排）、语料校准的 unigram、首词候选、用户词频学习（含整句分词学习）、自定义词/常用语、中英混打（拼音前缀 + 英文后缀，末尾半成品拼音优先）、分页与光标 | ✅ 完成 |
| `crates/rstype-dict`：rime-ice（雾凇拼音）+ 腾讯词向量长尾词（`scripts/annotate-tencent.py` 用 pypinyin 补注音）词库 + LCCC/豆瓣/DuConv 等口语对话语料校准 unigram 与词二元语法（含跳词 bigram）→ `lexicon.bin` 快照（187 万中文词条，含腾讯词向量长尾词 + 2.3 万英文词条 + 400 万词对，约 134 MB） | ✅ 完成，构建约 10 分钟 |
| `crates/rstype-config`：`rstype.conf` INI 读写（默认值 / 越界夹取 / 未知键保留） | ✅ 完成 |
| `crates/rstype-ffi`：C ABI（按键 / 候选 / 预编辑 / 上屏 / 重载 / 用户词库落盘） | ✅ 完成 |
| `crates/rstype-cli`：`type` / `demo` / `bench` / `doctor` | ✅ 完成 |
| `rstype-config`：`doctor` 环境自检、`setup` 一键加入 fcitx5 输入法列表并重启、`reload` 重载配置、`theme` 主题模式、`shortcuts` 快捷键速查、`check-update` 检查更新（支持 `--auto` 后台每日一次/`--notify` 桌面提醒/`--json`）、`update [--install]` 下载校验 SHA256 并授权安装、`logs` 导出诊断日志（不含输入内容）、`open` 打开设置 | ✅ 完成，已实测（临时 XDG 目录） |
| `addon/`：fcitx5 薄适配层（按键/输入框事件转发、动作执行、候选条/预编辑/auxDown 呈现、状态栏与生命周期；标点/配对/剪贴板/统计/模式/平台能力全部在 Rust 侧） | ✅ 完成，已加载运行 |
| Rust 服务/平台层：`rstype-clipboardd`（剪贴板服务）、`rstype-inputd`（`org.rstype.Input` D-Bus + addon 模式 IPC）、`rstype-platform-x11`（XTest 注入/UKUI 菜单辅助）、`rstype-stats`（统计独立存储） | ✅ Phase R 完成 |
| `themes/rstype` 与 `themes/rstype-dark`：简约浅色 / 暗色候选窗主题 | ✅ 第一版 |
| 端到端实测：独立临时 D-Bus 总线上、经 fcitx5 portal 前端真实上屏（隔离用户词库；脚本与用例见 `scripts/e2e-dbus-test.sh`、`tools/e2e/`） | ✅ 40/40 通过（`cargo test --workspace --release` 单测全过；评测与 demo 见下「评测现状」） |
| `rstype-settings` 设置窗口（PyQt5 卡片式：输入 / 快捷键 / 外观 / 常用语 / 高级 / 关于，快捷键速查页可搜索，配置 JSON 导入导出、首次运行向导，保存即时生效） | ✅ 完成，已实测 |
| 错键还原、模糊音（16 组）、以词定字 `[ ]`、忘词 `Ctrl+Delete`、日期时间/计算器、emoji 推荐、`v` 工具栏/表情面板、联想（Tab）、状态栏动作 | ✅ 已纳入 v0.1 并实现基础版 |
| `scripts/package-deb.sh` + `packaging/deb/`：自包含 deb（amd64/arm64，内置补丁版 fcitx5 5.1.12 运行时、插件、主题、词库、设置窗口、系统默认配置与自启动；postinst/prerm/postrm；升级保留用户数据） | ✅ 完成，已构建验证 |
| Shift 双击互译、翻译/语音/同步等 | ⏳ 待后续里程碑 |

> 已知环境现象：重启 fcitx5 后，之前已打开的 Electron/Chromium 应用（如 WorkBuddy）可能暂时无法输入中文（客户端缓存了旧的 fcitx4 兼容层连接）；开始菜单等新启动应用正常。完全退出重开该应用即可恢复。

### 评测现状（当前词库 `data/lexicon.bin`，Phase R 2026-12-18 实测基线）

- **回归评测（196 条用例见 `tools/eval/cases.tsv`，运行 `scripts/eval-cases.sh`）：首选命中 166/196**。README 与历史记录中的「193/196」「186/189」「93/93」等是评测集/词库多次调整前留下的历史测量值，不代表当前仓库状态。
- **`rstype-cli demo`：18 个用例 16 个通过**（未通过：`beijingdaxue`、`bjdx`，期望「北京大学」，首选分别为「背景大学」「背景东西」）。
- 失败集中在：纯声母简拼歧义（`bjdx`、`qhdx`、`rgzn`、`sdxx`、`czxt`、`hd`、`woxuyaobz`、`xianzaichufb` 等）；长句内同音/近音与上下文选词（「会议室/回忆」「北京/背景」「在/再」「写/谢」等）；中英混打与长尾词（连接/链接、登录/登陆、`yongvscodexiedaima`、`yongpythonxiejiaoben`、美团、到处等）。
- 该基线作为回归下限（`EVAL_MIN=166`）；排序命中恢复与提升列入 v0.2/v0.3 排序专项，后续版本不得低于 166/196。

### 实测指标（本机 Kylin V10 SP1，词库 134 MB / 187 万中文词条 / 400 万词对）

- 词库加载：约 5–16 ms（`mmap` 只读映射按需分页，不再整文件读入并复制数组；峰值常驻内存由约 300 MB 降到约 60 MB）；首次联想（top_words 预计算）约 18 ms
- 单键延迟（Phase R 门禁 `bench 10` 逐键）：P50 ≈7.1 ms、P90 ≈14.3 ms、P99 ≈19.0 ms；整串长句（含逐键重算）P50 ≈144 ms、P99 ≈480 ms
- 首候选示例（当前词库）：`xiangquzijieshangban` → 想去字节上班；`zhongg` → 中国；`nihao` → 你好；`github` → GitHub；`woaigithub` → 我爱GitHub；`shiyongpython` → 使用python；`xi'an` → 西安；`jintiantianqizhenhaowomenyiqiqugongyuanba` → 今天天气真好我们一起去公园吧

> 以下按日期保留开发变更记录。文中评测命中率与输入示例是**当时词库/版本**的测量值，当前实测以「评测现状」为准（部分旧示例在当前词库下已不成立，见上）。

- 2026-12-14 修正：字表（8105）字频与词库词频量级不一致（约 10 倍），导致 `zhongg` 时「中+个」压过「中国」；已对字表权重做 0.1 缩放。
- 2026-12-15 排序优化：候选按真实分数混排并裁掉冷僻同音词（`jintian` 第 2 候选不再是「金田」）；整句解码加入语料校准 unigram + 词二元语法/跳词 bigram + BOS/EOS；选词一次即可让同音词下次排第一（如选过「华为」后 `huawei` 首选变为「华为」）；当时的 93 条口语评测首选命中 93/93。
- 2026-12-15 中英混打/半成品修复：末尾残留是未打完的拼音前缀时不再切成英文后缀（`kais → 开始` 不再变「咯is」，`kaishicaid → 开始菜单` 不再变「开始才ID」）；末尾半成品匹配单字加额外惩罚，让同前缀的双字词优先（`开始菜单` 优于 `开始才打`）。
- 2026-12-16 持续调优：支持「拼音 + 英文 + 拼音」夹心混打（如 `dakaigithubkanxiangmu → 打开GitHub看项目`），补充内置缺失常见英文词（vscode/chatgpt 等）；v 面板空剪贴板/空常用语改为 auxDown 提示框（不再生成不可提交占位），常用语按权重排序、剪贴板支持 `Delete` 删除当前条目与 `Shift+Delete` 清空、表情/符号记录最近使用并置顶、面板去重；联想改为按 Tab 时延迟计算，并新增 `lexicon.bin.topwords` 旁路缓存使首次联想由约 120ms 降至约 10ms（`rstype-cli top-words` 可预生成）；设置窗口新增高级页、JSON 配置导入导出与首次运行向导；新增更新检查 `rstype-config check-update` 与 `docs/自动更新方案.md`。
- 2026-12-16 准确率与性能：评测集扩到 189 条（新增长句、全拼+首字母简拼、中英混打、品牌/多音词与缩写；孤立同音/缩写歧义允许可接受候选集合），当时首选命中 186/189；修复中英混打优先取最长已知英文后缀（`fasongemail→发送email`、`chongqinginx→重启Nginx`）、错键还原不再误伤缩写/半成品（`sj/dn/hd` 不再被还原成「死/嗯/和」，`wzaikaihui→我在开会`）与末尾半成品单字的上下文加权（`womashangd→我马上到`）。词库改为 `mmap` 零拷贝加载。
- 2026-12-17 更新机制：固定设置窗口尺寸（按可用工作区/缩放率自适应，不随页面内容变化）；更新源内置为 GitHub Releases `update-<arch>.json`，设置界面移除用户填写更新源；移除「单机模式」（`OfflineMode`）配置与界面；自动更新参考主流同类产品做法：启动后约 8 秒由自启动脚本执行 `rstype-config check-update --auto --notify`（Phase R RF-04 起从插件移出；每天最多一次，失败约 1 小时后重试，同一版本只桌面通知一次；`RSTYPE_NO_UPDATE_CHECK=1` 可禁用），状态缓存到 `~/.cache/rstype/update-state.json`；设置窗口「高级 → 自动更新」显示当前版本/检查结果/更新说明，发现新版本可确认后一键「下载并安装」（`update --install`：下载到 `~/.cache/rstype/updates/`、强制校验 SHA256、`pkexec apt-get install` 授权安装并重启 fcitx5）；手动「检查更新」不受自动关闭与频率限制；
- 2026-12-17 界面与词库弹窗：移除自造「自定义切中英快捷键」（`ToggleKey`）及 FFI/插件拦截，切中英统一用单按 Shift 与 fcitx5 全局快捷键，减少与系统组合键冲突（C ABI 升至 v3）；个人词库弹窗改为自绘圆角窗口 + 模型/视图 + 搜索防抖（948 条全量刷新 2.4s → 约 10ms，删除不再卡顿，重载插件改为后台不阻塞）；个人词库与清空/导入/恢复默认/清空学习等确认弹窗全部改为自绘圆角弹窗（仅系统文件选择器保留原生对话框）；设置窗口右侧底部不再常驻空白条；
- 2026-12-17 自学习与候选窗：`UserModel` 支持两次确认、停用词过滤、首字母缩写召回、跳过降权与跨天衰减，设置窗口新增「管理个人词库…」（搜索/逐条删除/清空）；classicui 横排候选条恢复固定宽度（约 22 个行高）并均匀分布候选（单候选页同样保持固定宽度）；环境自检/诊断日志/检查更新改用与设置窗口一致的自绘圆角结果窗口；设置窗口页头固定、收紧顶部留白（后改为固定 920×640 基准并按可用屏幕等比缩放）。
- 2026-12-17 设置界面组件化与排版：抽取自绘通用组件 `apply_round_mask` / `make_title_close` / `make_button` / `make_card` / `FramedDialog`，`ResultDialog`、`ConfirmDialog`、`UserLexiconDialog`、`FirstRunWizard` 全部复用同一圆角遮罩、标题关闭按钮与拖动逻辑；修复打开设置误显示「下载并安装」——更新缓存需来自 http/https 更新源且版本严格高于当前版本才展示，Rust `UpdateState` 新增 `source` 字段记录清单来源，本地测试残留自动忽略；各页统一页头副标题/卡片间距，输入页功能与模糊音复选分列等宽、用户词频按钮独立成行，高级页重排自动更新卡片（状态与操作分行），关于页目录按钮移入文件卡片。
- 2026-12-17 小候选集不再切换到展开网格：`Engine::set_expanded` 在候选全部能排进网格第一行时（如 `gith` 只有「GitHub」「gith」两个候选）不切换布局，避免按下箭头时候选从横排均分位置重排到展开网格导致第二个候选跳动；补充单测 `expand_skipped_when_candidates_fit_single_row`。
- 2026-12-17 展开网格按宽度自适应与候选排序：展开面板不再固定 6 列，改为按候选宽度槽位（1 槽 = 0.1 汉字宽，引擎 `GRID_ROW_SLOTS=216` 与 classicui `kRowSlots=216` 一致）流式铺满每行——单字一行最多 9 个、双字词约 6 个、长词/长句 2–4 个，最多 6 行，行内剩余宽度均分；`grid_span_for_text` 改为返回槽位，`rstype_grid_cols` 保留兼容恒返回 1，`grid_move` 按槽位中心对齐上下行；未完成输入增加多音节前缀覆盖奖励（`COVERED_PREFIX_BONUS=4.0`/音节，仅 `end < n` 的多字词），`wojuedehaix` 候选变为「我觉得还行 / 我觉得 / 我」，当时 196 条评测 193/196（历史测量值；当前实测 166/196，见「评测现状」）；补丁 `patches/fcitx5-5.1.12-classicui-grid.patch` 已重新生成并部署。
- 2026-12-18 长候选页宽度校准：修复当前页只有 1 个长候选、右侧大片空白却不再放候选的问题（`c'c'…` 13 字候选、96/192 DPI 高分屏）——引擎候选宽度统一改用行高单位（与 classicui 固定总宽 `22*fontHeight` 一致）：`CANDIDATE_WIDTH_BUDGET=21.0`（扣箭头后可用宽度）、`candidate_slot_units = 1.0 + 文本宽`（汉字≈0.625 行高、ASCII≈0.345 行高、超 20 字截断），13 字候选每页并排 2 个、15 字仍 2 个、16 字以上 1 个，单字/双字词最多 9 个/页；新增单测 `normal_page_packs_long_candidates_without_leaving_blank`。
- 2026-12-18 外观页候选预览对齐实际渲染：预览组件 `CandidatePreview` 改为按 classicui 1x 主题的真实参数绘制——`Noto Sans CJK SC 11pt` 字号、42px 卡片高度与 10px 圆角、34px 高/6px 圆角的紧贴高亮胶囊、序号 50% 半透明弱化、9 个候选按 classicui 的固定总宽公式均匀铺满、右侧双翻页箭头（首页上一页弱化），并直接取用 `candidate_*` 配色 token；移除不再使用的 `preview_text`/`preview_arrow`/`preview_shadow_alpha` token。
- 2026-12-18 死代码与配置清理：移除已废弃的竖排配置与插件网格列数接口，清理 10 个只解析不生效的预留配置字段（旧键作为未知键保留）；`rstype-config setup` / `theme` / 设置窗口 / 安装脚本统一复用同一份默认配置模板；`rstype-config doctor` 提示已废弃键，设置窗口「恢复默认设置」自动清理 `PageSize`/`CandidateLayout`/`OfflineMode`/`ToggleKey`；首次运行向导从「高级」重新打开时改用「设置向导」标题且不再默认勾选写入 fcitx5 输入法列表。
- 2026-12-18 Phase R RF-03：配置规范路径改为 `~/.config/rstype/rstype.conf`（首次读取/打开设置时从旧 `~/.config/fcitx5/conf/rstype.conf` 原样只读迁移，保留未知键与旧文件）；新增 `rstype-config/src/ime.rs` 平台适配层（重载/重启/运行检测/profile/classicui 主题）及 `rstype-config ime reload|theme|status` 子命令，设置窗口改经适配层调用，不再直接使用 `busctl` fcitx5 或直接写 fcitx5 配置；`rstype-config setup`/`install-dev.sh` 复用同一入口。
- 2026-12-18 Phase R（最小化 fcitx5）：RF-01 新增 `scripts/phase-r-gate.sh` 与 `docs/PhaseR-回归基线与门禁.md` 固化回归门禁与性能基线；RF-02 把中文标点/全角字符/成对括号与引号的判定与状态移入 `crates/rstype-core/src/punct.rs`，经 FFI 返回结构化动作（上屏文本/注入方向键），`addon/rstype.cpp` 只执行动作，ABI 升至 v5。
- 2026-12-18 Phase R RF-04：自动更新检查从 `addon/rstype.cpp` 移出（插件不再启动时 fork 后台检查）；新增 `rstype-update-check` 脚本与 XDG autostart 入口（登录后延迟约 8 秒执行 `rstype-config check-update --auto --notify`），`install-dev.sh` 写入 `~/.config/autostart/`，deb 安装到 `/etc/xdg/autostart/`。
- 2026-12-18 Phase R RF-05：剪贴板能力外移为独立服务 `rstype-clipboardd`（X11 文本/PNG/INCR 读写、图片落盘、历史 50 条/保留期/置顶/删除/清空、图片写回与 Ctrl+V 异步粘贴，Unix socket IPC `~/.cache/rstype/clipboardd.sock`）；`addon/rstype.cpp` 删除全部 X11 剪贴板代码改为 IPC 客户端，按 `v` 时经服务同步历史，服务未运行时显示「剪贴板历史不可用」降级提示并自动兜底拉起；`install-dev.sh`/deb 安装服务与 autostart 入口。
- 2026-12-18 Phase R RF-06：新增平台辅助层 `rstype-platform-x11`（运行时 dlopen libX11/libXtst：XTest 方向键由单一有序后台线程延迟注入、UKUI 开始菜单窗口查找与搜索框合成点击，失败一律降级不崩溃）；`addon/rstype.cpp` 删除全部 X11/XTest/UKUI 窗口实现，改经 FFI `rstype_platform_x11_ready/rstype_platform_schedule_key/rstype_platform_ukui_click_search` 调用；新增 `scripts/platform-x11-test.sh`（Xvfb 接收端窗口验证点击坐标与方向键注入）。
- 2026-12-18 Phase R RF-07：新增打字统计内核（默认关 `StatsEnabled=False`；`rstype-core::stats` 只做按天聚合、字段封闭可审计无内容，独立存储 `rstype-stats` 落 `~/.local/share/rstype/stats/YYYY-MM-DD.json`，FFI `rstype_stats_*` 供 addon 转发计数）；新增输入服务 `rstype-inputd`（D-Bus `org.rstype.Input` 的 `SetMode/Mode/Version/Status`，经 `~/.cache/rstype/inputd.sock` 行协议驱动 addon 适配层，主线程按键前应用模式，用户 Shift/状态栏切换自动上报）；输出契约文档 `docs/平台适配契约-platform-ime.md` 与 `docs/插件能力接口与宿主契约-v0.md`（manifest v0/权限/能力接口/宿主责任）；`install-dev.sh`/deb 增加服务与 autostart 入口。
- 2026-12-18 Phase R RF-08：`addon/rstype.cpp` 由改造前 1888 行收敛到 1504 行（`addon/rstype.h` 85→138 行，主要是 ABI 声明）；新增 `scripts/addon-audit.sh`（禁止 X11/XTest/UKUI 窗口实现、剪贴板 X11 实现、标点配对业务、更新检查、配置解析残留 + 行数预算 1600/160，并已接入 `scripts/phase-r-gate.sh` 第 5 步）；门禁通过（126 单测、评测 166/196、e2e 40/40、doctor 0 问题、addon 审计通过），性能与内存无显著回退（详见 `docs/PhaseR-回归基线与门禁.md` §8）。
- 2026-12-18 新 Logo 全面接入：设置窗口左上角品牌标识由文字「Rs」改为新版圆角 R 字形矢量图标（自绘 QIcon，高 DPI 下不裁切；并设置窗口/任务栏图标），`scripts/install-dev.sh` 安装 128px 位图并刷新图标缓存，开始菜单与托盘共用同一份 `rstype.svg`（随 palette 强调色生成）。UKUI 面板缓存旧图标时需重启面板或重新登录后刷新。
- 2026-12-18 配色统一集中管理：新增 `themes/palette.json` 作为唯一配色来源（浅色/暗色各 65 个语义 token，支持 `@token` 互相引用），候选窗主题 `themes/rstype*/`（`theme.conf` + 9-slice PNG）、应用图标 `addon/data/rstype.svg` 改由 `themes/gen_theme_assets.py` 从调色板生成；设置窗口 `settings/rstype-settings.py` 的 QSS 改为 `@{token}` 模板（浅/暗共用一套规则），自绘控件（候选预览、个人词库行、复选框指示器）全部从同一调色板取色，不再散落硬编码颜色；安装脚本（`install-dev.sh`、`package-deb.sh`、`addon/CMakeLists.txt`）随包安装 `palette.json` 到 `share/rstype/`，后续增加主题只需在 `themes` 中新增主题条目。
- 2026-12-18 候选框固定宽度：修复只有单个候选的页面（如 `c'c'c'...`、长句）候选框收缩变窄的问题——classicui 横排候选条对单候选同样保持 `22 * fontHeight` 固定总宽，仅当极长候选超出固定宽时按内容加宽，候选数量/长度变化时面板不再忽宽忽窄；`patches/fcitx5-5.1.12-classicui-grid.patch` 已重新生成并部署。
- 2026-12-17 输入候选修复与英文前缀补全：修复输入 `gith`（以及 `githu`、`vscode` 中途、`vsj` 等）时引擎返回 0 个候选导致候选框消失、后续字母被当成英文直出——英文词前缀现在给出补全候选（`gith → GitHub` / 原样 `gith`，`goog → Google`，`jav → java`），但正常拼音前缀（如 `hel → 喝了`）与纯声母缩写（`jd/dn/hd/bjdx`）不受影响；以 `v` 开头的英文词/前缀（`vim`、`vscod`、`vscode`）不再被 v 工具栏搜索吞掉，v 面板搜索无结果时保留原样字母候选兜底；评测集新增 3 条英文前缀用例（共 196 条；当时记录 **193/196**，当前词库实测 166/196，见「评测现状」）。
- 2026-12-15 按键与标点细节：中文括号/引号自动配对（按左半自动补右半并居中光标，再按右半跳过已补字符，支持嵌套）、数字内 `.,:` 保持半角、`PunctuationStyle=Halfwidth` 半角标点、Shift+Space 全半角字符切换、翻页扩展（`- =`、`↑ ↓`、`PgUp/PgDn`、`Tab/Shift+Tab`）、自定义切中英快捷键（`ToggleKey`）、选前缀候选保留剩余拼音继续选词（分段上屏）；设置窗口居中打开并新增标点样式/快捷键配置，托盘右键「配置」通过同目录 `fcitx5-config-qt` 包装打开 RsType 设置。

## 候选排序与语言模型

- **词频（unigram）**：雾凇词库 + 8105 字表（字频 ×0.1 对齐量级）。
- **语料校准 unigram + 词二元语法（bigram）+ 跳词 bigram**：`rstype-dict build --corpus <语料>` 先按词典权重（归一化为概率）分词统计词频（3 字及以上词条带长度惩罚，避免「在讨论 / 明天再 / 这个功能」这类组合短语吞掉常用词词频与跨词 bigram），再用语料词频与词典先验（默认 8%）融合校准每个词的 unigram 权重；冷僻读音按原词典权重占比拆分（`了 le / liao`）。第二遍用校准后的 unigram 重新分词并统计词对，按 `ln(1 + P(b|a)/P(b)) × c/(c+0.5)` 存为加成（上限 4.0、保留 400 万条，句首 BOS→首词 与 词→EOS 全部保留避免截断偏差）；另外统计「中间隔一个轻量词（的/了/一下/个/次/点…）」的跳词词对（`充|一下|电` 里的 充→电），解码时叠加在束搜索首词/相邻转移/跳词转移/句末；未收录词对回退 unigram。句中每个音节节点保留前 6 个同音词条再参与束搜索，避免「号码」等同音词被剪掉；音节边界判定只在更长音节分支确实能继续时才算截断（修复 `haimanguiyi` 因 `mang` 死路被判无效）。
  - 长尾词：启用 rime-ice 的 `tencent.dict.yaml`（腾讯词向量，约 98 万条 3 字以上词，原文件只有词+权重两列，由 `scripts/annotate-tencent.py` 调用 pypinyin 补全拼音列后经 `--tencent-dict` 传入）。抽样 80 个长尾词首选命中从 55（旧词库）提升到 78；豆瓣留出集 87→88/150；当时 `tools/eval` 93 条仍 93/93；词库体积 88→134 MB、加载约 +60 ms、单键延迟仍 P50 ≈1.3 ms / P99 ≈7 ms。
  - 语料由 `scripts/fetch-corpus.sh` 获取（维基百科摘要 CC-BY-SA 样本 + SFT 中文语料 CC-BY-SA + LCCC 微博口语对话 base_train 前 128MB/约 8500 万字 + DuConv/NaturalConv/KDConv 多轮对话 + 豆瓣对话第 6–116MB/约 3100 万字 + 本地可选现代小说文本，当前约 1.44 亿汉字），**语料本身不进仓库**，只有统计结果进入 `lexicon.bin`。
  - 口语长句/短语示例（当前词库）：`qingchuli → 请处理`、`qingchuliyixia → 请处理一下`、`mingtiangaishangbanle → 明天该上班了`、`bangwochongyixiadian → 帮我充一下电`、`haimanguiyi → 还蛮诡异`、`qingshuruzhengquedeshoujihaoma → 请输入正确的手机号码`。
  - 回归评测（196 条用例见 `tools/eval/cases.tsv`）：口语/长句/简拼/中英混打/多音词/品牌/英文前缀；**当前首选命中 166/196**，失败类别见上方「评测现状」，回归下限 166 不退。
- **候选组织**：中英混打（拼音前缀 + 英文后缀，`woaigithub` → 我爱GitHub / 我爱github；末尾残留若是合法拼音前缀如 `kais` 的 `s`、`hais` 的 `s`、`kaishicaid` 的 `d`，则按半成品拼音处理，不切英文，且两字母英文词如 `is` 不会抢走拼音候选）；单音节输入（如 `nei`）在单字之后补充以该音节开头的常用多字词（`nei` → 内/馁/哪/内容/内部/内心…）→ 整句候选（最多 3 个，分差 > 3.0 丢弃）→ 首词候选（词/单字按分数混排，冷僻**词**低于最佳词候选 9 分裁剪；裁剪基准排除用户学习加成，避免常选词把其他候选整批挤掉；**单字候选不按该阈值裁剪**，输入起点词条上限 48（单音节 512），`nihao` 可翻页看到 30 个候选；**每页默认最多显示 9 个候选**，按候选显示宽度（以行高为单位，汉字≈0.625、ASCII≈0.345）流式装满一行（如 13 字长候选并排 2 个、超长剪贴板 1 个），不再提供候选数量设置项；`hui` 列出「绘」等 49 个同音字；末尾半成品匹配单字额外 -2 分，让同前缀多字词优先）→ 英文整词精确匹配（中文整句明显不成立时置顶并隐藏噪声整句；但输入能完整解释为拼音或末尾是半成品拼音时禁止英文置顶，如 `rug = ru + g → 如果` 不会让英文词 `rug` 排第一）；英文前缀补全（`gith → GitHub`、`goog → Google`、`vscod → vscode`，同时保留原样输入作为次选；纯声母缩写与正常拼音前缀不触发）；任何情况下组合都不会产生 0 个候选（兜底保留原样输入，避免候选框消失）。
- **用户学习**：选词/选句写入 `~/.local/share/rstype/user.tsv`（30 天半衰期时间衰减，并记录拼音列）；整句会同时学习其构成的词，加成强度足以让选过一次的同音词下次排第一。支持**自动成词与自学新词**：同一次组合里分段上屏的片段（如 `chandao` 先选「禅」再选「道」）或短时间内连续选两个单字，会合成 2–8 字新词并记住拼音；词库外的新词采用**两次确认**（首次进入待确认缓冲，`user.tsv` 以 `pN` 列保存，重复出现两次才转为正式用户词），并过滤纯虚词/纯叠字组合。已确认新词支持**完整拼音精确召回**与**首字母缩写召回**（如 `cd → 禅道`）；完整拼音/缩写命中时若用户跳过了已学候选会触发**负反馈降权**。设置窗口「输入 → 用户词频学习 → 管理个人词库…」可搜索、查看、逐条删除或清空个人词库；自定义词/新词也可在常用语页手动添加。
- **上文感知（上下文重排）**：同一输入框上一次上屏内容的最后一个词会作为上文（`Engine::prev_word`），下一次输入时首词/候选/整句用 `bigram(上文, 首词) + 0.15×BOS→首词` 打分（未收录不再整额回退 BOS，否则上下文形同虚设）；整句路径中不再叠加单字用户学习加成（避免「的/好/吗」等单字被选过几次后靠 5–12 分加成压过上下文 bigram），单字候选单独输入时仍保留学习加成；无上文时与原排序完全一致。插件还按应用（`program`）跨输入上下文保留上文最后词，防止 Electron/Chromium 重建 IC 丢上下文。例：先上屏「手机」再输入 `haoma` → 首选「号码」（无上文时 `haoma` 首选「好吗」、「号码」第 3）。

## 按键与标点

- **中英文**：**中英文状态是全局的**（所有应用/输入框共享，任一应用单按 Shift 切换后，其他应用包括开始菜单立即同步）。切换方式可配：单按 Shift（左右 / 仅左 / 仅右 / 关闭，设置窗口输入页）；fcitx5 全局快捷键（默认 `Ctrl+Space`，可在 fcitx5 配置中修改）。RsType 不再自造组合键，避免与系统快捷键冲突。中文状态按住 **Shift + 字母** 直接输出大写字母（Shift 直出大写）：未组合时直接上屏大写；组合中先上屏当前候选再插入大写字母，不切到英文状态，随后仍可继续打拼音（如 `shi` + Shift+H + `hao` 空格 → `是H好`）。**组合中单按 Shift**（不带字母）会先把已输入的原始字母上屏再切换中英文（如输入 `nihao` 后单按 Shift → 上屏 `nihao` 并切英文），不再丢弃已输入内容。
- **选词/翻页/编辑**：数字键 `1`–`9` 选词；空格/回车上屏；退格删拼音；Esc 取消；`←/→` 移动候选光标；`- / =`、`↑ / ↓`、`PgUp / PgDn`、`Tab / Shift+Tab` 翻页；`[` / `]` 以词定字（取当前候选首字/尾字）；组合中 `Ctrl+Delete` 忘词（删除当前候选的学习记录）。
- **分段上屏**：输入长句时选中只覆盖前半段的候选（如 `juzhongdakai` 选「居中」），上屏后剩余拼音 `dakai` 留在组合中可继续选「打开」。
- **标点**：中文模式自动输出全角标点（`，。？！；：、（）【】「」《》`；`\` 键输出顿号 `、`）；**自动配对**：按 `(` `[` `{` `<` `"` `'` 时先上屏左半，再补上屏右半，再补右半后用 X11 XTest 注入 Left 方向键把光标移到两个符号中间（`（）` `【】` `「」` `《》` `“”` `‘’`；注入前等待 Shift/Ctrl/Alt 等修饰键松开，避免变成 Shift+Left 选中字符；注入的 Left/Right 回到插件时不会清空配对状态）；**英文模式与半角标点模式同样自动配对**（ASCII `()` `[]` `{}` `<>` `""` `''` 并居中光标）；再按对应右半键会跳过已补的右字符不重复输出（支持嵌套，如 `（（））`、`“‘你好’”`；组合中按左括号会先上屏候选再配对）；`PunctuationStyle=Halfwidth` 可切为 ASCII 半角标点；组合中 `'` 仍是隔音符；数字后面紧跟的 `.` `,` `:` `;` `_` 始终保持半角（`3.14`、`12:30`）；Shift+Space 切换全角/半角字符模式（全角时直接输出的数字/符号转全角）。
- 托盘右键「配置」：`scripts/install-dev.sh` 会安装 `fcitx5-config-qt` 包装脚本，直接打开 RsType 设置窗口（不再弹 fcitx5-configtool 找不到工具的错误框）。

## 智能输入与扩展（v0.1 追加）

- **模糊音**：`Fuzzy=True` 默认开启，16 组独立开关（`FuzzyZh/Ch/Sh/NL/FH/RL/An/En/In/Ian/Uan/Un/AnAi/HuangWang/UnIong/EngOng`）；默认开平翘舌（zh/z、ch/c、sh/s）+ 前后鼻音（an/ang、en/eng、in/ing、ian/iang、uan/uang）共 8 组、其余关闭，为同类输入法的常见默认配置。设置窗口输入页可逐组勾选即时生效；例如 `zongguo → 中国`；模糊匹配每次转换扣 8.0 分且不继承用户学习加成，精确拼音始终优先（`xiangquzijieshangban → 想去字节上班`）。
- **错键还原**：`TypoCorrection=True`（默认开）。输入不是合法全拼时（如 `nihso`）自动尝试相邻键替换、相邻字母颠倒、多按删除、漏按补元音/声母，按修正代价排序并解码，`nihso → 你好`；正常完整拼音和半成品（`zhongg`、`kaishicaid`）不会触发。
- **以词定字**：组合中按 `[` 上屏当前选中候选的首字，按 `]` 上屏尾字（`nihao[` → 你，`nihao]` → 好）。
- **忘词**：组合中 `Ctrl+Delete` 删除当前候选（及整句分词）的用户学习记录并立即落盘，之后恢复词库默认排序。
- **日期时间 / 计算器**：`riqi` 首候选 `2026年12月15日`（另有 `2026-12-15`、`2026/12/15`），`shijian` 给出当前时间，`xingqi` 给出星期。`v` 面板选 `1 计算` 后进入计算器模式，预编辑带 `v` 前缀（如 `v22+3`），候选如下：
  - 算术：`25`、`22+3=25`、`贰拾伍元整`、`二十五元整`（支持 `+ - * / % ( )` 与小数；Shift+= 输出加号、小键盘运算符可用）；
  - 大小转换：`123` → `123` / `壹佰贰拾叁` / `壹佰贰拾叁元整` / `一百二十三` / `一百二十三元整`；
  - 日期格式：`12.19` → `十二月十九日` / `12月19日`；
  - 当前时间：`sj` → `2026-12-15 20:29:44`（另给日期、时间单项）；
  - 也兼容直接输入 `v=1+2*3`、`v(1+2)*3`；`DateTime`/`Calculator` 可分别关闭。
- **emoji 推荐 / 符号库**：`EmojiSuggest=True`（默认开），多字词候选第三位按关键词推荐一个 emoji（如 `kaixin → 开心 / 😊`），单字不推荐；`Super+.` 直接打开表情面板。内置符号/表情库已大幅扩充（约 270 个符号、980 个 emoji：常用标点、数学、希腊字母、箭头、序号、货币、制表符、分数等），支持中文/拼音/英文关键词搜索。
- **`v` 工具栏**：输入 `v` 显示分类面板，顺序为：`1 计算`、`2 剪贴板`、`3 常用语`、`4 表情`、`5 符号`（关闭对应功能会自动隐藏该项；数字键/空格/方向键/鼠标均可选择）。选 `1 计算` 后进入计算器模式，显示**独立的纯文本提示框**（通过 fcitx5 `auxDown` 多行文本区绘制，与光标/输入框保留约 12px 间距、文字降低不透明度弱化显示，四行快捷键提示：`算式求值：输入 55+15 → 70`、`大小写转换：输入 123 → 壹佰贰拾叁`、`日期识别：输入 12.19 → 十二月十九日`、`时间显示：输入 sj → 当前时间`），提示文字不可左右选择、数字/空格不会把它当候选上屏；随后数字/运算符直接入算式（如 `v1` 后输入 `55+15` → `70`）；也兼容直接输入 `v=1+2*3` 或 `v(1+2)*3`。进入「符号/表情」后继续输入字母即可按中文/拼音/英文关键词搜索（如 `vdunhao → 、`、`vxiao → 😄`、`valpha → α`）。
- **联想**：`Associate=True`（默认开启，设置页可关）。上屏一个词后按 `Tab` 显示基于词库词二元语法的后续词（如 `wo` 选「我」后按 `Tab` 给出「爱 / 是 / 觉得」等），数字/空格选择继续上屏，Esc 关闭。
- **剪贴板历史**：`ClipboardHistory=True` 默认开启。按 `v` 时由独立服务 `rstype-clipboardd` 通过**原生 X11 选择请求**读取系统剪贴板并经 Unix socket 与插件同步（支持文本与 `image/png`、INCR 大块传输，不再每次启动 `xclip` 子进程；服务未运行时面板显示「剪贴板历史不可用」并尝试拉起服务）。文本最多保存 50 条、按 `ClipboardRetentionDays`（默认 7 天，1–90 天）自动清理过期记录；本地落盘到 `~/.local/share/rstype/clipboard.tsv`（图片存到 `~/.local/share/rstype/clipboard-images/`，仅本机、不联网、不上传，设置页可一键清空）。在「剪贴板」面板中 `Ctrl+P` 切换置顶（显示 `★`，置顶条目不随数量/天数淘汰）；图片条目只显示尺寸（如 `图片 1920×1080`），选中后会重新放入系统剪贴板并自动发送 Ctrl+V 粘贴；候选条对超长或多行文本只显示前 28 字 + `…`（换行转空格），上屏仍输出完整内容。
- **状态栏**：`ShowStatusBar=True`（默认开）。在 fcitx5 状态区/托盘菜单提供「中 / 英」切换和「全角标点 / 半角标点」切换两个动作，随全局状态更新；可在设置页关闭。（点击后只更新动作文本，不触发状态区重建，避免托盘菜单下次右键立即收起。）
- **候选展开面板**：组合中按 `↓` 把当前一页候选展开为多行面板（固定总宽约 22 个行高，**不再固定 6 列**：每行按候选宽度估算流式铺满，单字一行最多 9 个，双字词一行约 6 个，长词/长句一行 2–4 个，行内剩余宽度平均分配，最多 6 行；候选全部能排进一行时不展开，避免位置跳动）。展开状态下方向键在网格内上下左右移动选中项（上下行按宽度槽位中心对齐），`PgUp/PgDn`、`Tab/Shift+Tab`、`- =` 翻页，**`Esc` 直接关闭候选框并取消本次组合**。**只有当前选中行显示序号、且每行都从 1 开始编号（1–N，单字行最多 9 个保证数字键可选）**，其他行不显示序号；数字键盘按行内序号选择当前行对应候选；网格面板宽度固定铺满（无右侧大片空白），候选宽度槽位由引擎按文本长度估算并传到 classicui，网格模式不显示/不预留翻页箭头宽度。候选序号颜色弱化（约 50% 不透明度），高亮候选的序号保持高亮。
- **分段上屏与半成品**：选中前缀候选（`consumed < 输入长度`）时上屏该词并把剩余拼音留在组合中继续出候选（如 `beijingdaxue` 选「北京」后继续显示「大学」）；半成品输入（`zhongg`、`beijingd`、`kaishicaid`）继续按整词补全与首词候选排序，且展开面板状态在分段上屏后自动收起。

## 设置窗口

命令行运行 `rstype-settings`（或应用菜单里的「RsType 设置」，或托盘右键「配置」），卡片式简约风格，打开时居中于当前屏幕；无边框窗口 + 自绘透明标题栏（与侧栏/内容背景融为一体，可拖动，右上角最小化/关闭）；滚动区完全隐藏滚动条（滚轮/触控板滚动）；输入页新增「功能」开关（错键还原/表情推荐/日期时间/v 工具栏/计算器/联想/状态栏/剪贴板历史）、剪贴板保留天数与「清空剪贴板历史」按钮（含本地隐私提示）及「模糊音」总开关 + 16 组独立开关；六个页面：

- **输入**：单按 Shift 切中英（左右 Shift / 仅左 / 仅右 / 关闭）、中文标点样式（全角 / 半角）、用户词频学习（管理个人词库 / 清空学习记录）；（每页候选数量不再手动设置：默认最多 9 个，按候选显示宽度自动减少）
- **快捷键**：组合键与特色功能速查（中英文与输入模式 / 组合键与功能键 / v 工具栏与面板 / 计算器与快捷转换 / 表情与符号，常规打字选词按键不逐条罗列），分组卡片 + 按键徽标，支持关键词实时搜索；动态显示当前单按 Shift 模式，顶部「修改按键设置」可跳到输入页；完整列表也见 `docs/快捷键.md` 或 `rstype-config shortcuts`；
- **外观**：候选窗主题支持「跟随系统 / 浅色主题 / 暗色主题」（实时预览；跟随系统写入 `Theme=rstype`、`DarkTheme=rstype-dark`、`UseDarkTheme=True`，由 classicui 按系统深浅色自动切换）；
- **常用语**：添加 / 删除自定义词与常用短语（编码 + 内容），保存到 `~/.local/share/rstype/phrases.tsv`，立即生效；
- **高级**：配置备份与迁移（导出/导入 JSON：设置 + 常用语 + 可选用户词频，覆盖前保留 `.bak`；也可用 `rstype-settings --export-config <file>` / `--import-config <file>`）、重新打开首次运行向导、自动更新（默认开启 `CheckUpdate=True`；更新源内置为 GitHub Releases 的 `releases/latest/download/update-<arch>.json`，用户无需配置；fcitx5 启动后与打开设置窗口时后台检查、每天最多一次、失败 1 小时后重试，发现新版本桌面提醒一次；确认后一键「下载并安装」：按清单地址下载 `.deb`、校验 SHA256 后经系统授权安装并重启输入法；方案见 `docs/自动更新方案.md`）、维护工具（环境自检/导出诊断日志/重载输入法/恢复默认设置）；
- **关于**：版本、引擎 ABI、配置/词库/常用语/用户词频路径与统计、打开目录按钮、隐私说明、开源许可说明。

首次启动且尚无配置时会自动弹出**首次运行向导**：环境检查（词库/fcitx5/主题）→ 基础偏好（主题、标点、Shift 切换）→ 完成并可选加入 fcitx5 输入法列表；之后可在「高级」页重新打开。

- 所有更改写入 `~/.config/rstype/rstype.conf`（旧路径 `~/.config/fcitx5/conf/rstype.conf` 首次读取时只读迁移并保留；只改动本窗口管理的键，注释与其他键原样保留），保存后经 `rstype-config ime reload` 重载立即生效，无需重启输入法；
- 实现选用系统自带的 PyQt5 而不是 Slint：Slint 在 X11（winit）下没有输入法客户端支持，常用语里的中文打不进去；PyQt5 可以走 fcitx 的 Qt 输入法模块正常输入中文，且无需额外编译依赖。

## 候选框外观

简约风格：纯白圆角卡片 + 柔和阴影、天蓝强调色 `#03A9F4` 圆角选中胶囊 + 白色文字、纯数字序号 `1..7`、右侧浅灰 ‹ › 翻页箭头；拼音只在输入框内联显示（带下划线），候选框内不重复显示拼音（不支持内联预编辑的应用才回退到候选框内显示）。

- 配色中心：所有颜色集中在 `themes/palette.json`（候选窗主题、设置界面、应用图标、9-slice 素材共用同一套语义 token，主题内可用 `@token` 引用）；修改后运行 `python3 themes/gen_theme_assets.py` 重新生成 `themes/rstype/`（浅色）、`themes/rstype-dark/`（暗色）及其 1x 主题的 `theme.conf` 与 PNG 素材，并同步生成 `addon/data/rstype.svg`（圆角 R 字形 + 由 `icon_bg` 派生轻渐变的圆形底，前景取 `icon_fg`）；设置窗口启动时直接读取同一份 `palette.json`，以后新增主题只需在 `themes` 下增加一个主题条目；
- 候选框内文字/序号字号与颜色跟随 fcitx5 `classicui.conf` 的 `Font` 与主题 `InputPanel` 颜色；
- 翻页：键盘 `-`/`=` 或 `↑`/`↓`、鼠标点击 ‹ ›；`1`–`9` 选词、`←`/`→` 移动光标；`[`/`]` 取当前候选首/尾字。

## 已修复：任务栏托盘右键菜单点击中英后再次右键自关

ukui-panel 的输入法托盘菜单使用 fcitx5 SNI（`notificationitem`）的 DBusMenu。菜单打开期间若收到 `LayoutUpdated`（例如右键使面板输入上下文触发 `FocusIn` → `DBusMenu::updateMenu`），ukui-panel 会重建 `QMenu` 并立即收起，表现为切换中英后再次右键菜单一闪而过/打不开。

已修复并部署 `libnotificationitem.so`，补丁见 `patches/fcitx5-5.1.12-notificationitem-menu-update.patch`：顶层菜单打开期间（已收到 `Event("opened")`）暂存布局更新、不再发送 `LayoutUpdated`，菜单关闭后由下次打开时的 `GetLayout` 刷新（中/英标签正常更新）。实测右键打开 → 点「中」切到「英」→ 再次右键菜单保持打开并显示「英」→ 再点可切回「中」。

## 已知环境修复：classicui 托盘菜单抓取鼠标

fcitx5 5.1.12 的 classicui 托盘/输入法菜单（`XCBMenu`）在子菜单索引残留时，窗口失焦不会调用 `hide()`，`XCBUI::grabPointer()` 的全局指针抓取（`XGrabPointer`）永远不释放，表现为整个桌面所有鼠标点击都送进 fcitx5、其他程序（浏览器等）点不动；重启 fcitx5 可恢复。

已修复并随本机 `~/.local/lib/x86_64-linux-gnu/fcitx5/libclassicui.so` 部署，补丁见 `patches/fcitx5-5.1.12-classicui-menu-grab.patch`：
- `XCB_FOCUS_OUT` 仅在子菜单确实可见时才保留父菜单，否则隐藏整条菜单链并释放抓取；
- 菜单弹出后增加 15 秒无操作看门狗，超时强制 `hideAll()` + `ungrabPointer()`。

从源码重编时在 fcitx5-5.1.12 源码根目录执行 `patch -p1 < patches/fcitx5-5.1.12-classicui-menu-grab.patch`，再 `ninja -C <build> install`。若再次遇到鼠标被占，可执行
`busctl --user call org.fcitx.Fcitx5 /controller org.fcitx.Fcitx.Controller1 Exit; sleep 1; busctl --user call org.fcitx.Fcitx5 /controller org.fcitx.Fcitx.Controller1 Activate` 立即重启释放。

## 已知环境修复：候选窗随输入抖动

classicui 的候选窗按应用上报的 `cursorRect` 定位；使用客户端内联预编辑时，预编辑拼音每多一个字母，应用上报的光标矩形就右移一次，导致候选窗在 `n`→`ni`→`nih`… 输入过程中逐键向右跳。

已修复并部署 `libfcitx4frontend.so` 与 `libdbusfrontend.so`（补丁 `patches/fcitx5-5.1.12-frontend-commit-flush.patch`）：`commitStringImpl` 发送 `CommitString` 信号后立即 `bus()->flush()`，自动配对不再紧跟 `forwardKey` 时右侧符号不会滞留未发送。

已修复并部署 `libclassicui.so`，补丁见 `patches/fcitx5-5.1.12-classicui-inputwindow-freeze.patch`：`XCBInputWindow::updatePosition()` 在候选窗可见且有候选/预编辑（组合中）时冻结本次组合的候选窗坐标（`positionFrozen_/frozenX_/frozenY_/frozenIc_`），同一轮组合内忽略光标矩形水平变化；候选窗隐藏（组合结束/取消）时解除冻结，下次输入重新定位。实测 GTK 输入 `n i h a o` 时候选窗坐标恒为 `+1124+460`（修复前 `1092→1100→1124→1140→1156` 逐键右移），宽度仍随候选数量正常变化。

## 已知环境修复：ukui-menu 开始菜单输入崩溃

ukui-menu 3.26.0 的 `MainWindow::inputMethodEvent` 在搜索框 `QLineEdit` 还没有焦点时收到 `QInputMethodEvent`，会调用 `MainViewWidget::setLineEditFocus`（内部 `QLineEdit::setFocus`）→ Qt 的 fcitx 平台输入插件在 `focusObjectChanged` 中同步再发 `QInputMethodEvent` → 再次进入 `MainWindow::inputMethodEvent`，形成无限递归导致栈溢出 core dump，表现就是「按 Win 打开开始菜单后直接输入，菜单立即关闭、无法输入」。

已在本仓库平台辅助层（`crates/rstype-platform-x11`，`addon/rstype.cpp` 经 FFI 调用）中规避，无需修改系统 ukui-menu：
- 识别 `program` 为 `ukui-menu` 的输入上下文；
- 每次菜单打开后的第一次键入字符前，向 ukui-menu 的搜索框发送一次合成鼠标点击（`XSendEvent`，不移动真实鼠标）让搜索框先获得焦点，之后输入法事件发给 `QLineEdit`，中文输入和候选窗均正常；失焦/切换窗口后重置；
- 查找 ukui-menu 窗口优先读窗口管理器的 `_NET_CLIENT_LIST_STACKING`，失败再遍历窗口树兜底；运行时 dlopen `libX11`（addon 不再直接链接或调用 X11）。

## ⚠ 关于 fcitx5 安装位置（重要）

- **apt 源里的 `fcitx5` 包是 2020-01 的 4.99.0 快照**（`0.0~git20200128+ds1-3`），缺少现代 5.x 的 ABI 与模块，**不能加载 RsType，也不能当日常输入法用**。如果之前执行过 `apt install fcitx5`，请卸载：
  ```bash
  sudo apt remove --purge fcitx5 fcitx5-data fcitx5-modules libfcitx5core5 libfcitx5config5 libfcitx5utils1
  ```
- 当前可用的 **fcitx5 5.1.12** 是从源码编译安装在 `~/.local` 的（`~/.local/bin/fcitx5`，库在 `~/.local/lib/x86_64-linux-gnu`，二进制带 RUNPATH 可直接运行）；**不要删除 `~/.local` 下的 fcitx5、`~/.local/lib/x86_64-linux-gnu/fcitx5/librstype.so`、`~/.local/share/rstype/lexicon.bin`**。
- RsType 插件 `librstype.so` 依赖 fcitx5 5.1.x 的库（`libFcitx5Core.so.7` / `libFcitx5Utils.so.2`），与 4.99 的库（`.so.5` / `.so.1`）不兼容。

## 切到 RsType（把桌面从 fcitx4 换到 fcitx5）

Kylin V10 默认用 fcitx4 并已设置 `GTK_IM_MODULE=fcitx`、`QT_IM_MODULE=fcitx`、`XMODIFIERS=@im=fcitx`；fcitx5 自带 `fcitx4frontend` 兼容层（服务名 `org.fcitx.Fcitx-0`），可继续复用系统里已装的 fcitx4 GTK/Qt 输入法模块，无需另装 fcitx5 前端。

```bash
# 用户级切换（不需要 sudo，可回滚）：禁用 fcitx4 自启、写 RsType 自启与启动器、停 fcitx4 并启动 fcitx5
./scripts/switch-desktop.sh enable
# 查看状态
./scripts/switch-desktop.sh status
# 回滚到 fcitx4
./scripts/switch-desktop.sh disable
```

切换后：`profile` 的输入法分组只保留 `rstype`，**新输入框默认就是 RsType，直接打中文即可**；单按 **Shift** 切中/英（不是 Ctrl+Space）。

> ⚠ **切换前已打开的图形应用必须完全退出重开**（WPS、蓝信、浏览器、终端、WorkBuddy 等）：它们在 fcitx4 运行时建立并缓存了输入法客户端连接，fcitx4 退出后这些连接会处于「经典协议 + portal 签名」的混合状态，按键会被 fcitx5 拒绝（D-Bus `InvalidArgs: 'uuubu' expecting 'uuuiu'`），表现为打不出中文、拼音直接上屏。新启动的应用（GTK3 / Qt5 / Electron 均已实测）不受影响。最省事的做法是切换后注销重登一次。
> 注意：不要把 `keyboard-us` 放在分组第一项——fcitx5 新建输入框默认使用分组第一项，放第一项会导致每个新窗口都先变成英文键盘（表现为「不能正常打字」）。
可选（仅以后做 emoji 功能时需要）：`sudo apt install fonts-noto-color-emoji`。

## 快速开始（开发环境 / 用户目录安装）

当前开发机把 fcitx5 5.1.12 与 RsType 都装在 `~/.local`（系统 apt 源里的 fcitx5 是 2020 年的 0.0 快照，不可用）。

```bash
# 0) 准备带补丁的 fcitx5 5.1.12 开发环境到 ~/.local（无需 root；其它发行版已有 fcitx5 5.1.x 开发包可跳过）
#    首次执行会下载 fcitx5 5.1.12 / xcb-imdkit 1.0.9 源码、应用 patches/ 补丁，
#    并用 apt-get download 把缺失的 dev 头文件解包到 .cache/sysroot（不改系统目录）；
#    已安装且带补丁时自动跳过，加 --force 可重新编译安装。
./scripts/build-fcitx5-dev.sh

# 1) 构建 Rust 引擎 / CLI / 静态库
export PATH="$HOME/.cargo/bin:$PATH"
cargo build --release -p rstype-ffi -p rstype-cli -p rstype-dict

# 2) 生成词库快照（需要 rime-ice 词库目录，见 scripts/fetch-lexicon.sh；
#    --corpus 为可选词二元语法语料，见 scripts/fetch-corpus.sh，不提供也能构建）
./scripts/fetch-corpus.sh   # 可选：下载维基语料样本到 .cache/corpus/corpus_all.txt
python3 scripts/annotate-tencent.py   # 可选：给 rime-ice tencent.dict.yaml 补拼音列
./target/release/rstype-dict build --rime-dir .cache/rime-ice --out data/lexicon.bin \
  --tencent-dict .cache/tencent.dict.yaml \
  --corpus .cache/corpus/corpus_all.txt
mkdir -p ~/.local/share/rstype && cp data/lexicon.bin ~/.local/share/rstype/lexicon.bin

# 3) 安装 fcitx5 插件 + 主题 + 图标到 ~/.local（依赖 ~/.local 下的 fcitx5 开发文件）
export PKG_CONFIG_PATH="$HOME/.local/lib/x86_64-linux-gnu/pkgconfig:$PKG_CONFIG_PATH"
cmake -S addon -B .cache/build-addon -G Ninja \
  -DCMAKE_INSTALL_PREFIX="$HOME/.local" \
  -DCMAKE_INSTALL_LIBDIR=lib/x86_64-linux-gnu \
  -DRSTYPE_FCITX5_ADDON_DIR="$HOME/.local/lib/x86_64-linux-gnu/fcitx5" \
  -DRSTYPE_CORE_LIB="$PWD/target/release/librstype_ffi.a"
ninja -C .cache/build-addon install

# 4) 构建安装插件 + 写 fcitx5 用户配置（profile / classicui.conf）
./scripts/install-dev.sh
#    一键检查 / 加入输入法列表（已有安装可用 rstype-config setup）：
rstype-config doctor
rstype-config setup
#    如需把当前桌面会话切到 RsType：./scripts/switch-desktop.sh enable
```

## deb 打包与安装（推荐发行/交付方式）

`scripts/package-deb.sh` 生成系统级 `.deb`（`dist/rstype_<version>_<arch>.deb`，Architecture 自动取本机架构；
x86_64（amd64）或 arm64 包在其他机器原生构建：机器经常更换时用
`./scripts/package-deb-remote.sh <user@host>`（或固定架构的 `package-deb-amd64-remote.sh` /
`package-deb-arm64-remote.sh`，按目标机 `uname -m` 自动识别）一键完成“本机准备依赖 → 远端完整构建 → 取回对应架构包并更新
`update-<arch>.json`/`SHA256SUMS`”，详见 [`docs/跨架构打包与远程构建.md`](docs/跨架构打包与远程构建.md)）。
安装包**自包含**：包含 RsType 插件、设置窗口、`rstype-config`/`rstype-cli`、
浅/暗主题、完整词库，以及应用了 `patches/` 补丁的 fcitx5 5.1.12 运行时（`libFcitx5Core`、classicui、
notificationitem、dbusfrontend 与必需 addon/数据），适配 Kylin V10 这类只有 fcitx4、apt 没有可用 fcitx5 的系统。

```bash
# 前置：按上面“开发环境”步骤构建好带补丁的 fcitx5 5.1.12 到 ~/.local（提供开发文件）与词库
./scripts/package-deb.sh
sudo dpkg -i dist/rstype_0.1.0_amd64.deb
# 或：sudo apt install ./dist/rstype_0.1.0_amd64.deb

# 当前会话立即生效（以桌面用户执行；或注销重新登录）
/usr/libexec/rstype/rstype-session-start
# 打开设置 / 自检 / 快捷键速查
rstype-settings
rstype-config doctor
rstype-config shortcuts
```

安装布局：`/usr/bin/{fcitx5,fcitx5-remote,rstype-settings,rstype-config,rstype-cli,fcitx5-config-qt 兼容入口}`、
`/usr/lib/<multiarch>/fcitx5/librstype.so`、`/usr/lib/<multiarch>/libFcitx5*.so.*`、
`/usr/share/fcitx5/{addon,inputmethod,themes}`、`/usr/share/rstype/lexicon.bin*`、
`/usr/share/applications/rstype-settings.desktop`、`/usr/share/icons/hicolor/scalable/apps/rstype.svg`。

系统默认配置（conffiles，升级保留本地修改）：
- `/etc/xdg/fcitx5/profile`：默认组只含 `rstype`（新用户直接打中文；已有个人 profile 时由
  `rstype-config setup` / 首次启动自动补齐，不会删除已有输入法）；
- `/etc/xdg/fcitx5/conf/classicui.conf`：`Theme=rstype`、`DarkTheme=rstype-dark`、`UseDarkTheme=True`（跟随系统）；
- `/etc/xdg/autostart/rstype-fcitx5.desktop`：登录后运行 `/usr/libexec/rstype/rstype-session-start`，
  停止 fcitx4 并以内置 fcitx5 + RsType 接管桌面输入法（`RSTYPE_KEEP_FCITX4=1` 可保留 fcitx4 进程）。

维护脚本：`postinst` 刷新 ldconfig / desktop / icon 缓存并打印立即启用说明；`prerm` 不强制结束正在使用的
fcitx5（避免丢失未上屏输入）；`postrm` 清理缓存并说明用户数据保留策略。**升级/卸载不会覆盖**
`~/.config/fcitx5`、`~/.local/share/rstype`（配置、常用语、用户词频、剪贴板历史）。卸载后注销重新登录，
系统原有 fcitx4 自启动会恢复。

> 注意：因候选网格/提示框等改动修改了 fcitx5 的 `CandidateList` ABI，`librstype.so` 必须与包内附带的
> 补丁版 `libFcitx5Core` / `libclassicui` 搭配使用；因此 deb 声明与系统 `fcitx5` 等包冲突并内置运行时，
> 不要与发行版 fcitx5 混装。也可用 `scripts/install-dev.sh` 继续用户级（`~/.local`）开发安装。

## GitHub 仓库与发布

远程仓库 <https://github.com/ytywxw/RsType>：`develop` 存放全部开发提交，`main` 只在发版时合并并打 `v<version>` 标签；
`.deb` 与 `update-<arch>.json` 上传到 GitHub Releases，由 `scripts/release.sh` 自动完成（需 `GITHUB_TOKEN` 或 git 凭据）。

参与贡献见 [`CONTRIBUTING.md`](CONTRIBUTING.md)，版本记录见 [`CHANGELOG.md`](CHANGELOG.md)，详细步骤见 [`docs/GitHub协作与发布流程.md`](docs/GitHub协作与发布流程.md)。CI（`.github/workflows/ci.yml`）在推送与 PR 时运行 Rust 单元测试、脚本语法检查与设置窗口语法检查。

## 调试与评测

```bash
# 试打：打印预编辑与 60 个候选（含类型 S 整句 / W 词 / C 单字 / P 常用语）
./target/release/rstype-cli --lexicon data/lexicon.bin type "xiangquzijieshangban"

# 回归用例
./target/release/rstype-cli --lexicon data/lexicon.bin demo

# 性能
./target/release/rstype-cli --lexicon data/lexicon.bin bench 20
# 预生成联想 top_words 旁路缓存（lexicon.bin.topwords；install-dev.sh 会自动生成/复制）
./target/release/rstype-cli --lexicon data/lexicon.bin top-words

# 环境自检（检查 fcitx5 版本、插件、词库内存映射、浅/暗主题与主题模式、profile、X11/Wayland 会话与 XWayland）
./target/release/rstype-cli doctor
# 单字候选完整性检查（414 音节 / 8105 字表全部单字是否都能在对应音节候选中找到）
./target/release/rstype-cli check-chars
# 或安装后的完整工具：
~/.local/bin/rstype-config doctor
~/.local/bin/rstype-config setup       # 加入 fcitx5 输入法列表为默认并重启
~/.local/bin/rstype-config logs        # 导出诊断日志（不含输入内容）
~/.local/bin/rstype-config reload      # 重载 rstype/classicui 配置
~/.local/bin/rstype-config theme auto  # 按 ThemeMode/跟随系统写入 classicui 主题配置并重载
~/.local/bin/rstype-config shortcuts   # 终端查看快捷键速查
~/.local/bin/rstype-config check-update # 检查更新（默认开启；使用内置 GitHub Releases 更新源；加 --auto 遵守每日一次，--json 输出结果）
~/.local/bin/rstype-config update --install # 下载并校验 SHA256，授权安装更新（.deb）并重启 fcitx5
~/.local/bin/rstype-settings --export-config backup.json   # 命令行导出/导入配置备份
~/.local/bin/rstype-settings --import-config backup.json

# 全部单测
cargo test --workspace
```

## 目录结构

```
crates/
  rstype-core/       引擎核心（无 fcitx / GUI 依赖）：syllable, lexicon, options, user, engine, paths, punct（标点/配对）, clipboard（历史编解码）, stats（统计内核）
  rstype-dict/       词库构建：rime-ice YAML → lexicon.bin
  rstype-config/     rstype.conf INI 读写（`ime.rs` 为 fcitx5 平台适配层：reload/theme/status/profile）+ doctor 自检 + rstype-config 工具（setup/ime/logs/open/check-update）
  rstype-ffi/        C ABI（staticlib + cdylib）：引擎/标点动作/剪贴板同步/统计/平台辅助
  rstype-cli/        type / demo / bench / doctor
  rstype-clipboardd/ 独立剪贴板服务（X11 文本/PNG/INCR 读写、图片落盘、历史持久化、Unix socket IPC）
  rstype-inputd/     独立输入服务 `org.rstype.Input`（D-Bus SetMode/Mode/Version + addon 适配层 IPC）
  rstype-platform-x11/ 平台辅助层（dlopen libX11/libXtst：XTest 方向键注入、UKUI 开始菜单查找与点击）
  rstype-stats/      打字统计独立存储（按天 JSON、保留期清理、清空）
addon/           fcitx5 C++ 薄适配层、rstype.h、注册配置、图标
themes/          配色中心 palette.json + 候选窗主题：rstype（浅色）/ rstype-dark（暗色）及 1x 版本
settings/        PyQt5 设置窗口（rstype-settings）
scripts/         构建/打包/发布脚本（build-fcitx5-dev.sh、install-dev.sh、package-deb.sh、package-deb-remote.sh（amd64/arm64 包装入口）、release.sh、make-update-manifest.sh 等）与测试/门禁脚本（e2e-dbus-test.sh、phase-r-gate.sh、addon-audit.sh 等）
tools/           评测集（tools/eval/cases.tsv）与 e2e 客户端（tools/e2e/dbus_client.c）
packaging/deb/   deb 维护脚本与默认配置（postinst/prerm/postrm、profile、classicui.conf、自启动、copyright）
patches/         fcitx5 5.1.12 补丁（classicui-grid / classicui-menu-grab / frontend-commit-flush / notificationitem-menu-update / classicui-dpi-dark / tray-menu-clean 等）
data/            词库快照输出目录（*.bin 不入库）
docs/            工程文档（快捷键、自动更新方案、PhaseR 门禁、平台/插件契约、GitHub 发布流程）与界面截图
```

## 开发约束：新增业务不进 addon

Phase R（最小化 fcitx5）之后，`addon/` 只做 fcitx5 C++ 薄适配与桥接：

- **新增功能/业务判定一律写在 Rust 侧**：引擎与输入逻辑进 `crates/rstype-core`，C ABI 进 `crates/rstype-ffi`，独立后台能力做成服务 crate（参考 `rstype-clipboardd` / `rstype-inputd`），平台相关实现进 `crates/rstype-platform-x11` 一类平台 crate；配置默认值/校验/导入导出统一在 `crates/rstype-config`。
- `addon/rstype.cpp` 允许保留：fcitx5 事件/生命周期/面板/候选列表/状态栏动作、`KeySym`→平台无关码的薄翻译（`punctCode`/`statsKeyCode`）、执行引擎动作（`commitString`/预编辑/候选/auxDown）、平台层与服务的薄 IPC 调用、显示截断/图片标签等呈现辅助、`isUkuiMenuProgram` 程序名策略。
- 不允许回流：X11/XTest/Xlib/`dlopen` 直接调用、UKUI 窗口查找/点击实现、剪贴板 X11/落盘实现、标点/配对/全角业务分支、更新检查、INI/配置解析或直接拼 fcitx5 配置路径。
- 约束：`rstype.cpp` 行数预算 ≤ 1600、`rstype.h` ≤ 160；禁止 X11/XTest/Xlib/`dlopen`、UKUI 窗口/点击、剪贴板 X11/落盘、标点/配对/全角业务、更新检查、配置解析回流（审计脚本见 `scripts/addon-audit.sh`）。
- 不兼容 ABI 变更需递增 `ABI_VERSION` 并同步 `addon/rstype.h`。

## 配置

配置文件：`~/.config/rstype/rstype.conf`（`$XDG_CONFIG_HOME/rstype/rstype.conf`；旧 `~/.config/fcitx5/conf/rstype.conf` 首次读取时只读复制迁移，旧文件保留；字段定义见 `crates/rstype-core/src/options.rs` 与 `crates/rstype-config/src/lib.rs`，`rstype-cli doctor` 可查看路径）。
常用语：`~/.local/share/rstype/phrases.tsv`（`编码<TAB>词[<TAB>权重]`，支持 `\n` 换行、简拼匹配）。
用户词库：`~/.local/share/rstype/user.tsv`（自动生成，30 天半衰期衰减；第 4 列为拼音，第 5 列 `pN` 表示待确认新词）。

当前生效的配置项：`ShiftToggle`（Both/Left/Right/Off）、`PunctuationStyle`（Fullwidth/Halfwidth）、`ThemeMode`（外观页）、`CheckUpdate`（有新版本时自动更新，默认 `True`；更新源内置 GitHub Releases，无需配置）、`TypoCorrection`（错键还原，默认 `True`）、`Fuzzy` + 16 组 `Fuzzy*`（模糊音默认开启：平翘舌 3 组 + 前后鼻音 5 组开，其余关）、`DateTime`/`Calculator`/`Toolbar`/`EmojiSuggest`/`Associate`（联想）/`ShowStatusBar`（状态栏动作）/`ClipboardHistory`（剪贴板历史，默认 `True`）、`ClipboardRetentionDays`（剪贴板保留天数，默认 7，1–90）、`StatsEnabled`（打字统计，默认 `False`；只按天聚合计数、不含内容）、`StatsRetentionDays`（统计保留天数，默认 90，1–365）。
未识别的键与历史废弃键（如 `PageSize`、`CandidateLayout`、`OfflineMode`、`ToggleKey`）写回时原样保留但不再生效，设置窗口「恢复默认设置」会自动清理；自检 `rstype-config doctor` 也会提示已废弃键。用户词库/配置文件均采用「写临时文件 → fsync → 原子 rename」保存，避免异常退出/断电损坏。

## 许可

代码：MIT（见 `LICENSE`）或 Apache-2.0（见 `LICENSE-APACHE`）；词库数据与内置 fcitx5 运行时等第三方许可见 `THIRD_PARTY_NOTICES.md`（词库快照源雾凇拼音 rime-ice，GPL-3.0）。
