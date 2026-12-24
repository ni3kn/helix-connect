//! The system clipboard for the terminal's context menu. In WebView2,
//! `navigator.clipboard.readText()` asks for permission (measured: the promise waits on a
//! prompt), so Paste reads the text here, without a prompt.

use tauri::State;

use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

/// The clipboard's text; empty when it holds none (an image, files, nothing).
#[tauri::command(async)]
pub fn clipboard_read_text(state: State<'_, AppState>) -> ApiResult<String> {
    state.require_unlocked()?;
    let mut clipboard = arboard::Clipboard::new().map_err(failed)?;
    text_or_empty(clipboard.get_text())
}

fn text_or_empty(read: Result<String, arboard::Error>) -> ApiResult<String> {
    match read {
        Ok(text) => Ok(text),
        Err(arboard::Error::ContentNotAvailable) => Ok(String::new()),
        Err(e) => Err(failed(e)),
    }
}

fn failed(e: arboard::Error) -> ApiError {
    ApiError::new("clipboard", format!("Could not read the clipboard: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_comes_back_as_it_is() {
        assert_eq!(
            text_or_empty(Ok("ls -la\r\n".into())).unwrap(),
            "ls -la\r\n"
        );
    }

    #[test]
    fn no_text_on_the_clipboard_is_empty() {
        assert_eq!(
            text_or_empty(Err(arboard::Error::ContentNotAvailable)).unwrap(),
            ""
        );
    }

    #[test]
    fn other_failures_are_errors() {
        let e = text_or_empty(Err(arboard::Error::ClipboardOccupied)).unwrap_err();
        assert_eq!(e.code, "clipboard");
    }
}
