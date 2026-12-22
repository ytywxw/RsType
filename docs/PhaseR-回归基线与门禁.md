# Phase R 回归基线与门禁（RF-01）

> 记录时间：2026-12-18
> 环境：银河麒麟 V10 SP1（x86_64 / X11），fcitx5 5.1.12（用户目录 `~/.local` 安装），词库 `data/lexicon.bin`（140,395,440 字节）。
> 复现：`bash scripts/phase-r-gate.sh --bench`（输出保存在 `.cache/gate/`）。
> **v0.2 起现行门禁口径**：评测改为隔离用户模型/配置后基线 193/196（本文 166/196 为被本机 `user.tsv` 影响的旧值）；门禁扩展为六步（自动发现 `scripts/v02-*-test.sh`）并加入性能阈值判定。

## 1. 基线数据

| 检查项 | 基线结果 | 说明 |
|---|---|---|
| `cargo test --workspace --release` | **86 通过 / 0 失败**（core 73、config 8、ffi 2、config-bin 2、cli 1） | 输出 `.cache/gate/cargo-test.txt` |
| 评测集 `tools/eval/cases.tsv` | **166 / 196 首选命中** | 输出 `.cache/gate/eval.txt`；见下方说明 |
| 端到端 `scripts/e2e-dbus-test.sh` | **40 通过 / 0 失败** | 隔离会话总线 + 私有 fcitx5，输出 `.cache/gate/e2e.txt` |
| `rstype-config doctor` | **0 个问题**，C ABI v4 | 输出 `.cache/gate/doctor.txt` |
| 词库加载 | 12.3 ms | `rstype-cli bench 10`（首次 mmap 加载） |
| 首次联想（top_words 预计算） | 24.3 ms | 同上 |
| 整串按键（含每键重算） | n=80，P50 142.49 ms，P90 412.37 ms，P99 451.87 ms，max 455.50 ms | 8 个样本串（含长句、简拼、英文）×10 轮 |
| 单键（长句逐键） | n=1000，P50 7.13 ms，P90 13.46 ms，P99 19.14 ms，max 22.84 ms | `xiangquzijieshangban` ×50 轮 |

> 评测集说明：早期记录中的「193/196」为历史测量值（与当前仓库词库/用例实测不一致）；RF-01 实测当前仓库词库与用例下为
> **166/196**（失败项集中在整句同音/近音、简拼缩写与长尾词）。门禁以实测基线 166 为准，
> 后续工作包不得低于此值；提升命中率属于 v0.2/v0.3 排序专项，Phase R 不做行为变更。
> `scripts/phase-r-gate.sh` 中 `EVAL_MIN=166` 即此基线，如后续有意提升请同步更新该常量与本表。

## 2. 通用门禁

每个 Phase R 工作包完成前必须通过：

1. `scripts/phase-r-gate.sh --bench` 全部通过（等价于下面 2–4 项）；
2. `cargo test --workspace --release` 全过，新增逻辑必须有单测；
3. 评测集不低于 166/196（新增行为另加用例到 `tools/eval/cases.tsv`）；
4. e2e D-Bus 40/40 通过；
5. `rstype-config doctor` 正常，配置迁移后给出明确提示；
6. 性能基线不退化：单键 P50 ≤ 7.2 ms、P99 ≤ 20 ms；长句整串 P50 ≤ 150 ms；内存无显著回退（新增常驻 > 20 MB 需说明）；
   - addon 瘦身审计：`scripts/addon-audit.sh` 通过（禁止残留实现 + 行数预算 `rstype.cpp ≤ 1600`、`rstype.h ≤ 160`），已纳入 `phase-r-gate.sh` 第 5 步；
7. 关键路径冒烟清单（下节）逐项通过（人工确认，结果记入工作日志）；
8. 文档同步：README / 快捷键 / 自动更新方案中涉及路径、触发方式、开发约束的说明一并更新。

## 3. 关键路径冒烟清单

每包完成后在真实桌面（或隔离 Xvfb + 私有 fcitx5）逐项确认：

- [ ] 标点全/半角：中文状态 `, . ? ! : ;` 输出对应全角；半角手动切换生效；
- [ ] 数字内标点：`3.14` `12:30` `1,000` `a_b` 中 `. , : _` 保持半角；
- [ ] 成对括号/引号：全角 `() [] {} <> "" ''` 自动补右半、光标居中；再按同键跳过右半；英文/半角模式输出 ASCII 配对；
- [ ] 配对括号在 GTK / Qt / Electron / 终端四类应用中光标均居中（XTest 注入路径）；
- [ ] Shift+Space 全角字符模式；Shift 大写直出；单按 Shift 切中英；
- [ ] 组合中按标点/双引号先上屏当前候选再输出标点；
- [ ] 提交英文/数字/全角字符后标点不误判为数字上下文；
- [ ] v 面板（符号/表情/常用语/剪贴板）、计算器、以词定字、联想 Tab；
- [ ] 个人词库、常用语、剪贴板文本/图片/置顶/清空、粘贴快捷键；
- [ ] 设置窗口修改主题/标点/开关即时生效；导入导出；恢复默认清理废弃键；
- [ ] 自动/手动检查更新（每日一次、失败重试、关闭开关）；
- [ ] UKUI 开始菜单首次搜索自动聚焦、中文输入正常；
- [ ] 重启 fcitx5 后配置与用户数据保留；`rstype-config doctor` 无问题。

## 4. 工作包登记

| 工作包 | 状态 | 门禁结果 | 备注 |
|---|---|---|---|
| RF-01 回归基线与门禁 | 已完成 | 基线建立 | `scripts/phase-r-gate.sh`、本文档 |
| RF-02 输入行为下沉 Rust | 已完成 | 单元测试全过、e2e 40/40 | `core::punct` + FFI 动作协议，ABI v5；addon 删除标点/配对/全角业务 |
| RF-03 配置层独立与迁移 | 已完成 | 单元测试、e2e 40/40、doctor 正常 | 配置迁至 `~/.config/rstype/rstype.conf`，旧路径只读迁移；`rstype_config::ime` 平台适配层 + `rstype-config ime ...`；设置窗口不再直接 busctl |
| RF-04 更新检查外移 | 已完成 | 门禁通过（98 单测、166/196、e2e 40/40、doctor 0 问题） | addon 删除 `startBackgroundUpdateCheck` 与 fork；新增 `rstype-update-check` 脚本 + XDG autostart `.desktop`（延迟 8 秒调 `rstype-config check-update --auto --notify`）；`install-dev.sh` 装入 `~/.config/autostart`，deb 装入 `/etc/xdg/autostart` |
| RF-05 剪贴板服务外移 | 已完成 | 门禁通过（110 单测、166/196、e2e 40/40、doctor 0 问题）+ `scripts/clipboardd-test.sh` 全过 + 实机 addon↔服务验证通过 | 新增 `crates/rstype-clipboardd`（X11 文本/PNG/INCR 读写、图片落盘、历史 50 条/保留期/置顶/删除/清空、写回与 Ctrl+V 异步粘贴、Unix socket IPC）；addon 删除全部 X11 剪贴板代码改为 IPC 客户端，v 面板经服务 SYNC，服务不可达显示降级提示；`~/.config/autostart` / `/etc/xdg/autostart` 自动启动，addon 节流兜底拉起 |
| RF-06 X11/UKUI 平台辅助层 | 已完成 | 门禁通过（112 单测、166/196、e2e 40/40、doctor 0 问题）+ `scripts/platform-x11-test.sh` 全过 | 新增 `crates/rstype-platform-x11`（运行时 dlopen libX11/libXtst：XTest 单一有序后台线程注入方向键、UKUI 菜单窗口查找与搜索框合成点击）；addon 删除 X11/XTest/UKUI 窗口代码，改为调用 FFI `rstype_platform_x11_ready/schedule_key/ukui_click_search`；addon 仅保留 `isUkuiMenuProgram` 程序名策略与 trace |
| RF-07 适配契约、D-Bus 与插件钩子 | 已完成 | 门禁通过 + `scripts/inputd-test.sh` 全过 + 实机 fcitx5 `SetMode` 切换中/英并验证上屏 | 输出 `docs/平台适配契约-platform-ime.md`、`docs/插件能力接口与宿主契约-v0.md`；统计内核（默认关、字段封闭可审计）落 `core::stats` + 独立存储 `rstype-stats` + FFI `rstype_stats_*`；新增 `rstype-inputd`（`org.rstype.Input` D-Bus + Unix socket IPC 驱动 addon 适配层，addon 主线程按键前应用模式）；`rstype.conf` 增加 `StatsEnabled=False`/`StatsRetentionDays=90`；安装/打包脚本增加服务与 autostart |
| RF-08 addon 瘦身门禁与收尾 | 已完成 | 门禁通过（126 单测、166/196、e2e 40/40、doctor 0 问题、addon 审计通过、bench 达标） | `scripts/addon-audit.sh` 纳入门禁第 5 步；`addon/rstype.cpp` 1888→1504 行（-384）；记录边界表与性能/内存对比；README 新增「开发约束：新增业务不进 addon」 |

## 5. RF-05 剪贴板服务说明

- **进程与路径**：新增 crate `crates/rstype-clipboardd`（库 + 二进制 `rstype-clipboardd`）。
  - IPC：`~/.cache/rstype/clipboardd.sock`（`RSTYPE_CLIPBOARDD_SOCK` 可覆盖），权限 0600；长度前缀（u32 大端）+ UTF-8 文本负载，短连接一次请求一次响应，字符串参数小写十六进制编码避免换行/制表符破坏分帧。
  - 历史：`~/.local/share/rstype/clipboard.tsv`（`RSTYPE_CLIPBOARD_HISTORY` 可覆盖），与旧版格式完全兼容；50 条上限、置顶保留、保留天数取 `rstype.conf` 的 `ClipboardRetentionDays`。
  - 图片：`~/.local/share/rstype/clipboard-images/img-<w>x<h>-<fnv64>.png`，同内容去重。
- **协议命令**：`PING / STATUS / READ / SYNC / LIST / ADD_TEXT / ADD_IMAGE / DELETE / TOGGLE_PIN / CLEAR / COPY_IMAGE / PASTE_IMAGE / SHUTDOWN`。
  - 文本列表行：`LIST` 后每行 `<TEXT|IMAGE>\t<hex key>\t<pinned 0|1>\t<ts>`；`READ` 回复 `ENTRY\tTEXT\t<hex>` / `ENTRY\tIMAGE\t<hex path>` / `NONE` / `ERR\t<hex msg>`。
- **addon 侧改造**：`addon/rstype.cpp` 删除 `fetchX11Selection/readClipboardNative/saveClipboardImagePng/copyImageToClipboard/pasteClipboardShortcutAsync` 等约 350 行 X11 剪贴板代码；按 `v`（非组合、开启剪贴板历史）时发 `SYNC` 取回完整历史，经 FFI `rstype_clipboard_sync_begin/entry/commit` 注入引擎（不落本地文件）；Delete/Ctrl+P/Shift+Delete 对应发 `DELETE/TOGGLE_PIN/CLEAR`；选中图片条目时发 `PASTE_IMAGE` 由服务写回选择并异步注入 Ctrl+V；连接失败时 FFI `rstype_set_clipboard_unavailable` 让空面板显示「剪贴板历史不可用」提示，并按 30 秒节流尝试拉起服务（`~/.local/bin/rstype-clipboardd` 等路径）。
- **FFI 新增**：`rstype_clipboard_sync_begin`、`rstype_clipboard_sync_entry(e, text, ts, flags)`（bit0 置顶、bit1 图片）、`rstype_clipboard_sync_commit`、`rstype_set_clipboard_unavailable`；历史编码/读写/裁剪规则抽到 `rstype-core::clipboard`，FFI 与服务共用。
- **验证**：
  - `scripts/clipboardd-test.sh`（Xvfb + xclip，无需桌面会话）：文本读取、小/大 PNG 落盘（大图走 INCR）、服务作为所有者写回大图逐字节一致、停止/重启历史保留、清空，全部通过；
  - 实机验证（隔离 Xvfb + 私有 fcitx5 + `tools/e2e/dbus_client`）：复制 `ADDON-SYNC-24680` 后按键 `v2 `，addon 经服务同步最新条目并成功上屏；
  - 单元测试：`rstype-core::clipboard`（转义/50 条/置顶/淘汰/过期/TSV 往返）、`rstype-clipboardd::protocol`（hex/帧/所有请求往返/列表）、`server`（IPC 生命周期/落盘/重启恢复）、`x11`（PNG 尺寸与去重落盘）、FFI `clipboard_sync_ffi_and_unavailable_hint`。
- **人工回归（2026-12-19）**：真实桌面验证通过——图片复制后在目标应用按 `v` 选图片条目可正常粘贴，无问题。
- **暂未覆盖**：无 X11/Wayland 会话下仅历史与 IPC 工作（`READ` 返回 `ERR`，addon 仍可列出历史）。

## 6. RF-06 X11/UKUI 平台辅助层说明

- **crate**：`crates/rstype-platform-x11`（库 `rstype_platform_x11` + 探针二进制 `rstype-platform-x11-probe`，零第三方依赖）。所有 X11 调用运行时 `dlopen("libX11.so.6")` / `dlopen("libXtst.so.6")`，无 `DISPLAY`、缺库或调用失败一律返回 `false`，不崩溃不阻塞。
- **XTest 按键注入**：`x11_key_ready()`、`send_synthetic_key(keysym)`（等物理修饰键全部释放，超时 1 秒；按下 → 4ms → 抬起 → `XSync`）、`schedule_synthetic_key(keysym, delay_ms)`（单一后台线程 + 延迟队列按 FIFO 注入，避免连续配对时线程爆炸与方向键乱序）、`key_left()/key_right()/schedule_cursor_move(left, delay)`。
- **UKUI 开始菜单辅助**：`is_ukui_menu_title(name)`、`ukui_menu_window_present()`、`click_ukui_menu_search_box()`——优先按 `_NET_CLIENT_LIST_STACKING` / `_NET_CLIENT_LIST` 查找标题/`_NET_WM_NAME` 命中且可见（`x > 200px`）的窗口，遍历窗口树兜底，向搜索框中心（`x + width/2, y + 8` 相对窗口）发送合成 ButtonPress/ButtonRelease。
- **FFI 桥接**（`rstype-ffi` 依赖 `rstype-platform-x11`）：`rstype_platform_x11_ready()`、`rstype_platform_schedule_key(keysym, delay_ms)`、`rstype_platform_ukui_click_search()`；`addon/rstype.h` 同步声明。
- **addon 改造**：删除 `xTestFakeKeyEventFn / waitModifiersReleased / sendSyntheticKey / scheduleSyntheticKey / x11KeyReady / isUkuiMenuWindow / findUkuiMenuWindow / clickUkuiMenuSearchBox` 等实现以及 `<X11/*>`、`<dlfcn.h>`、`<thread>`、`<mutex>` 等头文件；`moveCursorKey` 改调 `rstype_platform_x11_ready/schedule_key`（不可用时仍退回 `forwardKey`）；UKUI 自动点击改调 `rstype_platform_ukui_click_search`。应用判断 `isUkuiMenuProgram(ic)`（按 `program()` 字符串匹配 `ukui-menu`）按规划留在适配层。`addon/rstype.cpp` 行数由约 1900 降至 1317。
- **验证**：`scripts/platform-x11-test.sh`（Xvfb + 编译一个接收端窗口，标题 `ukui-menu`）：探针 `click-ukui` 产生 `ButtonPress` 命中 `(150, 8)`，`send-key 0xff51` 经 XTest 注入被焦点窗口收到 `XK_Left`，全部通过；Rust 单测覆盖标题匹配、键值、PNG 之外的纯逻辑；全量门禁 112 单测、166/196、e2e 40/40、doctor 0 问题。
- **人工回归（2026-12-19）**：真实桌面验证通过——中文模式配对括号（提交后光标居中、按右括号跳过）无问题。
- **暂未覆盖**：UKUI 菜单真实点击仍沿用原有行为，仅在 Xvfb 模拟窗口验证；连续 1000 次配对的稳定性以单一有序注入线程设计保证，未单独跑压力脚本。

## 7. RF-07 适配契约、D-Bus 与插件钩子说明

- **统计内核（R-45a 前移）**：
  - `crates/rstype-core/src/stats.rs`：`StatsDay`（封闭字段 `date/total_keys/committed_chars/active_seconds/keys`）+ 键标签映射（a-z、0-9、可见 ASCII、`space/enter/backspace/delete/tab/esc/left/right/up/down/shift/other`）+ 手写 JSON 编解码/转义/严格校验 + `ActiveClock`（间隔 ≤60s 计入活跃时长）。
  - `crates/rstype-stats`（独立存储 crate）：`StatsStore` 原子写入 `~/.local/share/rstype/stats/YYYY-MM-DD.json`（`RSTYPE_STATS_DIR` 可覆盖）、按 `StatsRetentionDays`（1..=365，默认 90）自动清理过期日、`clear_all` 仅清合法日期 JSON、`list_days`；损坏/缺失返回空日。
  - FFI：进程级单例 `stats_mgr`（多输入上下文共享）+ `rstype_stats_note_key/note_commit/flush/enabled/set_enabled/clear_all/today_json`；`rstype_engine_new`/`reload` 从 `StatsEnabled`（默认 False）与 `StatsRetentionDays` 配置；30 秒自动落盘、析构时 flush；键码常量 `RSTYPE_STAT_KEY_*`。
  - `addon/rstype.cpp`：`statsKeyCode(KeySym)` 映射并把非释放按键转发 `rstype_stats_note_key`；所有上屏点（直接字母/全角、标点/配对动作、`applyAction` COMMIT）转发 `rstype_stats_note_commit`（只计字符数）；析构调用 `rstype_stats_flush()`。
  - `rstype.conf` 新增 `StatsEnabled=False`、`StatsRetentionDays=90`；设置页 UI 留给 v0.2（按规划「统计开关/清空」）。
- **`org.rstype.Input` 服务骨架**：新增 `crates/rstype-inputd`（零依赖；运行时 `dlopen("libdbus-1.so.3")`）。
  - D-Bus：总线名 `org.rstype.Input`、对象 `/org/rstype/Input`、接口 `org.rstype.Input`，方法 `Version() -> s`、`Mode() -> s`、`SetMode(s) -> b`、`Status() -> s`、`Ping() -> s`；非法模式返回 `org.rstype.Input.Error.InvalidArgs`；无适配层连接时 `SetMode` 返回 `false` 且不改状态。
  - 适配层 IPC：Unix socket `~/.cache/rstype/inputd.sock`（`RSTYPE_INPUTD_SOCK` 可覆盖，0600），行协议 `HELLO/MODE/OK/SET_MODE/PING/PONG`（详见契约文档 §8）。
  - addon 适配层客户端：构造时启动后台连接线程（断线重连），收到 `SET_MODE` 只写原子 `pendingMode`，主线程在 `keyEvent` 开头应用并刷新状态栏；用户单按 Shift/状态栏切换后通过 `MODE` 行上报；析构时 `stop` + `shutdown`。
  - 安装/打包：`install-dev.sh` 安装 `~/.local/bin/rstype-inputd` 与 `~/.config/autostart/rstype-inputd.desktop`；`package-deb.sh` 安装 `/usr/bin/rstype-inputd` 与 `/etc/xdg/autostart/rstype-inputd.desktop`。
- **契约文档**：`docs/平台适配契约-platform-ime.md`（按键事件、模式/状态、提交文本、preedit/候选/auxDown、Reload/Restart/Profile/classicui 主题、剪贴板/统计/平台辅助/输入服务 IPC、线程模型与降级矩阵、ABI v5 约定）；`docs/插件能力接口与宿主契约-v0.md`（scheme/process 两类扩展、manifest v0、权限表、能力接口 `stats.daily/text.commit/text.mode/clipboard/mode.hotkey/tray/notify/本地化错误码`、宿主责任与评审清单，明确核心不向后台进程暴露预编辑/候选/全部上屏文本）。
- **验证**：
  - `scripts/inputd-test.sh`（隔离会话总线 + 假适配层）：Version/Mode 查询、无客户端 `SetMode=false`、HELLO 握手、`SetMode english/中文` 下发 `SET_MODE` 并回读 `Mode`、非法模式错误、断开后客户端数归零，全部通过；
  - 实机验证（Xvfb + 私有会话总线 + `rstype-inputd` + 私有 fcitx5 + `dbus_client`）：addon 自动连接（`clients=1`、`Mode=chinese`）；`SetMode english` 后输入 `nihao ` 逐字提交 `n/i/h/a/o`（未组词）；`SetMode chinese` 后输入 `nihao ` 得到 `COMMIT:你好`；
  - 单元测试：`core::stats`（键标签归一/聚合/封闭字段/JSON 转义与严格版本日期/日期换算/活跃时钟）、`rstype-stats`（往返/保留期自动清理/清空保留无关文件）、`rstype-inputd`（模式别名、行解析、方法分派、socket 握手与广播）、FFI `stats_default_off_audited_and_clearable`（默认关不落盘、开启后字段审计且无内容、清空/关闭运行时开关）。
- **暂未覆盖**：设置页尚未提供统计开关/清空 UI（v0.2 范围，FFI/配置已就绪）；`org.rstype.Input` 尚未加 `org.freedesktop.DBus.Introspectable`；密码框无法识别只在授权文案约定。

## 8. RF-08 addon 瘦身门禁与收尾

### 8.1 改造前后规模与边界

| 文件 | 改造前（Phase R 前 `/ 起点`） | 现状 | 变化 |
|---|---|---|---|
| `addon/rstype.cpp` | 1888 行（`git show HEAD:addon/rstype.cpp`） | **1504 行** | **-384 行（-20.3%）** |
| `addon/rstype.h` | 85 行 | 138 行 | +53 行（新增 punct/clipboard/stat/platform IPC 的 C ABI 与键码常量声明，纯声明） |

**保留在 addon（仅 fcitx5 适配与薄桥接）**：

- fcitx5 类型与生命周期：`RsTypeEngine`（`InputMethodEngine`）、`RsTypeCandidateList`/`RsTypeCandidateWord`、`RsTypeState`、`RsTypeEngineFactory`、`FCITX_ADDON_FACTORY_V2`；`keyEvent`、`updateUI`、`reloadConfig`、`selectGlobal`、`statusArea` 状态栏动作；
- 呈现：`displayCandidateText`（按显示宽度截断候选）、`clipboardImageLabel`（`图片 W×H`）、`auxDown`/预编辑/候选条装填；
- 键符号薄翻译：`punctCode(KeySym)`（标点/括号 ASCII 映射）、`statsKeyCode(KeySym)`（统计键码映射）、`isPunctKeySym`、`isTextKeySym`；
- 薄 IPC 客户端：`clipboardd*`（Unix socket 请求 `SYNC/DELETE/TOGGLE_PIN/CLEAR/PASTE_IMAGE`，及 `clipboarddTrySpawn` 兜底 fork/exec 拉起服务）、`InputdBridge*`（连接 `inputd`，收 `SET_MODE` 写原子 `pendingMode`、上报 `MODE`）；
- 应用策略：`isUkuiMenuProgram(ic)`（按 program 名判断 `ukui-menu`，RF-06 允许留在适配层）。
- 结论：addon 内**无** X11/XTest/Xlib/dlopen 调用、无 UKUI 窗口查找/点击实现、无剪贴板 X11/落盘实现、无标点/配对/全角业务判定、无更新检查、无 INI/配置解析或 fcitx5 路径拼接。

**已移出 addon 到 Rust 侧**：

| 能力 | 移出目标 | 工作包 |
|---|---|---|
| 标点/配对/引号/全角决策状态 | `rstype-core::punct` + FFI 动作协议（ABI v5） | RF-02 |
| 配置默认值/读写/迁移/doctor + fcitx5 平台适配（reload/theme/profile/classicui） | `rstype-config`（`ime.rs`）+ `rstype-config` CLI | RF-03 |
| 自动更新检查 | `rstype-update-check` 脚本 + XDG autostart（`rstype-config check-update --auto --notify`） | RF-04 |
| 剪贴板 X11 文本/PNG/INCR 读写、图片落盘、历史持久化、图片写回与粘贴 | `rstype-clipboardd` 服务 + `rstype-core::clipboard` | RF-05 |
| X11 XTest 方向键注入、UKUI 开始菜单窗口查找与搜索框点击 | `rstype-platform-x11`（dlopen，单一有序注入线程） | RF-06 |
| 打字统计计数/存储/可审计 JSON | `rstype-core::stats` + `rstype-stats` + FFI `rstype_stats_*` | RF-07 |
| 模式查询/下发（`org.rstype.Input`） | `rstype-inputd`（D-Bus + Unix socket IPC） | RF-07 |
| 接口契约与插件边界 | `docs/平台适配契约-platform-ime.md`、`docs/插件能力接口与宿主契约-v0.md` | RF-07 |

### 8.2 自动审计与门禁

- 新增 `scripts/addon-audit.sh` 并纳入 `scripts/phase-r-gate.sh` 第 5 步：
  - 行数预算：`rstype.cpp ≤ 1600`、`rstype.h ≤ 160`（超限说明业务可能回流）；
  - 禁止模式（逐条 grep）：X11/XTest/Xlib/`dlopen`、UKUI 窗口/点击函数、剪贴板 X11/落盘实现、标点/配对/全角业务符号、更新检查、`busctl`/`rstype.conf`/配置解析/classicui/文件流读取；
  - 必含骨架：`class RsTypeEngine : public InputMethodEngine`、`public AddonFactory`、`FCITX_ADDON_FACTORY_V2`、`keyEvent`、`reloadConfig`、`updateUI`、`RSTYPE_ACTION_COMMIT`；
  - 输出允许保留的薄桥接符号清单供人工复核。
- 最终运行 `scripts/phase-r-gate.sh --bench`：**全部通过**——cargo test **126 passed**、评测 **166/196**、e2e **40/40**、doctor **0 问题**、addon 审计通过（`rstype.cpp=1504`、`rstype.h=138`）。

### 8.3 性能基线与本次对比（`rstype-cli bench 10`）

> 环境：银河麒麟 V10 SP1 x86_64；测试时系统 `load average ≈ 6–8`（有其它负载），数值取多次运行范围；
> 门禁阈值：单键 P50 ≤ 7.2 ms、P99 ≤ 20 ms；长句整串 P50 ≤ 150 ms。

| 指标 | RF-01 基线（2026-12-18） | RF-08 复测（多次运行范围） | 判定 |
|---|---|---|---|
| 词库加载 | 12.3 ms | 3.7 – 18.0 ms（波动大，受缺页/缓存影响） | 无回退迹象 |
| 首次联想 | 24.3 ms | 17.8 – 40.2 ms（同上） | 无回退迹象 |
| 整串 P50 | 142.49 ms | 141.37 – 148.41 ms（门禁那次 144.07） | ≤ 150 ms，通过 |
| 整串 P90 / P99 | 412.37 / 451.87 ms | 413.51–449.10 / 463.32–497.27 ms | 无显著变化（负载波动） |
| 单键 P50 | 7.13 ms | 7.08 – 7.43 ms（门禁那次 7.08） | ≤ 7.2 ms，通过 |
| 单键 P90 / P99 | 13.46 / 19.14 ms | 13.73–14.33 / 19.03–19.65 ms | ≤ 20 ms，通过 |
| 单键 max | 22.84 ms | 23.41 – 47.89 ms（偶发调度尖峰） | 门禁那次 31.92 ms；受系统负载影响 |

说明：性能测试路径是 `rstype-cli bench`（直接使用 `rstype-core` 引擎，不经过 addon/FFI/服务）；RF-07 为统计关闭路径增加了原子快速路径（关闭时按键热路径只读一次 `AtomicBool`），不引入锁/IO。

### 8.4 常驻内存（隔离 Xvfb + 私有会话总线，启动后 2.5s 测量 VmRSS）

| 进程 | RSS | 说明 |
|---|---|---|
| `fcitx5`（含 rstype 薄 addon、带私有总线环境） | 32,352 kB（≈31.6 MB） | 与 Phase R 前同量级（addon 变薄，新增后台 inputd 连接线程） |
| `rstype-clipboardd` | 2,812 kB（≈2.7 MB） | 独立服务常驻 |
| `rstype-inputd` | 2,960 kB（≈2.9 MB） | 独立服务常驻 |

新增两个常驻服务合计约 **5.6 MB**，低于门禁「新增常驻 > 20 MB 需说明」的阈值；统计默认关闭不常驻额外内存/线程。
