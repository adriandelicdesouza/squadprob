//! Text fields with a right-click menu (Paste, Copy, Cut, Clear). Ctrl+V / Ctrl+C work through
//! eframe's clipboard support; the menu reads the OS clipboard directly.

use egui::text::{CCursor, CCursorRange};
use egui::{Response, TextEdit, Ui};

fn clipboard_text() -> Option<String> {
    arboard::Clipboard::new().ok()?.get_text().ok()
}

fn set_clipboard(s: &str) {
    if let Ok(mut c) = arboard::Clipboard::new() {
        let _ = c.set_text(s.to_string());
    }
}

/// Byte offset of a char index in `s`.
fn byte_at(s: &str, chars: usize) -> usize {
    s.char_indices().nth(chars).map(|(b, _)| b).unwrap_or(s.len())
}

/// A single-line text field. `secret` hides Copy and Cut in the menu.
pub fn field(ui: &mut Ui, text: &mut String, secret: bool, build: impl FnOnce(TextEdit<'_>) -> TextEdit<'_>) -> Response {
    let output = build(TextEdit::singleline(text)).show(ui);
    let mut resp = output.response.response;
    let id = resp.id;
    let ctx = ui.ctx().clone();
    // selection as char indices [lo, hi)
    let sel = output.state.cursor.char_range().map(|r| {
        let [a, b] = r.sorted_cursors();
        (a.index.0, b.index.0)
    });
    let mut changed = false;
    resp.context_menu(|ui| {
        let (lo, hi) = sel.unwrap_or((text.chars().count(), text.chars().count()));
        if ui.button("Paste").clicked() {
            if let Some(clip) = clipboard_text() {
                let clip: String = clip.lines().next().unwrap_or("").trim_end_matches(['\r', '\n']).to_string();
                let (a, b) = (byte_at(text, lo), byte_at(text, hi));
                text.replace_range(a..b, &clip);
                let end = lo + clip.chars().count();
                if let Some(mut st) = TextEdit::load_state(&ctx, id) {
                    st.cursor.set_char_range(Some(CCursorRange::one(CCursor::new(end))));
                    st.store(&ctx, id);
                }
                changed = true;
            }
            ui.close();
        }
        if !secret {
            let has_sel = hi > lo;
            if ui.add_enabled(has_sel || !text.is_empty(), egui::Button::new("Copy")).clicked() {
                let s = if has_sel { text[byte_at(text, lo)..byte_at(text, hi)].to_string() } else { text.clone() };
                set_clipboard(&s);
                ui.close();
            }
            if ui.add_enabled(has_sel, egui::Button::new("Cut")).clicked() {
                let (a, b) = (byte_at(text, lo), byte_at(text, hi));
                set_clipboard(&text[a..b]);
                text.replace_range(a..b, "");
                changed = true;
                ui.close();
            }
        }
        if ui.add_enabled(!text.is_empty(), egui::Button::new("Clear")).clicked() {
            text.clear();
            changed = true;
            ui.close();
        }
    });
    if changed {
        resp.mark_changed();
    }
    resp
}

#[cfg(test)]
mod tests {
    use super::byte_at;

    #[test]
    fn byte_offsets_respect_multibyte_chars() {
        assert_eq!(byte_at("abc", 1), 1);
        assert_eq!(byte_at("aéc", 2), 3);
        assert_eq!(byte_at("abc", 9), 3);
    }
}
