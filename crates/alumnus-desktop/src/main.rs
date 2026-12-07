#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod appearance;
mod hosts;
mod keychain;
mod logs;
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
use alumnus_client_core::{cloud, credentials};
use directories::ProjectDirs;
use gpui::{AppContext as _, Bounds, WindowBounds, WindowOptions, px, size};
use gpui_component::{Root, TitleBar};
use mf2::native::NativeI18n;
use tokio::{runtime, sync::oneshot};

mf2::include_generated!();

static LOG_DIRECTORY: OnceLock<PathBuf> = OnceLock::new();

fn main() -> std::process::ExitCode {
    if std::env::args_os()
        .nth(1)
        .is_some_and(|arg| arg == "--version" || arg == "-V")
    {
        #[cfg(windows)]
        attach_version_console();
        println!("Alumnus {}", env!("CARGO_PKG_VERSION"));
        return std::process::ExitCode::SUCCESS;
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
fn attach_version_console() {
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

fn run() -> Result<(), Box<dyn Error>> {
    let data_dir = match std::env::var_os("ALUMNUS_DATA_DIR") {
        Some(path) => PathBuf::from(path),
        None => ProjectDirs::from("", "Alumnus", "Alumnus")
            .ok_or("The local user data directory is unavailable")?
            .data_local_dir()
            .to_owned(),
    };
    let _ = LOG_DIRECTORY.set(data_dir.clone());
    let mut directory = std::fs::DirBuilder::new();
    directory.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt as _;
        directory.mode(0o700);
    }
    directory.create(&data_dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&data_dir, std::fs::Permissions::from_mode(0o700))?;
    }
    logs::initialize(&data_dir);
    tracing::info!(version = env!("CARGO_PKG_VERSION"), "Alumnus started");
    let messages = NativeI18n::embedded(&CORPUS)?;
    let ssh = Sessions::default();
    let (handle, shutdown, worker) = start_background_runtime(ssh.clone())?;

    let window_error = Rc::new(RefCell::new(None));
    let launch_error = window_error.clone();
    gpui_platform::application()
        .with_assets(gpui_kit_assets::AllAssets)
        .run(move |cx| {
            gpui_component::init(cx);
            ui::init(cx);
            shortcuts::install(&Default::default(), cx);
            gpui_component::set_locale(messages.locale());
            let bounds = Bounds::centered(None, size(px(1180.), px(760.)), cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(620.), px(480.))),
                #[cfg(target_os = "linux")]
                app_id: Some("alumnus".into()),
                #[cfg(target_os = "linux")]
                icon: linux_window_icon(),
                ..TitleBar::window_options()
            };
            let opened = cx.open_window(options, |window, cx| {
                window.set_window_title(&messages.format(&tr!("app_name")));
                ui::observe_system_theme(window, cx);
                let view =
                    cx.new(|cx| hosts::Hosts::new(handle, ssh, data_dir, messages, window, cx));
                cx.new(|cx| Root::new(view, window, cx))
            });
            if let Err(error) = opened {
                launch_error.replace(Some(error.to_string()));
                cx.quit();
                return;
            }
            cx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();
            cx.activate(true);
        });

    let _ = shutdown.send(());
    let _ = worker.join();
    if let Some(error) = window_error.take() {
        return Err(error.into());
    }
    Ok(())
}

type BackgroundRuntime = (runtime::Handle, oneshot::Sender<()>, thread::JoinHandle<()>);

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
    Ok((get_handle.recv()??, shutdown, worker))
}

#[cfg(target_os = "linux")]
fn linux_window_icon() -> Option<std::sync::Arc<image::RgbaImage>> {
    let png = include_bytes!("../../../packaging/icons/alumnus-256.png");
    image::load_from_memory_with_format(png, image::ImageFormat::Png)
        .ok()
        .map(|icon| std::sync::Arc::new(icon.into_rgba8()))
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
