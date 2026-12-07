use super::*;

pub(crate) struct FilePane {
    pub(super) id: Uuid,
    pub(super) name: String,
    pub(super) platform: Option<crate::hosts::platform::PlatformBadge>,
    pub(super) remote: bool,
    pub(super) opposite: Option<WeakEntity<Self>>,
    pub(super) focus: FocusHandle,
    pub(super) transfer: Entity<TransferBar>,
    pub(super) moving: bool,
    pub(super) runtime: Handle,
    pub(super) messages: Rc<NativeI18n>,
    pub(super) initial: Location,
    pub(super) directory: Option<Location>,
    pub(super) entries: Vec<Entry>,
    pub(super) history: Vec<Location>,
    pub(super) current: usize,
    pub(super) selection: HashSet<OsString>,
    pub(super) anchor: Option<OsString>,
    pub(super) path: Entity<InputState>,
    pub(super) path_editing: bool,
    pub(super) filter: Entity<InputState>,
    pub(super) filtering: bool,
    pub(super) hidden: bool,
    pub(super) busy: Option<String>,
    pub(super) error: Option<String>,
    pub(super) delete_guard: Option<tokio_util::sync::DropGuard>,
    pub(super) edits: Vec<file_edit::WorkingCopy>,
    pub(super) edits_scroll: gpui::ScrollHandle,
    pub(super) sort: (view::Sort, bool),
    pub(super) scroll: UniformListScrollHandle,
    pub(super) _subscriptions: [Subscription; 3],
}

pub(crate) enum PaneEvent {
    ChangeHost,
    CloseConnection,
}
impl EventEmitter<PaneEvent> for FilePane {}

pub(crate) struct FilePaneOptions {
    pub name: String,
    pub location: Location,
    pub platform: Option<crate::hosts::platform::PlatformBadge>,
}

impl FilePane {
    pub(crate) fn new(
        options: FilePaneOptions,
        runtime: Handle,
        messages: Rc<NativeI18n>,
        transfer: Entity<TransferBar>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let FilePaneOptions {
            name,
            location: initial,
            platform,
        } = options;
        let path = cx.new(|cx| InputState::new(window, cx));
        let filter = cx.new(|cx| {
            InputState::new(window, cx).placeholder(messages.format(&crate::tr!("sftp_filter")))
        });
        let path_focus = path.read(cx).focus_handle(cx);
        let subscriptions = [
            cx.subscribe_in(&path, window, |pane: &mut Self, _, event, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. })
                    && let Some(directory) = &pane.directory
                {
                    let value = pane.path.read(cx).value();
                    pane.navigate(
                        directory.resolve(value.as_str()),
                        operations::Navigation::Visit,
                        window,
                        cx,
                    );
                }
            }),
            cx.subscribe(&filter, |pane: &mut Self, _, event, cx| {
                if matches!(event, InputEvent::Change) {
                    pane.selection.clear();
                    pane.anchor = None;
                    cx.notify();
                }
            }),
            cx.on_focus_out(&path_focus, window, |pane: &mut Self, _, _, cx| {
                if pane.path_editing {
                    pane.path_editing = false;
                    cx.notify();
                }
            }),
        ];
        let mut pane = Self {
            id: Uuid::new_v4(),
            name,
            platform,
            remote: initial.is_remote(),
            opposite: None,
            focus: cx.focus_handle(),
            transfer,
            moving: false,
            runtime,
            messages,
            initial: initial.clone(),
            directory: None,
            entries: Vec::new(),
            history: Vec::new(),
            current: 0,
            selection: HashSet::new(),
            anchor: None,
            path,
            path_editing: false,
            filter,
            filtering: false,
            hidden: false,
            busy: None,
            error: None,
            delete_guard: None,
            edits: Vec::new(),
            edits_scroll: gpui::ScrollHandle::new(),
            sort: (view::Sort::Name, true),
            scroll: UniformListScrollHandle::new(),
            _subscriptions: subscriptions,
        };
        pane.navigate(initial, operations::Navigation::Visit, window, cx);
        pane
    }

    pub(crate) fn local_start() -> Location {
        #[cfg(windows)]
        let path = std::env::var_os("SystemDrive")
            .map(|drive| {
                let mut path = PathBuf::from(drive);
                path.push(r"\");
                path
            })
            .unwrap_or_else(|| PathBuf::from(r"C:\"));
        #[cfg(not(windows))]
        let path = PathBuf::from("/");
        Location::Local(path)
    }

    pub(crate) fn destination(&self) -> Option<(Uuid, Location)> {
        Some((self.id, self.directory.clone()?))
    }

    pub(crate) fn set_opposite(
        &mut self,
        opposite: Option<WeakEntity<Self>>,
        cx: &mut Context<Self>,
    ) {
        self.opposite = opposite;
        cx.notify();
    }

    pub(crate) fn set_platform(
        &mut self,
        platform: Option<crate::hosts::platform::PlatformBadge>,
        cx: &mut Context<Self>,
    ) {
        self.platform = platform;
        cx.notify();
    }

    pub(super) fn text(&self, msg: impl Message) -> String {
        self.messages.format(&msg)
    }
}
