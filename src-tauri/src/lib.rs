mod articles;
mod bangumi;
mod erogamescape;
mod error;
mod generate;
mod http;
mod locale;
mod moegirl;
mod settings;
mod text;
mod vndb;

use tauri::window::Color;
use tauri::Manager;

/// 启动 Tauri 应用，注册插件和命令
#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_window_state::Builder::new().build())
        .plugin(
            tauri_plugin_log::Builder::new()
                .level(tauri_plugin_log::log::LevelFilter::Info)
                // 单文件超过 500 KB 时轮转
                .max_file_size(500_000)
                // 保留最近 3 个带日期的归档
                .rotation_strategy(tauri_plugin_log::RotationStrategy::KeepSome(3))
                .build(),
        )
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_store::Builder::new().build())
        .invoke_handler(tauri::generate_handler![
            settings::settings_store_path,
            locale::detect_ui_language_command,
            moegirl::moegirl_session,
            moegirl::moegirl_login,
            moegirl::moegirl_logout,
            moegirl::query::moegirl_query_cv_index,
            articles::load_articles,
            articles::refresh_articles,
            articles::check_new_articles,
            articles::append_articles,
            articles::verify_article_append,
            generate::company::generate_company,
            generate::cv::generate_cv,
            generate::work::generate_work,
            erogamescape::check_connectivity,
            erogamescape::search_creators,
            erogamescape::search_games,
            vndb::search_vndb_producers,
            bangumi::search_bangumi_persons,
        ])
        .setup(|app| {
            let window = app.get_webview_window("main").unwrap();

            // 窗口标题跟随界面语言显示简繁变体，须在窗口显示前设置，避免启动时标题闪变；
            // 用户尚未保存过界面语言（首次启动）时按系统语言推断，与前端取到的值一致；
            // 繁体文案需与前端 src/i18n/zh-TW.ts、zh-HK.ts 中的「萌百视研会条目工具」保持同步
            let ui_language = settings::get_string(app.handle(), "uiLanguage")
                .unwrap_or_else(|| locale::detect_ui_language().to_string());
            let title = match ui_language.as_str() {
                "zh-TW" | "zh-HK" => "萌百視研會條目工具",
                _ => "萌百视研会条目工具",
            };
            let _ = window.set_title(title);

            // 根据颜色主题设置窗口主题和 webview 背景色，减少闪屏
            // （仅 dark/light 生效；其他值或未设置时直接返回，不做处理）
            if let Some(color_mode) = settings::get_string(app.handle(), "colorMode") {
                let (theme, bg_color) = match color_mode.as_str() {
                    "dark" => (Some(tauri::Theme::Dark), Some(Color(0, 0, 0, 255))),
                    "light" => (Some(tauri::Theme::Light), Some(Color(255, 255, 255, 255))),
                    _ => return Ok(()),
                };
                let _ = window.set_theme(theme);
                let _ = window.set_background_color(bg_color);
            }

            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("Tauri 应用启动失败");
}
