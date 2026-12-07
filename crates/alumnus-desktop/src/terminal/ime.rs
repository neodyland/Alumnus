use std::ops::Range;

use gpui::{Bounds, ClipboardItem, EntityInputHandler, Pixels, UTF16Selection, Window, prelude::*};

use super::emulator::*;

impl Terminal {
    fn replace_marked(&mut self, range: Option<Range<usize>>, text: &str) {
        let byte_offset = |utf16_offset| {
            let mut units = 0;
            self.marked
                .char_indices()
                .find_map(|(byte, ch)| {
                    let offset = units;
                    units += ch.len_utf16();
                    (offset >= utf16_offset).then_some(byte)
                })
                .unwrap_or(self.marked.len())
        };
        let range = range
            .map(|range| byte_offset(range.start)..byte_offset(range.end.max(range.start)))
            .unwrap_or(0..self.marked.len());
        self.marked.replace_range(range, text);
    }
}

impl EntityInputHandler for Terminal {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let text: Vec<_> = self.marked.encode_utf16().collect();
        *adjusted = Some(range.clone());
        String::from_utf16(text.get(range)?).ok()
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.marked_selection.clone(),
            reversed: false,
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        (!self.marked.is_empty()).then(|| 0..self.marked.encode_utf16().count())
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.marked.clear();
        self.marked_selection = 0..0;
        cx.notify();
    }

    fn paste(&mut self, item: ClipboardItem, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = item.text() {
            self.paste_text(text, window, cx);
        }
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.replace_marked(range, text);
        let committed = std::mem::take(&mut self.marked);
        self.marked_selection = 0..0;
        self.type_text(&committed, cx);
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        selected: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.replace_marked(range, text);
        let length = text.encode_utf16().count();
        self.marked_selection = selected.map_or(length..length, |range| {
            range.start.min(length)..range.end.min(length)
        });
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        _: Range<usize>,
        viewport: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        self.cursor_bounds(viewport, self.column_width)
    }

    fn character_index_for_point(
        &mut self,
        _: gpui::Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }
}
