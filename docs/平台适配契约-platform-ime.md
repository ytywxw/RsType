# RsType 平台适配契约（`platform/ime`）— Phase R RF-07

> 状态：Phase R 草案（随 RF-01~RF-08 落地，ABI v8）；后续 v0.2+ 只增不改已冻结部分。
> 关联：`docs/PhaseR-回归基线与门禁.md`、`docs/插件能力接口与宿主契约-v0.md`。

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
| 引擎层（C ABI） | `crates/rstype-ffi`（`addon/rstype.h`） | `rstype_*` 函数：按键/动作、状态、文本/候选/提示、剪贴板同步、统计、开发者模式上下文（`rstype_set_context_info`）、平台辅助 |
| 输入服务层 | `rstype-inputd`（D-Bus `org.rstype.Input` + Unix socket） | 模式查询/下发（`SetMode`/`Mode`/`Version`），经 IPC 驱动 addon 适配层 |
| 剪贴板服务层 | `rstype-clipboardd`（Unix socket） | X11 文本/PNG/INCR 读写、图片落盘、历史持久化、写回与粘贴；无 X11/XWayland 时读/写报 X11 错误、历史列表接口仍可用（Wayland 剪贴板协议留待 v0.8） |
| 平台适配层 | `crates/rstype-platform-x11` | XTest 方向键注入、UKUI 开始菜单窗口查找与搜索框点击；仅使用 `DISPLAY` 指定的显示，无 `DISPLAY` 不回退 `:0`（纯 Wayland 无 XWayland 时返回不可用并降级） |

所有 FFI 约定：返回 `const char*` 的字符串由引擎内部缓存，生命周期到下一次调用；返回动作码
`0=未处理 / 1=已更新 / 2=上屏（随后用 rstype_commit_text 取文本）`；空指针返回安全默认值；
panic 在边界捕获；`ABI_VERSION = 8`（不兼容变更递增，`rstype_abi_version()` 可查询）。

## 2. 按键事件契约（适配层 → 引擎）

适配层收到 fcitx5 `KeyEvent` 后按固定顺序判断并转发（业务判定在 Rust）：

1. **释放事件**（`isRelease()`）直接返回（短按 Shift 例外：按下 ≤400ms、未被其它键复用且松手时切中/英；长按后松手不切换）。
2. **统计计数**（RF-07）：每个非释放按键调用一次
   `rstype_stats_note_key(engine, code)`，`code` 为可见 ASCII 物理键（核心按物理键位归并：
   大写字母归小写、Shift 组合符号归底键，如 `!`→`1`、`?`→`/`、`"`→`'`、`:`→`;`）或固定功能键码
   （`RSTYPE_STAT_KEY_ENTER/BACKSPACE/DELETE/TAB/ESC/LEFT/RIGHT/UP/DOWN/SHIFT/CAPSLOCK/CTRL/WIN/ALT/MENU`；左右修饰键合并，旧版 `SHIFT_L`/`SHIFT_R` 仅用于兼容旧统计记录）；
   映射由适配层 `statsKeyCode(KeySym)` 完成，核心不认识 fcitx5/KeySym。
3. **修饰键**：`ctrl/alt/super/shift` 由 fcitx5 `KeyStates` 提供；单按 Shift 切中/英由
   `rstype_shift_toggle(engine)` 决定是否生效（仅 `Off`/3 关闭；旧值 1/2 兼容视为开启，适配层不再区分左右 Shift，左右 Shift 均可切换），仅按下时长
   ≤400ms 的短按生效（长按后松手不切换）。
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
   `rstype_goto_page` / `rstype_turn_page` / `rstype_arrow_move`（横向方向键，含 R-21 光标模式）/
   `rstype_move_cursor`（纵向）/ `rstype_grid_move`；候选选择 `rstype_select` / `rstype_select_global`。
   - **大写字母（Shift / CapsLock）**：英文模式下直出大小写字母；**全拼中文状态**下适配层把大写字符经
     `rstype_process_char(engine, 'A'..'Z')` 送入核心（不再直接上屏），核心在 `input` 中保留大小写并生成
     含原样字面词的中文/英文候选（如 `RsType` 首项为 `RsType`），预编辑原样显示、不按音节插分隔符，
     空格/数字选词、回车原样上屏并保留大小写；开头连续大写英文前缀 + 其余小写拼音还会在字面候选后
     生成混合候选（如 `Upan` 含 `U盘`、`Cyuyan` 含 `C语言`）；双拼/五笔下 `V`/`U` 仍走 `rstype_upper_v_mode` 分支，
     其余大写保持原直出行为。
   - **R-18 自动空格**（v0.2 WP-02，`AutoSpaceCJKAlpha` / `AutoSpaceCJKDigit`，默认关）：
     引擎提交（`rstype_commit_text`）已按开关插入边界空格；适配层直出 ASCII 字母/全角字符前调用
     `rstype_text_prefix(engine, code)` 取前缀（`" "` 或 `""`）并提交；未组合数字键放行前也调用同接口，
     有前缀时先 `commitString(" ")` 再放行数字。文字/数字归一化与判定全在 `rstype-core::autospace`，
     默认关时恒为空串，不改变原有直出与数字输入。
   - **R-20 分号/引号选词**（v0.2 WP-02，`SemicolonSelect`，默认关）：组合中 `;` 由适配层调用
     `rstype_shortcut_action(engine, 0)`（0=`;` 选当前页第 2 候选，1=`'` 选第 3 候选；`'` 仍经
     `rstype_process_char('\'')` 由 core 决定是否选词）；返回未处理（开关关/候选不足/v 模式）时
     沿用原行为（`;` 先上屏当前候选再输出分号，`'` 作隔音符）。
   - **R-22 分音节显示**（v0.2 WP-03，`PreSegment` 默认开、`SyllableSeparator` = `Apostrophe`|`Space`）：
     预编辑显示文本全部由 core `rstype_preedit(engine)` 生成（按音节/候选切分加分隔符，简拼与半成品
     也分；上屏文本不含分隔符）；适配层每次更新预编辑后调用 `rstype_preedit_cursor(engine)` 取
     预编辑内光标字节偏移并 `Text::setCursor`（内联预编辑同步光标位置）。关闭 `PreSegment` 时
     `rstype_preedit` 返回原始输入（含用户隔音符）。
   - **R-21 光标移动模式**（v0.2 WP-03，`CursorMoveMode` 默认关）：适配层 Left/Right 统一调用
     `rstype_arrow_move(engine, dx)`（-1 左 / +1 右）：开启且组合未完成时移动输入光标（后续字母插在
     光标处、退格删光标前字符），关闭或未组合时退回原行为（候选/网格导航）；翻页固定由 PgUp/PgDn
     （`rstype_turn_page`）承担，不依赖方向键。适配层不判断开关，也不自行维护输入光标。
   - **R-12 繁体输出**（v0.2 WP-04，`TraditionalOutput` 默认关）：由 core 输出层统一转换，
     `rstype_candidate_text` 与 `rstype_commit_text` 对同一词返回一致的繁体文本；内部词库/用户学习/
     常用语仍按简体保存。适配层与 FFI 接口不变（ABI 仍为 7）；映射表 `trad.bin` 缺失或损坏时
     自动回退简体输出，不影响全拼与其余功能。
   - **R-83 u 模式**（v0.2 WP-06，`UmodeEnabled` 默认开）：笔画 / 部件拆字的状态与候选全部在 core；
     单打 `u` 进入（`u` 非合法音节，仅输入为空且未关闭开关、字库已加载时），Esc / 退格退出；
     `h/s/p/n/z/*` 笔画（含 `*` 通配单笔）与部件拼音（`'` 可选分隔）均经 `rstype_process_char`
     送入 core；预编辑（原始输入，含触发字母 `u`）、提示（`rstype_hint_text`）与候选经既有接口读取。
     拆字支持前缀候选：拼出至少 1 个完整部件（或正在输入下一个部件）即列出以这些部件开头的字，
     全部部件拼完的精确匹配排最前、前缀候选按具体度与常用度排序，随输入逐步收敛；无候选时保持简短提示
     （单打 `u` 为两行用法提示，部件/笔画未完成时为继续输入引导），候选条不消失；回车/空格在无候选或回车时原样上屏当前输入（单打 `u` 输出字母 `u`，
     `usb` 可整串输出），有候选时空格仍选首选。英文回退与 `v` 模式一致：`u` 开头英文整词（长度 ≥ 4 且
     命中文件/内置英文词，如 `user`、`update`、`unix`）直接进入常规英文候选；拆字无命中且为英文整词或
     前缀（如 `usb`、`upd`）走常规英文补全；未知字母串（如 `uqqq`）生成原样字母候选；仅当仍可能是
     部件前缀（如 `ur`）时保留「继续输入部件拼音」引导。适配层不判断 u 模式、不维护状态，仅在组合中把
     `*` 键（`FcitxKey_asterisk`）转发为 `rstype_process_char('*')`（2 行薄适配）；ABI 仍为 8
     （v0.2 末轮保持 8）。字库 `glyph.bin` 缺失或损坏、或 `UmodeEnabled=False` 时自动禁用 u 模式并
     保持原全拼行为。
   - **半成品拼音前缀与英文自造词**（v0.2 审核修正，ABI 仍为 8）：首音节不完整拼音若为某个合法
     音节的真前缀（如 `con` → `cong`、`zho` → `zhong/zhou`）也按半成品前缀匹配给出中文候选，
     不再只剩原样字母；完整音节（如 `ni`）行为不变。全拼模式中文状态下回车原样上屏的未知英文词
     （如 `gerrit`，非合法拼音且词库未收录）按两次确认写入用户词库（`user.tsv` 无拼音条目），
     之后输入该词或前缀时作为英文候选推荐（纯拼音串与方案按键串不记录）；仅发生在 core，
     适配层无改动。
   - **R-32 输入方案（双拼映射）**（v0.2 WP-07，`Scheme` 默认 `full`，内置自然码/小鹤/微软/搜狗/
     智能ABC/紫光/拼音加加 7 套，键位数据 `<id>.scheme`）：映射解析、校验（magic `RSSP`、格式版本、
     类型、长度、CRC32、414 音节覆盖）与按键→全拼转换全部在 core；方案数据按
     `RSTYPE_SCHEMES`（目录，独占）→ data_dir/schemes → `/usr/share/rstype/schemes` →
     用户数据目录 → `/usr/local/share/rstype/schemes` 查找，缺失/损坏/id 不一致时打印原因并
     **回退全拼**（引擎 `scheme_id()` 为 `full`）；设置窗口对应项置灰。双拼下 `rstype_preedit`
     显示转换后的全拼（按音节分隔，关闭 `PreSegment` 时不分隔），候选与上屏仍为中文；
     `v` 为声母键（进入组合），未组合且中文模式下大写 `V` 经 `rstype_process_char('V')` 触发
     v 工具栏/计算器（进入后 `rstype_preedit` 先返回 `v`，计算表达式为 `v1+2` 形式）；
     **双拼/五笔下 `u` 也仍是方案键，D-02 约定输入为空时按 `Shift+U`（大写 `U`）进入 u 模式**
     （`rstype_process_char('U')`：`UmodeEnabled` 开且字库已加载时进入，否则返回未处理由适配层
     回退直出大写 `U`；全拼下大写 `U` 同其它大写字母进入候选条并保留大小写字面候选）。适配层复用 `rstype_upper_v_mode(engine)`（方案已
     加载时为 1）：未组合中文模式大写 `V`/`U` 转发 `'V'`/`'U'`，返回未处理时回退原大写直出；
     组合中 `;` 先经 `rstype_process_char(';')`（作为韵母键，如微软/搜狗/紫光的
     `ing`），返回未处理再调用 `rstype_shortcut_action(0)` 与原标点回退；不解析配置、无方案分支。
     各方案使用独立的用户词频文件 `user-<id>.tsv`（全拼仍为 `user.tsv`），符合 R-32/Q17。
     新增导出 `rstype_upper_v_mode`，ABI 7→8。
   - **R-31 内置五笔 86 / 98**（v0.2 WP-08，`Scheme=wubi86` / `wubi98`，码表数据 `wubi86.scheme` / `wubi98.scheme`，同属码表型、与双拼共用
     `RSSP` 容器、类型 2=码表型，payload 为紧凑二进制：id/名称/数据版本/条目（编码权重降序））：
     码表解析、校验（容器头 magic/版本/类型/长度/CRC32 + 结构自检）、候选查询（权重降序）、
     首选全码反查与余码计算全部在 core；数据查找顺序与回退同上，缺失/损坏/ id 不一致时打印原因并
     **回退全拼**。核心规则：四码唯一自动上屏（`WubiAutoCommit` 默认开：第 4 键后编码恰有 1 个
     候选时 `rstype_process_char` 直接返回动作码 2 并上屏，关则保留组合）、第五码顶字（已满 4 键
     再按字母：提交当前首候选并以该字母开始新编码，返回动作码 2 且保持新一轮组合）、标点顶字（组合中
     标点由适配层既有路径先 `rstype_space` 上屏当前首选再输出标点）、空码提示（无对应条目时
     `rstype_hint_text` 返回「空码：…」，候选为空，空格只清空不上屏）、余码提示
     （`WubiShowRemaining` 默认开：候选附加注释为余码/反查编码，由 `rstype_candidate_text` 返回
     `候选 余码` 显示串，上屏文本仍取 `rstype_commit_text`/候选原文）、`z` 临时拼音（未组合时输入
     `z` 进入：编辑区显示 `z` + 拼音分节，候选经通用拼音链路产生并在 `rstype_candidate_text` 后附加
     反查五笔编码，上屏后回到五笔；编码中途的 `z` 忽略；小写 `u` 仍为编码键，按 `Shift+U`（大写
     `U`）进入 u 模式，不可用时回退直出大写 `U`）。五笔与 `z` 临时
     拼音均不写入拼音用户词频、不参与自动成词与联想（FFI 不产生 `user.tsv`/`user-wubi86.tsv`/`user-wubi98.tsv` 学习记录）；
     `v` 为编码键（小写 `v` 进入组合），大写 `V` 仍经 `rstype_upper_v_mode`（方案加载即为 1）打开
     v 工具栏/计算器；`Shift+U` 复用同一分支转发 `'U'`。字母/空格/标点/数字/Esc/退格走既有接口；
     ABI 保持 8，无新增导出。
   - **R-84 输入法环境快照与仅用户级一键切换**（v0.2 WP-10；`rstype-config env ...`，不新增 FFI 导出，
     ABI 保持 8）：安装时 postinst 以 `RSTYPE_ENV_IGNORE_SELF_FCITX5=1 rstype-config env baseline
     --out /usr/share/rstype/env-baseline.json` 生成**系统只读基准**（原默认框架 fcitx4 / 系统 fcitx5 /
     ibus / none、启动命令路径、`/etc/xdg/autostart` 中输入法相关项、`GTK_IM_MODULE`/`QT_IM_MODULE`/
     `XMODIFIERS`/`SDL_IM_MODULE`/`INPUT_METHOD`、`/etc/default/im-config` 与
     `/etc/X11/xinit/xinput.d/zh_CN`），只写该基准文件、不改全局自启动；已有基准不覆盖，purge 时清理。
     每个用户首次启用（`rstype-config setup`/`env status`/`env ensure-snapshot`/会话启动器）以基准 +
     当前用户配置（`~/.config/autostart` 输入法项、`~/.xinputrc`、`~/.config/fcitx5/profile` 与
     `classicui.conf`）生成 `~/.config/rstype/env-snapshot.json`（0600，字段封闭：仅框架/自启动项/路径/
     环境变量/im-config 等配置，不含输入内容、候选、应用名或按键序列）；原用户 `~/.xinputrc` 与 fcitx5
     配置备份在 `~/.config/rstype/env-backup/`，切回系统时按快照原样恢复（原输入法配置不被破坏）。
     切换状态按用户保存在 `~/.config/rstype/env-mode`（`rstype` 默认 / `system`）：
     - `rstype-config env status [--json]`：状态/快照/基准/原框架/自启动覆盖/环境文件；
     - `env use-system`：写模式 `system`，在 `~/.config/autostart` 写入带 `X-RsType-Managed=true` +
       `Hidden=true` 的用户级 override 停用 RsType 自启动（原文件先备份并可在切回时恢复），恢复原框架
       自启动项（移除/恢复用户级 override），写 `~/.config/rstype/env-active.sh` 并按快照写/恢复
       `~/.xinputrc`（`GTK_IM_MODULE`/`QT_IM_MODULE`/`XMODIFIERS`/`SDL_IM_MODULE`/`INPUT_METHOD`），
       有图形会话（`DISPLAY`/`WAYLAND_DISPLAY`）时停止 `rstype-clipboardd`/`rstype-inputd`/内置 fcitx5
       并拉起快照记录的框架启动命令（fcitx4=`fcitx-autostart`、系统 fcitx5=`fcitx5 -r -d`、
       ibus=`ibus-daemon -drx`、none 无需拉起）；无图形会话只改自启动/环境配置；
     - `env use-rstype`：写模式 `rstype`，恢复 RsType 自启动并停用原框架自启动（用户级 override），写
       fcitx 环境（`~/.xinputrc`/`env-active.sh`），有图形会话时**不先结束旧框架进程**，改为运行会话启动器
       `rstype-session-start`（预热内置 fcitx5 并通过 D-Bus 名称队列原子交接）并确保
       `rstype-clipboardd`/`rstype-inputd` 运行；无 `rstype-session-start` 时才退化为直接停旧框架；
     - `env toggle`：按当前模式取反（`rstype`→`system`、`system`→`rstype`），供适配层托盘菜单入口调用；
     - `env redetect`：按只读基准 + 当前用户配置重建快照并保留当前模式重新应用；`env baseline` 显式
       生成基准（已有默认拒绝，`--force` 覆盖）；`env stop-services`/`ensure-services` 供启动器调用。
     上述切换只写当前用户目录，不调用 `pkexec`/`sudo`、不改 `/etc`、不影响其他用户。切回 RsType 与安装
     接管通常无需重启已打开的应用；切回系统输入法仍提示重开应用或注销重登（系统框架重启不在本项目控制内）。
     会话启动器 `rstype-session-start` 启动时先读 `env mode`：`system` 则停止内置服务并退出（不接管输入法、
     不启动 fcitx5）；`rstype` 则确保快照/服务并执行接管——预热内置 fcitx5（`fcitx5 -r -d`），若检测到旧
     fcitx4 仍在服务，等新实例可连接后再结束旧进程并等待 `org.fcitx.Fcitx-<display>` 名称所有权转移到新
     实例；随后结束残留 ibus-daemon，并在 30 秒内清理重新冒出的 fcitx4（`RSTYPE_KEEP_FCITX4=1` 可跳过清理）。
     无缝交接依赖 fcitx5 补丁 `patches/fcitx5-5.1.12-fcitx4-handover-queue.patch`：`fcitx4frontend` 请求
     `org.fcitx.Fcitx-<display>` 时带 `Queue` 排队等待旧进程退出，成为该名称 owner 后原地重写
     `$XDG_CONFIG_HOME/fcitx/dbus/<machine-id>-<display>` 地址文件，触发已运行的 fcitx4 客户端协议应用
     （GTK/Qt/Electron 等 `libfcitx-gclient`）重连；析构时仅在名称仍属本实例时才删除地址文件。安装包
     `postinst` 通过 `loginctl` + `runuser` 对活动的本地 X11 会话自动触发一次会话启动器，并把
     `loginctl show-session` 的 `Desktop`/`Type` 映射为 `XDG_CURRENT_DESKTOP`/`DESKTOP_SESSION`/
     `XDG_SESSION_DESKTOP`/`XDG_SESSION_TYPE` 传入会话环境（避免 `fcitx5` 被识别为 Unknown 桌面使 UKUI
     托盘菜单多出「退出」项）。已知边界：切回系统
     输入法时需重开应用/注销；Wayland 会话不在 postinst 自动触发范围内；系统 IBus 框架、已卡死或 XIM 既有
     连接的应用仍需重开。设置窗口「高级 → 输入法环境（仅当前用户）」提供状态显示、单个按当前模式显示
     「切换到系统输入法」/「切换回 RsType」的切换按钮与「重新探测快照」入口，切换前确认、切回 RsType
     完成后提示无需重启，切回系统后提示重开/注销。托盘菜单（状态栏）按功能分组（分隔线由
     `SimpleAction::setSeparator(true)` 注册）：中/英、全半角标点 ｜ 繁体输出 ｜ `rstype-env-toggle`
     动作（`SimpleAction`「切换输入法环境」，受 `ShowStatusBar` 控制；剪贴板与常用语不占托盘项，仍从
     `v` 工具栏打开）：激活时 addon 以 double-fork 异步
     执行 `rstype-config env toggle`（`RSTYPE_CONFIG_BIN` → `/usr/bin/rstype-config` →
     `~/.local/bin/rstype-config` → PATH），不读配置文件、不解析模式、不含环境切换业务，addon 审计
     通过。`rstype-config env baseline` 支持 `RSTYPE_ENV_SYSROOT` 测试钩子（模拟系统树）而不改生产路径。
     首次运行向导以标记文件 `~/.local/share/rstype/first-run-pending` / `first-run-done` 判定：会话启动器
     与用户级安装脚本在尚无用户配置时写 pending，图形会话（`DISPLAY`/`WAYLAND_DISPLAY` 非空）中延迟
     2 秒调用 `rstype-settings --wizard-only` 弹出独立向导；完成后写 done 并删除 pending；设置窗口
     `--wizard` 与 `RSTYPE_SKIP_WIZARD=1` 语义保留（`rstype-config setup` 生成 `rstype.conf` 不再影响判定）。
     - **系统 fcitx5 与用户级插件路径**：会话启动器回退到系统 fcitx5（非内置 `$SELF_DIR/fcitx5`）且
       `FCITX_ADDON_DIRS` 未设置时，把 `~/.local/lib/<multiarch>/fcitx5`（含 `librstype.so`）并入
       `FCITX_ADDON_DIRS` 并保留系统插件目录（fcitx5 设置该变量会替换默认搜索路径）；内置 fcitx5 分支
       不设置该变量。`/usr` 只读（ostree/KARE）环境仅使用用户级目录，不依赖写入 `/usr`。
6. **动作执行**：动作码 `2` 时用 `rstype_commit_text(engine)` 取文本并 `commitString`，同时调用
   `rstype_stats_note_commit(engine, text)` 仅累计字符数；若 `rstype_last_commit_image(engine)`
   非空则不走文本上屏，改通知剪贴板服务写回图片并异步粘贴（见 §5）。
7. **放行**：引擎返回未处理或英文模式下非括号标点返回 0 时，由 fcitx5 按原键放行。

约束：适配层不做切分/解码/候选组织/学习/标点判定；`rstype_core` 内不出现 fcitx 类型或 X11 键码
（`PunctKey`/统计键码均为平台无关抽象）。

## 3. 模式与状态契约

| 状态 | 归属 | 接口/同步方式 |
|---|---|---|
| 中/英模式 | 适配层持有（全局跨应用），对外经 `rstype-inputd` 同步 | `org.rstype.Input.Mode()/SetMode(s)`；IPC 见 §8；切换后 `english_`、状态栏动作 `中/英` 更新，并通过 `MODE\tcn|en` 上报；同时经 `Instance::showCustomInputMethodInformation(ic, "中文"/"英文")` 在输入框附近弹出当前模式提示（托盘图标固定为品牌图标，不随模式切换） |
| 标点全/半角 | 配置默认 `PunctuationStyle` + 适配层状态栏覆盖 | `rstype_punctuation_style(engine)` 返回配置值（0 全角 / 1 半角）；`rstype_set_punctuation_style(engine, style)` 为状态栏覆盖写入 |
| Shift 切换策略 | 配置 `ShiftToggle` | `rstype_shift_toggle(engine)`：`Both`(0) 开启、`Off`(3) 关闭；旧值 `Left`(1)/`Right`(2) 兼容视为开启，适配层不区分左右 Shift |
| 状态栏显示 | 配置 `ShowStatusBar` | `rstype_show_status_bar(engine)`；适配层注册 6 个 `SimpleAction`：`rstype-toggle-language`（中/英）、`rstype-toggle-punct`（全角/半角标点，可勾选）、`rstype-sep-input`（分隔线）、`rstype-toggle-trad`（繁体输出，可勾选，调 `rstype_trad_enabled` / `rstype_toggle_trad` 写回配置并同步本进程其他引擎重载）、`rstype-sep-tools`（分隔线）、`rstype-env-toggle`（仅异步调用 `rstype-config env toggle`）；按顺序随 `ShowStatusBar` 一起添加/移除；并常驻添加到 `dummyInputContext` 状态栏，托盘菜单在当前输入上下文无动作（无焦点/非 RsType/未激活）时回退显示完整动作（补丁 `tray-status-fallback`）。中英文切换时适配层只同步状态栏动作文本（托盘图标固定不随模式变化）。剪贴板/常用语不注册托盘动作，仍由 `v` 工具栏进入 |
| 托盘图标 | 适配层（`InputMethodEngineV2` 子模式覆写 + 只读 GSettings） | `subModeIconImpl` 按 UKUI「窗口外观」（`org.ukui.style` `style-name`，只读、无缓存）选择品牌圆形镂空徽标，不随中英文切换：仅浅色（`ukui-light`，浅色任务栏）返回深底镂空 `rstype-tray-dark`；深浅（`ukui-default`，任务栏为深色）与深色（`ukui-dark`）返回浅底镂空 `rstype-tray-light`；`ukui-auto`（自动）等其余值默认浅底；非 UKUI 回退 `GTK_THEME`（含 dark 用浅底，其余深底）。随包安装于 hicolor `16x16`–`256x256` 的 `apps/`（透明 PNG，避免部分面板 SVG 渲染忽略遮罩显示成实心方块），并附 `scalable/apps` 的无 `mask` `evenodd` 单路径 SVG 作为兼容回退（面板已缓存旧 SVG 路径或缺少 PNG 时仍能正确镂空，不出现蓝方块/空白）；无 `subModeLabelImpl` 与状态文字；不新增 FFI 导出，ABI 仍为 8 |
| 全角字符模式 | 适配层状态（Shift+Space 切换，默认半角） | 仅对直接输出 ASCII 的路径生效，不进入核心业务 |
| v 工具栏/计算器/面板 | 核心引擎 | `rstype_is_v_mode` / `rstype_is_calc_mode` / `rstype_is_clipboard_panel` / `rstype_candidate_pinned` 等；`rstype_open_v_panel(engine, which)`、`rstype_set_expanded(engine, expanded)` |
| 窗口网格/分页 | 核心引擎 | `rstype_page` / `rstype_page_count` / `rstype_page_size` / `rstype_page_start` / `rstype_cursor` / `rstype_grid_span` / `rstype_grid_label_index` / `rstype_grid_row_item` / `rstype_grid_first_row` |
| 配对/合成键状态 | 每引擎独立（每输入上下文一份 `PunctState`） | RSTYPE_ONLY 经 `rstype_punct_*`；失焦清理、引擎重置清理 |

模式下发流程（RF-07）：D-Bus `SetMode("chinese"|"english"|"中文"|"英文")` → `rstype-inputd`
向已连接适配层广播 `SET_MODE\t<cn|en>` → addon 后台线程只写入原子 `pendingMode` →
**主线程**在下一次 `keyEvent` 开头应用并刷新状态栏（不跨线程触碰引擎/UI）；应用后通过
`MODE` 行上报。没有适配层连接时 `SetMode` 返回 `false` 且不改状态。

**切换提示与托盘图标**：单按 Shift、状态栏/托盘菜单 `rstype-toggle-language`、以及 `SetMode`
应用模式时，适配层调用 `Instance::showCustomInputMethodInformation(target, "中文" / "英文")`
在输入框上方临时显示当前模式（约 1 秒，复用 fcitx5 候选窗 AuxUp 提示；仅当目标输入上下文 `hasFocus()`
为真才显示，无输入焦点时不弹）。托盘图标由
`InputMethodEngineV2` 的 `subModeIconImpl` 按 UKUI 窗口外观返回品牌圆形镂空徽标
（`rstype-tray-light` 浅底用于深浅/深色任务栏，`rstype-tray-dark` 深底用于浅色任务栏；`ukui-auto` 等其余值默认浅底），
不随中英文切换，无 `subModeLabelImpl` 状态文字，不依赖候选项文本，也不新增导出。

## 4. 文本、预编辑、候选与 auxDown 契约

- **提交文本**：`rstype_commit_text(engine)`（动作码 2 之后有效）；`rstype_commit_text` 对
  剪贴板/常用语/计算器/普通候选统一。
- **预编辑**：`rstype_preedit(engine)` 返回带音节分隔的拼音串（u 模式返回含 `u` 的原始输入，v 工具栏/计算器返回以 `v` 开头的输入；含大写字母的混写输入返回原样大小写、不加音节分隔）；适配层在 `CapabilityFlag::Preedit` 可用时写入 `ClientPreedit`（下划线 + 光标到尾），否则写入 `Preedit` 行；
  **提示框（auxDown）状态下同样设置预编辑**，保证触发字母 `u`/`v` 始终可见；组合结束必须清空预编辑。
- **候选列表**：`rstype_candidate_count` / `rstype_candidate_text(engine, i)` /
  `rstype_candidate_image(engine, i)`（图片条目） / `rstype_candidate_pinned(engine, i)`（`★` 前缀）；
  候选仅包含引擎当前页，分页由引擎控制；适配层做显示截断（`displayCandidateText`：常规约 20 单位、
  展开网格按跨列数每列约 5 个汉字宽（`GRID_CELL_UNITS=5.0`）与图片标签（`clipboardImageLabel`：`图片 W×H`），不改变上屏文本。
  展开面板为固定 6 列等宽网格（`CandidateList::gridColumns()=6`）：`rstype_grid_span` 返回 1–6 列，
  长候选占多个相邻列、放不下换行，每页最多 6 行；上下行列对齐，不按行均分剩余宽度。
  剪贴板面板（`VPanel::Clipboard`）的长条目按预览宽度估算：`CLIPBOARD_PREVIEW_UNITS=8.0`
  （约 8 个汉字宽，超出以 … 截断；图片候选按「图片 W×H」占 2 列），常规候选条每页约 3 条、
  展开网格每行 3 条；`rstype_grid_span` 与分页都按预览宽度计算，选中仍提交完整剪贴板文本。
  水平候选条右侧不再绘制左右翻页箭头，改为单个向下展开箭头（由主题 `next` 图标旋转 90°，提示按
  `↓` 可展开，点击等同发送 `FcitxKey_Down`）；箭头按内容区尺寸定位并修正点击/悬浮命中区域，避免被右缘裁掉；
  横排宽度按本页全部候选的实际自然宽度自适应（不再按 22 个行高硬截断），极端超宽仅由屏幕宽度兜底；翻页使用 `PgUp`/`PgDn`/滚轮。含大写字母的混写输入首项为
  保留原始大小写的字面候选，大写英文前缀 + 小写拼音在其后给出混合候选（`Upan`→`U盘`）。
- **auxDown 提示**：`rstype_hint_text(engine)`（v 计算器空表达式提示、剪贴板空面板/降级提示、u 模式无候选时的简短用法/继续输入引导）
  非空时走 `panel.setAuxDown`，不显示候选列表但仍显示当前预编辑；提示文本由引擎在 Rust 侧生成。
  u 模式单打 `u` 的提示为两行短句（`u 模式：笔画 h横 s竖 p撇 n点 z折` / `拆字输部件拼音 · 回车输出原字母`），
  输入未完成时仅显示一行继续输入引导，不再横向拉长候选条。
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
  （`RSTYPE_STATS_DIR` 可覆盖），原子写入（`.tmp` + `rename`，热路径不做 fsync），写入时按保留期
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
- **只读汇总与工具**（v0.2 WP-09）：`rstype-stats::StatsStore::summary()/summary_for(today)` 返回
  `StatsSummary { today, today_cpm, tracked_days, total_keys, committed_chars, active_seconds,
  streak_days, recent(≤7 天) }`，JSON 输出字段封闭（`StatsSummary::to_json` 只含计数与日期）；
  连续天数口径：今日有活动从今日向前数，今日尚无活动从昨天起算。`rstype-config stats [summary]
  [--json] | stats clear` 提供只读摘要与文件清空（`clear` 仅删合法日期 JSON）；`rstype-config
  doctor` 检查统计目录可读性与损坏文件并告警。设置窗口「统计」页提供 `StatsEnabled` 开关、
  `StatsRetentionDays`（1–365，默认 90）、今日摘要/最近记录与一键清空；清空时若统计开启，先写
  `StatsEnabled=False` 并重载（addon 落盘并清空内存累计）再删除统计文件、恢复原开关并重载，避免
  内存数据写回。设置页「刷新」按钮先触发一次 `ReloadAddonConfig`（`rstype_engine_reload` 末尾调用
  `rstype_stats_flush()` 将运行中未落盘的统计写盘）再读取磁盘，避免只读到旧数据。设置页「按键热力图」只读汇总每日文件的 `keys` 计数（今日/近 7 天/近 30 天/全部），
  在自绘键盘上按 log 归一化着色并悬停显示次数；核心 `key_label` 按物理键位归并
  （大写字母归小写，Shift 组合符号归底键：`!`→`1`、`?`→`/`、`"`→`'`、`:`→`;`、`+`→`=`、`_`→`-` 等），
  CapsLock 单独以 `capslock` 统计；左右 Shift 合并为 `shift`，左右 Ctrl/Win/Alt 分别合并为 `ctrl`/`win`/`alt`，
  Menu 为 `menu`（热力图左右两格共用同一合计计数）；旧统计文件中的 `shift_l`/`shift_r` 与 Shift 符号标签在
  设置页展示时分别归并到 `shift` 与对应底键；功能键、导航键、小键盘等未单列按键由核心归入 `keys["other"]`
  并显示在热力图「其他」格；不读取输入内容、候选或按键顺序，无新增数据字段。
- **隐私边界**：统计管理器是进程级单例（多输入上下文共享）；addon 只做计数转发与上屏字符数
  上报，不保存文本；密码框无法可靠识别需向用户明示（规划 R-45a）。

## 6.1 开发者模式（devlog）契约（N-06）

- **配置**：`DeveloperMode` 默认 `False`；关闭时不建文件、不采集候选/上下文（引擎热路径只做一次
  bool 判断）。开启需经设置页二次确认（直接写配置同样生效，不弹窗；与既有配置键一致）。
- **记录范围**：只记录**上屏事件**（候选选择、码表自动上屏、回车原样上屏、以词定字），每条一条 JSONL；
  不做常规日志、不记录未上屏按键、剪贴板内容、按键序列或时间间隔。字段封闭：
  `version`、`time`（本地时间 `YYYY-MM-DD HH:MM:SS`）、`app`、`scheme`、`raw_keys`、`pinyin`、
  `commit_text`、`context`（上文末 ≤20 字）、`candidates`（前 10 项 `{text, score}`）、`selected`
  （全局候选序号，回车原样上屏为 `null`）。
- **文件与权限**：`~/.local/share/rstype/devlog.jsonl`（`RSTYPE_DEVLOG` 可覆盖），0600，追加写入、
  每次写完关闭；超过 2 MB 自动轮转到 `devlog.jsonl.1`（只保留一份旧文件）。
- **密码框与降级**：适配层在 `keyEvent` 中调用新增导出
  `rstype_set_context_info(engine, program, password)` 透传应用名与 fcitx5 `CapabilityFlag::Password`；
  关闭开发者模式时该导出立即返回（不复制字符串）；密码框不采集、不写记录；终端 sudo / 自绘密码框
  无法识别，设置页明示。写入失败（权限/磁盘）静默忽略，不影响打字。
- **设置页**：高级页「开发者模式」卡片显示开/关状态、条数与占用，提供导出（合并 `.1` 与当前文件、
  权限 0600）与一键清空（删除当前与 `.1`）。`rstype-config logs` / 诊断导出不含 devlog 路径与内容；
  不上传、不参与同步与插件。
- **v0.3 N-06 实现**（ABI 仍为 8，只增导出）：核心 `rstype_core::devlog`（记录结构/序列化/轮转/清空）
  与 `Engine::set_devlog_enabled` / `set_devlog_context` / `take_devlog_record`；FFI `RsEngine` 在
  `Action::Commit` 后落盘；addon 只增加一行上下文透传调用（行数 1583/1600、`rstype.h` 155/160；2026-12-23 将 `punctCode` 的标点 KeySym→ASCII 白名单合并为单 switch，回收 15 行预算供后续版本桥接）。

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
    写新配置（已有配置/未知键/注释原样保留）；首次会先固化 R-84 用户环境快照（0600）；`rstype-config
    doctor` 自检（配置项摘要：方案/标点/繁体/u 模式/五笔自动上屏与余码/统计，路径、词库、输入方案数据
    8 套、简繁映射、u 模式字库、打字统计、输入法环境模式/快照权限/基准、主题、profile、运行时状态）。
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
    与 `toggle`（大小写不敏感；`toggle` 按当前模式取反：`cn`→`en`，其余→`cn`，无适配层连接时
    不改变状态）；无适配层连接返回 `false` 且不改变状态；非法模式返回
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
- **输入上下文状态识别**：`states_` 按 fcitx5 输入上下文地址索引，每份 `RsTypeState` 记录创建时的
  `ICUUID`；`stateFor` 命中时若 `it->second->uuid != ic->uuid()`（旧上下文的 `InputContextDestroyed`
  延后投递、新上下文复用同一地址），丢弃旧状态并重建引擎，避免沿用旧上文/旧组合状态。
- **析构**：`~RsTypeEngine()` 停止 inputd 客户端（`stop` + `shutdown`）、清空 `states_`
  （触发 `RsTypeState` 释放引擎）、调用 `rstype_stats_flush()`、注销状态栏动作。
- **降级矩阵**：

| 场景 | 行为 |
|---|---|
| 剪贴板服务不可用 | 面板提示「剪贴板历史不可用」；打字/配对不受影响；30 秒节流兜底拉起 |
| 输入服务不可用 | 无 D-Bus 模式下发；本地 Shift/状态栏切换照常；后台重连 |
| X11/XTest 不可用 | 方向键注入退回 `forwardKey`；UKUI 点击跳过；剪贴板 READ/写回明确报 X11 错误（历史列表仍可用） |
| 配置缺失/非法 | 回退默认值并保留未知键；旧配置只读迁移 |
| 统计关闭（默认） | 所有统计 FFI 立即返回，不写任何文件 |
| 开发者模式关闭（默认） | 不建文件、不采集快照；`rstype_set_context_info` 立即返回 |
| 开发者模式写 devlog 失败 | 静默忽略写入错误，不影响打字 |

## 11. 版本与扩展

- C ABI 版本 `ABI_VERSION = 8`（v4→v5 为 RF-02 标点动作协议；v5→v6 为 v0.2 WP-02 新增
  `rstype_text_prefix` / `rstype_shortcut_action`；v6→v7 为 v0.2 WP-03 新增
  `rstype_arrow_move` / `rstype_preedit_cursor`；v7→v8 为 v0.2 WP-07 新增
  `rstype_upper_v_mode`，只增不改旧导出语义）；
  不兼容变更必须递增 ABI 版本并同步 `addon/rstype.h` 与 `docs/PhaseR-回归基线与门禁.md`。
  v0.2 WP-04（繁体输出，`trad.bin`）/ WP-05（字库 `glyph.bin` 数据管线）/ WP-06（u 模式）均未新增导出，ABI 保持 7；
  WP-07 输入方案新增 `rstype_upper_v_mode`，ABI 升至 8；WP-08 五笔 86 / 98 复用上述接口，ABI 保持 8；
  托盘菜单补充 `rstype_trad_enabled` / `rstype_toggle_trad` 两个只增不改的导出，ABI 仍为 8；
  v0.2 审核修正（双拼/五笔 `Shift+U` 复用 `rstype_upper_v_mode`、`con` 前缀、英文回车自造词学习）
  与体验修正（托盘 `subModeIconImpl` 固定浅底圆形镂空图标、中英切换气泡提示、设置窗口入口调整）
  均未新增导出，ABI 仍为 8。
  v0.4 内置助手导出（互译/语音）只增不改，ABI 保持 8；语音键任意键支持新增 `rstype_voice_key_mods`
  （带 Ctrl/Alt/Shift/Super 修饰状态位，旧 `rstype_voice_key` 保留），addon 仅改调用条件与参数（行数不变）。
  v0.4 互译快捷键新增 `rstype_translate_hotkey`（自定义互译键进入/离开「译」模式）与
  `rstype_translate_shift_enabled`（单按 Shift 是否仍用于互译循环），ABI 仍为 8；
  addon 仅增按键拦截条件与调用（`rstype.cpp=1599/1600`、`rstype.h=160/160`）。
  翻译后端可选本地翻译器（`AssistTranslateBackend=Local`）时，互译可用性与后台翻译按配置走本地翻译器，
  未新增导出，ABI 仍为 8。
- 后续**内置官方模块**（语音/翻译/AI 润色）与**独立进程插件**（跨屏键鼠、桌宠等）能力
  （`stats.daily`、`text.mode`、`text.commit`、剪贴板、托盘/通知等）**只经本契约和
  `docs/插件能力接口与宿主契约-v0.md` 定义的两套宿主接口**提供（内置模块接口与插件 API 分开），
  不允许模块/插件直接读剪贴板或引擎内部状态，也不允许向 addon 加业务分支。
- 跨平台（Windows/macOS，1.0 前不做）：替换 `rstype-platform-x11` 与 IPC 层即可复用 core/ffi；
  core 保留零平台依赖，路径/剪贴板/统计存储均有独立 crate 边界。
