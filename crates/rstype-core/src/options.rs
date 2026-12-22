//! 引擎运行时选项（与持久化配置解耦：rstype-config 负责 INI，这里只放引擎关心的部分）。

/// 模糊音分组（与常见拼音输入法一致，共 16 组）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FuzzyOptions {
    pub zh_z: bool,
    pub ch_c: bool,
    pub sh_s: bool,
    pub n_l: bool,
    pub f_h: bool,
    pub r_l: bool,
    pub an_ang: bool,
    pub en_eng: bool,
    pub in_ing: bool,
    pub ian_iang: bool,
    pub uan_uang: bool,
    pub un_ong: bool,
    pub an_ai: bool,
    pub huang_wang: bool,
    pub un_iong: bool,
    pub eng_ong: bool,
}

impl Default for FuzzyOptions {
    fn default() -> Self {
        // 与常见默认配置一致：只开平翘舌与前后鼻音里最常用的几组，其余关闭。
        Self {
            zh_z: true,
            ch_c: true,
            sh_s: true,
            n_l: false,
            f_h: false,
            r_l: false,
            an_ang: true,
            en_eng: true,
            in_ing: true,
            ian_iang: true,
            uan_uang: true,
            un_ong: false,
            an_ai: false,
            huang_wang: false,
            un_iong: false,
            eng_ong: false,
        }
    }
}

/// R-22：预编辑音节分隔符样式（默认 `'`，可选空格）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SyllableSeparator {
    Apostrophe,
    Space,
}

#[derive(Clone, Debug)]
pub struct Options {
    /// 候选总数上限。
    pub max_candidates: usize,
    /// 整句候选最多保留几个。
    pub sentence_limit: usize,
    /// 打分时每页/束搜索宽度（越大越准越慢）。
    pub beam_width: usize,
    /// 是否启用用户词频学习。
    pub user_learning: bool,
    /// 用户词频加成系数：一次选词的加成 ≈ ln(2)*k，足够让选过的词下次排到同音词最前。
    pub user_boost: f64,
    /// 模糊音总开关与分组。
    pub fuzzy_enabled: bool,
    pub fuzzy: FuzzyOptions,
    /// 错键还原。
    pub typo_correction: bool,
    /// 日期/时间/星期快捷词（riqi / shijian / xingqi）。
    pub date_time: bool,
    /// `v` 计算器模式与工具栏。
    pub calculator: bool,
    pub toolbar: bool,
    /// 联想（Tab 进入）。
    pub associate: bool,
    /// 候选中的 emoji 推荐。
    pub emoji_suggest: bool,
    /// v 工具栏中的剪贴板历史（仅内存 20 条）。
    pub clipboard_history: bool,
    /// R-18：汉字与 ASCII 字母之间自动补空格（默认关）。
    pub auto_space_cjk_alpha: bool,
    /// R-18：汉字与 ASCII 数字之间自动补空格（默认关）。
    pub auto_space_cjk_digit: bool,
    /// R-20：组合中 `;` 选第 2 候选、`'` 选第 3 候选（默认关）。
    pub semicolon_select: bool,
    /// R-22：预编辑按音节显示分隔符（默认开；关闭后显示原始输入）。
    pub pre_segment: bool,
    /// R-22：音节分隔符样式（默认 `'`）。
    pub syllable_separator: SyllableSeparator,
    /// R-21：方向键在未完成拼音内移动插入光标（默认关）。
    pub cursor_move_mode: bool,
    /// R-12：繁体输出（简→繁转换，默认关；映射表缺失/损坏时回退简体）。
    pub traditional_output: bool,
    /// R-83：u 模式（笔画 / 部件拆字，默认开；glyph.bin 缺失/损坏时自动禁用且不影响全拼）。
    pub umode_enabled: bool,
    /// WP-08：码表型方案（五笔等）四码唯一自动上屏（默认开）。
    pub wubi_auto_commit: bool,
    /// WP-08：码表型方案（五笔等）候选后显示余码（默认开）。
    pub wubi_show_remaining: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            max_candidates: 60,
            sentence_limit: 3,
            beam_width: 12,
            user_learning: true,
            user_boost: 7.0,
            fuzzy_enabled: true,
            fuzzy: FuzzyOptions::default(),
            typo_correction: true,
            date_time: true,
            calculator: true,
            toolbar: true,
            associate: true,
            emoji_suggest: true,
            clipboard_history: true,
            auto_space_cjk_alpha: false,
            auto_space_cjk_digit: false,
            semicolon_select: false,
            pre_segment: true,
            syllable_separator: SyllableSeparator::Apostrophe,
            cursor_move_mode: false,
            traditional_output: false,
            umode_enabled: true,
            wubi_auto_commit: true,
            wubi_show_remaining: true,
        }
    }
}

