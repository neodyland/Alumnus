use alumnus_client_core::store::library_usage::{Order, Page};
use gpui_component::Side;

use super::*;

fn sort_icon(order: Order) -> IconName {
    match order {
        Order::Ascending => IconName::ArrowDownAZ,
        Order::Descending => IconName::ArrowDownZA,
        Order::Newest => IconName::CalendarArrowDown,
        Order::Oldest => IconName::CalendarArrowUp,
    }
}

impl Appearance {
    pub(crate) fn library_order(&self, page: Page) -> Order {
        self.preferences
            .library_sort
            .get(&page)
            .copied()
            .unwrap_or_default()
    }

    pub(crate) fn sort_button(
        appearance: &Entity<Self>,
        page: Page,
        cx: &App,
    ) -> impl IntoElement + use<> {
        let settings = appearance.read(cx);
        let active = settings.library_order(page);
        let messages = settings.messages.clone();
        let owner = appearance.downgrade();
        let failed = settings.error == Some(Setting::LibrarySort);
        let label = if failed {
            messages.format(&tr!("library_sort_failed"))
        } else {
            messages.format(&tr!("library_sort"))
        };
        ui::icon_button("library-sort", sort_icon(active), label)
            .ghost()
            .when(failed, |button| button.text_color(ERROR.rgb()))
            .disabled(settings.pending || settings.store.is_none())
            .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
                let mut menu = menu.min_w(px(198.)).check_side(Side::Right);
                for (order, label) in [
                    (Order::Ascending, messages.format(&tr!("library_sort_az"))),
                    (Order::Descending, messages.format(&tr!("library_sort_za"))),
                    (Order::Newest, messages.format(&tr!("library_sort_newest"))),
                    (Order::Oldest, messages.format(&tr!("library_sort_oldest"))),
                ] {
                    if order == Order::Newest {
                        menu = menu.separator();
                    }
                    let owner = owner.clone();
                    menu = menu.item(
                        ui::popup_menu_item(label, sort_icon(order))
                            .checked(order == active)
                            .on_click(move |_, window, cx| {
                                let _ = owner.update(cx, |settings, cx| {
                                    if order != settings.library_order(page) {
                                        let mut next = settings.preferences.clone();
                                        next.library_sort.insert(page, order);
                                        settings.save(next, Setting::LibrarySort, window, cx);
                                    }
                                });
                            }),
                    );
                }
                menu
            })
    }
}
