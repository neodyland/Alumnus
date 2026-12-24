#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod agents;
mod appearance;
mod device_data;
mod hosts;
mod keychain;
mod library_usage;
mod logs;
mod session_logs;
mod sessions;
mod sftp;
mod shortcuts;
mod terminal;
mod ui;

use std::{
    cell::RefCell,
    error::Error,
    path::PathBuf,
    rc::Rc,
    sync::{OnceLock, mpsc},
    thread,
};

use alumnus_client_core::ssh::Sessions;
use alumnus_client_core::{cloud, credentials, sync_api::SyncApi};
use device_data::AppProfile;
use gpui::{AppContext as _, Bounds, WindowBounds, WindowOptions, px, size};
#[cfg(target_os = "macos")]
use gpui::{Menu, MenuItem, OsAction, SystemMenuType};
use gpui_component::{Root, TitleBar};
use mf2::native::NativeI18n;
use tokio::{runtime, sync::oneshot};

mf2::include_generated!();

static LOG_DIRECTORY: OnceLock<PathBuf> = OnceLock::new();

fn main() -> std::process::ExitCode {
    if let Some(status) = agents::cli::run() {
        return status;
    }
    std::panic::set_hook(Box::new(|panic| {
        logs::report_fatal(
            LOG_DIRECTORY.get().map(PathBuf::as_path),
            &panic.to_string(),
        );
    }));
    match run() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            let message = format!("Alumnus startup failed: {error}");
            logs::report_fatal(LOG_DIRECTORY.get().map(PathBuf::as_path), &message);
            #[cfg(all(windows, not(debug_assertions)))]
            show_startup_error(&message);
            std::process::ExitCode::FAILURE
        }
    }
}

#[cfg(all(windows, not(debug_assertions)))]
fn show_startup_error(message: &str) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW};

    let text: Vec<_> = ui::visible_text(message, false)
        .encode_utf16()
        .chain([0])
        .collect();
    let title: Vec<_> = "Alumnus".encode_utf16().chain([0]).collect();
    // Both UTF-16 buffers stay alive for the synchronous call.
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            text.as_ptr(),
            title.as_ptr(),
            MB_OK | MB_ICONERROR,
        )
    };
}

#[cfg(windows)]
fn attach_cli_console() {
    use windows_sys::Win32::{
        Foundation::INVALID_HANDLE_VALUE,
        System::Console::{ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_OUTPUT_HANDLE},
    };
    // Respect stdout inherited from a pipe or a redirection.
    unsafe {
        let stdout = GetStdHandle(STD_OUTPUT_HANDLE);
        if stdout.is_null() || stdout == INVALID_HANDLE_VALUE {
            AttachConsole(ATTACH_PARENT_PROCESS);
        }
    }
}

#[cfg(target_os = "macos")]
fn install_macos_menu_bar(cx: &gpui::App, messages: &NativeI18n, sidebar_visible: bool) {
    use shortcuts::{
        CloseTab, Exit, MinimizeWindow, NewTab, OpenCloudSync, OpenHosts, OpenKeychain,
        OpenSettings, ToggleSidebar, ZoomWindow,
    };

    let app_name = messages.format(&tr!("app_name"));
    let settings = messages.format(&tr!("app_settings"));
    let services = messages.format(&tr!("menu_services"));
    let hosts = messages.format(&tr!("hosts"));
    let keychain = messages.format(&tr!("keychain"));
    let cloud = messages.format(&tr!("cloud_sync"));
    let new_tab = messages.format(&tr!("new_tab"));
    let close_tab = messages.format(&tr!("close_tab"));
    let file = messages.format(&tr!("menu_file"));
    let edit = messages.format(&tr!("menu_edit"));
    let cut = messages.format(&tr!("menu_cut"));
    let copy = messages.format(&tr!("copy"));
    let paste = messages.format(&tr!("paste"));
    let select_all = messages.format(&tr!("menu_select_all"));
    let undo = messages.format(&tr!("undo"));
    let redo = messages.format(&tr!("menu_redo"));
    let navigate = messages.format(&tr!("menu_navigate"));
    let view = messages.format(&tr!("menu_view"));
    let sidebar = messages.format(&tr!("toggle_navigation"));
    // GPUI only registers the window menu with AppKit when the title is "Window".
    let window = messages.format(&tr!("menu_window"));
    let minimize = messages.format(&tr!("menu_minimize"));
    let zoom = messages.format(&tr!("menu_zoom"));
    let quit = messages.format(&tr!("menu_quit", app = app_name.as_str()));

    cx.set_menus([
        Menu::new(app_name).items([
            MenuItem::action(settings, OpenSettings),
            MenuItem::separator(),
            MenuItem::os_submenu(services, SystemMenuType::Services),
            MenuItem::separator(),
            MenuItem::action(quit, Exit),
        ]),
        Menu::new(file).items([
            MenuItem::action(new_tab, NewTab),
            MenuItem::action(close_tab, CloseTab),
        ]),
        Menu::new(edit).items([
            MenuItem::os_action(undo, gpui_base::input::Undo, OsAction::Undo),
            MenuItem::os_action(redo, gpui_base::input::Redo, OsAction::Redo),
            MenuItem::separator(),
            MenuItem::os_action(cut, gpui_base::input::Cut, OsAction::Cut),
            MenuItem::os_action(copy, gpui_base::input::Copy, OsAction::Copy),
            MenuItem::os_action(paste, gpui_base::input::Paste, OsAction::Paste),
            MenuItem::os_action(select_all, gpui_base::input::SelectAll, OsAction::SelectAll),
        ]),
        Menu::new(navigate).items([
            MenuItem::action(hosts, OpenHosts),
            MenuItem::action(keychain, OpenKeychain),
            MenuItem::action(cloud, OpenCloudSync),
        ]),
        Menu::new(view).items([MenuItem::action(sidebar, ToggleSidebar).checked(sidebar_visible)]),
        Menu::new(window).items([
            MenuItem::action(minimize, MinimizeWindow),
            MenuItem::action(zoom, ZoomWindow),
        ]),
    ]);
}

fn run() -> Result<(), Box<dyn Error>> {
    let app = AppProfile::current()?;
    if app == AppProfile::Dev {
        let server = std::env::var_os("ALUMNUS_DEV_SYNC_SERVER")
            .unwrap_or_else(|| "https://localhost:8443".into());
        SyncApi::restrict_to_server(server.to_str().ok_or("Invalid ALUMNUS_DEV_SYNC_SERVER")?)
            .map_err(|_| "ALUMNUS_DEV_SYNC_SERVER must be a valid HTTPS sync server URL")?;
    }
    let root = app.root(std::env::var_os("ALUMNUS_DATA_DIR").map(PathBuf::from))?;
    let device = device_data::DeviceData::open(root, app)?;
    let data_dir = device.directory.clone();
    if let Some(profile) = device.profile {
        credentials::set_device_profile(profile);
    }
    let _ = LOG_DIRECTORY.set(data_dir.clone());
    logs::initialize(&data_dir);
    tracing::info!(version = env!("CARGO_PKG_VERSION"), "Alumnus started");
    let messages = NativeI18n::embedded(&CORPUS)?;
    let ssh = Sessions::default();
    let (handle, shutdown) = start_background_runtime(ssh.clone())?;
    let backend = Rc::new(RefCell::new(Some(shutdown)));
    let closing_backend = backend.clone();

    let window_error = Rc::new(RefCell::new(None));
    let launch_error = window_error.clone();
    let reset_error = window_error.clone();
    let reset = device_data::ResetOnExit::default();
    let reset_on_exit = reset.clone();
    // The umbrella crate pulls in a web backend whose Unicode dependency conflicts with MF2.
    #[cfg(windows)]
    let platform = Rc::new(gpui_platform_windows::WindowsPlatform::new(false)?);
    #[cfg(target_os = "macos")]
    let platform = Rc::new(gpui_platform_macos::MacPlatform::new(false));
    #[cfg(target_os = "linux")]
    let platform = gpui_platform_linux::current_platform(false);
    gpui::Application::with_platform(platform)
        .with_assets(gpui_kit_assets::AllAssets)
        .run(move |cx| {
            cx.set_global(app);
            cx.set_global(reset_on_exit);
            gpui_component::init(cx);
            ui::init(cx);
            shortcuts::init(cx);
            #[cfg(target_os = "macos")]
            install_macos_menu_bar(cx, &messages, true);
            gpui_component::set_locale(messages.locale());
            let bounds = Bounds::centered(None, size(px(1180.), px(760.)), cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(620.), px(480.))),
                #[cfg(target_os = "linux")]
                app_id: Some(
                    match app {
                        AppProfile::Dev => "alumnus-dev",
                        AppProfile::Release => "alumnus",
                    }
                    .into(),
                ),
                #[cfg(target_os = "linux")]
                icon: linux_window_icon(),
                ..TitleBar::window_options()
            };
            #[cfg(target_os = "macos")]
            let options = WindowOptions {
                titlebar: Some(gpui::TitlebarOptions {
                    traffic_light_position: Some(traffic_light_position()),
                    ..TitleBar::title_bar_options()
                }),
                ..options
            };
            let opened = cx.open_window(options, move |window, cx| {
                let title = match app {
                    AppProfile::Dev => tr!("app_name_dev"),
                    AppProfile::Release => tr!("app_name"),
                };
                window.set_window_title(&messages.format(&title));
                ui::observe_system_theme(window, cx);
                let view =
                    cx.new(|cx| hosts::Hosts::new(handle, ssh, data_dir, messages, window, cx));
                cx.new(|cx| Root::new(view, window, cx))
            });
            cx.on_window_closed(move |cx, _| {
                if cx.windows().is_empty() {
                    session_logs::shutdown(cx);
                    // AppKit may terminate the process without returning from Application::run.
                    if let Some(action) = reset.0.take() {
                        stop_background_runtime(&closing_backend);
                        if let Err(error) = reset_and_restart(&device, action) {
                            let message = format!("Data reset failed: {error}");
                            if cfg!(target_os = "macos") {
                                logs::report_fatal(Some(&device.directory), &message);
                            }
                            reset_error.replace(Some(message));
                        }
                    }
                    cx.quit();
                }
            })
            .detach();
            cx.spawn(async move |cx| match opened.await {
                Ok(_) => cx.update(|cx| cx.activate(true)),
                Err(error) => {
                    launch_error.replace(Some(error.to_string()));
                    cx.update(|cx| cx.quit());
                }
            })
            .detach();
        });

    stop_background_runtime(&backend);
    if let Some(error) = window_error.take() {
        return Err(error.into());
    }
    Ok(())
}

fn reset_and_restart(
    device: &device_data::DeviceData,
    action: device_data::DataReset,
) -> Result<(), Box<dyn Error>> {
    let executable = std::env::current_exe()?;
    match action {
        device_data::DataReset::SyncCache(connection) => {
            let runtime = runtime::Builder::new_current_thread()
                .enable_all()
                .build()?;
            runtime.block_on(async {
                let store = alumnus_client_core::store::Store::open(
                    &device.directory.join("alumnus.sqlite3"),
                )
                .await?;
                store.reset_cloud_cache(connection).await
            })?;
        }
        device_data::DataReset::Device => device.reset()?,
    }
    std::process::Command::new(executable)
        .args(std::env::args_os().skip(1))
        .spawn()?;
    Ok(())
}

type BackendShutdown = (oneshot::Sender<()>, thread::JoinHandle<()>);
type BackgroundRuntime = (runtime::Handle, BackendShutdown);

fn stop_background_runtime(backend: &RefCell<Option<BackendShutdown>>) {
    if let Some((shutdown, worker)) = backend.take() {
        let _ = shutdown.send(());
        let _ = worker.join();
    }
}

fn start_background_runtime(ssh: Sessions) -> Result<BackgroundRuntime, Box<dyn Error>> {
    let (ready, get_handle) = mpsc::sync_channel(1);
    let (shutdown, wait) = oneshot::channel();
    let worker = thread::Builder::new()
        .name("alumnus-backend".into())
        .spawn(move || {
            let runtime = match runtime::Builder::new_current_thread().enable_all().build() {
                Ok(runtime) => runtime,
                Err(error) => {
                    let _ = ready.send(Err(error));
                    return;
                }
            };
            if ready.send(Ok(runtime.handle().clone())).is_ok() {
                runtime.block_on(async {
                    let _ = wait.await;
                    let _ = tokio::time::timeout(std::time::Duration::from_secs(2), ssh.shutdown())
                        .await;
                });
                runtime.shutdown_timeout(std::time::Duration::from_secs(2));
            }
        })?;
    Ok((get_handle.recv()??, (shutdown, worker)))
}

#[cfg(target_os = "linux")]
fn linux_window_icon() -> Option<std::sync::Arc<image::RgbaImage>> {
    let png = include_bytes!("../../../packaging/icons/alumnus-256.png");
    image::load_from_memory_with_format(png, image::ImageFormat::Png)
        .ok()
        .map(|icon| std::sync::Arc::new(icon.into_rgba8()))
}

/// Centres the window buttons in the tab bar. gpui places them `y` below the top of a container
/// `y` taller than them on each side, and AppKit's standard window buttons are 16 points tall.
#[cfg(target_os = "macos")]
fn traffic_light_position() -> gpui::Point<gpui::Pixels> {
    const BUTTON_HEIGHT: f32 = 16.;
    gpui::point(px(9.), px((ui::TAB_BAR_HEIGHT - BUTTON_HEIGHT) / 2.))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn english_catalog_formats_connection_details() {
        let mut messages = NativeI18n::embedded(&CORPUS).unwrap();
        messages.set_locale("en").unwrap();
        assert_eq!(messages.source_locale(), "en");
        assert_eq!(
            messages.format(&tr!(
                "connection_endpoint",
                username = "developer",
                host = "example.test",
                port = "22"
            )),
            "developer @ example.test:22"
        );
    }

    #[test]
    fn english_catalog_localizes_group_host_count() {
        let mut messages = NativeI18n::embedded(&CORPUS).unwrap();
        messages.set_locale("en").unwrap();
        for (count, expected) in [(0_u64, "0 hosts"), (1, "1 host"), (2, "2 hosts")] {
            assert_eq!(
                messages.format(&tr!("group_host_count", count = count)),
                expected
            );
        }
    }
}
