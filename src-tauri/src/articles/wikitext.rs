//! 从条目顶部信息栏和序言预填审核字段。

use std::sync::LazyLock;

static RELEASE_INFOBOX: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(r"(?m)^[ \t]*\|[ \t]*发行时间[ \t]*=[ \t]*(\d{4})年(?:\{\{0\}\})?(\d{1,2})月(?:\{\{0\}\})?(\d{1,2})日").unwrap()
});
static RELEASE_PROSE: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(r"[于於](\d{4})年(\d{1,2})月(\d{1,2})日(?:发行|發行|发售|發售)").unwrap()
});
static JA_INFOBOX: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"(?m)^[ \t]*\|[ \t]*原名[ \t]*=[ \t]*(.+)$").unwrap());
static JA_TEMPLATE: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"\{\{\s*(?:lang-ja|lj)\s*\|\s*'*(.+?)'*\s*\}\}").unwrap());
static BRAND_PREFACE: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"\n\s*==").unwrap());
static BRAND_INFOBOX: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(r"(?m)^[ \t]*\|[ \t]*(?:开发|開發)[ \t]*=[ \t]*(.*?)[ \t]*$").unwrap()
});
static BRAND_PROSE: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(r"由\s*([^\n，。；、]{1,80}?)\s*(?:制作|製作|开发|開發|创作|創作)").unwrap()
});
static BRAND_LINK: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"\[\[([^|\]]+)(?:\|[^\]]+)?\]\]").unwrap());
static BRAND_BREAK: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"(?is)<br\s*/?>.*$").unwrap());

/// 将正则捕获的三个日期分量补零为 `YYYY-MM-DD`
fn format_date_captures(captures: &regex::Captures<'_>) -> Option<String> {
    let year: u32 = captures.get(1)?.as_str().parse().ok()?;
    let month: u32 = captures.get(2)?.as_str().parse().ok()?;
    let day: u32 = captures.get(3)?.as_str().parse().ok()?;
    Some(format!("{year:04}-{month:02}-{day:02}"))
}

/// 从条目 wikitext 提取游戏发行时间
///
/// 优先取信息框的 `|发行时间 =` 参数（值可能含用于对齐位数的 `{{0}}` 占位），
/// 未命中时兜底匹配正文的「于XXXX年X月X日发行/发售」句式，兼容繁简用字。
pub(super) fn extract_release_date(wikitext: &str) -> String {
    if let Some(captures) = RELEASE_INFOBOX.captures(wikitext) {
        if let Some(date) = format_date_captures(&captures) {
            return date;
        }
    }
    if let Some(captures) = RELEASE_PROSE.captures(wikitext) {
        if let Some(date) = format_date_captures(&captures) {
            return date;
        }
    }
    String::new()
}

/// 剥离原名值外层的 lang-ja/lj 模板与加粗标记
fn clean_ja_value(value: &str) -> Option<String> {
    let inner = JA_TEMPLATE
        .captures(value)
        .map(|captures| captures[1].to_string())
        .unwrap_or_else(|| value.to_string());
    let raw = inner.trim_matches('\'').trim();
    (!raw.is_empty()).then(|| raw.to_string())
}

/// 从条目 wikitext 提取日文原名
///
/// 优先取信息框 `|原名 =` 参数值，兜底匹配正文的 `{{lang-ja|...}}` / `{{lj|...}}` 模板。
pub(super) fn extract_ja(wikitext: &str) -> String {
    if let Some(captures) = JA_INFOBOX.captures(wikitext) {
        if let Some(raw) = clean_ja_value(&captures[1]) {
            return raw;
        }
    }
    if let Some(captures) = JA_TEMPLATE.captures(wikitext) {
        let raw = captures[1].trim_matches('\'').trim();
        if !raw.is_empty() {
            return raw.to_string();
        }
    }
    String::new()
}

/// 将 wikitext 内链转换为目标页面标题，并在第一个 `<br>` 处截断
fn normalize_brand_text(text: &str) -> String {
    let replaced = BRAND_LINK.replace_all(text, "$1");
    BRAND_BREAK.replace(&replaced, "").trim().to_string()
}

/// 从条目 wikitext 提取制作组织
///
/// 仅识别顶部信息框的 `开发/開發` 参数与序言中的「由…制作/开发/创作」句式，
/// 首个二级标题之后的章节不参与匹配。
pub(super) fn extract_brand(wikitext: &str) -> String {
    let preface = match BRAND_PREFACE.find(wikitext) {
        Some(found) => &wikitext[..found.start()],
        None => wikitext,
    };
    if let Some(captures) = BRAND_INFOBOX.captures(preface) {
        let brand = normalize_brand_text(&captures[1]);
        if !brand.is_empty() {
            return brand;
        }
    }
    let normalized = normalize_brand_text(preface);
    if let Some(captures) = BRAND_PROSE.captures(&normalized) {
        let brand = normalize_brand_text(&captures[1]);
        if !brand.is_empty() {
            return brand;
        }
    }
    String::new()
}

/// 检测候选条目
///
#[cfg(test)]
mod tests {
    use super::{extract_brand, extract_ja, extract_release_date};

    /// 信息框发行时间优先于正文，且支持 {{0}} 占位
    #[test]
    fn extracts_release_date_from_infobox() {
        assert_eq!(
            extract_release_date("{{Infobox\n|发行时间 = 2016年09月30日\n}}"),
            "2016-09-30"
        );
        assert_eq!(
            extract_release_date("{{Infobox\n|发行时间 = 2016年{{0}}8月30日\n}}"),
            "2016-08-30"
        );
        assert_eq!(
            extract_release_date("{{Infobox\n|发行时间 = 2016年9月30日\n}}\n于2019年1月1日发售"),
            "2016-09-30"
        );
        assert_eq!(extract_release_date("於2016年9月30日發售"), "2016-09-30");
        assert_eq!(extract_release_date("2016年发售"), "");
    }

    /// 原名支持信息框、lj/lang-ja 模板与加粗标记
    #[test]
    fn extracts_japanese_title() {
        assert_eq!(
            extract_ja("{{Infobox\n|原名 = アマツツミ\n}}"),
            "アマツツミ"
        );
        assert_eq!(
            extract_ja("{{Infobox\n|原名 = {{lang-ja|'''アマツツミ'''}}\n}}"),
            "アマツツミ"
        );
        assert_eq!(
            extract_ja("{{Infobox\n|原名 =\n}}\n{{lj|アマツツミ}}"),
            "アマツツミ"
        );
        assert_eq!(extract_ja("没有日文原名"), "");
    }

    /// 制作组织支持信息框与序言句式，并在 br 处截断
    #[test]
    fn extracts_brand() {
        assert_eq!(extract_brand("{{Infobox\n|开发 = [[Key|Key社]]\n}}"), "Key");
        assert_eq!(
            extract_brand("{{Infobox\n|开发 = UGUISU KAGURA<br>Entergram\n}}"),
            "UGUISU KAGURA"
        );
        assert_eq!(extract_brand("由Key制作的恋爱游戏"), "Key");
        assert_eq!(extract_brand("由[[sprite]]开发的游戏"), "sprite");
        assert_eq!(
            extract_brand("# 序言\n\n由Purple software制作\n\n== 简介 ==\n\n由Entergram制作"),
            "Purple software"
        );
        assert_eq!(extract_brand("没有制作组织信息"), "");
    }
}
