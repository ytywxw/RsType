//! 引擎运行时选项（与持久化配置解耦：rstype-config 负责 INI，这里只放引擎关心的部分）。

/// 候选排列方向。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CandidateLayout {
    Horizontal,
    Vertical,
}

/// 模糊音分组（与 WowType / 常见拼音输入法一致，共 16 组）。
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

#[derive(Clone, Debug)]
pub struct Options {
    /// 每页候选个数（3–9）。
    pub page_size: usize,
    /// 候选排列方向。
    pub candidate_layout: CandidateLayout,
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
    /// v 工具栏中的剪贴板历史（默认关，仅内存 20 条）。
    pub clipboard_history: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            page_size: 7,
            candidate_layout: CandidateLayout::Horizontal,
            max_candidates: 60,
            sentence_limit: 3,
            beam_width: 12,
            user_learning: true,
            user_boost: 7.0,
            fuzzy_enabled: false,
            fuzzy: FuzzyOptions::default(),
            typo_correction: true,
            date_time: true,
            calculator: true,
            toolbar: true,
            associate: false,
            emoji_suggest: true,
            clipboard_history: false,
        }
    }
}

impl Options {
    /// 把每页个数夹到 3–9。
    pub fn clamped_page_size(&self) -> usize {
        self.page_size.clamp(3, 9)
    }
}
