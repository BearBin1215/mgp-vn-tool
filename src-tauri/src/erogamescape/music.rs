//! 从批评空间的作品页和曲目详情页查询音乐资料。

use futures_util::stream::StreamExt;
use scraper::Element;
use serde_json::json;

use super::{read_settings, ErogamescapeSettings};
use crate::error::ToolError;

/// 音乐创作者详情（来自 music.php 详情页）
#[derive(Clone)]
pub(crate) struct MusicCreatorDetail {
    pub(crate) song_name: String,
    pub(crate) singer: Vec<String>,
    pub(crate) lyricist: Vec<String>,
    pub(crate) composer: Vec<String>,
    pub(crate) arranger: Vec<String>,
}

/// 获取批评空间作品页或曲目详情页的 HTML。
async fn fetch_page(
    settings: &ErogamescapeSettings,
    client: &reqwest::Client,
    path: &str,
) -> Result<String, ToolError> {
    let url = format!(
        "{}/{}",
        settings.url.trim_end_matches('/'),
        path.trim_start_matches('/')
    );
    let req = settings.authenticate(client.get(&url));
    let resp = req.send().await.map_err(|e| {
        if e.is_timeout() {
            ToolError::new(
                "ero_timeout",
                [("seconds", json!(settings.timeout))],
                format!("请求超时（{}秒）: {url}", settings.timeout),
            )
        } else {
            ToolError::new(
                "ero_request_failed",
                [("detail", json!(format!("{url}: {e}")))],
                format!("请求失败: {url}: {e}"),
            )
        }
    })?;
    let status = resp.status();
    let text = resp.text().await?;
    if status.is_success() {
        Ok(text)
    } else {
        Err(ToolError::new(
            "ero_page_http_error",
            [("status", json!(status.to_string())), ("url", json!(url))],
            format!("HTTP {status}: {url}"),
        ))
    }
}

/// 从作品页 HTML 的 `#music_summary_main` 解析音乐列表
///
/// 表格结构：每行含曲名(music id 链接)、分类、歌手。返回 `(music_id, song_name, singer)`。
/// 分类不取（SQL 的 shubetu_detail_name 更精确，含角色名前缀如「レナED曲」）。
fn parse_music_summary(html: &str) -> Result<Vec<(String, String, String)>, ToolError> {
    let document = scraper::Html::parse_document(html);
    let container_sel = scraper::Selector::parse("#music_summary_main")
        .map_err(|e| ToolError::raw(format!("{e:?}")))?;
    let tr_sel = scraper::Selector::parse("tr").unwrap();
    let td_sel = scraper::Selector::parse("td").unwrap();
    let a_sel = scraper::Selector::parse("a[href]").unwrap();

    let mut result = Vec::new();
    for container in document.select(&container_sel) {
        // 跳过表头行
        for tr in container.select(&tr_sel).skip(1) {
            let tds: Vec<_> = tr.select(&td_sel).collect();
            if tds.len() < 3 {
                continue;
            }
            // 第1列：曲名 + music id（形如 music.php?music=8659）
            let Some(a) = tds[0].select(&a_sel).next() else {
                continue;
            };
            let href = a.value().attr("href").unwrap_or_default();
            let music_id = href
                .split("music=")
                .nth(1)
                .and_then(|s| s.split('&').next())
                .unwrap_or_default()
                .to_string();
            if music_id.is_empty() {
                continue;
            }
            let song_name = a.text().collect::<String>().trim().to_string();
            // 第3列：歌手（用于与 SQL 的 shubetu=6 记录匹配）
            let singer = tds[2].text().collect::<String>().trim().to_string();
            result.push((music_id, song_name, singer));
        }
    }
    Ok(result)
}

/// 从 music.php 详情页 HTML 解析作词/作曲/编曲/歌手
///
/// 批评空间音乐详情页创作者信息区为 `table#creaters_information_table`，每行固定
/// `th:类型 td:名称`。仅在该表内遍历，按首列标签把名称写入对应字段。
/// 每个字段值按 `<a>` 标签拆分为多个创作者（用 `<br>` 分隔的情况）。
/// 返回 `(singer, lyricist, composer, arranger)`，每个为 Vec<String>，未找到的为空数组。
fn parse_music_detail(html: &str) -> (Vec<String>, Vec<String>, Vec<String>, Vec<String>) {
    let document = scraper::Html::parse_document(html);
    // #creaters_information_table 为固定选择器，解析失败视为编码错误直接 panic
    let container_sel = scraper::Selector::parse("#creaters_information_table").unwrap();
    let th_sel = scraper::Selector::parse("tr > th:first-child").unwrap();

    let mut singer: Vec<String> = Vec::new();
    let mut lyricist: Vec<String> = Vec::new();
    let mut composer: Vec<String> = Vec::new();
    let mut arranger: Vec<String> = Vec::new();

    // 仅在创作者信息表内遍历：th:first-child 即类型标签，其后首个 td 为名称
    for container in document.select(&container_sel) {
        for th in container.select(&th_sel) {
            let Some(td) = th
                .next_sibling_element()
                .filter(|el| el.value().name() == "td")
            else {
                continue;
            };
            let value = extract_names_from_cell(td);
            if value.is_empty() {
                continue;
            }
            match th.text().collect::<String>().trim() {
                "歌" => singer = value,
                "作詞" | "作词" => lyricist = value,
                "作曲" => composer = value,
                "編曲" | "编曲" => arranger = value,
                _ => {}
            }
        }
    }

    (singer, lyricist, composer, arranger)
}

/// 从单元格提取多个创作者名
///
/// 优先按 `<a>` 标签拆分（含 creater.php 链接），每个 `<a>` 的合并文本（折叠空白）为一个创作者；
/// 无 `<a>` 时回退到按 `<br>` 拆分纯文本。空条目过滤。
fn extract_names_from_cell(td: scraper::ElementRef) -> Vec<String> {
    let a_sel = scraper::Selector::parse("a").unwrap();
    let a_links: Vec<_> = td.select(&a_sel).collect();
    if !a_links.is_empty() {
        let names: Vec<String> = a_links
            .iter()
            .map(|a| {
                a.text()
                    .collect::<String>()
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .filter(|s| !s.is_empty())
            .collect();
        if !names.is_empty() {
            return names;
        }
    }
    // 无 a 标签：按 <br> 拆分
    td.html()
        .split("<br>")
        .map(|part| {
            scraper::Html::parse_fragment(part)
                .root_element()
                .text()
                .collect::<String>()
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
        })
        .filter(|s| !s.is_empty())
        .collect()
}

/// 请求每首曲目的歌手和创作者，最多同时查询三个详情页。单曲失败时保留其他结果。
pub(crate) async fn do_query_work_music_detail(
    app: &tauri::AppHandle,
    work_id: u64,
) -> Result<Vec<MusicCreatorDetail>, ToolError> {
    let settings = read_settings(app)?;
    let client = settings.client()?;
    let game_html = fetch_page(&settings, &client, &format!("game.php?game={work_id}")).await?;
    let music_list = parse_music_summary(&game_html)?;

    let details = futures_util::stream::iter(music_list)
        .map(|(music_id, song_name, summary_singer)| {
            let (settings, client) = (&settings, &client);
            async move {
                let path = format!("music.php?music={music_id}");
                let html = match fetch_page(settings, client, &path).await {
                    Ok(h) => h,
                    Err(e) => {
                        log::warn!("音乐详情页获取失败 (music_id={music_id})，跳过: {e}");
                        return None;
                    }
                };
                let (detail_singer, lyricist, composer, arranger) = parse_music_detail(&html);
                // 详情页歌手名可能更完整，回退用作品页的歌手名
                let final_singer = if detail_singer.is_empty() {
                    vec![summary_singer]
                } else {
                    detail_singer
                };
                Some(MusicCreatorDetail {
                    song_name,
                    singer: final_singer,
                    lyricist,
                    composer,
                    arranger,
                })
            }
        })
        .buffer_unordered(3)
        .filter_map(std::future::ready)
        .collect()
        .await;

    Ok(details)
}

#[cfg(test)]
mod tests {
    use super::{parse_music_detail, parse_music_summary};

    /// 批评空间作品页 `#music_summary_main` 的真实 HTML 结构
    const MUSIC_SUMMARY_HTML: &str = r#"
<div id="music_summary_main">
  <table>
    <tbody>
      <tr>
        <th>曲名</th>
        <th>カテゴリ</th>
        <th>歌手</th>
        <th>得点</th>
        <th>データ数</th>
      </tr>
      <tr>
        <td><a href="music.php?music=8659">こころに響く恋ほたる</a></td>
        <td>OP</td>
        <td><a href="creater.php?creater=4503">橋本みゆき</a><br /></td>
        <td>96.5</td>
        <td>221</td>
      </tr>
      <tr>
        <td><a href="music.php?music=9553">繋がるココロ</a></td>
        <td>ED</td>
        <td><a href="creater.php?creater=17237">浅葉リオ</a><br /></td>
        <td>94.7</td>
        <td>119</td>
      </tr>
    </tbody>
  </table>
</div>"#;

    /// 批评空间音乐详情页 `#creaters_information_table` 的真实 HTML 结构
    const MUSIC_DETAIL_HTML: &str = r#"
<table id="creaters_information_table">
  <tbody>
    <tr id="singers">
      <th>歌</th>
      <td><a href="creater.php?creater=13987">Ceui</a><br /></td>
    </tr>
    <tr id="lyricss">
      <th>作詞</th>
      <td><a href="creater.php?creater=13987">Ceui</a><br /></td>
    </tr>
    <tr id="compositions">
      <th>作曲</th>
      <td><a href="creater.php?creater=3160">小高光太郎</a><br /></td>
    </tr>
    <tr id="arrangement">
      <th>編曲</th>
      <td><a href="creater.php?creater=3160">小高光太郎</a><br /><a href="creater.php?creater=14989">スミイ酸(sumiisan)</a><br /></td>
    </tr>
  </tbody>
</table>
"#;

    /// 基于真实页面 HTML：解析曲名列表、music id 与歌手，跳过表头
    #[test]
    fn parse_music_summary_real_html() {
        let result = parse_music_summary(MUSIC_SUMMARY_HTML).unwrap();
        assert_eq!(
            result,
            vec![
                (
                    "8659".to_string(),
                    "こころに響く恋ほたる".to_string(),
                    "橋本みゆき".to_string(),
                ),
                (
                    "9553".to_string(),
                    "繋がるココロ".to_string(),
                    "浅葉リオ".to_string(),
                ),
            ]
        );
    }

    /// music id 取 `music=` 后且 `&` 之前的部分；首列无音乐链接的行跳过
    #[test]
    fn parse_music_summary_skips_invalid_rows() {
        let html = r#"
<div id="music_summary_main"><table>
<tr><th>曲名</th><th>カテゴリ</th><th>歌手</th></tr>
<tr><td><a href="music.php?music=123&sort=1">曲A</a></td><td>OP</td><td>歌手A</td></tr>
<tr><td>无链接的行</td><td>ED</td><td>歌手B</td></tr>
<tr><td><a href="creater.php?creater=1">非音乐链接</a></td><td>挿入歌</td><td>歌手C</td></tr>
</table></div>"#;
        let result = parse_music_summary(html).unwrap();
        assert_eq!(
            result,
            vec![("123".to_string(), "曲A".to_string(), "歌手A".to_string(),)]
        );
    }

    /// 基于真实页面 HTML：按 th 标签分类创作者，多 `<a>` 拆分为多个名字
    #[test]
    fn parse_music_detail_real_html() {
        let (singer, lyricist, composer, arranger) = parse_music_detail(MUSIC_DETAIL_HTML);
        assert_eq!(singer, vec!["Ceui"]);
        assert_eq!(lyricist, vec!["Ceui"]);
        assert_eq!(composer, vec!["小高光太郎"]);
        assert_eq!(arranger, vec!["小高光太郎", "スミイ酸(sumiisan)"]);
    }

    /// 单元格无 `<a>` 标签时按 `<br>` 拆分纯文本；简体标签等价；未知标签忽略
    #[test]
    fn parse_music_detail_plain_text_cell() {
        let html = r#"
<table id="creaters_information_table">
<tr><th>歌</th><td>歌手A<br>歌手B</td></tr>
<tr><th>作词</th><td>词曲家</td></tr>
<tr><th>编曲</th><td>编曲家1<br><br>编曲家2</td></tr>
<tr><th>ジャンル</th><td>应被忽略</td></tr>
</table>"#;
        let (singer, lyricist, composer, arranger) = parse_music_detail(html);
        assert_eq!(singer, vec!["歌手A", "歌手B"]);
        assert_eq!(lyricist, vec!["词曲家"]);
        assert!(composer.is_empty());
        assert_eq!(arranger, vec!["编曲家1", "编曲家2"]);
    }
}
