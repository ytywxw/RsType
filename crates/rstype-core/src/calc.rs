//! 简单四则表达式求值（`v` 计算器模式）。

fn format_result(v: f64) -> String {
    if !v.is_finite() {
        return String::new();
    }
    if (v - v.round()).abs() < 1e-9 {
        return format!("{}", v.round() as i64);
    }
    let mut s = format!("{:.10}", v);
    while s.ends_with('0') {
        s.pop();
    }
    if s.ends_with('.') {
        s.pop();
    }
    s
}

struct Parser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Parser<'a> {
    fn new(s: &'a str) -> Self {
        Self { bytes: s.as_bytes(), pos: 0 }
    }

    fn skip_space(&mut self) {
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_whitespace() {
            self.pos += 1;
        }
    }

    fn peek(&mut self) -> Option<u8> {
        self.skip_space();
        self.bytes.get(self.pos).copied()
    }

    fn eat(&mut self, ch: u8) -> bool {
        if self.peek() == Some(ch) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn parse_expr(&mut self) -> Result<f64, String> {
        let mut v = self.parse_term()?;
        loop {
            if self.eat(b'+') {
                v += self.parse_term()?;
            } else if self.eat(b'-') {
                v -= self.parse_term()?;
            } else {
                break;
            }
        }
        Ok(v)
    }

    fn parse_term(&mut self) -> Result<f64, String> {
        let mut v = self.parse_factor()?;
        loop {
            if self.eat(b'*') {
                v *= self.parse_factor()?;
            } else if self.eat(b'/') {
                let d = self.parse_factor()?;
                if d == 0.0 {
                    return Err("除数不能为 0".into());
                }
                v /= d;
            } else if self.eat(b'%') {
                let d = self.parse_factor()?;
                if d == 0.0 {
                    return Err("除数不能为 0".into());
                }
                v %= d;
            } else {
                break;
            }
        }
        Ok(v)
    }

    fn parse_factor(&mut self) -> Result<f64, String> {
        if self.eat(b'+') {
            return self.parse_factor();
        }
        if self.eat(b'-') {
            return Ok(-self.parse_factor()?);
        }
        if self.eat(b'(') {
            let v = self.parse_expr()?;
            if !self.eat(b')') {
                return Err("缺少右括号".into());
            }
            return Ok(v);
        }
        self.parse_number()
    }

    fn parse_number(&mut self) -> Result<f64, String> {
        self.skip_space();
        let start = self.pos;
        let mut seen_dot = false;
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b.is_ascii_digit() {
                self.pos += 1;
            } else if b == b'.' && !seen_dot {
                seen_dot = true;
                self.pos += 1;
            } else {
                break;
            }
        }
        if start == self.pos {
            return Err("缺少数字".into());
        }
        let s = std::str::from_utf8(&self.bytes[start..self.pos]).map_err(|_| "非法输入".to_string())?;
        s.parse::<f64>().map_err(|_| "数字格式错误".into())
    }
}

/// 计算表达式（`v` 后面的部分，支持 + - * / % ( ) 与小数），返回格式化结果。
pub fn eval(expr: &str) -> Result<String, String> {
    let trimmed = expr.trim().trim_end_matches('=');
    if trimmed.is_empty() {
        return Err("空表达式".into());
    }
    let mut p = Parser::new(trimmed);
    let v = p.parse_expr()?;
    p.skip_space();
    if p.pos != p.bytes.len() {
        return Err("表达式末尾有多余字符".into());
    }
    if !v.is_finite() {
        return Err("结果无效".into());
    }
    Ok(format_result(v))
}


const UPPER_DIGITS: [&str; 10] = ["零", "壹", "贰", "叁", "肆", "伍", "陆", "柒", "捌", "玖"];
const LOWER_DIGITS: [&str; 10] = ["零", "一", "二", "三", "四", "五", "六", "七", "八", "九"];

fn section_to_chinese(section: u32, upper: bool) -> String {
    let digits = if upper { &UPPER_DIGITS } else { &LOWER_DIGITS };
    let units = if upper {
        ["", "拾", "佰", "仟"]
    } else {
        ["", "十", "百", "千"]
    };
    let mut out = String::new();
    let mut zero = false;
    for pos in (0..4).rev() {
        let p = 10u32.pow(pos as u32);
        let d = (section / p) % 10;
        if d == 0 {
            if !out.is_empty() {
                zero = true;
            }
        } else {
            if zero {
                out.push_str("零");
                zero = false;
            }
            out.push_str(digits[d as usize]);
            out.push_str(units[pos as usize]);
        }
    }
    out
}

/// 整数转中文数字；`upper` 为真时用大写（壹贰叁…），否则小写（一二三…）。
pub fn int_to_chinese(n: u64, upper: bool) -> String {
    if n == 0 {
        return "零".to_string();
    }
    let big = ["", "万", "亿", "兆"];
    let mut sections: Vec<u32> = Vec::new();
    let mut num = n;
    while num > 0 {
        sections.push((num % 10_000) as u32);
        num /= 10_000;
    }
    let mut result = String::new();
    let mut need_zero = false;
    for (i, &sec) in sections.iter().enumerate().rev() {
        if sec == 0 {
            if !result.is_empty() {
                need_zero = true;
            }
            continue;
        }
        if need_zero || (!result.is_empty() && sec < 1000) {
            result.push('零');
        }
        result.push_str(&section_to_chinese(sec, upper));
        if i < big.len() {
            result.push_str(big[i]);
        }
        need_zero = sec % 10 == 0;
    }
    if !upper && result.starts_with("一十") {
        result = result.trim_start_matches('一').to_string();
    }
    result
}

fn money_chinese(v: f64, upper: bool) -> Option<String> {
    if !v.is_finite() || v < 0.0 || v > 1e12 {
        return None;
    }
    let digits = if upper { &UPPER_DIGITS } else { &LOWER_DIGITS };
    let cents = (v * 100.0).round() as i64;
    let integer = cents / 100;
    let jiao = (cents / 10) % 10;
    let fen = cents % 10;
    let mut out = String::new();
    if integer > 0 {
        out.push_str(&int_to_chinese(integer as u64, upper));
        out.push('元');
    } else if jiao == 0 && fen == 0 {
        return Some("零元整".to_string());
    } else if fen > 0 {
        out.push('零');
    }
    if jiao == 0 && fen == 0 {
        out.push('整');
    } else {
        if jiao > 0 {
            out.push_str(digits[jiao as usize]);
            out.push('角');
        } else if integer > 0 && fen > 0 {
            out.push('零');
        }
        if fen > 0 {
            out.push_str(digits[fen as usize]);
            out.push('分');
        }
    }
    Some(out)
}

fn days_in_month(year: i32, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if (year % 4 == 0 && year % 100 != 0) || year % 400 == 0 {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

/// 日期格式 `M.D`（如 `12.19`）→ 中文日期候选（十二月十九日 / 12月19日）。
pub fn date_candidates(expr: &str) -> Option<Vec<String>> {
    let s = expr.trim().trim_end_matches('=');
    if s.contains('+') || s.contains('-') || s.contains('*') || s.contains('/') || s.contains('(') {
        return None;
    }
    let (m, d) = s.split_once('.')?;
    if m.is_empty() || d.is_empty() || !m.chars().all(|c| c.is_ascii_digit()) || !d.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    if m.len() > 2 || d.len() > 2 {
        return None;
    }
    let month: u32 = m.parse().ok()?;
    let day: u32 = d.parse().ok()?;
    if !(1..=12).contains(&month) || day == 0 || day > days_in_month(2026, month) {
        return None;
    }
    let cn = format!("{}月{}日", int_to_chinese(month as u64, false), int_to_chinese(day as u64, false));
    let plain = format!("{month}月{day}日");
    Some(vec![cn, plain])
}

/// 微信输入法风格的计算器候选：
/// - 算术：结果、`表达式=结果`、人民币大写（元整）、中文小写（元整）；
/// - 纯数字：结果、中文大写数字、大写金额、中文小写数字、小写金额；
/// - 日期格式（M.D）：中文日期、月日格式。
pub fn candidates(expr: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let trimmed = expr.trim();
    let expr_no_eq = trimmed.trim_end_matches('=');
    if let Some(dates) = date_candidates(expr_no_eq) {
        out.extend(dates);
    }
    let result = match eval(trimmed) {
        Ok(r) => r,
        Err(_) => return out,
    };
    if !out.is_empty() {
        // 日期模式：日期优先，同时保留数值本身
        if !out.contains(&result) {
            out.push(result);
        }
        return out;
    }
    let has_op = trimmed
        .chars()
        .any(|c| matches!(c, '+' | '-' | '*' | '/' | '%' | '(' | ')' | '^'));
    let value = result.parse::<f64>().ok();
    if has_op {
        out.push(result.clone());
        out.push(format!("{expr_no_eq}={result}"));
        if let Some(v) = value {
            if let Some(up) = money_chinese(v, true) {
                out.push(up);
            }
            if let Some(low) = money_chinese(v, false) {
                out.push(low);
            }
        }
    } else {
        // 纯数字 / 小数：大小写转换
        out.push(result.clone());
        if let Some(v) = value {
            if (v - v.round()).abs() < 1e-9 && v.abs() < 1e12 {
                let n = v.round() as u64;
                out.push(int_to_chinese(n, true));
            }
            if let Some(up) = money_chinese(v, true) {
                out.push(up);
            }
            if (v - v.round()).abs() < 1e-9 && v.abs() < 1e12 && !v.is_sign_negative() {
                let n = v.round() as u64;
                let low = int_to_chinese(n, false);
                if !out.contains(&low) {
                    out.push(low);
                }
            }
            if let Some(low) = money_chinese(v, false) {
                if !out.contains(&low) {
                    out.push(low);
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::eval;

    #[test]
    fn basic_math() {
        assert_eq!(eval("1+2*3").unwrap(), "7");
        assert_eq!(eval("(1+2)*3").unwrap(), "9");
        assert_eq!(eval("10/4").unwrap(), "2.5");
        assert_eq!(eval("-3 + 5").unwrap(), "2");
        assert_eq!(eval("1.5*2=").unwrap(), "3");
        assert!(eval("1/0").is_err());
        assert!(eval("1+").is_err());
    }

    #[test]
    fn chinese_numbers_and_money() {
        assert_eq!(super::int_to_chinese(123, true), "壹佰贰拾叁");
        assert_eq!(super::int_to_chinese(123, false), "一百二十三");
        assert_eq!(super::int_to_chinese(25, true), "贰拾伍");
        assert_eq!(super::int_to_chinese(12, false), "十二");
        assert_eq!(super::int_to_chinese(10005, false), "一万零五");
        assert_eq!(super::money_chinese(25.0, true).unwrap(), "贰拾伍元整");
        assert_eq!(super::money_chinese(25.0, false).unwrap(), "二十五元整");
        assert_eq!(super::money_chinese(2.5, true).unwrap(), "贰元伍角");
    }

    #[test]
    fn wechat_style_calculator_candidates() {
        let c = super::candidates("22+3");
        assert_eq!(c, vec!["25", "22+3=25", "贰拾伍元整", "二十五元整"]);
        let n = super::candidates("123");
        assert!(n.contains(&"壹佰贰拾叁".to_string()), "{n:?}");
        assert!(n.iter().any(|x| x == "壹佰贰拾叁元整"), "{n:?}");
        let d = super::candidates("12.19");
        assert_eq!(d[0], "十二月十九日");
        assert!(d.iter().any(|x| x == "12月19日"));
        assert!(super::candidates("32.40").is_empty() || !super::candidates("32.40").iter().any(|x| x.contains('月')));
    }
}
