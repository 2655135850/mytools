use super::files::{Input, MAX_FILES};
use crate::{
    app::clipboard::{self, Content},
    mouse_actions::SelectionSource,
    screenshot::recognition::Image,
};
pub(super) fn selected(seq: u32) -> Input {
    if let Some(src) = SelectionSource::foreground() {
        if src.is_shell() {
            if let Some(paths) = src.read_paths(MAX_FILES + 1).filter(|p| !p.is_empty()) {
                return Input::Files(paths);
            }
        } else if let Some(s) = src.selected_text() {
            return Input::Text(s);
        }
    }
    clipboard_at(seq).unwrap_or(Input::Empty)
}
pub(super) fn clipboard_at(seq: u32) -> Result<Input, String> {
    Ok(match clipboard::snapshot_at(seq, MAX_FILES)? {
        Content::File(paths) => Input::Files(paths),
        Content::Image(fmt, data) => {
            Input::Image(Image::from_clipboard(fmt, &data).ok_or("无法读取图片")?)
        }
        Content::Text(s) => Input::Text(s),
    })
}
