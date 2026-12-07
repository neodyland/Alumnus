use super::*;

impl Appearance {
    pub(super) fn about_settings(&self) -> Div {
        let source = env!("CARGO_PKG_REPOSITORY");
        let notice = std::env::current_exe().ok().and_then(|binary| {
            let parent = binary.parent()?;
            [
                parent.join("THIRD-PARTY-LICENSES.txt"),
                parent.join("../Resources/THIRD-PARTY-LICENSES.txt"),
                parent.join("../share/doc/alumnus/THIRD-PARTY-LICENSES.txt"),
            ]
            .into_iter()
            .find(|path| path.is_file())
        });
        ui::section(self.messages.format(&tr!("settings_about")))
            .child(
                div().font_weight(FontWeight::SEMIBOLD).child(
                    self.messages
                        .format(&tr!("about_version", version = env!("CARGO_PKG_VERSION"))),
                ),
            )
            .child(self.messages.format(&tr!("about_license")))
            .child(
                div()
                    .flex()
                    .gap_2()
                    .flex_wrap()
                    .child(
                        Button::new("about-source")
                            .label(self.messages.format(&tr!("about_source")))
                            .on_click(move |_, _, cx| cx.open_url(source)),
                    )
                    .when_some(notice, |row, notice| {
                        row.child(
                            Button::new("about-notices")
                                .label(self.messages.format(&tr!("about_notices")))
                                .on_click(move |_, _, _| {
                                    let _ = open::that_detached(&notice);
                                }),
                        )
                    }),
            )
    }
}
