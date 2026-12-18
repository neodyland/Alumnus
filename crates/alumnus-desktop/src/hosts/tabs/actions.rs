use gpui::{
    App, Div, Entity, FocusHandle, Focusable as _, KeyDownEvent, Subscription, WeakEntity, Window,
    div, prelude::*, px,
};
use gpui_component::{
    input::{Input, InputEvent, InputState},
    menu::PopupMenu,
};
use gpui_kit_assets::IconName;

use super::{Hosts, Tab, Uuid};
use crate::{tr, ui};

#[derive(Default)]
pub(super) struct TabTitle {
    pub(super) custom: Option<String>,
    editor: Option<Rename>,
}

struct Rename {
    input: Entity<InputState>,
    previous_focus: Option<FocusHandle>,
    _events: Subscription,
}

impl Hosts {
    pub(super) fn tab_menu(
        owner: &WeakEntity<Self>,
        id: Uuid,
        menu: PopupMenu,
        cx: &App,
    ) -> PopupMenu {
        let Some(view) = owner.upgrade() else {
            return menu;
        };
        let hosts = view.read(cx);
        let Some(tab) = hosts.shell.tabs.iter().find(|tab| tab.id == id) else {
            return menu;
        };
        let item = |label, icon, action: fn(&mut Self, Uuid, &mut Window, &mut Context<Self>)| {
            ui::menu_action(
                ui::popup_menu_item(label, icon),
                owner.clone(),
                move |hosts, window, cx| action(hosts, id, window, cx),
            )
        };
        let mut menu = menu
            .min_w(px(180.))
            .item(
                item(
                    hosts.text(tr!("duplicate")),
                    IconName::Copy,
                    Self::duplicate_tab,
                )
                .disabled(!hosts.can_duplicate_tab(tab, cx)),
            )
            .item(item(
                hosts.text(tr!("rename_tab")),
                IconName::Pencil,
                Self::rename_tab,
            ));
        if hosts.agent_shared(id) {
            menu = menu.item(item(
                hosts.text(tr!("agents_unshare")),
                IconName::Bot,
                |hosts, id, _, cx| hosts.unshare_agent_tab(id, cx),
            ));
        } else {
            for (client, label) in hosts.sharing_clients(tab, cx) {
                menu = menu.item(ui::menu_action(
                    ui::popup_menu_item(
                        hosts.text(tr!("agents_share_with", client = label.as_str())),
                        IconName::Bot,
                    ),
                    owner.clone(),
                    move |hosts, window, cx| hosts.confirm_tab_share(id, client, window, cx),
                ));
            }
        }
        menu.item(
            item(hosts.text(tr!("close")), IconName::X, Self::close_tab)
                .disabled(!tab.can_close(cx)),
        )
    }

    fn rename_tab(&mut self, id: Uuid, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.shell.tabs.iter_mut().find(|tab| tab.id == id) else {
            return;
        };
        let name = tab.title.custom.as_ref().unwrap_or(&tab.name);
        let input = cx.new(|cx| InputState::new(window, cx).default_value(name.clone()));
        let events = cx.subscribe_in(
            &input,
            window,
            move |hosts, _, event, window, cx| match event {
                InputEvent::PressEnter { .. } | InputEvent::Blur => {
                    hosts.finish_tab_rename(id, true, window, cx);
                }
                _ => {}
            },
        );
        tab.title.editor = Some(Rename {
            input: input.clone(),
            previous_focus: window.focused(cx),
            _events: events,
        });
        cx.focus_view(&input, window);
        input.update(cx, |input, cx| input.select_all(window, cx));
        cx.notify();
    }

    fn finish_tab_rename(
        &mut self,
        id: Uuid,
        save: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.shell.tabs.iter_mut().find(|tab| tab.id == id) else {
            return;
        };
        let Some(editor) = tab.title.editor.take() else {
            return;
        };
        let input = editor.input.read(cx);
        if save {
            tab.title.custom = custom_title(&input.value(), &tab.name);
        }
        if input.focus_handle(cx).is_focused(window) {
            editor
                .previous_focus
                .as_ref()
                .unwrap_or(&self.focus)
                .focus(window, cx);
        }
        cx.notify();
    }

    pub(super) fn tab_name_input(&self, tab: &Tab, cx: &Context<Self>) -> Option<Div> {
        let editor = tab.title.editor.as_ref()?;
        let id = tab.id;
        let input = editor.input.clone();
        Some(
            div()
                .flex_1()
                .min_w_0()
                .pr(px(2.))
                .child(
                    Input::new(&input)
                        .aria_label(self.text(tr!("rename_tab")))
                        .focus_bordered(false)
                        .bg(ui::CANVAS.rgb())
                        .h(px(ui::BUTTON_HEIGHT - 4.)),
                )
                .capture_key_down(cx.listener(move |hosts, event: &KeyDownEvent, window, cx| {
                    if event.keystroke.key == "escape"
                        && !event.keystroke.modifiers.modified()
                        && !input.read(cx).is_composing()
                    {
                        hosts.finish_tab_rename(id, false, window, cx);
                        cx.stop_propagation();
                    }
                })),
        )
    }
}

fn custom_title(value: &str, original: &str) -> Option<String> {
    let value = value.trim();
    (!value.is_empty() && value != original).then(|| ui::visible_text(value, false))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clearing_the_name_or_restoring_the_host_name_resumes_automatic_titles() {
        assert_eq!(custom_title("   ", "host"), None);
        assert_eq!(custom_title(" host ", "host"), None);
        assert_eq!(
            custom_title("  作業用  ", "host").as_deref(),
            Some("作業用")
        );
    }
}
