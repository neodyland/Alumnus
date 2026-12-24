use alumnus_client_core::store::ShortcutPreferences;
use gpui::{
    Action, App, Global, KeyBinding, KeyBindingContextPredicate, KeyBindingMetaIndex, Keystroke,
    NoAction, OperatingSystem, actions,
};
use mf2::native::NativeI18n;

use crate::tr;

actions!(
    alumnus,
    [
        OpenHosts,
        OpenKeychain,
        OpenSettings,
        OpenCloudSync,
        NewTab,
        FocusLauncher,
        JumpToTab,
        ToggleSidebar,
        CloseTab,
        Exit,
        OpenLocalTerminal,
        OpenSnippets,
        OpenSftp,
        NextTab,
        PreviousTab,
        ToggleTerminalPanel,
        CopyTerminal,
        CopyOrInterrupt,
        SelectAllTerminal,
        ClearScrollback,
        ResetTerminal,
        FindTerminal,
        PasteTerminal,
        MinimizeWindow,
        ZoomWindow
    ]
);

#[derive(Clone, PartialEq, Action)]
#[action(namespace = alumnus, no_json)]
pub(crate) struct SwitchToTab(pub usize);

const MANAGED_BINDING: KeyBindingMetaIndex = KeyBindingMetaIndex(u32::MAX);

struct ActiveShortcuts(ShortcutPreferences);
impl Global for ActiveShortcuts {}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Shortcut {
    SwitchTab,
    Copy,
    SelectAll,
    ClearScrollback,
    ResetTerminal,
    Paste,
    Find,
    Hosts,
    LocalTerminal,
    CloseTab,
    NextTab,
    PreviousTab,
    FocusLauncher,
    JumpToTab,
    NewTab,
    TerminalPanel,
    Snippets,
    Settings,
    Sftp,
    Keychain,
    Cloud,
    Sidebar,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Scope {
    Global,
    Terminal,
    OutsideTerminal,
}

impl Scope {
    fn predicate(self) -> &'static str {
        match self {
            Self::Global => "Alumnus",
            Self::Terminal => "AlumnusTerminal",
            Self::OutsideTerminal => "Alumnus && !AlumnusTerminal",
        }
    }

    fn overlaps(self, other: Self) -> bool {
        self == Self::Global || other == Self::Global || self == other
    }
}

impl Shortcut {
    pub(crate) const ALL: [Self; 22] = [
        Self::SwitchTab,
        Self::Copy,
        Self::SelectAll,
        Self::ClearScrollback,
        Self::ResetTerminal,
        Self::Paste,
        Self::Find,
        Self::Hosts,
        Self::LocalTerminal,
        Self::CloseTab,
        Self::NextTab,
        Self::PreviousTab,
        Self::FocusLauncher,
        Self::JumpToTab,
        Self::NewTab,
        Self::TerminalPanel,
        Self::Snippets,
        Self::Settings,
        Self::Sftp,
        Self::Keychain,
        Self::Cloud,
        Self::Sidebar,
    ];

    fn id(self) -> &'static str {
        match self {
            Self::SwitchTab => "switch_tab",
            Self::Copy => "terminal_copy",
            Self::SelectAll => "terminal_select_all",
            Self::ClearScrollback => "terminal_clear_scrollback",
            Self::ResetTerminal => "terminal_reset",
            Self::Paste => "terminal_paste",
            Self::Find => "terminal_find",
            Self::Hosts => "open_hosts",
            Self::LocalTerminal => "open_local_terminal",
            Self::CloseTab => "close_tab",
            Self::NextTab => "next_tab",
            Self::PreviousTab => "previous_tab",
            Self::FocusLauncher => "focus_launcher",
            Self::JumpToTab => "jump_to_tab",
            Self::NewTab => "new_tab",
            Self::TerminalPanel => "terminal_panel",
            Self::Snippets => "open_snippets",
            Self::Settings => "open_settings",
            Self::Sftp => "open_sftp",
            Self::Keychain => "open_keychain",
            Self::Cloud => "open_cloud",
            Self::Sidebar => "toggle_sidebar",
        }
    }

    pub(crate) fn label(self, messages: &NativeI18n) -> String {
        match self {
            Self::SwitchTab => messages.format(&tr!("shortcut_switch_tab")),
            Self::SelectAll => messages.format(&tr!("terminal_select_all")),
            Self::ClearScrollback => messages.format(&tr!("terminal_clear_scrollback")),
            Self::ResetTerminal => messages.format(&tr!("terminal_reset")),
            Self::Copy => messages.format(&tr!("shortcut_terminal_copy")),
            Self::Paste => messages.format(&tr!("shortcut_terminal_paste")),
            Self::Find => messages.format(&tr!("terminal_find")),
            Self::Hosts => messages.format(&tr!("shortcut_open_hosts")),
            Self::LocalTerminal => messages.format(&tr!("open_local_terminal")),
            Self::CloseTab => messages.format(&tr!("close_tab")),
            Self::NextTab => messages.format(&tr!("shortcut_next_tab")),
            Self::PreviousTab => messages.format(&tr!("shortcut_previous_tab")),
            Self::FocusLauncher => messages.format(&tr!("shortcut_focus_launcher")),
            Self::JumpToTab => messages.format(&tr!("shortcut_jump")),
            Self::NewTab => messages.format(&tr!("new_tab")),
            Self::TerminalPanel => messages.format(&tr!("toggle_terminal_panel")),
            Self::Snippets => messages.format(&tr!("shortcut_open_snippets")),
            Self::Settings => messages.format(&tr!("app_settings")),
            Self::Sftp => messages.format(&tr!("shortcut_open_sftp")),
            Self::Keychain => messages.format(&tr!("shortcut_open_keychain")),
            Self::Cloud => messages.format(&tr!("cloud_sync")),
            Self::Sidebar => messages.format(&tr!("toggle_navigation")),
        }
    }

    fn defaults(self, os: OperatingSystem) -> Option<&'static str> {
        let (pc, mac) = match self {
            Self::SwitchTab => ("ctrl-alt-1", "cmd-alt-1"),
            Self::Copy => ("ctrl-shift-c", "cmd-c"),
            Self::SelectAll => ("ctrl-shift-a", "cmd-a"),
            Self::ClearScrollback => ("ctrl-shift-k", "cmd-shift-k"),
            Self::ResetTerminal => return None,
            Self::Paste => ("ctrl-shift-v", "cmd-v"),
            Self::Find => ("ctrl-shift-f", "cmd-f"),
            Self::Hosts => ("ctrl-1", "cmd-1"),
            Self::LocalTerminal => ("ctrl-l", "cmd-l"),
            Self::CloseTab => ("ctrl-shift-w", "cmd-w"),
            Self::NextTab => ("alt-right", "cmd-shift-]"),
            Self::PreviousTab => ("alt-left", "cmd-shift-["),
            Self::FocusLauncher => ("ctrl-k", "cmd-k"),
            Self::JumpToTab => ("ctrl-shift-j", "cmd-j"),
            Self::NewTab => ("ctrl-t", "cmd-t"),
            Self::TerminalPanel => ("ctrl-.", "cmd-."),
            Self::Snippets => ("ctrl-shift-s", "cmd-shift-s"),
            Self::Settings => ("ctrl-,", "cmd-,"),
            Self::Sftp | Self::Keychain | Self::Cloud | Self::Sidebar => return None,
        };
        Some(if os == OperatingSystem::Mac { mac } else { pc })
    }

    fn scope(self, key: &Keystroke) -> Scope {
        match self {
            Self::Copy
            | Self::Paste
            | Self::Find
            | Self::SelectAll
            | Self::ClearScrollback
            | Self::ResetTerminal => Scope::Terminal,
            _ if !key.modifiers.shift
                && !key.modifiers.platform
                && (key.modifiers.control
                    && !key.modifiers.alt
                    && key
                        .key
                        .as_bytes()
                        .iter()
                        .copied()
                        .any(|letter| key.key.len() == 1 && letter.is_ascii_alphabetic())
                    || key.modifiers.alt
                        && !key.modifiers.control
                        && matches!(key.key.as_str(), "left" | "right")) =>
            {
                Scope::OutsideTerminal
            }
            _ => Scope::Global,
        }
    }

    fn action(self, index: usize) -> Box<dyn Action> {
        match self {
            Self::SwitchTab => Box::new(SwitchToTab(index)),
            Self::Copy => Box::new(CopyTerminal),
            Self::SelectAll => Box::new(SelectAllTerminal),
            Self::ClearScrollback => Box::new(ClearScrollback),
            Self::ResetTerminal => Box::new(ResetTerminal),
            Self::Paste => Box::new(PasteTerminal),
            Self::Find => Box::new(FindTerminal),
            Self::Hosts => Box::new(OpenHosts),
            Self::LocalTerminal => Box::new(OpenLocalTerminal),
            Self::CloseTab => Box::new(CloseTab),
            Self::NextTab => Box::new(NextTab),
            Self::PreviousTab => Box::new(PreviousTab),
            Self::FocusLauncher => Box::new(FocusLauncher),
            Self::JumpToTab => Box::new(JumpToTab),
            Self::NewTab => Box::new(NewTab),
            Self::TerminalPanel => Box::new(ToggleTerminalPanel),
            Self::Snippets => Box::new(OpenSnippets),
            Self::Settings => Box::new(OpenSettings),
            Self::Sftp => Box::new(OpenSftp),
            Self::Keychain => Box::new(OpenKeychain),
            Self::Cloud => Box::new(OpenCloudSync),
            Self::Sidebar => Box::new(ToggleSidebar),
        }
    }

    pub(crate) fn current(
        self,
        preferences: &ShortcutPreferences,
        os: OperatingSystem,
    ) -> Option<Keystroke> {
        let value = match preferences.bindings.get(self.id()) {
            Some(value) => value.as_deref(),
            None => self.defaults(os),
        }?;
        Keystroke::parse_with_os(value, os)
            .ok()
            .and_then(|key| self.normalize(key))
    }

    pub(crate) fn normalize(self, mut key: Keystroke) -> Option<Keystroke> {
        let modifiers = key.modifiers;
        let modified = modifiers.control || modifiers.alt || modifiers.platform;
        let function = key
            .key
            .strip_prefix('f')
            .and_then(|index| index.parse::<u8>().ok())
            .is_some_and(|index| (1..=24).contains(&index));
        if !modified && !function {
            return None;
        }
        if matches!(
            key.key.as_str(),
            "" | "control"
                | "ctrl"
                | "alt"
                | "shift"
                | "platform"
                | "cmd"
                | "super"
                | "win"
                | "fn"
                | "capslock"
        ) {
            return None;
        }
        if self == Self::SwitchTab {
            if !modified
                || !matches!(
                    key.key.as_str(),
                    "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9"
                )
            {
                return None;
            }
            key.key = "1".to_owned();
        }
        key.key_char = None;
        Some(key)
    }

    fn expanded(self, key: &Keystroke) -> impl Iterator<Item = Keystroke> + '_ {
        (0..if self == Self::SwitchTab { 9 } else { 1 }).map(move |index| {
            let mut key = key.clone();
            if self == Self::SwitchTab {
                key.key = (index + 1).to_string();
            }
            key
        })
    }

    pub(crate) fn conflict(
        self,
        key: &Keystroke,
        preferences: &ShortcutPreferences,
        os: OperatingSystem,
    ) -> Option<Self> {
        let scope = self.scope(key);
        Self::ALL
            .into_iter()
            .filter(|other| *other != self)
            .find(|other| {
                other.current(preferences, os).is_some_and(|bound| {
                    scope.overlaps(other.scope(&bound))
                        && self
                            .expanded(key)
                            .any(|key| other.expanded(&bound).any(|bound| key == bound))
                })
            })
    }

    pub(crate) fn set(
        self,
        key: Option<Keystroke>,
        preferences: &mut ShortcutPreferences,
        os: OperatingSystem,
    ) {
        preferences
            .bindings
            .insert(self.id().to_owned(), key.map(|key| key.unparse(os)));
    }

    pub(crate) fn hint(self, cx: &App) -> Option<String> {
        let preferences = &cx.try_global::<ActiveShortcuts>()?.0;
        preferences.enabled.then_some(())?;
        let key = self.current(preferences, cx.platform_info().os)?;
        Some(key_labels(self, &key, cx.platform_info().os).join("+"))
    }
}

pub(crate) fn key_labels(shortcut: Shortcut, key: &Keystroke, os: OperatingSystem) -> Vec<String> {
    let modifiers = key.modifiers;
    let mut labels: Vec<_> = [
        (modifiers.control, "Ctrl"),
        (
            modifiers.alt,
            if os == OperatingSystem::Mac {
                "Option"
            } else {
                "Alt"
            },
        ),
        (modifiers.shift, "Shift"),
        (
            modifiers.platform,
            match os {
                OperatingSystem::Mac => "Cmd",
                OperatingSystem::Windows => "Win",
                _ => "Super",
            },
        ),
        (modifiers.function, "Fn"),
    ]
    .into_iter()
    .filter(|(active, _)| *active)
    .map(|(_, label)| label.to_owned())
    .collect();
    labels.push(if shortcut == Shortcut::SwitchTab {
        "[1…9]".to_owned()
    } else {
        match key.key.as_str() {
            "left" => "←".to_owned(),
            "right" => "→".to_owned(),
            "up" => "↑".to_owned(),
            "down" => "↓".to_owned(),
            "space" => "Space".to_owned(),
            key => key.to_ascii_uppercase(),
        }
    });
    labels
}

pub(crate) fn init(cx: &mut App) {
    let terminal = Some(Scope::Terminal.predicate());
    // Let the terminal's key handler receive Tab before the default focus traversal runs.
    cx.bind_keys([
        KeyBinding::new("tab", NoAction, terminal),
        KeyBinding::new("shift-tab", NoAction, terminal),
    ]);
    // Standard window shortcuts are not user-configurable, so they stay active when
    // managed shortcuts are disabled and are preserved across `install` calls.
    #[cfg(target_os = "macos")]
    cx.bind_keys([
        KeyBinding::new("cmd-q", Exit, Some("Alumnus")),
        KeyBinding::new("cmd-m", MinimizeWindow, Some("Alumnus")),
    ]);
    install(&ShortcutPreferences::default(), cx);
}

/// Ctrl+C and Ctrl+V work in Windows terminals next to the default shortcuts. Customizing or
/// disabling Copy or Paste gives its key back to the shell.
fn windows_clipboard_keys(
    preferences: &ShortcutPreferences,
    os: OperatingSystem,
) -> Vec<(&'static str, Box<dyn Action>)> {
    let keys: [(Shortcut, &str, Box<dyn Action>); 2] = [
        (Shortcut::Copy, "ctrl-c", Box::new(CopyOrInterrupt)),
        (Shortcut::Paste, "ctrl-v", Box::new(PasteTerminal)),
    ];
    keys.into_iter()
        .filter(|(shortcut, ..)| {
            os == OperatingSystem::Windows && !preferences.bindings.contains_key(shortcut.id())
        })
        .map(|(_, key, action)| (key, action))
        .collect()
}

pub(crate) fn install(preferences: &ShortcutPreferences, cx: &mut App) {
    let mut bindings = cx
        .key_bindings()
        .borrow()
        .bindings()
        .filter(|binding| binding.meta() != Some(MANAGED_BINDING))
        .cloned()
        .collect::<Vec<_>>();
    let os = cx.platform_info().os;
    if preferences.enabled {
        // Managed bindings come later in the list, so a custom shortcut on these keys wins.
        for (key, action) in windows_clipboard_keys(preferences, os) {
            let context = KeyBindingContextPredicate::parse(Scope::Terminal.predicate())
                .expect("valid shortcut context");
            if let Ok(binding) =
                KeyBinding::load(key, action, Some(context.into()), false, None, cx)
            {
                bindings.push(binding.with_meta(MANAGED_BINDING));
            }
        }
        for shortcut in Shortcut::ALL {
            let Some(key) = shortcut.current(preferences, os) else {
                continue;
            };
            let scope = shortcut.scope(&key).predicate();
            let context = KeyBindingContextPredicate::parse(scope).expect("valid shortcut context");
            for (index, key) in shortcut.expanded(&key).enumerate() {
                if let Ok(binding) = KeyBinding::load(
                    &key.unparse(os),
                    shortcut.action(index),
                    Some(context.clone().into()),
                    false,
                    None,
                    cx,
                ) {
                    bindings.push(binding.with_meta(MANAGED_BINDING));
                }
            }
        }
    }
    cx.clear_key_bindings();
    cx.bind_keys(bindings);
    cx.set_global(ActiveShortcuts(preferences.clone()));
}
