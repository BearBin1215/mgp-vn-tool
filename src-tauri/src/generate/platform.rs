//! 批评空间平台代码对应的显示名、萌百内链和分类。

/// 平台内链形式
#[derive(Clone, Copy)]
enum PlatformLink {
    /// 纯文本
    Plain,
    /// `[[label]]`
    Direct,
    /// `[[link|label]]`
    Piped(&'static str),
}

/// 平台分类名形式
#[derive(Clone, Copy)]
enum PlatformCategory {
    /// 分类名取平台显示名
    Label,
    /// 萌百无对应分类
    None,
}

/// 单个平台的展示、内链与分类定义
#[derive(Clone, Copy)]
struct PlatformDef {
    label: &'static str,
    link: PlatformLink,
    category: PlatformCategory,
}

/// 构造单个平台的展示、内链与分类定义，让平台表保持一行一条
fn platform(label: &'static str, link: PlatformLink, category: PlatformCategory) -> PlatformDef {
    PlatformDef {
        label,
        link,
        category,
    }
}

/// 批评空间平台代码到平台定义的映射
fn platform_def(model: &str) -> Option<PlatformDef> {
    use PlatformCategory::{Label, None as NoCategory};
    use PlatformLink::{Direct, Piped, Plain};
    let def = match model {
        "PC" => platform("Windows", Plain, Label),

        // 任天堂
        "NS" => platform("Nintendo Switch", Direct, Label),
        "NS2" => platform("Nintendo Switch 2", Direct, Label),
        "NDS" => platform("Nintendo DS", Direct, Label),
        "3DS" => platform("Nintendo 3DS", Direct, Label),
        "SFC" => platform("Super Famicom", Direct, Label),
        "FC" => platform("Family Computer", Direct, Label),
        "GBA(GB)" => platform("Game Boy", Direct, Label),
        "Wii" => platform("Wii", Direct, Label),
        "Wii U" => platform("Wii U", Direct, Label),

        // 索尼
        "PS" => platform("PlayStation", Direct, Label),
        "PS2" => platform("PlayStation 2", Direct, Label),
        "PS3" => platform("PlayStation 3", Direct, Label),
        "PS4" => platform("PlayStation 4", Direct, Label),
        "PS5" => platform("PlayStation 5", Direct, Label),
        "PSP" => platform("PlayStation Portable", Direct, Label),
        "PSV" => platform("PlayStation Vita", Direct, Label),

        // 微软
        "XB" => platform("Xbox", Piped("Xbox娘"), Label),
        "XB360" => platform("Xbox 360", Piped("Xbox 360娘"), Label),
        "XBO" => platform("Xbox One", Direct, Label),
        "XSX" => platform("Xbox Series X/S", Direct, Label),

        // 世嘉
        "DC" => platform("Dreamcast", Plain, Label),
        "MCD" => platform("Mega-CD", Plain, NoCategory),
        "SS" => platform("Sega Saturn", Plain, Label),

        // 移动
        "Android" => platform("Android", Piped("Android娘"), Label),
        "iOS" => platform("iOS", Direct, Label),
        "iPhone" => platform("iOS", Direct, Label),

        // 其他（萌百无对应分类）
        "PC-FX" => platform("NEC PC-FX", Plain, NoCategory),
        "PCE" => platform("PC Engine", Direct, NoCategory),
        "NGP" => platform("Neo Geo Pocket", Plain, NoCategory),
        "WS" => platform("WonderSwan", Plain, NoCategory),

        // 未知平台显示原代码
        _ => return None,
    };
    Some(def)
}

/// 平台显示名，未收录时原样返回
pub(crate) fn platform_label(model: &str) -> String {
    platform_def(model)
        .map(|def| def.label.to_string())
        .unwrap_or_else(|| model.to_string())
}

/// infobox 用的平台内链文本，未收录时原样返回
pub(crate) fn platform_link(model: &str) -> String {
    match platform_def(model) {
        None => model.to_string(),
        Some(def) => match def.link {
            PlatformLink::Plain => def.label.to_string(),
            PlatformLink::Direct => format!("[[{}]]", def.label),
            PlatformLink::Piped(link) => format!("[[{link}|{}]]", def.label),
        },
    }
}

/// 萌百平台分类名主体，无对应分类时返回 None
pub(crate) fn platform_category(model: &str) -> Option<String> {
    match platform_def(model) {
        // 未收录的平台不猜测分类，避免生成不存在的分类
        None => None,
        Some(def) => match def.category {
            PlatformCategory::Label => Some(def.label.to_string()),
            PlatformCategory::None => None,
        },
    }
}
