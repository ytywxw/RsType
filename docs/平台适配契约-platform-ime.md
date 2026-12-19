# RsType 平台适配契约（`platform/ime`）— Phase R RF-07

> 状态：Phase R 草案（随 RF-01~RF-08 落地，ABI v5）；后续 v0.2+ 只增不改已冻结部分。
> 关联：`docs/RsType-后续版本与插件生态规划.md` §3.0/§13、`docs/PhaseR-回归基线与门禁.md`、
> `docs/插件能力接口与宿主契约-v0.md`。

## 1. 目标与边界

- **fcitx5 只做薄适配层**：`addon/rstype.cpp` 只保留 fcitx5 的 `InputMethodEngine` / `InputPanel` /
  `CandidateList` / `AddonFactory`、按键/输入框事件、生命周期、状态动作，以及调用 Rust 接口的
  薄桥接。**新增业务逻辑一律写进 `crates/rstype-core`、`crates/rstype-ffi`、独立服务或插件**，
  不再向 `addon/` 增加业务分支（RF-08 起 `grep` 门禁约束）。
- **平台无关核心**：`rstype-core` 不依赖 fcitx5、X11、D-Bus、剪贴板、数据库；所有平台能力经本契约
> 定义的 C ABI（`crates/rstype-ffi`）、本地 IPC 服务（`rstype-clipboardd` / `rstype-inputd`）或
> 平台 crate（`rstype-platform-x11`）提供。
- 本契约分四层：

| 层 | 载体 | 说明 |
|---|---|---|
| 引擎层（C ABI） | `crates/rstype-ffi`（`addon/rstype.h`） | `rstype_*` 函数：按键/动作、状态、文本/候选/提示、剪贴板同步、统计、平台辅助 |
| 输入服务层 | `rstype-inputd`（D-Bus `org.rstype.Input` + Unix socket） | 模式查询/下发（`SetMode`/`Mode`/`Version`），经 IPC 驱动 addon 适配层 |
| 剪贴板服务层 | `rstype-clipboardd`（Unix socket） | X11 文本/PNG/INCR 读写、图片落盘、历史持久化、写回与粘贴 |
| 平台适配层 | `crates/rstype-platform-x11` | XTest 方向键注入、UKUI 开始菜单窗口查找与搜索框点击 |

所有 FFI 约定：返回 `const char*` 的字符串由引擎内部缓存，生命周期到下一次调用；返回动作码
`0=未处理 / 1=已更新 / 2=上屏（随后用 rstype_commit_text 取文本）`；空指针返回安全默认值；
panic 在边界捕获；`ABI_VERSION = 5`（不兼容变更递增，`rstype_abi_version()` 可查询）。

## 2. 按键事件契约（适配层 → 引擎）

适配层收到 fcitx5 `KeyEvent` 后按固定顺序判断并转发（业务判定在 Rust）：

1. **释放事件**（`isRelease()`）直接返回（单按 Shift 例外：松开时若未复用则切中/英）。
2. **统计计数**（RF-07）：每个非释放按键调用一次
   `rstype_stats_note_key(engine, code)`，`code` 为可见 ASCII 原样或固定功能键码
   （`RSTYPE_STAT_KEY_ENTER/BACKSPACE/DELETE/TAB/ESC/LEFT/RIGHT/UP/DOWN/SHIFT`）；
   映射由适配层 `statsKeyCode(KeySym)` 完成，核心不认识 fcitx5/KeySym。
3. **修饰键**：`ctrl/alt/super/shift` 由 fcitx5 `KeyStates` 提供；单按 Shift 切中/英由
   `rstype_shift_toggle(engine)`（0 左右 / 1 仅左 / 2 仅右 / 3 关闭）决定是否生效。
4. **标点/配对/引号**（RF-02）：适配层把 `KeySym` 归一成 ASCII 码（`punctCode`），调用
   - `rstype_punct_handle(engine, code, flags, &out)`，`flags` bit0=英文模式、bit1=半角标点；
   - `rstype_punct_quote(engine, double_quote, flags, &out)`；
   - `rstype_punct_note_digit(engine, is_digit)` 在普通字符/空格/删除/移动后同步数字上下文；
   - `rstype_punct_note_move(engine, dir)`（0 左 / 1 右 / 2 其它）同步光标移动与合成键计数；
   - `rstype_punct_clear_pending(engine)`（失焦）、`rstype_punct_reset(engine)`（重置）。
   返回 `RsPunctResult`（最多 4 个动作）：`RSTYPE_PUNCT_COMMIT`（`commitString`）、
   `RSTYPE_PUNCT_LEFT` / `RSTYPE_PUNCT_RIGHT`（调用平台层异步注入方向键，失败退回
   `forwardKey`）。`rstype_fullwidth_char(engine, code)` 负责全角字符转换。
5. **普通输入**：字母/数字经 `rstype_process_char(engine, ch)`；空格/回车/退格/Esc 分别调用
   `rstype_space` / `rstype_enter` / `rstype_backspace` / `rstype_escape`；翻页/移动调用
   `rstype_goto_page` / `rstype_turn_page` / `rstype_move_cursor` / `rstype_grid_move`；
   候选选择 `rstype_select` / `rstype_select_global`。
6. **动作执行**：动作码 `2` 时用 `rstype_commit_text(engine)` 取文本并 `commitString`，同时调用
   `rstype_stats_note_commit(engine, text)` 仅累计字符数；若 `rstype_last_commit_image(engine)`
   非空则不走文本上屏，改通知剪贴板服务写回图片并异步粘贴（见 §5）。
7. **放行**：引擎返回未处理或英文模式下非括号标点返回 0 时，由 fcitx5 按原键放行。

约束：适配层不做切分/解码/候选组织/学习/标点判定；`rstype_core` 内不出现 fcitx 类型或 X11 键码
（`PunctKey`/统计键码均为平台无关抽象）。

## 3. 模式与状态契约

| 状态 | 归属 | 接口/同步方式 |
|---|---|---|
| 中/英模式 | 适配层持有（全局跨应用），对外经 `rstype-inputd` 同步 | `org.rstype.Input.Mode()/SetMode(s)`；IPC 见 §8；切换后 `english_`、状态栏动作 `中/英` 更新，并通过 `MODE\tcn|en` 上报 |
| 标点全/半角 | 配置默认 `PunctuationStyle` + 适配层状态栏覆盖 | `rstype_punctuation_style(engine)` 返回配置值（0 全角 / 1 半角）；`rstype_set_punctuation_style(engine, style)` 为状态栏覆盖写入 |
| Shift 切换策略 | 配置 `ShiftToggle` | `rstype_shift_toggle(engine)`（0 左右 / 1 左 / 2 右 / 3 关） |
| 状态栏显示 | 配置 `ShowStatusBar` | `rstype_show_status_bar(engine)`；适配层注册 `rstype-toggle-language` / `rstype-toggle-punct` 两个 `SimpleAction` |
| 全角字符模式 | 适配层状态（Shift+Space 切换，默认半角） | 仅对直接输出 ASCII 的路径生效，不进入核心业务 |
| v 工具栏/计算器/面板 | 核心引擎 | `rstype_is_v_mode` / `rstype_is_calc_mode` / `rstype_is_clipboard_panel` / `rstype_candidate_pinned` 等；`rstype_open_v_panel(engine, which)`、`rstype_set_expanded(engine, expanded)` |
| 窗口网格/分页 | 核心引擎 | `rstype_page` / `rstype_page_count` / `rstype_page_size` / `rstype_page_start` / `rstype_cursor` / `rstype_grid_span` / `rstype_grid_label_index` / `rstype_grid_row_item` / `rstype_grid_first_row` |
| 配对/合成键状态 | 每引擎独立（每输入上下文一份 `PunctState`） | RSTYPE_ONLY 经 `rstype_punct_*`；失焦清理、引擎重置清理 |

模式下发流程（RF-07）：D-Bus `SetMode("chinese"|"english"|"中文"|"英文")` → `rstype-inputd`
向已连接适配层广播 `SET_MODE\t<cn|en>` → addon 后台线程只写入原子 `pendingMode` →
**主线程**在下一次 `keyEvent` 开头应用并刷新状态栏（不跨线程触碰引擎/UI）；应用后通过
`MODE` 行上报。没有适配层连接时 `SetMode` 返回 `false` 且不改状态。

## 4. 文本、预编辑、候选与 auxDown 契约

- **提交文本**：`rstype_commit_text(engine)`（动作码 2 之后有效）；`rstype_commit_text` 对
  剪贴板/常用语/计算器/普通候选统一。
- **预编辑**：`rstype_preedit(engine)` 返回带音节分隔的拼音串；适配层在
  `CapabilityFlag::Preedit` 可用时写入 `ClientPreedit`（下划线 + 光标到尾），否则写入
  `Preedit` 行；组合结束必须清空预编辑。
- **候选列表**：`rstype_candidate_count` / `rstype_candidate_text(engine, i)` /
  `rstype_candidate_image(engine, i)`（图片条目） / `rstype_candidate_pinned(engine, i)`（`★` 前缀）；
  候选仅包含引擎当前页，分页由引擎控制；适配层做显示截断（`displayCandidateText`：常规约 20 单位、
  展开网格约 7 单位）与图片标签（`clipboardImageLabel`：`图片 W×H`），不改变上屏文本。
- **auxDown 提示**：`rstype_hint_text(engine)`（v 计算器空表达式提示、剪贴板空面板/降级提示）
  非空时走 `panel.setAuxDown`，此时不显示候选/预编辑；提示文本由引擎在 Rust 侧生成。
- **v 面板数据同步**：打开剪贴板面板时经 `rstype_clipboard_sync_begin/entry/commit` 注入服务端
  历史（不落本地文件），降级标记用 `rstype_set_clipboard_unavailable`（见 §5）。
- **能力标志**：`CapabilityFlag::Preedit` 影响预编辑承载位置；其余 UI 行为由 fcitx5 宿主提供，
  核心不假设具体候选窗实现。

## 5. 剪贴板服务契约（RF-05）

- **进程/路径**：`rstype-clipboardd`（`crates/rstype-clipboardd`），Unix socket 默认
  `~/.cache/rstype/clipboardd.sock`（`RSTYPE_CLIPBOARDD_SOCK` 可覆盖，权限 0600）；
  长度为 u32 大端前缀帧 + UTF-8 文本负载；历史文件 `~/.local/share/rstype/clipboard.tsv`
  （`RSTYPE_CLIPBOARD_HISTORY` 可覆盖，兼容旧格式）；图片目录
  `~/.local/share/rstype/clipboard-images/img-<w>x<h>-<fnv64>.png`。
- **命令**：`PING / STATUS / READ / SYNC / LIST / ADD_TEXT / ADD_IMAGE / DELETE / TOGGLE_PIN /
  CLEAR / COPY_IMAGE / PASTE_IMAGE / SHUTDOWN`；`LIST` 行格式
  `<TEXT|IMAGE>\t<hex key>\t<pinned 0|1>\t<ts>`；`READ` 回复 `ENTRY\tTEXT\t<hex>` /
  `ENTRY\tIMAGE\t<hex path>` / `NONE` / `ERR\t<hex msg>`。
- **适配层调用点**：按 `v`（非组合且开启剪贴板历史）→ `SYNC` 注入引擎；面板 Delete →
  `DELETE\t<hex key>`；Shift+Delete → `CLEAR`；Ctrl+P → `TOGGLE_PIN\t<hex key>`；选中图片
  条目 → `PASTE_IMAGE\t<hex path>`（服务写回剪贴板并异步注入 Ctrl+V）。连接失败 →
  `rstype_set_clipboard_unavailable(engine, 1)` 显示「剪贴板历史不可用」，不影响打字，
  并按 30 秒节流 fork 异步拉起服务（`~/.local/bin/rstype-clipboardd` / `/usr/bin/...`）。
- **历史语义**：50 条上限、置顶保留、按 `ClipboardRetentionDays`（1..=90，默认 7）过期、
  2000 字文本限制、图片同内容去重；`SYNC` 返回完整历史（服务是唯一持久化方，addon 不写
  `clipboard.tsv`）。

## 6. 统计契约（RF-07 / R-45a 内核）

- **默认关闭**：配置 `StatsEnabled=False`（默认）；`StatsRetentionDays=90`（clamp 1..=365）。
- **数据模型**（`rstype_core::stats::StatsDay`，字段封闭）：
  `version`=1、`date`（YYYY-MM-DD）、`total_keys`、`committed_chars`、`active_seconds`、
  `keys`（键标签 → 次数，仅计数不含序列）。键标签为 `a-z`（大写归一）、`0-9`、可见 ASCII 符号、
  `space`、`enter`、`backspace`、`delete`、`tab`、`esc`、`left/right/up/down`、`shift`、`other`。
  **不含**内容、候选、应用名、按键顺序、精确时间戳；解析时未知字段忽略且不回写。
- **存储**（独立 crate `rstype-stats`）：`~/.local/share/rstype/stats/YYYY-MM-DD.json`
  （`RSTYPE_STATS_DIR` 可覆盖），原子写入（`.tmp` + `sync_all` + `rename`），写入时按保留期
  删除过期日；`clear_all` 仅删除合法日期 JSON；损坏或缺失按当日空统计处理。
- **FFI**：
  - `rstype_stats_note_key(engine, code)`：总按键 +1、对应标签 +1；间隔 ≤60s 的连续按键计入
    活跃时长；
  - `rstype_stats_note_commit(engine, text)`：仅取 Unicode 字符数计入 `committed_chars`；
  - `rstype_stats_flush()`：立即落盘（引擎析构时调用）；另有 30 秒自动落盘；
  - `rstype_stats_enabled(engine)` / `rstype_stats_set_enabled(engine, on)`（运行时开关；
    持久化由设置页写回 `StatsEnabled`）；
  - `rstype_stats_clear_all(engine) -> u32`（返回删除文件数）；
  - `rstype_stats_today_json(engine) -> const char*`（今日 JSON，供审计/调试/后续 `stats.daily`）。
- **隐私边界**：统计管理器是进程级单例（多输入上下文共享）；addon 只做计数转发与上屏字符数
  上报，不保存文本；密码框无法可靠识别需向用户明示（规划 R-45a）。

## 7. 配置、Reload、Restart、Profile 与主题契约（RF-03）

- **配置路径**：`~/.config/rstype/rstype.conf`（`$XDG_CONFIG_HOME/rstype/rstype.conf`）；
  旧 `~/.config/fcitx5/conf/rstype.conf` 只在首次读取时**只读复制迁移**，不删旧文件、不改旧文件；
  新路径存在时不再读旧文件（`rstype_config::migrate_legacy_config_if_needed`）。设置窗口保存后
  不再有任何 toast 提示。
- **平台适配层**（`rstype_config::ime` / CLI `rstype-config ime ...`）：
  - `ime reload [addon]`：经 `busctl --user call org.fcitx.Fcitx5 /controller ... ReloadAddonConfig` 重载；
  - `ime theme <auto|light|dark>`：更新 classicui 配置 `UseDarkTheme` 并重载 classicui；
  - `ime status`：查询 fcitx5 是否运行（`running=true|false|unknown`）；
  - `setup`：写 `fcitx5/profile` 加入 `rstype` 输入法（保留其它分组/项）、写 `classicui.conf` 默认主题、
    写新配置；`rstype-config doctor` 自检（配置、路径、主题、profile、运行时状态）。
- **适配层 Reload 契约**：`RsTypeEngine::reloadConfig()`（fcitx5 `ReloadAddonConfig("rstype")`
  调用）对每个输入上下文 `rstype_engine_reload(engine, NULL)` + `rstype_reset(engine)`，并复位
  标点状态栏覆盖与状态栏动作文本；不在 reload 中遍历 `states_` 操作 `statusArea`
  （避免 Electron/已销毁 IC 段错误）。
- **classicui 主题**：主题文件在 `~/.local/share/fcitx5/themes/rstype*`（由 `themes/` 生成/安装，
  配色来自 `themes/palette.json`）；`classicui.conf` 仅通过 `ime theme` 写 `UseDarkTheme` 与
  `Theme=rstype`，适配层不直接拼 fcitx5 配置路径。
- **Backend 重启**：`rstype-config` `ime` 层封装 `busctl` 重载/重启；软件更新后的重启由
  `rstype-update-check`/更新流程经 `ime` 层执行，不依赖 addon 内逻辑（RF-04）。

## 8. 输入服务 IPC 契约（`org.rstype.Input`，RF-07）

- **D-Bus**：会话总线名 `org.rstype.Input`，对象 `/org/rstype/Input`，接口 `org.rstype.Input`：
  - `Version() -> s`：服务版本字符串；
  - `Mode() -> s`：`chinese` / `english` / `unknown`；
  - `SetMode(s mode) -> b`：接受 `chinese`/`en`/`english`/`zh`/`cn`/`中文`/`中`/`英文`/`英`
    （大小写不敏感）；无适配层连接返回 `false` 且不改变状态；非法模式返回
    `org.rstype.Input.Error.InvalidArgs`；
  - `Status() -> s`：`mode=<chinese|english|unknown>;clients=<n>`（诊断/测试用）；
  - `Ping() -> s`：`pong`。
- **适配层 Unix socket**：`~/.cache/rstype/inputd.sock`（`RSTYPE_INPUTD_SOCK` 可覆盖，权限 0600）；
  每行一条 UTF-8 文本：
  - addon → 服务：`HELLO\t<pid>\t<cn|en>`（上线）、`MODE\t<cn|en>`（用户切换上报）、
    `OK\t<cn|en>`（应用确认）、`PING`；
  - 服务 → addon：`OK\t<cn|en>`（HELLO 应答）、`SET_MODE\t<cn|en>`、`PONG`。
- **实现**：`crates/rstype-inputd` 零第三方依赖（运行时 `dlopen("libdbus-1.so.3")`），
  `serve` 启动 socket 监听线程与 libdbus 事件循环；命名被占用时退出并提示（单实例）。
- **降级**：服务未运行或总线不可用 → addon 后台连接线程每分钟/每秒静默重试，不影响打字；
  `SetMode` 不会阻塞输入路径（主线程只消费原子 `pendingMode`）。

## 9. 平台辅助契约（RF-06）

- `rstype_platform_x11_ready() -> u32`：X11 + libXtst 可用性；
- `rstype_platform_schedule_key(keysym, delay_ms) -> u32`：后台单线程 FIFO 延迟注入 XTest 按键
  （等待物理修饰键释放，按下→4ms→抬起→XSync）；失败返回 0，适配层退回 `ic->forwardKey`；
- `rstype_platform_ukui_click_search() -> u32`：查找可见的 `ukui-menu` 窗口并向搜索框中心发送
  合成点击（规避 ukui-menu 3.26.0 未聚焦递归崩溃）；
- UKUI 程序名策略 `isUkuiMenuProgram(ic)`（匹配 `ukui-menu`/`ukui_menu`/`ukuimenu`）留在适配层；
- 无 `DISPLAY`、缺库或调用失败只返回 `false`，不崩溃、不阻塞。

## 10. 线程模型与生命周期

- **主线程（fcitx 事件循环）**：`keyEvent`、候选回调、`reloadConfig`、`syncStatusAction`、
  `applyAction`、`updateUI`、`applyPunctActions`、统计计数入口。引擎、UI 与 `pendingMode` 应用
  都只在主线程执行。
- **后台线程**：
  - `rstype-inputd` 适配层客户端：只做 socket 重连/读取并写原子 `pendingMode`；不触碰引擎/UI；
  - `rstype-platform-x11` 单一注入线程：FIFO 延迟 XTest 按键；
  - `rstype-clipboardd` 进程：X11 剪贴板与历史读写（独立进程，崩溃不影响打字）。
- **析构**：`~RsTypeEngine()` 停止 inputd 客户端（`stop` + `shutdown`）、清空 `states_`
  （触发 `RsTypeState` 释放引擎）、调用 `rstype_stats_flush()`、注销状态栏动作。
- **降级矩阵**：

| 场景 | 行为 |
|---|---|
| 剪贴板服务不可用 | 面板提示「剪贴板历史不可用」；打字/配对不受影响；30 秒节流兜底拉起 |
| 输入服务不可用 | 无 D-Bus 模式下发；本地 Shift/状态栏切换照常；后台重连 |
| X11/XTest 不可用 | 方向键注入退回 `forwardKey`；UKUI 点击跳过 |
| 配置缺失/非法 | 回退默认值并保留未知键；旧配置只读迁移 |
| 统计关闭（默认） | 所有统计 FFI 立即返回，不写任何文件 |

## 11. 版本与扩展

- C ABI 版本 `ABI_VERSION = 5`（v4→v5 为 RF-02 标点动作协议）；新增导出不改变旧导出语义；
  不兼容变更必须递增 ABI 版本并同步 `addon/rstype.h` 与 `docs/PhaseR-回归基线与门禁.md`。
- 后续**内置官方模块**（语音/翻译/AI 润色）与**独立进程插件**（跨屏键鼠、桌宠等）能力
  （`stats.daily`、`text.mode`、`text.commit`、剪贴板、托盘/通知等）**只经本契约和
  `docs/插件能力接口与宿主契约-v0.md` 定义的两套宿主接口**提供（内置模块接口与插件 API 分开），
  不允许模块/插件直接读剪贴板或引擎内部状态，也不允许向 addon 加业务分支。
- 跨平台（Windows/macOS，1.0 前不做）：替换 `rstype-platform-x11` 与 IPC 层即可复用 core/ffi；
  core 保留零平台依赖，路径/剪贴板/统计存储均有独立 crate 边界。
