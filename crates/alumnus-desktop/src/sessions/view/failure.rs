use std::time::Duration;

use alumnus_client_core::ssh;
use gpui::{
    Animation, AnimationExt as _, ClipboardItem, FontWeight, Role, Window, div, prelude::*, px,
};
use gpui_component::{
    Disableable as _,
    animation::ease_out_cubic,
    button::{Button, ButtonVariants as _},
    link::Link,
};
use gpui_kit_assets::IconName;

use super::{Session, SessionEvent};
use crate::{
    sessions::{Phase, progress::ProgressState},
    tr,
    ui::{self, BORDER, CHROME, FAILURE_COLOR, MUTED, SURFACE},
};

impl Session {
    pub(super) fn connection_failure(&self) -> Option<&ssh::Error> {
        match &self.phase {
            Phase::Closed(Err(error))
                if !self.reached_shell()
                    && self.reconnect_state().is_none()
                    && !matches!(error, ssh::Error::Cancelled | ssh::Error::HostKeyDeclined) =>
            {
                Some(error)
            }
            _ => None,
        }
    }

    pub(super) fn failure_screen(
        &self,
        error: &ssh::Error,
        window: &Window,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let logs = self.failure_logs(error);
        let copy_text = logs
            .iter()
            .map(|(_, entry)| entry.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        let copied = self.copy_feedback.is_some();
        let copy_logs = Button::new("copy-connection-failure-logs")
            .h(px(crate::ui::FIELD_HEIGHT))
            .font_weight(FontWeight::SEMIBOLD)
            .when(copied, |button| button.icon(ui::icon(IconName::Check, 14.)))
            .label(self.text(tr!("copy_connection_logs")))
            .when(copied, |button| {
                button.accessibility_label(self.text(tr!("copied")))
            })
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(copy_text.clone()));
                this.copy_feedback = Some(ui::copy_feedback(cx, |this| this.copy_feedback = None));
            }));
        let title = self.text(tr!("connection_failure_title"));
        let active_profile = match self.jumps.get(self.active_hop) {
            Some(hop) => hop.profile.as_ref(),
            None => self.profile.as_ref(),
        };
        let compatibility = error
            .offers_legacy_rsa_host_key()
            .then(|| self.legacy_rsa_host_key(active_profile, self.active_target()))
            .flatten();
        let saving = self.compatibility_saving(cx);
        let content = div()
            .flex()
            .flex_col()
            .gap(px(20.))
            .child(
                div()
                    .id("connection-failure-title")
                    .role(Role::Heading)
                    .aria_label(title.clone())
                    .text_center()
                    .text_size(px(16.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(FAILURE_COLOR.rgb())
                    .child(title),
            )
            .child(self.failure_log_card(logs))
            .children(compatibility.map(|preference| {
                if let Some(settings) = &self.compatibility {
                    return settings.view();
                }
                Button::new("open-failed-host-ssh-compatibility")
                    .label(self.text(tr!("open_ssh_compatibility")))
                    .h(px(ui::FIELD_HEIGHT))
                    .on_click(cx.listener(move |session, _, window, cx| {
                        session.compatibility = Some(ui::ssh_compatibility::editor(
                            session.store.clone(),
                            session.runtime.clone(),
                            session.messages.clone(),
                            preference.clone(),
                            session.active_target(),
                            window,
                            cx,
                        ));
                        cx.notify();
                    }))
                    .into_any_element()
            }))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .mt(px(24.))
                    .child(self.close_button(cx).disabled(saving))
                    .when(self.profile.is_some() && !self.is_key_export(), |actions| {
                        actions.child(
                            Button::new("edit-failed-host")
                                .disabled(saving)
                                .label(self.text(tr!("edit_failed_host")))
                                .h(px(crate::ui::FIELD_HEIGHT))
                                .font_weight(FontWeight::SEMIBOLD)
                                .on_click(
                                    cx.listener(|_, _, _, cx| cx.emit(SessionEvent::EditHost)),
                                ),
                        )
                    })
                    .child(div().flex_1())
                    .child(
                        Button::new("restart-failed-connection")
                            .disabled(saving)
                            .label(self.text(tr!("start_connection_over")))
                            .primary()
                            .h(px(crate::ui::FIELD_HEIGHT))
                            .font_weight(FontWeight::SEMIBOLD)
                            .on_click(cx.listener(|this, _, window, cx| this.connect(window, cx))),
                    ),
            );
        let content = if cx.reduce_motion() {
            content.into_any_element()
        } else {
            content
                .with_animation(
                    "failure-details",
                    Animation::new(Duration::from_millis(200)).with_easing(ease_out_cubic),
                    |panel, progress| {
                        panel
                            .relative()
                            .top(px(8.) * (1.0 - progress))
                            .opacity(progress)
                    },
                )
                .into_any_element()
        };
        ui::vertical_scroll(div().id("connection-failure"), &self.screen_scroll)
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .items_center()
            .bg(CHROME.rgb())
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_shrink_0()
                    .w(px(420.))
                    .max_w_full()
                    .px_3()
                    .pt(px(48.))
                    .pb(px(36.))
                    .child(div().px_2().child(self.connection_header(Some(copy_logs))))
                    .child(
                        self.progress
                            .render(ProgressState::Failed, window, cx.reduce_motion())
                            .mt(px(26.))
                            .mb(px(32.)),
                    )
                    .child(content),
            )
    }

    fn failure_logs(&self, error: &ssh::Error) -> Vec<(IconName, String)> {
        let reason = self.failure_reason(error);
        let history = if self.history.last() == Some(&reason) {
            &self.history[..self.history.len() - 1]
        } else {
            &self.history
        };
        let mut logs: Vec<_> = history
            .iter()
            .enumerate()
            .map(|(index, entry)| {
                let icon = if index == 0 {
                    IconName::User
                } else {
                    IconName::Settings
                };
                (icon, entry.clone())
            })
            .collect();
        logs.push((IconName::CircleX, reason));
        if let ssh::Error::HostKeyChanged { saved, presented } = error {
            logs.push((
                IconName::ShieldCheck,
                self.text(tr!(
                    "saved_fingerprint",
                    fingerprint = saved.fingerprint.as_str(),
                )),
            ));
            logs.push((
                IconName::FingerprintPattern,
                self.text(tr!(
                    "presented_fingerprint",
                    fingerprint = presented.fingerprint.as_str(),
                )),
            ));
        }
        logs
    }

    fn failure_log_card(&self, logs: Vec<(IconName, String)>) -> impl IntoElement {
        div()
            .id("failure-log-card")
            .flex()
            .flex_col()
            .gap_3()
            .rounded(px(crate::ui::SECTION_RADIUS))
            .bg(SURFACE.rgb())
            .px(px(36.))
            .py(px(28.))
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .child(self.log_entries("failure-log-entries").children(
                logs.into_iter().enumerate().map(|(index, (icon, entry))| {
                    div()
                        .flex()
                        .flex_shrink_0()
                        .items_start()
                        .gap_2()
                        .child(
                            div().mt_1().flex_shrink_0().child(
                                ui::icon(icon, 14.).text_color(
                                    (if icon == IconName::CircleX {
                                        FAILURE_COLOR
                                    } else {
                                        MUTED
                                    })
                                    .rgb(),
                                ),
                            ),
                        )
                        .child(
                            div()
                                .id(("connection-log-entry", index))
                                .role(Role::Label)
                                .aria_value(entry.clone())
                                .min_w_0()
                                .text_size(px(14.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(entry),
                        )
                }),
            ))
            .child(div().border_t_1().border_color(BORDER.rgb()))
            .child(
                Link::new("connection-help")
                    .href("https://man.openbsd.org/ssh")
                    .text_size(px(crate::ui::TEXT_SM))
                    .text_color(ui::INFO.rgb())
                    .child(self.text(tr!("connection_help"))),
            )
    }
}
