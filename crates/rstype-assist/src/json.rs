//! 极简 JSON 解析/转义（仅标准库）：用于解析 OpenAI 兼容接口响应与构造请求体。
//!
//! 支持对象、数组、字符串（含 `\uXXXX` 与代理对）、数字、true/false/null；
//! 不追求流式/超高性能，只服务单次小响应体的解析，避免引入外部依赖。

#[derive(Debug, Clone, PartialEq)]
pub enum Json {
    Null,
    Bool(bool),
    Num(f64),
    Str(String),
    Arr(Vec<Json>),
    Obj(Vec<(String, Json)>),
}

impl Json {
    /// 取对象字段（重复键取最后一个）。
    pub fn get(&self, key: &str) -> Option<&Json> {
        match self {
            Json::Obj(map) => map.iter().rev().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Json::Str(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_array(&self) -> Option<&[Json]> {
        match self {
            Json::Arr(a) => Some(a),
            _ => None,
        }
    }

    pub fn first(&self) -> Option<&Json> {
        self.as_array().and_then(|a| a.first())
    }
}

/// 把字符串转义为 JSON 字符串字面量（含双引号）。
pub fn escape_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

struct Parser<'a> {
    chars: std::iter::Peekable<std::str::Chars<'a>>,
}

impl<'a> Parser<'a> {
    fn skip_ws(&mut self) {
        while let Some(&c) = self.chars.peek() {
            if c.is_whitespace() {
                self.chars.next();
            } else {
                break;
            }
        }
    }

    fn parse_value(&mut self) -> Result<Json, String> {
        self.skip_ws();
        match self.chars.peek().copied() {
            Some('{') => self.parse_object(),
            Some('[') => self.parse_array(),
            Some('"') => self.parse_string().map(Json::Str),
            Some('t') => self.expect_word("true", Json::Bool(true)),
            Some('f') => self.expect_word("false", Json::Bool(false)),
            Some('n') => self.expect_word("null", Json::Null),
            Some(c) if c == '-' || c.is_ascii_digit() => self.parse_number(),
            Some(c) => Err(format!("JSON 非法字符: {c:?}")),
            None => Err("JSON 意外结束".to_string()),
        }
    }

    fn expect_word(&mut self, word: &str, val: Json) -> Result<Json, String> {
        let mut buf = String::new();
        for _ in 0..word.len() {
            let Some(c) = self.chars.next() else {
                return Err(format!("JSON 意外结束（期望 {word}）"));
            };
            buf.push(c);
        }
        if buf == word {
            Ok(val)
        } else {
            Err(format!("JSON 非法字面量: {buf}"))
        }
    }

    fn parse_number(&mut self) -> Result<Json, String> {
        let mut buf = String::new();
        while let Some(&c) = self.chars.peek() {
            if c.is_ascii_digit() || matches!(c, '-' | '+' | '.' | 'e' | 'E') {
                buf.push(c);
                self.chars.next();
            } else {
                break;
            }
        }
        buf.parse::<f64>()
            .map(Json::Num)
            .map_err(|_| format!("JSON 非法数字: {buf}"))
    }

    fn parse_string(&mut self) -> Result<String, String> {
        if self.chars.next() != Some('"') {
            return Err("JSON 字符串缺少起始引号".to_string());
        }
        let mut out = String::new();
        loop {
            let Some(c) = self.chars.next() else {
                return Err("JSON 字符串未闭合".to_string());
            };
            match c {
                '"' => return Ok(out),
                '\\' => {
                    let Some(e) = self.chars.next() else {
                        return Err("JSON 转义未结束".to_string());
                    };
                    match e {
                        '"' => out.push('"'),
                        '\\' => out.push('\\'),
                        '/' => out.push('/'),
                        'b' => out.push('\u{08}'),
                        'f' => out.push('\u{0c}'),
                        'n' => out.push('\n'),
                        'r' => out.push('\r'),
                        't' => out.push('\t'),
                        'u' => {
                            let hi = self.parse_hex4()?;
                            let ch = if (0xd800..0xdc00).contains(&hi) {
                                // 代理对：后跟 \uDC00..\uDFFF
                                if self.chars.next() != Some('\\')
                                    || self.chars.next() != Some('u')
                                {
                                    return Err("JSON 代理对不完整".to_string());
                                }
                                let lo = self.parse_hex4()?;
                                if !(0xdc00..0xe000).contains(&lo) {
                                    return Err("JSON 低位代理非法".to_string());
                                }
                                let cp = 0x10000
                                    + (((hi - 0xd800) as u32) << 10)
                                    + (lo - 0xdc00) as u32;
                                char::from_u32(cp).ok_or_else(|| "JSON 代理对非法".to_string())?
                            } else {
                                char::from_u32(hi as u32)
                                    .ok_or_else(|| "JSON Unicode 转义非法".to_string())?
                            };
                            out.push(ch);
                        }
                        other => return Err(format!("JSON 未知转义: \\{other}")),
                    }
                }
                c => out.push(c),
            }
        }
    }

    fn parse_hex4(&mut self) -> Result<u16, String> {
        let mut v: u16 = 0;
        for _ in 0..4 {
            let Some(c) = self.chars.next() else {
                return Err("JSON Unicode 转义不完整".to_string());
            };
            let Some(d) = c.to_digit(16) else {
                return Err(format!("JSON Unicode 转义非法: {c}"));
            };
            v = v * 16 + d as u16;
        }
        Ok(v)
    }

    fn parse_array(&mut self) -> Result<Json, String> {
        self.chars.next(); // '['
        let mut arr = Vec::new();
        self.skip_ws();
        if self.chars.peek() == Some(&']') {
            self.chars.next();
            return Ok(Json::Arr(arr));
        }
        loop {
            arr.push(self.parse_value()?);
            self.skip_ws();
            match self.chars.next() {
                Some(',') => continue,
                Some(']') => return Ok(Json::Arr(arr)),
                _ => return Err("JSON 数组缺少逗号或右方括号".to_string()),
            }
        }
    }

    fn parse_object(&mut self) -> Result<Json, String> {
        self.chars.next(); // '{'
        let mut map = Vec::new();
        self.skip_ws();
        if self.chars.peek() == Some(&'}') {
            self.chars.next();
            return Ok(Json::Obj(map));
        }
        loop {
            self.skip_ws();
            let key = self.parse_string()?;
            self.skip_ws();
            if self.chars.next() != Some(':') {
                return Err("JSON 对象缺少冒号".to_string());
            }
            let val = self.parse_value()?;
            map.push((key, val));
            self.skip_ws();
            match self.chars.next() {
                Some(',') => continue,
                Some('}') => return Ok(Json::Obj(map)),
                _ => return Err("JSON 对象缺少逗号或右花括号".to_string()),
            }
        }
    }
}

pub fn parse(input: &str) -> Result<Json, String> {
    let mut p = Parser {
        chars: input.chars().peekable(),
    };
    let val = p.parse_value()?;
    p.skip_ws();
    if p.chars.next().is_some() {
        return Err("JSON 尾部有多余内容".to_string());
    }
    Ok(val)
}

/// 从 OpenAI 兼容 `chat/completions` 响应中取出第一条 `choices[0].message.content`。
pub fn extract_chat_content(body: &str) -> Result<String, String> {
    let json = parse(body)?;
    if let Some(content) = json
        .get("choices")
        .and_then(|c| c.first())
        .and_then(|c| c.get("message"))
        .and_then(|m| m.get("content"))
        .and_then(|v| v.as_str())
    {
        return Ok(content.to_string());
    }
    if let Some(msg) = json
        .get("error")
        .and_then(|e| e.get("message"))
        .and_then(|v| v.as_str())
    {
        return Err(format!("接口返回错误：{msg}"));
    }
    Err("接口响应缺少 choices[0].message.content".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_and_extract_content_with_escapes() {
        let body = r#"{"id":"x","choices":[{"index":0,"message":{"role":"assistant","content":"你好，世界！\n\"quoted\" \u4f60\ud83d\ude00"}}]}"#;
        let out = extract_chat_content(body).unwrap();
        assert_eq!(out, "你好，世界！\n\"quoted\" 你😀");
        assert_eq!(
            extract_chat_content(r#"{"error":{"message":"bad key"}}"#).unwrap_err(),
            "接口返回错误：bad key"
        );
        assert!(extract_chat_content(r#"{"choices":[]}"#).is_err());
        assert!(extract_chat_content("not json").is_err());
    }

    #[test]
    fn parse_nested_arrays_objects_numbers() {
        let v = parse(
            r#"{"a":[1,2.5,-3e2,true,false,null,{"k":"\u4e2d"}]}"#,
        )
        .unwrap();
        let arr = v.get("a").unwrap().as_array().unwrap();
        assert_eq!(arr.len(), 7);
        assert_eq!(arr[6].get("k").and_then(|x| x.as_str()), Some("中"));
    }

    #[test]
    fn escape_roundtrip() {
        let raw = "a\"b\\c\nd\te\u{01}中文";
        let quoted = escape_string(raw);
        let parsed = parse(&quoted).unwrap();
        assert_eq!(parsed.as_str(), Some(raw));
    }
}
