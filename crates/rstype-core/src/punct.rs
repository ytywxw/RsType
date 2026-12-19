//! 中文标点、全角字符与成对括号/引号的纯逻辑。
//!
//! 这里不依赖 fcitx5 / X11：上层（FFI/addon）只负责把平台按键翻译成
//! 与平台无关的 `PunctKey` 或 ASCII 码，然后执行返回的 `PunctAction` 序列
//! （上屏文本、向左/向右注入方向键）。决策与状态都留在本模块，便于单测。

/// 与平台无关的标点键（不引用 X11 KeySym）。值对应 ASCII 字符码。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PunctKey {
    Comma,
    Period,
    Question,
    Exclam,
    Colon,
    Semicolon,
    ParenLeft,
    ParenRight,
    BracketLeft,
    BracketRight,
    BraceLeft,
    BraceRight,
    Less,
    Greater,
    AsciiTilde,
    Grave,
    Underscore,
    Dollar,
    Backslash,
    QuoteDouble,
    QuoteSingle,
}

impl PunctKey {
    /// 由 ASCII 码解析（addon 把 KeySym 归一成 ASCII 后传入）。
    pub fn from_code(code: u32) -> Option<Self> {
        Some(match code {
            0x2c => PunctKey::Comma,
            0x2e => PunctKey::Period,
            0x3f => PunctKey::Question,
            0x21 => PunctKey::Exclam,
            0x3a => PunctKey::Colon,
            0x3b => PunctKey::Semicolon,
            0x28 => PunctKey::ParenLeft,
            0x29 => PunctKey::ParenRight,
            0x5b => PunctKey::BracketLeft,
            0x5d => PunctKey::BracketRight,
            0x7b => PunctKey::BraceLeft,
            0x7d => PunctKey::BraceRight,
            0x3c => PunctKey::Less,
            0x3e => PunctKey::Greater,
            0x7e => PunctKey::AsciiTilde,
            0x60 => PunctKey::Grave,
            0x5f => PunctKey::Underscore,
            0x24 => PunctKey::Dollar,
            0x5c => PunctKey::Backslash,
            0x22 => PunctKey::QuoteDouble,
            0x27 => PunctKey::QuoteSingle,
            _ => return None,
        })
    }

    pub fn code(self) -> u32 {
        match self {
            PunctKey::Comma => 0x2c,
            PunctKey::Period => 0x2e,
            PunctKey::Question => 0x3f,
            PunctKey::Exclam => 0x21,
            PunctKey::Colon => 0x3a,
            PunctKey::Semicolon => 0x3b,
            PunctKey::ParenLeft => 0x28,
            PunctKey::ParenRight => 0x29,
            PunctKey::BracketLeft => 0x5b,
            PunctKey::BracketRight => 0x5d,
            PunctKey::BraceLeft => 0x7b,
            PunctKey::BraceRight => 0x7d,
            PunctKey::Less => 0x3c,
            PunctKey::Greater => 0x3e,
            PunctKey::AsciiTilde => 0x7e,
            PunctKey::Grave => 0x60,
            PunctKey::Underscore => 0x5f,
            PunctKey::Dollar => 0x24,
            PunctKey::Backslash => 0x5c,
            PunctKey::QuoteDouble => 0x22,
            PunctKey::QuoteSingle => 0x27,
        }
    }

    pub fn is_quote(self) -> bool {
        matches!(self, PunctKey::QuoteDouble | PunctKey::QuoteSingle)
    }

    /// 中文（全角）写法；引号由 `handle_quote` 处理。
    pub fn zh(self) -> Option<&'static str> {
        Some(match self {
            PunctKey::Comma => "，",
            PunctKey::Period => "。",
            PunctKey::Question => "？",
            PunctKey::Exclam => "！",
            PunctKey::Colon => "：",
            PunctKey::Semicolon => "；",
            PunctKey::ParenLeft => "（",
            PunctKey::ParenRight => "）",
            PunctKey::BracketLeft => "【",
            PunctKey::BracketRight => "】",
            PunctKey::BraceLeft => "「",
            PunctKey::BraceRight => "」",
            PunctKey::Less => "《",
            PunctKey::Greater => "》",
            PunctKey::AsciiTilde => "～",
            PunctKey::Grave => "·",
            PunctKey::Underscore => "——",
            PunctKey::Dollar => "￥",
            PunctKey::Backslash => "、",
            PunctKey::QuoteDouble | PunctKey::QuoteSingle => return None,
        })
    }

    /// 半角（ASCII）写法。
    pub fn half(self) -> Option<&'static str> {
        Some(match self {
            PunctKey::Comma => ",",
            PunctKey::Period => ".",
            PunctKey::Question => "?",
            PunctKey::Exclam => "!",
            PunctKey::Colon => ":",
            PunctKey::Semicolon => ";",
            PunctKey::ParenLeft => "(",
            PunctKey::ParenRight => ")",
            PunctKey::BracketLeft => "[",
            PunctKey::BracketRight => "]",
            PunctKey::BraceLeft => "{",
            PunctKey::BraceRight => "}",
            PunctKey::Less => "<",
            PunctKey::Greater => ">",
            PunctKey::AsciiTilde => "~",
            PunctKey::Grave => "`",
            PunctKey::Underscore => "_",
            PunctKey::Dollar => "$",
            PunctKey::Backslash => "\\",
            PunctKey::QuoteDouble => "\"",
            PunctKey::QuoteSingle => "'",
        })
    }

    /// 数字写法里需要保持半角的标点（3.14 / 12:30 / 1,000 / a_b）。
    pub fn is_numeric_punct(self) -> bool {
        matches!(
            self,
            PunctKey::Period
                | PunctKey::Comma
                | PunctKey::Colon
                | PunctKey::Semicolon
                | PunctKey::Underscore
        )
    }

    /// 数字内半角标点之后是否仍处于数字上下文。
    pub fn continues_number(self) -> bool {
        matches!(self, PunctKey::Period | PunctKey::Comma | PunctKey::Colon)
    }
}

/// 核心返回给上层的结构化动作。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PunctAction {
    /// 上屏一段文本（调用方执行 `commitString`）。
    Commit(String),
    /// 注入一次左方向键（调用方走平台注入/forwardKey）。
    InjectLeft,
    /// 注入一次右方向键（跳过已自动补全的右半）。
    InjectRight,
}

/// 方向键事件来源：用于区分真实按键与插件自己注入的方向键。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MoveDir {
    Left,
    Right,
    Other,
}

/// 标点/配对状态（每个输入上下文一份）。
#[derive(Clone, Debug, Default)]
pub struct PunctState {
    pending_close: Vec<String>,
    last_was_digit: bool,
    synthetic_left: u32,
    synthetic_right: u32,
}

impl PunctState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn clear_pending(&mut self) {
        self.pending_close.clear();
    }

    pub fn pending_close(&self) -> &[String] {
        &self.pending_close
    }

    pub fn last_was_digit(&self) -> bool {
        self.last_was_digit
    }

    /// 记录最近一次普通键是否为数字（数字内半角标点判定用）。
    pub fn note_digit(&mut self, digit: bool) {
        self.last_was_digit = digit;
    }

    /// 客户端 Reset：只清数字上下文，保留自动配对状态。
    pub fn reset(&mut self) {
        self.last_was_digit = false;
    }

    /// 合并方向键/光标移动/换行/删除等按键对配对状态的影响。
    pub fn note_move(&mut self, dir: MoveDir) {
        match dir {
            MoveDir::Left => {
                if self.synthetic_left > 0 {
                    self.synthetic_left -= 1;
                } else {
                    self.pending_close.clear();
                }
            }
            MoveDir::Right => {
                if self.synthetic_right > 0 {
                    self.synthetic_right -= 1;
                } else {
                    self.pending_close.clear();
                }
            }
            MoveDir::Other => self.pending_close.clear(),
        }
    }

    fn commit_paired(&mut self, open: &str, close: &str) -> Vec<PunctAction> {
        self.pending_close.push(close.to_string());
        self.synthetic_left += 1;
        vec![
            PunctAction::Commit(open.to_string()),
            PunctAction::Commit(close.to_string()),
            PunctAction::InjectLeft,
        ]
    }

    fn try_skip_close(&mut self, close: &str) -> Option<PunctAction> {
        if self.pending_close.last().map(|s| s.as_str()) == Some(close) {
            self.pending_close.pop();
            self.synthetic_right += 1;
            Some(PunctAction::InjectRight)
        } else {
            None
        }
    }

    /// 引号键（`"` / `'`）：自动配对、跳过已补右引号。
    pub fn handle_quote(&mut self, double_q: bool, english: bool, punct_half: bool) -> Vec<PunctAction> {
        let ascii = english || punct_half;
        let (open, close) = match (ascii, double_q) {
            (true, true) => ("\"", "\""),
            (true, false) => ("'", "'"),
            (false, true) => ("“", "”"),
            (false, false) => ("‘", "’"),
        };
        self.last_was_digit = false;
        if let Some(a) = self.try_skip_close(close) {
            return vec![a];
        }
        self.commit_paired(open, close)
    }

    /// 标点/括号键。
    ///
    /// - `english`：英文模式（只处理成对括号，其余标点放行给应用，不做数字内半角判定）；
    /// - `punct_half`：设置里的半角标点样式（或状态栏手动半角）。
    ///
    /// 返回空表示未处理（英文模式下非括号标点）。
    pub fn handle_punct(&mut self, key: PunctKey, english: bool, punct_half: bool) -> Vec<PunctAction> {
        if key.is_quote() {
            return self.handle_quote(key == PunctKey::QuoteDouble, english, punct_half);
        }
        // 数字内的 . , : ; _ 始终半角（如 3.14 / 12:30 / 1,000）
        if !english && self.last_was_digit && key.is_numeric_punct() {
            if let Some(p) = key.half() {
                self.last_was_digit = key.continues_number();
                return vec![PunctAction::Commit(p.to_string())];
            }
        }
        let ascii = english || punct_half;
        if let Some(actions) = self.handle_paired_bracket(key, ascii) {
            self.last_was_digit = false;
            return actions;
        }
        if english {
            // 英文模式：非括号标点交还应用处理
            self.last_was_digit = false;
            return Vec::new();
        }
        self.last_was_digit = false;
        let text = if ascii { key.half() } else { key.zh() };
        match text {
            Some(t) => vec![PunctAction::Commit(t.to_string())],
            None => Vec::new(),
        }
    }

    fn handle_paired_bracket(&mut self, key: PunctKey, ascii: bool) -> Option<Vec<PunctAction>> {
        use PunctKey::*;
        let left = |st: &mut Self, zh_open: &str, zh_close: &str, as_open: &str, as_close: &str| {
            if ascii {
                st.commit_paired(as_open, as_close)
            } else {
                st.commit_paired(zh_open, zh_close)
            }
        };
        let right = |st: &mut Self, zh_close: &str, as_close: &str| {
            let c = if ascii { as_close } else { zh_close };
            match st.try_skip_close(c) {
                Some(a) => vec![a],
                None => vec![PunctAction::Commit(c.to_string())],
            }
        };
        Some(match key {
            ParenLeft => left(self, "（", "）", "(", ")"),
            BracketLeft => left(self, "【", "】", "[", "]"),
            BraceLeft => left(self, "「", "」", "{", "}"),
            Less => left(self, "《", "》", "<", ">"),
            ParenRight => right(self, "）", ")"),
            BracketRight => right(self, "】", "]"),
            BraceRight => right(self, "」", "}"),
            Greater => right(self, "》", ">"),
            _ => return None,
        })
    }
}

/// ASCII 可见字符 / 空格 → 全角字符（与旧 addon 的 `fullwidthChar` 等价）。
pub fn fullwidth_char(code: u32) -> String {
    match code {
        0x20 => "\u{3000}".to_string(),
        0x21..=0x7e => char::from_u32(0xfee0 + code).map(String::from).unwrap_or_default(),
        _ => char::from_u32(code).map(String::from).unwrap_or_default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn commits(actions: &[PunctAction]) -> Vec<String> {
        actions
            .iter()
            .filter_map(|a| match a {
                PunctAction::Commit(t) => Some(t.clone()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn chinese_fullwidth_punct() {
        let mut st = PunctState::new();
        for (code, expect) in [
            (0x2c, "，"),
            (0x2e, "。"),
            (0x3f, "？"),
            (0x21, "！"),
            (0x3a, "："),
            (0x3b, "；"),
            (0x7e, "～"),
            (0x60, "·"),
            (0x5f, "——"),
            (0x24, "￥"),
            (0x5c, "、"),
        ] {
            let key = PunctKey::from_code(code).unwrap();
            let actions = st.handle_punct(key, false, false);
            assert_eq!(commits(&actions), vec![expect.to_string()], "code {code:#x}");
            assert!(!st.last_was_digit());
        }
    }

    #[test]
    fn halfwidth_and_english_punct() {
        let mut st = PunctState::new();
        // 半角样式：非括号输出 ASCII
        assert_eq!(commits(&st.handle_punct(PunctKey::Comma, false, true)), vec![","]);
        assert_eq!(commits(&st.handle_punct(PunctKey::Question, false, true)), vec!["?"]);
        assert_eq!(commits(&st.handle_punct(PunctKey::Underscore, false, true)), vec!["_"]);
        // 英文模式：非括号标点不处理（空），交给应用
        assert!(st.handle_punct(PunctKey::Comma, true, false).is_empty());
        assert!(st.handle_punct(PunctKey::Dollar, true, false).is_empty());
        // 英文模式括号自动配半角，且右括号跳过已补字符
        let a = st.handle_punct(PunctKey::ParenLeft, true, true);
        assert_eq!(
            a,
            vec![
                PunctAction::Commit("(".into()),
                PunctAction::Commit(")".into()),
                PunctAction::InjectLeft
            ]
        );
        assert_eq!(st.pending_close(), &[")".to_string()]);
        let a = st.handle_punct(PunctKey::ParenRight, true, true);
        assert_eq!(a, vec![PunctAction::InjectRight]);
        assert!(st.pending_close().is_empty());
        let a = st.handle_punct(PunctKey::ParenRight, true, true);
        assert_eq!(commits(&a), vec![")"]);
    }

    #[test]
    fn numeric_context_keeps_halfwidth() {
        let mut st = PunctState::new();
        st.note_digit(true);
        // 3.14：点后仍处于数字上下文
        assert_eq!(commits(&st.handle_punct(PunctKey::Period, false, false)), vec!["."]);
        assert!(st.last_was_digit());
        assert_eq!(commits(&st.handle_punct(PunctKey::Colon, false, false)), vec![":"]);
        assert!(st.last_was_digit());
        assert_eq!(commits(&st.handle_punct(PunctKey::Comma, false, false)), vec![","]);
        assert!(st.last_was_digit());
        // 下划线保持半角，但之后不再是数字上下文
        assert_eq!(commits(&st.handle_punct(PunctKey::Underscore, false, false)), vec!["_"]);
        assert!(!st.last_was_digit());
        // 分号保持半角但结束数字上下文
        st.note_digit(true);
        assert_eq!(commits(&st.handle_punct(PunctKey::Semicolon, false, false)), vec![";"]);
        assert!(!st.last_was_digit());
        // 非数字内标点仍按全角，并结束数字上下文
        st.note_digit(true);
        assert_eq!(commits(&st.handle_punct(PunctKey::Question, false, false)), vec!["？"]);
        assert!(!st.last_was_digit());
        // 英文模式不触发数字上下文分支（交给应用输出半角）
        st.note_digit(true);
        assert!(st.handle_punct(PunctKey::Period, true, false).is_empty());
    }

    #[test]
    fn paired_brackets_and_skip() {
        let mut st = PunctState::new();
        // 全角圆括号
        let a = st.handle_punct(PunctKey::ParenLeft, false, false);
        assert_eq!(
            a,
            vec![
                PunctAction::Commit("（".into()),
                PunctAction::Commit("）".into()),
                PunctAction::InjectLeft
            ]
        );
        // 再按右括号 → 跳过
        assert_eq!(st.handle_punct(PunctKey::ParenRight, false, false), vec![PunctAction::InjectRight]);
        // 没有待跳过的右括号 → 正常输出
        assert_eq!(commits(&st.handle_punct(PunctKey::ParenRight, false, false)), vec!["）"]);
        // 其余三对全角括号
        for (left, expect_open, expect_close, right) in [
            (PunctKey::BracketLeft, "【", "】", PunctKey::BracketRight),
            (PunctKey::BraceLeft, "「", "」", PunctKey::BraceRight),
            (PunctKey::Less, "《", "》", PunctKey::Greater),
        ] {
            let a = st.handle_punct(left, false, false);
            assert_eq!(commits(&a), vec![expect_open, expect_close]);
            assert_eq!(a.last(), Some(&PunctAction::InjectLeft));
            assert_eq!(st.handle_punct(right, false, false), vec![PunctAction::InjectRight]);
        }
        // 半角样式下括号输出 ASCII 配对
        let a = st.handle_punct(PunctKey::BraceLeft, false, true);
        assert_eq!(commits(&a), vec!["{", "}"]);
        assert_eq!(a.last(), Some(&PunctAction::InjectLeft));
    }

    #[test]
    fn quotes_pair_and_skip() {
        let mut st = PunctState::new();
        let a = st.handle_quote(true, false, false);
        assert_eq!(commits(&a), vec!["“", "”"]);
        assert_eq!(a.last(), Some(&PunctAction::InjectLeft));
        // 再按双引号 → 跳过右引号
        assert_eq!(st.handle_quote(true, false, false), vec![PunctAction::InjectRight]);
        // 单引号
        let a = st.handle_quote(false, false, false);
        assert_eq!(commits(&a), vec!["‘", "’"]);
        // 英文 / 半角 → ASCII
        let a = st.handle_quote(true, true, false);
        assert_eq!(commits(&a), vec!["\"", "\""]);
        let a = st.handle_quote(false, false, true);
        assert_eq!(commits(&a), vec!["'", "'"]);
    }

    #[test]
    fn nested_pending_close_is_stack() {
        let mut st = PunctState::new();
        st.handle_punct(PunctKey::ParenLeft, false, false);
        st.handle_punct(PunctKey::BracketLeft, false, false);
        assert_eq!(
            st.pending_close(),
            &["）".to_string(), "】".to_string()]
        );
        // 栈顶是 】，按 ） 不会跳过
        let a = st.handle_punct(PunctKey::ParenRight, false, false);
        assert_eq!(commits(&a), vec!["）"]);
        // 按 】 才跳过
        assert_eq!(st.handle_punct(PunctKey::BracketRight, false, false), vec![PunctAction::InjectRight]);
        assert_eq!(st.pending_close(), &["）".to_string()]);
    }

    #[test]
    fn synthetic_moves_do_not_clear_pending() {
        let mut st = PunctState::new();
        st.handle_punct(PunctKey::ParenLeft, false, false); // InjectLeft, pending=[）], synthetic_left=1
        // 注入的 Left 回到插件：消耗 synthetic，不清 pending
        st.note_move(MoveDir::Left);
        assert_eq!(st.pending_close().len(), 1);
        // 用户再按 Left：清 pending
        st.note_move(MoveDir::Left);
        assert!(st.pending_close().is_empty());
        // Right 同理：嵌套两层，跳过栈顶右括号后还剩一层 pending
        st.handle_punct(PunctKey::ParenLeft, false, false);
        st.handle_punct(PunctKey::ParenLeft, false, false);
        st.handle_punct(PunctKey::ParenRight, false, false); // 弹出栈顶，InjectRight, synthetic_right=1
        assert_eq!(st.pending_close().len(), 1);
        st.note_move(MoveDir::Right); // 注入的 Right：消耗 synthetic，不清 pending
        assert_eq!(st.pending_close().len(), 1);
        st.note_move(MoveDir::Right); // 用户按 Right：清空
        assert!(st.pending_close().is_empty());
        // 其它光标/编辑键直接清空
        st.handle_punct(PunctKey::ParenLeft, false, false);
        st.note_move(MoveDir::Other);
        assert!(st.pending_close().is_empty());
    }

    #[test]
    fn reset_and_clear() {
        let mut st = PunctState::new();
        st.note_digit(true);
        st.handle_punct(PunctKey::ParenLeft, false, false);
        st.reset();
        assert!(!st.last_was_digit());
        assert_eq!(st.pending_close().len(), 1);
        st.clear_pending();
        assert!(st.pending_close().is_empty());
    }

    #[test]
    fn fullwidth_chars() {
        assert_eq!(fullwidth_char(0x20), "\u{3000}");
        assert_eq!(fullwidth_char(b'A' as u32), "Ａ");
        assert_eq!(fullwidth_char(b'1' as u32), "１");
        assert_eq!(fullwidth_char(b'!' as u32), "！");
    }
}
