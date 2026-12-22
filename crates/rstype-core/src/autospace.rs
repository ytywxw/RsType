//! R-18 中英文/数字自动空格（提交输出层状态机）。
//!
//! 只跟踪「上一次实际输出的最后一个字符」的类型；下一次提交/直出文本时按两个独立开关
//! （汉字与字母、汉字与数字）决定是否在边界补一个半角空格。默认两个开关都关，
//! 此时只维护轻量状态、不改变任何输出。

use crate::options::Options;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OutputClass {
    Han,
    Alpha,
    Digit,
    Other,
}

fn is_han(c: char) -> bool {
    let u = c as u32;
    (0x3400..=0x4dbf).contains(&u)
        || (0x4e00..=0x9fff).contains(&u)
        || (0xf900..=0xfaff).contains(&u)
        || (0x20000..=0x3134f).contains(&u)
}

fn class_of(c: char) -> OutputClass {
    if is_han(c) {
        OutputClass::Han
    } else if c.is_ascii_alphabetic() {
        OutputClass::Alpha
    } else if c.is_ascii_digit() {
        OutputClass::Digit
    } else {
        OutputClass::Other
    }
}

#[derive(Clone, Copy, Debug)]
pub struct AutoSpaceState {
    last: OutputClass,
}

impl Default for AutoSpaceState {
    fn default() -> Self {
        Self::new()
    }
}

impl AutoSpaceState {
    pub fn new() -> Self {
        Self {
            last: OutputClass::Other,
        }
    }

    /// 失焦/停用/重置时清空气泡边界，避免在新输入框里凭空补空格。
    pub fn reset(&mut self) {
        self.last = OutputClass::Other;
    }

    fn need_space(&self, next: OutputClass, opts: &Options) -> bool {
        match (self.last, next) {
            (OutputClass::Han, OutputClass::Alpha) | (OutputClass::Alpha, OutputClass::Han) => {
                opts.auto_space_cjk_alpha
            }
            (OutputClass::Han, OutputClass::Digit) | (OutputClass::Digit, OutputClass::Han) => {
                opts.auto_space_cjk_digit
            }
            _ => false,
        }
    }

    /// 提交一段文本：按首字符判断是否需要前置空格，并把状态更新为该段末字符类型。
    pub fn prefix_for_text(&mut self, text: &str, opts: &Options) -> bool {
        let Some(first) = text.chars().next() else {
            return false;
        };
        let need = self.need_space(class_of(first), opts);
        if let Some(last) = text.chars().last() {
            self.last = class_of(last);
        }
        need
    }

    /// 直出单个外部字符（英文模式字母、Shift 大写字母、透传给应用的数字等）：
    /// 按该字符判断是否需要前置空格，并更新状态。返回 true 表示调用方应先提交一个空格。
    pub fn prefix_for_char(&mut self, c: char, opts: &Options) -> bool {
        let need = self.need_space(class_of(c), opts);
        self.last = class_of(c);
        need
    }

    /// 记录一段已输出但无需自动空格处理的文本（如引擎标点动作）。
    pub fn note_text(&mut self, text: &str) {
        if let Some(last) = text.chars().last() {
            self.last = class_of(last);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opts(alpha: bool, digit: bool) -> Options {
        Options {
            auto_space_cjk_alpha: alpha,
            auto_space_cjk_digit: digit,
            ..Options::default()
        }
    }

    #[test]
    fn auto_space_default_off_never_inserts_space() {
        let o = Options::default();
        assert!(!o.auto_space_cjk_alpha);
        assert!(!o.auto_space_cjk_digit);
        let mut st = AutoSpaceState::new();
        st.note_text("你好");
        assert!(!st.prefix_for_char('L', &o));
        st.note_text("你好");
        assert!(!st.prefix_for_char('5', &o));
        st.note_text("5");
        assert!(!st.prefix_for_text("你好", &o));
    }

    #[test]
    fn auto_space_alpha_and_digit_switches_are_independent() {
        let mut st = AutoSpaceState::new();
        let alpha_only = opts(true, false);
        st.note_text("你好");
        assert!(st.prefix_for_char('L', &alpha_only));
        assert!(!st.prefix_for_char('i', &alpha_only), "字母连写不重复插空格");
        st.note_text("你好");
        assert!(!st.prefix_for_char('5', &alpha_only), "数字开关关闭");
        st.note_text("5");
        assert!(!st.prefix_for_text("章", &alpha_only), "数字→汉字开关关闭");

        let digit_only = opts(false, true);
        st.reset();
        st.note_text("第");
        assert!(st.prefix_for_char('5', &digit_only));
        assert!(!st.prefix_for_char('6', &digit_only));
        st.note_text("5");
        assert!(st.prefix_for_text("章", &digit_only));
        st.note_text("第");
        assert!(!st.prefix_for_char('L', &digit_only));
    }

    #[test]
    fn auto_space_punctuation_resets_boundary() {
        let o = opts(true, true);
        let mut st = AutoSpaceState::new();
        st.note_text("你好");
        st.note_text("，");
        assert!(!st.prefix_for_char('L', &o));
    }
}
