use gpui::{
    App, ClickEvent, DismissEvent, Div, Entity, FocusHandle, Focusable as _, FontWeight,
    SharedString, Window, div, prelude::*, px,
};
use gpui_component::{
    Disableable as _,
    button::{Button, ButtonVariants as _},
    menu::{PopupMenu, PopupMenuItem},
};
use gpui_kit_assets::IconName;

use super::{FIELD_HEIGHT, FIELD_ICON_GAP, MUTED, field_frame, field_popup_with_offset, icon};

pub struct Field<'a> {
    pub id: &'static str,
    pub popup_id: &'static str,
    pub glyph: IconName,
    pub label: SharedString,
    pub value: SharedString,
    pub accessible_name: String,
    pub focus: &'a FocusHandle,
    pub menu: Option<Entity<PopupMenu>>,
    pub chevron: bool,
    pub enabled: bool,
    pub loading: bool,
}

impl Field<'_> {
    pub fn render(self, open: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Div {
        let menu = self.menu.filter(|_| self.enabled);
        div()
            .relative()
            .child(
                field_frame(Button::new(self.id).ghost().w_full(), menu.is_some())
                    .disabled(!self.enabled)
                    .loading(self.loading)
                    .track_focus(self.focus)
                    .aria_expanded(menu.is_some())
                    .accessibility_label(self.accessible_name)
                    .child(
                        div()
                            .flex()
                            .w_full()
                            .min_w_0()
                            .items_center()
                            .gap(px(FIELD_ICON_GAP))
                            .font_weight(FontWeight::NORMAL)
                            .text_color(MUTED.rgb())
                            .child(icon(self.glyph, 14.))
                            .child(div().flex_1().min_w_0().truncate().child(self.label))
                            .child(self.value)
                            .when(self.chevron, |row| {
                                row.child(icon(IconName::ChevronDown, 12.))
                            }),
                    )
                    .on_click(open),
            )
            .when_some(menu, |field, menu| field.child(popup(self.popup_id, menu)))
    }
}

pub fn option(label: SharedString, value: SharedString) -> PopupMenuItem {
    let accessible = if value.is_empty() {
        label.clone()
    } else {
        value.clone()
    };
    PopupMenuItem::element({
        let value = value.clone();
        move |_, _| {
            div()
                .flex()
                .flex_1()
                .min_w_0()
                .w_0()
                .h(px(40.))
                .items_center()
                .gap_2()
                .pl(px(6.))
                .pr_1()
                .font_weight(FontWeight::SEMIBOLD)
                .child(div().flex_1().min_w_0().truncate().child(label.clone()))
                .when(!value.is_empty(), |row| {
                    row.child(div().flex_shrink_0().child(value.clone()))
                })
        }
    })
    .accessibility_label(accessible)
}

pub fn open<P: 'static>(
    window: &mut Window,
    cx: &mut Context<P>,
    label: impl Into<SharedString>,
    focus: FocusHandle,
    items: impl FnOnce(PopupMenu) -> PopupMenu,
    active_menu: impl Fn(&mut P) -> Option<&mut Option<Entity<PopupMenu>>> + 'static,
) -> Entity<PopupMenu> {
    let menu = PopupMenu::build(window, cx, |menu, _, _| {
        items(menu.accessibility_label(label).action_context(focus))
    });
    cx.subscribe_in(
        &menu,
        window,
        move |owner, closed, _: &DismissEvent, _, cx| {
            if let Some(active) = active_menu(owner)
                && active.as_ref() == Some(closed)
            {
                *active = None;
                cx.notify();
            }
        },
    )
    .detach();
    menu.focus_handle(cx).focus(window, cx);
    menu
}

fn popup(id: &'static str, menu: Entity<PopupMenu>) -> Div {
    div()
        .absolute()
        .inset_0()
        .left(px(-6.))
        .right(px(2.))
        .child(field_popup_with_offset(
            id,
            px(4. - FIELD_HEIGHT),
            div().flex().flex_col().child(menu),
        ))
}
