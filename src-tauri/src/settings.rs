//! 应用设置保存在用户配置目录的 settings.json 中。
//!
//! Tauri Store 会把相对路径解析到应用数据目录。Linux 上应用数据目录与配置目录
//! 分开，因此前后端都用 [`settings_path`] 取得绝对路径。
use std::path::PathBuf;

use serde_json::json;
use tauri::Manager;
use tauri_plugin_store::StoreExt;

use crate::error::ToolError;

/// 解析用户配置目录中的文件路径。
pub fn config_file_path(app: &tauri::AppHandle, filename: &str) -> Result<PathBuf, ToolError> {
    let config_dir = app.path().app_config_dir().map_err(|e| {
        ToolError::new(
            "config_dir_unavailable",
            [("detail", json!(e.to_string()))],
            format!("无法获取配置目录: {e}"),
        )
    })?;
    Ok(config_dir.join(filename))
}

fn settings_path(app: &tauri::AppHandle) -> Result<PathBuf, ToolError> {
    config_file_path(app, "settings.json")
}

/// 提供给前端 `Store.load` 的设置文件路径。
#[tauri::command]
pub fn settings_store_path(app: tauri::AppHandle) -> Result<PathBuf, ToolError> {
    settings_path(&app)
}

/// 获取 settings.json 的 Store 实例
pub fn store(
    app: &tauri::AppHandle,
) -> Result<std::sync::Arc<tauri_plugin_store::Store<tauri::Wry>>, ToolError> {
    let path = settings_path(app)?;
    app.store(path).map_err(|e| {
        ToolError::new(
            "settings_store_unavailable",
            [("detail", json!(e.to_string()))],
            format!("无法加载设置存储: {e}"),
        )
    })
}

/// 读取字符串设置项，缺失或类型不符时返回 None
///
/// 加载 Store 失败（如配置目录解析失败、文件权限错误）会记录 error 日志后返回 None，
/// 避免静默吞错导致问题难以诊断。
pub fn get_string(app: &tauri::AppHandle, key: &str) -> Option<String> {
    store(app)
        .map_err(|e| log::error!("读取设置失败（key={key}）: {e}"))
        .ok()?
        .get(key)
        .and_then(|v| v.as_str().map(|s| s.to_string()))
}

/// 读取数值设置项（f64），缺失或类型不符时返回 None
pub fn get_f64(app: &tauri::AppHandle, key: &str) -> Option<f64> {
    store(app)
        .map_err(|e| log::error!("读取设置失败（key={key}）: {e}"))
        .ok()?
        .get(key)
        .and_then(|v| v.as_f64())
}
