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
}
