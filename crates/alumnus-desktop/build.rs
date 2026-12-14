fn main() {
    mf2_build::run();
    embed_windows_icon();
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows")
        && std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc")
    {
        // Rendering an SSH session with GPUI exceeds MSVC's default 1 MiB main stack in debug builds.
        println!("cargo:rustc-link-arg-bin=alumnus=/STACK:4194304");
    }
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("linux") {
        // GPUI drops the keypad prefix after resolving the XKB symbol on X11 and Wayland.
        println!("cargo:rustc-link-arg=-Wl,--wrap=xkb_state_key_get_one_sym");
    }
}

#[cfg(windows)]
fn embed_windows_icon() {
    let icon = "../../packaging/icons/alumnus.ico";
    println!("cargo:rerun-if-changed={icon}");
    let mut resource = winresource::WindowsResource::new();
    resource.set_icon(icon);
    resource.set("ProductName", "Alumnus");
    resource.set("FileDescription", "Alumnus SSH client");
    resource.set("FileVersion", env!("CARGO_PKG_VERSION"));
    resource.set("ProductVersion", env!("CARGO_PKG_VERSION"));
    resource
        .compile()
        .expect("failed to embed Windows application icon");
}

#[cfg(not(windows))]
fn embed_windows_icon() {}
