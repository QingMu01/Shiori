//! Native file dialogs and text export for the desktop shell.
//!
//! Dialogs are created on Tauri's main thread and awaited on a short-lived
//! worker thread, matching how native dialogs must be driven on Linux/Windows
//! without blocking the WebView. The shell uses rfd directly so no extra Tauri
//! plugin capability or JavaScript package is needed.

use std::future::Future;
use std::path::Path;
use std::sync::mpsc;

use rfd::AsyncFileDialog;
use shiori_api::ApiError;
use tauri::AppHandle;
use tauri::async_runtime::spawn_blocking;

use crate::core::errors::{internal_error, invalid_request};
use crate::fsutil::write_atomic;

fn dialog_unavailable(message: impl Into<String>) -> ApiError {
    internal_error("dialog_unavailable", message)
}

async fn run_dialog<T, B, Fut>(app: AppHandle, build: B) -> Result<T, ApiError>
where
    T: Send + 'static,
    B: FnOnce() -> Fut + Send + 'static,
    Fut: Future<Output = T> + Send + 'static,
{
    let (sender, receiver) = mpsc::channel::<T>();
    app.run_on_main_thread(move || {
        let future = build();
        // A failed spawn drops the sender, which the waiting task reports as an
        // unavailable dialog instead of blocking forever.
        let _ = std::thread::Builder::new()
            .name("shiori-dialog".to_string())
            .spawn(move || {
                let result = tauri::async_runtime::block_on(future);
                let _ = sender.send(result);
            });
    })
    .map_err(|error| dialog_unavailable(format!("无法在主线程打开系统文件对话框：{error}")))?;
    spawn_blocking(move || receiver.recv())
        .await
        .map_err(|error| dialog_unavailable(format!("等待系统文件对话框失败：{error}")))?
        .map_err(|_| dialog_unavailable("系统文件对话框不可用。"))
}

fn trimmed_non_empty(value: Option<String>) -> Option<String> {
    value.and_then(|value| {
        let trimmed = value.trim();
        (!trimmed.is_empty() && !trimmed.contains('\0')).then_some(trimmed.to_string())
    })
}

// rfd passes the title to a C string on GTK; strip embedded NULs and control
// characters before handing user-supplied text to the native dialog.
fn dialog_title(title: Option<String>, fallback: &str) -> String {
    let cleaned: String = title
        .unwrap_or_default()
        .chars()
        .filter(|ch| *ch != '\0' && !ch.is_control())
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        fallback.to_string()
    } else {
        trimmed.to_string()
    }
}

fn base_dialog(title: &str, start_dir: Option<&str>) -> AsyncFileDialog {
    let mut dialog = AsyncFileDialog::new().set_title(title);
    if let Some(start_dir) = start_dir {
        dialog = dialog.set_directory(start_dir);
    }
    dialog
}

fn apply_extension_filter(dialog: AsyncFileDialog, extensions: &[String]) -> AsyncFileDialog {
    if extensions.is_empty() {
        return dialog;
    }
    let patterns: Vec<String> = extensions
        .iter()
        .map(|extension| format!("*.{extension}"))
        .collect();
    let label = format!("支持的格式 ({})", patterns.join(", "));
    dialog.add_filter(label, extensions)
}

pub(crate) fn normalize_extensions(extensions: Option<Vec<String>>) -> Vec<String> {
    let Some(extensions) = extensions else {
        return Vec::new();
    };
    let mut normalized = Vec::new();
    for raw in extensions {
        let extension = raw.trim().trim_start_matches('.').to_ascii_lowercase();
        if extension.is_empty()
            || !extension
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_')
        {
            continue;
        }
        if !normalized.iter().any(|existing| existing == &extension) {
            normalized.push(extension);
        }
    }
    normalized
}

pub(crate) fn validate_save_default_name(name: &str) -> Result<String, ApiError> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err(invalid_request(
            "missing_field",
            "default_name",
            "保存文件名不能为空。",
        ));
    }
    if trimmed.contains('/') || trimmed.contains('\\') {
        return Err(invalid_request(
            "invalid_value",
            "default_name",
            "保存文件名不能包含路径分隔符。",
        ));
    }
    if trimmed.contains(':') || trimmed.chars().any(char::is_control) {
        return Err(invalid_request(
            "invalid_value",
            "default_name",
            "保存文件名包含无效字符。",
        ));
    }
    if trimmed == "." || trimmed == ".." {
        return Err(invalid_request(
            "invalid_value",
            "default_name",
            "保存文件名无效。",
        ));
    }
    if trimmed.chars().count() > 255 {
        return Err(invalid_request(
            "invalid_value",
            "default_name",
            "保存文件名过长。",
        ));
    }
    Ok(trimmed.to_string())
}

fn path_to_string(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn write_saved_text(path: &Path, contents: &[u8]) -> Result<(), ApiError> {
    // Saved MCP configs may carry a loopback HTTP bearer token; keep them
    // readable only by the current user where the platform supports it.
    write_atomic(path, contents, true)
        .map_err(|error| internal_error("file_write_failed", format!("保存文件失败：{error}")))
}

pub(crate) async fn pick_directory(
    app: AppHandle,
    title: Option<String>,
    start_dir: Option<String>,
) -> Result<Option<String>, ApiError> {
    let title = dialog_title(title, "选择文件夹");
    let start_dir = trimmed_non_empty(start_dir);
    let selected = run_dialog(app, move || {
        base_dialog(&title, start_dir.as_deref()).pick_folder()
    })
    .await?;
    Ok(selected.map(|handle| path_to_string(handle.path())))
}

pub(crate) async fn pick_files(
    app: AppHandle,
    title: Option<String>,
    extensions: Option<Vec<String>>,
) -> Result<Vec<String>, ApiError> {
    let title = dialog_title(title, "选择文件");
    let extensions = normalize_extensions(extensions);
    let selected = run_dialog(app, move || {
        apply_extension_filter(base_dialog(&title, None), &extensions).pick_files()
    })
    .await?;
    Ok(selected
        .map(|handles| {
            handles
                .into_iter()
                .map(|handle| path_to_string(handle.path()))
                .collect()
        })
        .unwrap_or_default())
}

pub(crate) async fn pick_file(
    app: AppHandle,
    title: Option<String>,
    extensions: Option<Vec<String>>,
) -> Result<Option<String>, ApiError> {
    let title = dialog_title(title, "选择文件");
    let extensions = normalize_extensions(extensions);
    let selected = run_dialog(app, move || {
        apply_extension_filter(base_dialog(&title, None), &extensions).pick_file()
    })
    .await?;
    Ok(selected.map(|handle| path_to_string(handle.path())))
}

pub(crate) async fn save_text_file(
    app: AppHandle,
    default_name: String,
    contents: String,
    extensions: Option<Vec<String>>,
) -> Result<Option<String>, ApiError> {
    let file_name = validate_save_default_name(&default_name)?;
    let extensions = normalize_extensions(extensions);
    let selected = run_dialog(app, move || {
        let dialog = base_dialog("保存文件", None).set_file_name(file_name);
        apply_extension_filter(dialog, &extensions).save_file()
    })
    .await?;
    let Some(handle) = selected else {
        return Ok(None);
    };
    let path = handle.path().to_path_buf();
    let display_path = path_to_string(&path);
    let bytes = contents.into_bytes();
    spawn_blocking(move || write_saved_text(&path, &bytes))
        .await
        .map_err(|error| internal_error("worker_failed", format!("保存文件任务失败：{error}")))??;
    Ok(Some(display_path))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extensions_are_lowercased_trimmed_and_deduplicated() {
        assert!(normalize_extensions(None).is_empty());
        assert_eq!(
            normalize_extensions(Some(vec![
                " PNG ".to_string(),
                ".png".to_string(),
                "JPG".to_string(),
                "../bad".to_string(),
                "".to_string(),
            ])),
            vec!["png".to_string(), "jpg".to_string()]
        );
    }

    #[test]
    fn save_default_name_rejects_paths_and_control_characters() {
        assert_eq!(
            validate_save_default_name("  export.txt ").unwrap(),
            "export.txt"
        );
        for bad in [
            "",
            "   ",
            "a/b.txt",
            "a\\b.txt",
            "..",
            ".",
            "a:b",
            "bad\nname",
        ] {
            let error = validate_save_default_name(bad).unwrap_err();
            assert_eq!(error.code, shiori_api::ErrorCode::InvalidRequest);
            assert_eq!(
                error
                    .details
                    .get("field")
                    .and_then(serde_json::Value::as_str),
                Some("default_name")
            );
        }
    }
}
