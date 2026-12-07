fn main() {
    mf2_build::run();
    embed_windows_icon();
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
