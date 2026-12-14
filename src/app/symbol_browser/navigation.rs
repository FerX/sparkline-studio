//! Index movement for the virtual symbol grid; never publishes artwork.
use eframe::egui::Key;

pub(super) fn destination(
    current: Option<usize>,
    count: usize,
    columns: usize,
    page_rows: usize,
    key: Key,
) -> Option<usize> {
    if count == 0 {
        return None;
    }
    let last = count - 1;
    let columns = columns.max(1);
    let page = columns.saturating_mul(page_rows.max(1));
    if current.is_none()
        && matches!(
            key,
            Key::ArrowLeft
                | Key::ArrowRight
                | Key::ArrowUp
                | Key::ArrowDown
                | Key::PageUp
                | Key::PageDown
        )
    {
        return Some(0);
    }
    let current = current.unwrap_or(0).min(last);
    Some(match key {
        Key::Home => 0,
        Key::End => last,
        Key::ArrowLeft => current.saturating_sub(1),
        Key::ArrowRight => current.saturating_add(1).min(last),
        Key::ArrowUp => current.saturating_sub(columns),
        Key::ArrowDown => current.saturating_add(columns).min(last),
        Key::PageUp => current.saturating_sub(page),
        Key::PageDown => current.saturating_add(page).min(last),
        _ => return None,
    })
}

pub(super) fn reveal_offset(index: usize, columns: usize, offset: f32, height: f32) -> f32 {
    let top = (index / columns.max(1)) as f32 * 108.0;
    let bottom = top + 104.0;
    if top < offset {
        top
    } else if bottom > offset + height {
        (bottom - height).max(0.0)
    } else {
        offset
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_and_unrelated_input_do_not_select() {
        assert_eq!(destination(None, 0, 5, 4, Key::End), None);
        assert_eq!(destination(Some(2), 10, 5, 4, Key::Enter), None);
    }

    #[test]
    fn movement_is_bounded_and_uses_current_columns() {
        assert_eq!(destination(Some(0), 23, 5, 4, Key::ArrowLeft), Some(0));
        assert_eq!(destination(Some(22), 23, 5, 4, Key::ArrowRight), Some(22));
        assert_eq!(destination(Some(19), 23, 5, 4, Key::ArrowDown), Some(22));
        assert_eq!(destination(Some(19), 23, 3, 4, Key::ArrowUp), Some(16));
        assert_eq!(destination(Some(100), 23, 5, 4, Key::Home), Some(0));
        assert_eq!(destination(None, 23, 5, 4, Key::End), Some(22));
        assert_eq!(destination(None, 23, 5, 4, Key::ArrowRight), Some(0));
    }

    #[test]
    fn page_movement_and_reveal_include_partial_last_row() {
        assert_eq!(destination(Some(2), 23, 5, 4, Key::PageDown), Some(22));
        assert_eq!(destination(Some(22), 23, 5, 4, Key::PageUp), Some(2));
        assert_eq!(reveal_offset(22, 5, 0.0, 420.0), 116.0);
        assert_eq!(reveal_offset(0, 5, 116.0, 420.0), 0.0);
        assert_eq!(reveal_offset(10, 5, 116.0, 420.0), 116.0);
    }
}
