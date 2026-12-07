use gpui::{Div, prelude::*};

use crate::{sessions::Session, terminal::appearance::appearance_controls};

impl Session {
    pub(super) fn appearance_panel(&self, cx: &Context<Self>) -> Div {
        appearance_controls(
            self.appearance,
            self.show_font_settings,
            self.font_settings.read(cx),
            &self.messages,
            |session, cx| {
                session.show_font_settings = !session.show_font_settings;
                cx.notify();
            },
            Self::set_appearance,
            cx,
        )
    }
}
