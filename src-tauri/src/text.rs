//! 条目名称的标点规则。

/// 萌百条目名使用全角感叹号和问号。
pub(crate) fn normalize_title_punctuation(text: &str) -> String {
    text.replace('!', "！").replace('?', "？")
}
