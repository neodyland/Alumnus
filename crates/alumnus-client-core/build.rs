fn main() {
    #[cfg(feature = "touch-id")]
    macos::build_touch_id();
}

#[cfg(feature = "touch-id")]
mod macos {
    use std::{env, path::PathBuf, process::Command};

    pub fn build_touch_id() {
        println!("cargo:rerun-if-changed=src/ssh/touch_id_bridge.swift");
        println!("cargo:rerun-if-env-changed=MACOSX_DEPLOYMENT_TARGET");

        if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos") {
            return;
        }

        let arch = match env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
            Ok("aarch64") => "arm64",
            Ok("x86_64") => "x86_64",
            other => panic!("unsupported macOS target architecture: {other:?}"),
        };
        let deployment_target =
            env::var("MACOSX_DEPLOYMENT_TARGET").unwrap_or_else(|_| "15.0".to_owned());
        let swift_target = format!("{arch}-apple-macos{deployment_target}");

        let sdk_output = Command::new("xcrun")
            .args(["--show-sdk-path"])
            .output()
            .expect("failed to execute xcrun --show-sdk-path");
        assert!(
            sdk_output.status.success(),
            "xcrun --show-sdk-path failed: {}",
            String::from_utf8_lossy(&sdk_output.stderr)
        );
        let sdk_path = String::from_utf8(sdk_output.stdout)
            .expect("macOS SDK path is not valid UTF-8")
            .trim()
            .to_owned();

        let out_dir = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR is unset"));
        let object = out_dir.join("touch_id_bridge.o");
        let archive = out_dir.join("libalumnus_touch_id.a");

        let compile = Command::new("xcrun")
            .args([
                "swiftc",
                "-parse-as-library",
                "-O",
                "-target",
                &swift_target,
                "-sdk",
                &sdk_path,
                "-emit-object",
                "src/ssh/touch_id_bridge.swift",
                "-o",
            ])
            .arg(&object)
            .status()
            .expect("failed to execute xcrun swiftc");
        assert!(
            compile.success(),
            "swiftc failed to compile touch_id_bridge.swift"
        );

        let pack = Command::new("xcrun")
            .args(["ar", "rcs"])
            .arg(&archive)
            .arg(&object)
            .status()
            .expect("failed to execute xcrun ar");
        assert!(pack.success(), "ar failed to archive libalumnus_touch_id.a");

        emit_swift_runtime_paths(&swift_target);

        println!("cargo:rustc-link-search=native={}", out_dir.display());
        println!("cargo:rustc-link-lib=static=alumnus_touch_id");
        println!("cargo:rustc-link-lib=framework=CryptoKit");
        println!("cargo:rustc-link-lib=framework=Foundation");
        println!("cargo:rustc-link-lib=framework=LocalAuthentication");
        println!("cargo:rustc-link-lib=framework=Security");
    }

    #[cfg(target_os = "macos")]
    fn emit_swift_runtime_paths(swift_target: &str) {
        let info = Command::new("xcrun")
            .args(["swiftc", "-target", swift_target, "-print-target-info"])
            .output()
            .expect("failed to execute swiftc -print-target-info");
        assert!(
            info.status.success(),
            "swiftc -print-target-info failed: {}",
            String::from_utf8_lossy(&info.stderr)
        );
        let parsed: serde_json::Value =
            serde_json::from_slice(&info.stdout).expect("invalid swiftc target info JSON");
        if let Some(paths) = parsed
            .pointer("/paths/runtimeLibraryPaths")
            .and_then(|value| value.as_array())
        {
            for path in paths.iter().filter_map(|value| value.as_str()) {
                println!("cargo:rustc-link-search=native={path}");
            }
        }
    }

    #[cfg(not(target_os = "macos"))]
    fn emit_swift_runtime_paths(_swift_target: &str) {}
}
