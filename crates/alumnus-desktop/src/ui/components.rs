use super::*;

pub(crate) fn unsafe_display_char(ch: char) -> bool {
    ch.is_control()
        || matches!(ch, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

pub(crate) fn visible_text(text: &str, multiline: bool) -> String {
    let mut visible = String::with_capacity(text.len());
    for ch in text.chars() {
        if unsafe_display_char(ch) && !(multiline && ch == '\n') {
            visible.extend(ch.escape_default());
        } else {
            visible.push(ch);
        }
    }
    visible
}

pub const TEXT_XS: f32 = 11.;
pub const TEXT_SM: f32 = 12.;
pub const TEXT_BASE: f32 = 13.;
pub const TEXT_LG: f32 = 18.;
pub const TEXT_TITLE: f32 = 26.;
pub const FIELD_HEIGHT: f32 = 36.;
pub const FIELD_INSET: f32 = 10.;
pub const FIELD_ICON_GAP: f32 = 6.;
pub const BUTTON_HEIGHT: f32 = 30.;
pub const TAB_BAR_HEIGHT: f32 = 50.;
pub const TOOLBAR_HEIGHT: f32 = 58.;
pub const CONTROL_RADIUS: f32 = 9.;
pub const SECTION_RADIUS: f32 = 12.;
pub const RECORD_WIDTH: f32 = 350.;
pub const RECORD_HEIGHT: f32 = 60.;
pub const RECORD_ICON_SIZE: f32 = 40.;
pub(super) const RECORD_RADIUS: f32 = 13.;
pub(super) const INSPECTOR_WIDTH: f32 = 338.;
pub const INSPECTOR_HEADER_HEIGHT: f32 = 52.;
pub const AUTOSAVE_DELAY: std::time::Duration = std::time::Duration::from_millis(1200);

pub fn icon(name: IconName, size: f32) -> Icon {
    Icon::new(name).size(px(size))
}

pub fn connection_progress_node(name: IconName, size: f32, glyph: f32, fill: Color) -> Div {
    div()
        .flex()
        .items_center()
        .justify_center()
        .size(px(size))
        .rounded_full()
        .bg(fill.rgb())
        .text_color(ACCENT_TEXT.rgb())
        .child(icon(name, glyph))
}

pub fn field_popup_with_offset(
    id: &'static str,
    offset_y: Pixels,
    content: impl IntoElement + Styled + 'static,
) -> impl IntoElement {
    anchored_field_popup(id, offset_y, None, content)
}

pub(super) fn field_popup_with_height_limit(
    id: &'static str,
    max_height: Pixels,
    content: impl IntoElement + Styled + 'static,
) -> impl IntoElement {
    anchored_field_popup(id, px(0.), Some(max_height), content)
}

pub(super) fn anchored_field_popup(
    id: &'static str,
    offset_y: Pixels,
    max_height: Option<Pixels>,
    content: impl IntoElement + Styled + 'static,
) -> impl IntoElement {
    canvas(
        move |bounds, window, cx| {
            if !window.content_mask().bounds.intersects(&bounds) {
                return;
            }
            let content =
                content
                    .w(bounds.size.width)
                    .when_some(max_height, |content, max_height| {
                        let margin = window.client_inset().unwrap_or_default().max(px(8.));
                        let below =
                            (window.viewport_size().height - bounds.bottom() - margin).max(px(0.));
                        let above = (bounds.top() - margin).max(px(0.));
                        // Keep the list under the field whenever it can fit two options.
                        let available = if below >= px(90.) {
                            below
                        } else {
                            below.max(above)
                        };
                        content.max_h(max_height.min(available))
                    });
            let mut popup = anchored()
                .attach(bounds, Anchor::BottomLeft)
                .offset(point(px(0.), offset_y))
                .child(popup_entrance(id, content, cx))
                .into_any_element();
            popup.layout_as_root(AvailableSpace::min_size(), window, cx);
            window.defer_draw(popup, point(px(0.), px(0.)), 1, None);
        },
        |_, _, _, _| {},
    )
    .absolute()
    .inset_0()
}

pub fn popup_entrance(
    id: &'static str,
    content: impl IntoElement + Styled + 'static,
    cx: &App,
) -> AnyElement {
    if cx.reduce_motion() {
        return content.into_any_element();
    }
    content
        .with_animation(
            id,
            Animation::new(Duration::from_millis(150)).with_easing(ease_out_cubic),
            |content, progress| {
                content
                    .relative()
                    .top(px(-8.) * (1. - progress))
                    .opacity(progress)
            },
        )
        .into_any_element()
}

pub fn popup_menu_icon(name: IconName) -> Icon {
    // The SVG keeps its aspect ratio while its layout box sets the row height.
    Icon::new(name)
        .w(px(16.))
        .h(px(38.))
        .mr(px(6.))
        .text_color(MUTED.rgb())
}

pub fn popup_menu_item(label: String, icon: IconName) -> PopupMenuItem {
    popup_menu_item_with_hint(label, icon, String::new())
}

pub fn popup_menu_item_with_hint(label: String, icon: IconName, hint: String) -> PopupMenuItem {
    let accessible_label = label.clone();
    PopupMenuItem::element(move |_, _| {
        let text = div()
            .flex_1()
            .min_w_0()
            .truncate()
            .font_weight(FontWeight::SEMIBOLD)
            .child(label.clone());
        if hint.is_empty() {
            return text;
        }
        div()
            .flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .gap_2()
            .child(text)
            .child(
                div()
                    .flex_shrink_0()
                    .text_size(px(TEXT_XS))
                    .text_color(MUTED.rgb())
                    .child(hint.clone()),
            )
    })
    .accessibility_label(accessible_label)
    .icon(popup_menu_icon(icon))
}

pub fn menu_action<V: 'static>(
    item: PopupMenuItem,
    owner: WeakEntity<V>,
    action: impl Fn(&mut V, &mut Window, &mut Context<V>) + Clone + 'static,
) -> PopupMenuItem {
    item.on_click(move |_, window, cx| {
        let owner = owner.clone();
        let action = action.clone();
        // Let the popup restore focus before the action opens another view.
        window.defer(cx, move |window, cx| {
            let _ = owner.update(cx, |view, cx| action(view, window, cx));
        });
    })
}

pub struct OpenPopup<T> {
    pub(super) target: T,
    pub(super) popup: WeakEntity<PopupMenu>,
    pub(super) _dismiss: Subscription,
}

impl<T: Copy + 'static> OpenPopup<T> {
    pub fn target(&self) -> Option<T> {
        self.popup.upgrade().map(|_| self.target)
    }

    pub fn track<V: 'static>(
        view: WeakEntity<V>,
        state: fn(&mut V) -> &mut Option<Self>,
        target: T,
        window: &mut Window,
        cx: &mut Context<PopupMenu>,
    ) {
        let popup = cx.entity();
        let popup_id = popup.entity_id();
        let dismiss_view = view.clone();
        let dismiss = window.subscribe(&popup, cx, move |_, _: &DismissEvent, _, cx| {
            let _ = dismiss_view.update(cx, |view, cx| {
                let state = state(view);
                if state
                    .as_ref()
                    .is_some_and(|open| open.popup.entity_id() == popup_id)
                {
                    *state = None;
                    cx.notify();
                }
            });
        });
        let _ = view.update(cx, |view, cx| {
            *state(view) = Some(Self {
                target,
                popup: popup.downgrade(),
                _dismiss: dismiss,
            });
            cx.notify();
        });
    }
}

pub fn icon_button(id: impl Into<ElementId>, name: IconName, label: String) -> Button {
    Button::new(id)
        .icon(icon(name, 15.))
        .accessibility_label(label.clone())
        .tooltip(label)
        .size(px(BUTTON_HEIGHT))
}

pub fn library_toolbar() -> Div {
    div()
        .h(px(TOOLBAR_HEIGHT))
        .flex_shrink_0()
        .flex()
        .items_center()
        .px_3()
        .border_b_1()
        .border_color(DIVIDER.rgb())
        .bg(SURFACE.rgb())
}

pub fn vertical_scroll(region: Stateful<Div>, scroll: &ScrollHandle) -> Stateful<Div> {
    region
        .overflow_y_scroll()
        .track_scroll(scroll)
        // The child layout moves with the content, but the handle's viewport stays fixed.
        .child(Scrollbar::vertical(scroll))
}

pub fn loading_icon(size: f32, cx: &App) -> gpui::AnyElement {
    if cx.reduce_motion() {
        return icon(IconName::LoaderCircle, size)
            .text_color(MUTED.rgb())
            .into_any_element();
    }
    Spinner::new()
        .icon(icon(IconName::LoaderCircle, size))
        .with_size(px(size))
        .color(MUTED.rgb().into())
        .into_any_element()
}

pub fn loading(label: String, cx: &App) -> Div {
    div()
        .flex()
        .items_center()
        .gap_2()
        .text_color(MUTED.rgb())
        .child(loading_icon(14., cx))
        .child(label)
}

pub fn library_toolbar_button(id: &'static str) -> Button {
    Button::new(id)
        .secondary()
        .flex_shrink_0()
        .h(px(BUTTON_HEIGHT))
        .px_3()
        .rounded(px(6.))
}

pub fn library_toolbar_split(
    action: Button,
    menu_id: &'static str,
    menu_label: String,
    menu_disabled: bool,
    menu: impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static,
) -> Div {
    div()
        .flex()
        .items_center()
        .flex_shrink_0()
        .gap(px(2.))
        .child(action.min_w(px(108.)))
        .child(
            icon_button(menu_id, IconName::ChevronDown, menu_label)
                .secondary()
                .rounded(px(6.))
                .disabled(menu_disabled)
                .dropdown_menu(menu),
        )
}

pub fn library_toolbar_action(id: &'static str, name: IconName, label: String) -> Button {
    library_toolbar_button(id)
        .min_w_0()
        .accessibility_label(label.clone())
        .child(
            div()
                .flex()
                .w_full()
                .min_w_0()
                .items_center()
                .gap_2()
                .child(icon(name, 15.))
                .child(div().truncate().child(label)),
        )
}

pub fn copy_button(id: &'static str, copied: bool, label: String, messages: &NativeI18n) -> Button {
    let (icon, label) = if copied {
        (IconName::Check, messages.format(&tr!("copied")))
    } else {
        (IconName::Copy, label)
    };
    icon_button(id, icon, label)
}

pub fn copy_feedback<T: 'static>(
    cx: &mut Context<T>,
    reset: impl FnOnce(&mut T) + 'static,
) -> Task<()> {
    let clock = cx.background_executor().clone();
    cx.notify();
    cx.spawn(async move |this, cx| {
        clock.timer(std::time::Duration::from_secs(1)).await;
        let _ = this.update(cx, |this, cx| {
            reset(this);
            cx.notify();
        });
    })
}

pub(crate) fn debounce_save<T: 'static>(
    cx: &mut Context<T>,
    save: impl FnOnce(&mut T, &mut Context<T>) + 'static,
) -> Task<()> {
    let clock = cx.background_executor().clone();
    cx.spawn(async move |owner, cx| {
        clock.timer(AUTOSAVE_DELAY).await;
        let _ = owner.update(cx, save);
    })
}

pub(crate) fn debounce_save_in<T: 'static>(
    window: &Window,
    cx: &mut Context<T>,
    save: impl FnOnce(&mut T, &mut Window, &mut Context<T>) + 'static,
) -> Task<()> {
    let clock = cx.background_executor().clone();
    cx.spawn_in(window, async move |owner, cx| {
        clock.timer(AUTOSAVE_DELAY).await;
        let _ = owner.update_in(cx, save);
    })
}

pub fn countdown_badge_frame() -> Div {
    div()
        .relative()
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .size(px(34.))
        .rounded_full()
        .border_2()
        .border_color(BORDER.rgb())
}

pub fn countdown_badge(seconds: u64, fraction: f32, color: Color) -> Div {
    countdown_badge_frame()
        .font_weight(FontWeight::SEMIBOLD)
        .child(seconds.to_string())
        .child(
            canvas(
                |_, _, _| (),
                move |bounds, _, window, _| {
                    let center = bounds.center();
                    let radius = f32::from(bounds.size.width) * 0.5 - 1.;
                    let mut arc = PathBuilder::stroke(px(2.));
                    for step in 0..=48 {
                        let angle = TAU * fraction * (step as f32 / 48.) - FRAC_PI_2;
                        let position =
                            center + point(px(radius * angle.cos()), px(radius * angle.sin()));
                        if step == 0 {
                            arc.move_to(position);
                        } else {
                            arc.line_to(position);
                        }
                    }
                    if let Ok(path) = arc.build() {
                        window.paint_path(path, color.rgb());
                    }
                },
            )
            .absolute()
            .inset_0(),
        )
}

pub fn save_indicator(
    id: &'static str,
    saving: bool,
    saved: bool,
    messages: &NativeI18n,
    cx: &App,
) -> impl IntoElement {
    let saved = saved && !saving;
    let label = if saving {
        messages.format(&tr!("host_saving"))
    } else if saved {
        messages.format(&tr!("host_saved"))
    } else {
        messages.format(&tr!("host_waiting"))
    };
    div()
        .id(id)
        .size(px(30.))
        .flex()
        .items_center()
        .justify_center()
        .text_color((if saved { TEXT } else { MUTED }).rgb())
        .aria_label(label.clone())
        .tooltip(move |window, cx| Tooltip::new(label.clone()).build(window, cx))
        .child(if saving {
            loading_icon(15., cx)
        } else {
            icon(
                if saved {
                    IconName::Check
                } else {
                    IconName::Pencil
                },
                16.,
            )
            .into_any_element()
        })
}

pub fn host_icon(size: f32, neutral: bool) -> Div {
    record_icon(
        IconName::Server,
        size,
        if neutral { CONTROL } else { ICON_ACCENT_BG },
    )
}

pub fn record_icon(icon_name: IconName, size: f32, background: Color) -> Div {
    record_icon_frame(size, background.rgb())
        .text_color(TEXT.rgb())
        .child(icon(icon_name, size / 2.))
}

pub(crate) fn record_icon_frame(size: f32, background: Rgba) -> Div {
    div()
        .size(px(size))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(size / 3.5))
        .bg(background)
}

pub fn record_labels(label: String, summary: String) -> Div {
    div()
        .min_w_0()
        .flex_1()
        .flex()
        .flex_col()
        .items_start()
        .child(
            div()
                .w_full()
                .truncate()
                .font_weight(FontWeight::SEMIBOLD)
                .child(label),
        )
        .child(
            div()
                .w_full()
                .truncate()
                .text_size(px(TEXT_XS))
                .text_color(MUTED.rgb())
                .child(summary),
        )
}

pub fn record_card<T: Styled>(card: T, selected: bool) -> T {
    card.h(px(RECORD_HEIGHT))
        .max_w_full()
        .rounded(px(RECORD_RADIUS))
        .border_2()
        .border_color((if selected { ACCENT } else { DIVIDER }).rgb())
        .bg(SURFACE.rgb())
}

pub fn record_list_inset(narrow: bool) -> Pixels {
    px(if narrow { 16. } else { 30. })
}

pub fn record_rows(list: bool) -> Div {
    div()
        .flex()
        .when(list, |rows| rows.flex_col())
        .when(!list, |rows| rows.flex_wrap().gap_3())
}

pub fn editable_record_frame(
    id: impl Into<ElementId>,
    list: bool,
    inset: Pixels,
    selected: bool,
    enabled: bool,
) -> Stateful<Div> {
    let frame = div().id(id).group("editable-card").max_w_full();
    if list {
        record_list_frame(frame, inset, selected, enabled)
    } else {
        record_card(frame, selected)
            .flex()
            .items_center()
            .w(px(RECORD_WIDTH))
            .when(!selected && enabled, |card| {
                card.hover(|style| style.bg(SELECTED.rgb()))
            })
    }
}

pub fn record_edit_action(
    list: bool,
    label: String,
    enabled: bool,
    edit: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    div()
        .id("edit-card-action")
        .flex_shrink_0()
        .when(!list, |action| action.mr(px(10.)))
        .invisible()
        .group_hover("editable-card", |style| style.visible())
        .child(
            icon_button("edit-card", IconName::Pencil, label)
                .ghost()
                .disabled(!enabled)
                .on_click(edit),
        )
}

pub fn record_list_frame(
    row: Stateful<Div>,
    inset: Pixels,
    selected: bool,
    enabled: bool,
) -> Stateful<Div> {
    row.flex()
        .items_center()
        .h(px(63.))
        .w_full()
        .px(inset)
        .when(selected, |row| row.bg(SELECTED.rgb()))
        .when(!selected && enabled, |row| {
            row.hover(|style| style.bg(SELECTED.rgb()))
        })
}

pub fn record_card_button(button: Button, list: bool, selected: bool, cx: &App) -> Button {
    button
        .custom(ButtonCustomVariant::new(cx))
        .flex_1()
        .min_w_0()
        .h_full()
        .font_weight(FontWeight::NORMAL)
        .px(px(if list { 0. } else { 10. }))
        .selected(selected)
}

pub fn record_card_content(icon_name: IconName, label: String, summary: Option<String>) -> Div {
    div()
        .flex()
        .items_center()
        .w_full()
        .min_w_0()
        .gap_3()
        .child(record_icon(icon_name, RECORD_ICON_SIZE, ICON_ACCENT_BG))
        .child(match summary {
            Some(summary) => record_labels(label, summary),
            None => div()
                .flex_1()
                .min_w_0()
                .truncate()
                .font_weight(FontWeight::SEMIBOLD)
                .child(label),
        })
}

pub fn inspector_panel(narrow: bool) -> Div {
    div()
        .flex()
        .flex_col()
        .min_h_0()
        .min_w_0()
        .bg(CANVAS.rgb())
        .when(narrow, |panel| panel.flex_1())
        .when(!narrow, |panel| {
            panel
                .flex_shrink_0()
                .w(px(INSPECTOR_WIDTH))
                .border_l_1()
                .border_color(DIVIDER.rgb())
        })
}

pub fn inspector_header() -> Div {
    div()
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap_1()
        .min_h(px(INSPECTOR_HEADER_HEIGHT))
        .pl_4()
        .pr_2()
        .bg(SURFACE.rgb())
        .border_b_1()
        .border_color(DIVIDER.rgb())
}

pub fn inspector_title(title: String) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .truncate()
        .font_weight(FontWeight::SEMIBOLD)
        .child(title)
}

pub fn inspector_close(id: &'static str, label: String) -> Button {
    icon_button(id, IconName::PanelRightClose, label).ghost()
}

pub fn field_frame<T: Styled>(field: T, expanded: bool) -> T {
    field
        .min_h(px(FIELD_HEIGHT))
        .px(px(FIELD_INSET))
        .rounded(px(CONTROL_RADIUS))
        .border_1()
        .border_color((if expanded { ACCENT } else { BORDER }).rgb())
        .bg(SURFACE.rgb())
}

pub fn field_label(label: String) -> Div {
    div()
        .text_size(px(TEXT_SM))
        .text_color(MUTED.rgb())
        .child(label)
}

pub fn field(label: String, input: &Entity<InputState>) -> Div {
    labeled_field(
        label.clone(),
        Input::new(input).aria_label(label).h(px(FIELD_HEIGHT)),
    )
}

pub fn labeled_field(label: String, input: impl IntoElement) -> Div {
    div()
        .flex()
        .flex_col()
        .gap_1()
        .child(field_label(label))
        .child(input)
}

pub fn segments(id: &'static str, buttons: Vec<Button>, selected: usize, cx: &App) -> Div {
    let width = 1. / buttons.len() as f32;
    let highlight = div()
        .absolute()
        .top_0()
        .bottom_0()
        .w(relative(width))
        .rounded(px(6.))
        .bg(PRIMARY.rgb());
    let highlight = if cx.reduce_motion() {
        highlight
            .left(relative(selected as f32 * width))
            .into_any_element()
    } else {
        highlight
            .with_spring(
                "selection-highlight",
                SpringAnimation::new(SpringConfig::new(1296., 72., 1.)).to(selected as f32),
                move |fill, position| fill.left(relative(position * width)),
            )
            .into_any_element()
    };
    div()
        .p(px(2.))
        .rounded(px(CONTROL_RADIUS))
        .border_1()
        .border_color(BORDER.rgb())
        .bg(CONTROL.rgb())
        .child(div().id(id).flex().relative().child(highlight).children(
            buttons.into_iter().enumerate().map(|(index, button)| {
                button
                    .ghost()
                    .h(px(26.))
                    .flex_1()
                    .min_w_0()
                    .px_1()
                    .rounded(px(6.))
                    .selected(index == selected)
                    .when(index == selected, |button| {
                        button
                            .bg(transparent_black())
                            .text_color(PRIMARY_TEXT.rgb())
                    })
            }),
        ))
}

pub fn section_surface() -> Div {
    div()
        .flex()
        .flex_col()
        .gap_3()
        .p_4()
        .bg(SURFACE.rgb())
        .rounded(px(SECTION_RADIUS))
}

pub fn section(title: String) -> Div {
    section_surface().child(div().font_weight(FontWeight::SEMIBOLD).child(title))
}

#[derive(Default)]
pub struct PanelMotion {
    pub(super) open: bool,
    pub(super) start_offset: f32,
    pub(super) started: Option<Instant>,
}

impl PanelMotion {
    pub const EXIT_DURATION: Duration = Duration::from_millis(185);

    pub fn set_open(&mut self, open: bool) {
        if self.open != open {
            let now = Instant::now();
            self.start_offset = self.position(now);
            self.open = open;
            self.started = Some(now);
        }
    }

    pub fn offset(&mut self, open: bool, window: &Window, cx: &App) -> Option<f32> {
        self.set_open(open);
        if cx.reduce_motion() {
            self.started = None;
        }
        let offset = self.position(Instant::now());
        if offset == self.target() {
            self.started = None;
        } else {
            window.request_animation_frame();
        }
        (open || offset < 1.0).then_some(offset)
    }

    pub(super) fn target(&self) -> f32 {
        if self.open { 0.0 } else { 1.0 }
    }

    pub(super) fn position(&self, now: Instant) -> f32 {
        let Some(started) = self.started else {
            return self.target();
        };
        let duration = if self.open {
            Duration::from_millis(250)
        } else {
            Self::EXIT_DURATION
        };
        let progress = now.duration_since(started).as_secs_f32() / duration.as_secs_f32();
        if progress >= 1.0 {
            return self.target();
        }
        let eased = if self.open {
            1.0 - (1.0 - progress).powi(4)
        } else {
            progress.powi(2)
        };
        self.start_offset + (self.target() - self.start_offset) * eased
    }
}

pub fn slide_panel(
    panel: impl IntoElement + ParentElement,
    offset: f32,
    closing: bool,
) -> impl IntoElement {
    SlidingPanel {
        child: panel
            .when(closing, |panel| {
                panel.child(div().absolute().inset_0().occlude())
            })
            .into_any_element(),
        offset,
    }
}

pub fn reveal_row(height: f32, top_gap: f32, offset: f32, field: impl IntoElement) -> Div {
    div()
        .flex()
        .flex_col()
        .flex_shrink_0()
        .when(offset > 0., |clip| {
            clip.h(px((height + top_gap) * (1. - offset)))
                .overflow_hidden()
        })
        .child(div().pt(px(top_gap)).flex_shrink_0().child(field))
}

pub(super) struct SlidingPanel {
    pub(super) child: AnyElement,
    pub(super) offset: f32,
}

impl Element for SlidingPanel {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        (self.child.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        // Prepaint shifts both the rendered content and its hitboxes without resizing siblings.
        let offset = (bounds.size.width + px(12.)) * self.offset;
        window.with_element_offset(point(offset, px(0.)), |window| {
            self.child.prepaint(window, cx)
        });
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.child.paint(window, cx);
    }
}
