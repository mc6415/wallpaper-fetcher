//! Wallpaper Engine's JSON, which is lenient: some files have a UTF-8 BOM,
//! trailing commas, or comments.

use serde_json::Value;

use crate::error::Result;

pub fn parse(bytes: &[u8]) -> Result<Value> {
    let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    match serde_json::from_slice(bytes) {
        Ok(v) => Ok(v),
        Err(first) => {
            let cleaned = clean(&String::from_utf8_lossy(bytes));
            serde_json::from_str(&cleaned).map_err(|_| first.into())
        }
    }
}

/// Removes `//` and `/* */` comments, then commas before `}` or `]`, outside strings.
fn clean(text: &str) -> String {
    trailing_commas(&strip_comments(text))
}

/// Calls `f` for each character with whether it's inside a string literal.
fn scan(text: &str, mut f: impl FnMut(usize, char, bool)) {
    let (mut in_string, mut escaped) = (false, false);
    for (i, c) in text.char_indices() {
        let was_in = in_string;
        if in_string {
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                in_string = false;
            }
        } else if c == '"' {
            in_string = true;
        }
        f(i, c, was_in || in_string);
    }
}

fn strip_comments(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let bytes = text.as_bytes();
    let mut skip_until = 0;
    scan(text, |i, c, in_string| {
        if i < skip_until {
            return;
        }
        if !in_string && c == '/' && bytes.get(i + 1) == Some(&b'/') {
            skip_until = text[i..].find('\n').map_or(text.len(), |n| i + n);
        } else if !in_string && c == '/' && bytes.get(i + 1) == Some(&b'*') {
            skip_until = text[i + 2..].find("*/").map_or(text.len(), |n| i + 2 + n + 2);
        } else {
            out.push(c);
        }
    });
    out
}

fn trailing_commas(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    scan(text, |i, c, in_string| {
        let trailing = !in_string
            && c == ','
            && matches!(text[i + 1..].trim_start().chars().next(), Some('}') | Some(']'));
        if !trailing {
            out.push(c);
        }
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lenient() {
        let v = parse(b"\xEF\xBB\xBF{ \"a\": [1, 2,], // note\n \"b\": \"x,}/*y*/\", /* c */ }").unwrap();
        assert_eq!(v["a"], serde_json::json!([1, 2]));
        assert_eq!(v["b"], "x,}/*y*/");
    }
}
