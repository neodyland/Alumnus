use gpui::{AnyElement, App, Div, Role, SharedString, Subscription, Window, div, prelude::*, px};
use gpui_component::{
    searchable_list::{SearchableGroup, SearchableListItem, SearchableVec},
    select::{Select, SelectEvent, SelectState},
};
use gpui_kit_assets::IconName;
use mf2::native::NativeI18n;

use super::{FIELD_HEIGHT, MUTED, icon};
use crate::tr;

#[derive(Clone, PartialEq)]
pub(crate) struct StorageChoice<T> {
    pub id: SharedString,
    pub target: T,
    pub label: SharedString,
    pub icon: IconName,
    pub disabled: bool,
}

impl<T> StorageChoice<T> {
    fn label_with_icon(&self) -> Div {
        div()
            .flex()
            .items_center()
            .min_w_0()
            .gap_2()
            .child(icon(self.icon, 14.).text_color(MUTED.rgb()))
            .child(div().min_w_0().truncate().child(self.label.clone()))
    }
}

impl<T: Clone + PartialEq + 'static> SearchableListItem for StorageChoice<T> {
    type Value = T;

    fn title(&self) -> SharedString {
        self.label.clone()
    }

    fn value(&self) -> &T {
        &self.target
    }

    fn disabled(&self) -> bool {
        self.disabled
    }

    fn display_title(&self) -> Option<AnyElement> {
        Some(self.label_with_icon().into_any_element())
    }

    fn render(&self, _: &mut Window, _: &mut App) -> impl IntoElement {
        self.label_with_icon()
            .id(self.id.clone())
            .role(Role::Label)
            .aria_value(self.label.clone())
    }
}

#[derive(PartialEq)]
pub(crate) struct StorageOptions<T> {
    pub labels: [SharedString; 2],
    pub sections: [Vec<StorageChoice<T>>; 2],
}

impl<T> Default for StorageOptions<T> {
    fn default() -> Self {
        Self {
            labels: Default::default(),
            sections: Default::default(),
        }
    }
}

impl<T> StorageOptions<T> {
    pub fn for_vaults(messages: &NativeI18n) -> Self {
        Self {
            labels: [
                messages.format(&tr!("storage_device")).into(),
                messages.format(&tr!("vault_cloud")).into(),
            ],
            ..Self::default()
        }
    }
}

type Choices<T> = SearchableVec<SearchableGroup<StorageChoice<T>>>;

impl<T: Clone + PartialEq + 'static> StorageOptions<T> {
    fn delegate(&self) -> Choices<T> {
        SearchableVec::new(
            self.labels
                .iter()
                .zip(&self.sections)
                .map(|(label, choices)| SearchableGroup::new(label.clone()).items(choices.clone()))
                .collect::<Vec<_>>(),
        )
    }
}

pub(crate) struct StorageSelect<T: Copy + PartialEq + 'static> {
    select: gpui::Entity<SelectState<Choices<T>>>,
    options: StorageOptions<T>,
    _confirm: Subscription,
}

impl<T: Copy + PartialEq + 'static> StorageSelect<T> {
    pub fn new<P: 'static>(
        window: &mut Window,
        cx: &mut Context<P>,
        confirm: impl Fn(&mut P, T, &mut Window, &mut Context<P>) + 'static,
    ) -> Self {
        let options = StorageOptions::default();
        let select = cx.new(|cx| SelectState::new(options.delegate(), None, window, cx));
        let _confirm = cx.subscribe_in(&select, window, move |parent, _, event, window, cx| {
            if let SelectEvent::Confirm(Some(target)) = event {
                confirm(parent, *target, window, cx);
            }
        });
        Self {
            select,
            options,
            _confirm,
        }
    }

    pub fn refresh(
        &mut self,
        options: StorageOptions<T>,
        selected: T,
        window: &mut Window,
        cx: &mut App,
    ) {
        let changed = self.options != options;
        if changed || self.select.read(cx).selected_value() != Some(&selected) {
            self.select.update(cx, |select, cx| {
                if changed {
                    select.set_items(options.delegate(), window, cx);
                }
                select.set_selected_value(&selected, window, cx);
            });
            self.options = options;
        }
    }

    pub fn render(&self, id: &'static str, label: String, disabled: bool) -> impl IntoElement {
        div().h(px(FIELD_HEIGHT)).child(
            Select::new(&self.select)
                .id(id)
                .w_full()
                .h(px(FIELD_HEIGHT))
                .menu_max_h(px(320.))
                .accessibility_label(label)
                .disabled(disabled),
        )
    }

    pub fn has_alternative(&self) -> bool {
        self.options
            .sections
            .iter()
            .flatten()
            .filter(|choice| !choice.disabled)
            .count()
            > 1
    }
}
