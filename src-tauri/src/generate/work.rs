//! 作品条目生成
//!
//! 先用批评空间详情生成首版，再查询萌百内链与音乐资料逐步补全；
//! 后续查询失败时保留已生成的预览并返回警告。

mod render;

use serde::Serialize;
use tauri::ipc::Channel;

use self::render::{collect_music, collect_page_names, generate_wikitext};
use super::{platform::platform_label, GenerationResult};
use crate::erogamescape::{self, music::do_query_work_music_detail, StaffRecord};
use crate::error::ToolError;
use crate::moegirl::query::{MoegirlQuery, PageMap};

/// 生成时展示制作人员、移植版和续作。
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct WorkTables<'a> {
    staff: &'a [StaffRecord],
    transplants: Vec<TransplantRow<'a>>,
    sequels: &'a [String],
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct TransplantRow<'a> {
    platform_label: String,
    sellday: &'a str,
    brand: &'a str,
}

/// 首版附带原始表格，内链补齐后更新预览文本。
#[derive(Serialize)]
pub struct WorkPreview<'a> {
    wikitext: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    data: Option<WorkTables<'a>>,
}

/// 作品条目生成命令
#[tauri::command]
pub async fn generate_work(
    app: tauri::AppHandle,
    work_id: u64,
    article_name: String,
    channel: Channel<WorkPreview<'_>>,
) -> Result<GenerationResult, ToolError> {
    let detail = erogamescape::do_query_work_detail(&app, work_id).await?;
    let mut warnings = Vec::new();

    let music = collect_music(&detail.staff);
    let initial = generate_wikitext(&detail, &article_name, None, &music, None);
    let _ = channel.send(WorkPreview {
        wikitext: &initial,
        data: Some(WorkTables {
            staff: &detail.staff,
            transplants: detail
                .transplants
                .iter()
                .map(|row| TransplantRow {
                    platform_label: platform_label(&row.model),
                    sellday: &row.sellday,
                    brand: &row.brand,
                })
                .collect(),
            sequels: &detail.sequels,
        }),
    });

    let names = collect_page_names(&detail, &music);
    let mut page_info: Option<PageMap> = None;
    if !names.is_empty() {
        match MoegirlQuery::new(&app).await {
            Ok(query) => match query.page_info(&names).await {
                Ok(pages) => page_info = Some(pages),
                Err(error) => warnings.push(error),
            },
            Err(error) => warnings.push(error),
        }
    }
    let linked = page_info.as_ref().map_or(initial, |pages| {
        generate_wikitext(&detail, &article_name, Some(pages), &music, None)
    });
    let _ = channel.send(WorkPreview {
        wikitext: &linked,
        data: None,
    });

    // 音乐详情失败时，带内链的版本仍可使用。
    let mut final_text = linked;
    match do_query_work_music_detail(&app, work_id).await {
        Ok(details) => {
            if !details.is_empty() {
                final_text = generate_wikitext(
                    &detail,
                    &article_name,
                    page_info.as_ref(),
                    &music,
                    Some(&details),
                );
            }
        }
        Err(error) => {
            log::warn!("作品音乐详情获取失败，保留带内链的版本: {error}");
            warnings.push(error);
        }
    }

    Ok(GenerationResult {
        wikitext: final_text,
        warnings,
    })
}
