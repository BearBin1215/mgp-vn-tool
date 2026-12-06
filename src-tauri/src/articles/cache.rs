//! 快照文件兼容已有 articles 和 updatedAt 字段，扫描状态随快照一起保存。

use super::{candidates::ScanState, Article};
use crate::{error::ToolError, settings};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::path::PathBuf;

const CACHE_FILE: &str = "articles.json";

/// 本地条目快照
#[derive(Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ArticleSnapshot {
    #[serde(default)]
    pub articles: Vec<Article>,
    /// 飞书列表最近一次成功保存的时间（本地时间 `YYYY-MM-DD HH:mm`）
    #[serde(default)]
    pub updated_at: String,
    /// 候选扫描进度与待审核候选（旧版本读取时忽略）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) scan: Option<ScanState>,
}

/// 缓存文件的绝对路径（用户配置目录）
fn cache_path(app: &tauri::AppHandle) -> Result<PathBuf, ToolError> {
    settings::config_file_path(app, CACHE_FILE)
}

/// 读取本地快照
///
/// 文件缺失按空快照处理；读取或解析失败返回结构化错误，由手动刷新重建。
pub(crate) fn read_snapshot(app: &tauri::AppHandle) -> Result<ArticleSnapshot, ToolError> {
    let path = cache_path(app)?;
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(ArticleSnapshot::default());
        }
        Err(e) => {
            return Err(ToolError::new(
                "articles_cache_read_failed",
                [("detail", json!(e.to_string()))],
                format!("无法读取条目缓存: {e}"),
            ));
        }
    };
    serde_json::from_str(&text).map_err(|e| {
        ToolError::new(
            "articles_cache_corrupt",
            [("detail", json!(e.to_string()))],
            format!("条目缓存文件无法解析: {e}"),
        )
    })
}

/// 读取本地快照；损坏时按空快照重建并把原因加入警告，供手动刷新恢复
pub(super) fn read_snapshot_lenient(
    app: &tauri::AppHandle,
    warnings: &mut Vec<ToolError>,
) -> ArticleSnapshot {
    match read_snapshot(app) {
        Ok(snapshot) => snapshot,
        Err(e) => {
            warnings.push(e);
            ArticleSnapshot::default()
        }
    }
}

/// 原子替换缓存文件：先完整写入同目录临时文件，再持久化替换目标
pub(super) fn save_snapshot(
    app: &tauri::AppHandle,
    snapshot: &ArticleSnapshot,
) -> Result<(), ToolError> {
    write_snapshot(&cache_path(app)?, snapshot)
}

/// 写入同目录临时文件后替换快照。
fn write_snapshot(path: &std::path::Path, snapshot: &ArticleSnapshot) -> Result<(), ToolError> {
    let dir = path
        .parent()
        .ok_or_else(|| ToolError::raw(format!("条目缓存路径缺少父目录: {}", path.display())))?;
    if let Err(e) = std::fs::create_dir_all(dir) {
        return Err(ToolError::new(
            "articles_cache_write_failed",
            [("detail", json!(e.to_string()))],
            format!("无法创建条目缓存目录: {e}"),
        ));
    }
    let mut temp = tempfile::NamedTempFile::new_in(dir).map_err(|e| {
        ToolError::new(
            "articles_cache_write_failed",
            [("detail", json!(e.to_string()))],
            format!("无法创建条目缓存临时文件: {e}"),
        )
    })?;
    if let Err(e) = serde_json::to_writer_pretty(temp.as_file_mut(), snapshot) {
        return Err(ToolError::new(
            "articles_cache_write_failed",
            [("detail", json!(e.to_string()))],
            format!("条目缓存序列化失败: {e}"),
        ));
    }
    temp.persist(path).map_err(|e| {
        ToolError::new(
            "articles_cache_write_failed",
            [("detail", json!(e.to_string()))],
            format!("条目缓存替换失败: {}", e.error),
        )
    })?;
    Ok(())
}

/// 记录最近一次飞书同步时间，供界面展示。
pub(super) fn now_stamp() -> String {
    chrono::Local::now().format("%Y-%m-%d %H:%M").to_string()
}

#[cfg(test)]
mod tests {
    use super::{write_snapshot, ArticleSnapshot};

    /// 替换失败时保留原目标，调用方可以继续使用已保存的快照。
    #[test]
    fn failed_replace_keeps_existing_target() {
        let directory = tempfile::tempdir().unwrap();
        let target = directory.path().join("articles.json");
        std::fs::create_dir(&target).unwrap();
        std::fs::write(target.join("existing"), "old").unwrap();

        assert!(write_snapshot(&target, &ArticleSnapshot::default()).is_err());
        assert_eq!(
            std::fs::read_to_string(target.join("existing")).unwrap(),
            "old"
        );
    }

    /// 保存的文档保留旧客户端读取的字段。
    #[test]
    fn saves_compatible_snapshot() {
        let directory = tempfile::tempdir().unwrap();
        let target = directory.path().join("articles.json");
        std::fs::write(&target, r#"{"articles":[],"updatedAt":"2026-12-01 10:00"}"#).unwrap();
        let snapshot: ArticleSnapshot =
            serde_json::from_slice(&std::fs::read(&target).unwrap()).unwrap();
        write_snapshot(&target, &snapshot).unwrap();
        let result: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&target).unwrap()).unwrap();
        assert_eq!(result["updatedAt"], "2026-12-01 10:00");
        assert_eq!(result["articles"], serde_json::json!([]));
    }
}
