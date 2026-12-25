//! Build script helpers for Verbatim and the apps built on it. `installer.iss` is beside them.

/// Embeds `ico` (relative to the package folder) as icon resource 1 in every binary of
/// the package. Explorer, the taskbar and the window icon code use that resource.
pub fn embed_icon(ico: &str) {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows")
        || std::env::var("CARGO_CFG_TARGET_ENV").as_deref() != Ok("msvc")
    {
        return;
    }
    println!("cargo:rerun-if-changed={ico}");
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    let script = out.join("icon.rc");
    let resource = out.join("icon.res");
    std::fs::write(&script, format!("1 ICON \"{ico}\"\n")).unwrap();
    let status = std::process::Command::new("rc.exe")
        .args(["/nologo", "/fo"])
        .arg(&resource)
        .arg(&script)
        .status()
        .expect("Run in a Visual Studio developer shell with the Windows SDK on PATH");
    assert!(status.success(), "Failed to compile the Windows icon");
    println!("cargo:rustc-link-arg-bins={}", resource.display());
}

/// Workaround for whisper-rs-sys 0.15.0 + Vulkan SDK 1.4.370+:
/// ggml-vulkan.cpp references 16 set_rows_*_rte SPIR-V shader blobs whose _rte
/// variants are omitted by vulkan-shaders-gen, while the standard non-_rte
/// shaders are compiled into ggml-vulkan.lib. Alias each missing _rte symbol
/// directly in the MSVC linker to its corresponding standard shader.
pub fn alias_vulkan_shaders() {
    if !cfg!(target_os = "windows") || std::env::var_os("CARGO_FEATURE_VULKAN").is_none() {
        return;
    }
    const NAMES: &[&str] = &[
        "set_rows_f16_i32",
        "set_rows_f16_i64",
        "set_rows_f32_i32",
        "set_rows_f32_i64",
        "set_rows_iq4_nl_i32",
        "set_rows_iq4_nl_i64",
        "set_rows_q4_0_i32",
        "set_rows_q4_0_i64",
        "set_rows_q4_1_i32",
        "set_rows_q4_1_i64",
        "set_rows_q5_0_i32",
        "set_rows_q5_0_i64",
        "set_rows_q5_1_i32",
        "set_rows_q5_1_i64",
        "set_rows_q8_0_i32",
        "set_rows_q8_0_i64",
    ];
    for name in NAMES {
        println!(
            "cargo:rustc-link-arg=/ALTERNATENAME:?{name}_rte_data@@3QBEB=?{name}_data@@3QBEB"
        );
        println!(
            "cargo:rustc-link-arg=/ALTERNATENAME:?{name}_rte_len@@3_KB=?{name}_len@@3_KB"
        );
    }
}

/// Windows looks for the libraries an app is linked with in the app's folder and System32, and
/// nowhere else (LOAD_LIBRARY_SEARCH_APPLICATION_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32). Without
/// this it would also try the current folder, which is wherever the opened file lies.
pub fn load_only_own_libraries() {
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        println!("cargo:rustc-link-arg-bins=/DEPENDENTLOADFLAG:0xA00");
    }
}

/// With `LINK_MAP` set to a file, the linker lists there where each function of the app is. The
/// release script puts those names into the app, for its crash reports (see `names.rs`).
pub fn list_functions() {
    println!("cargo:rerun-if-env-changed=LINK_MAP");
    if let Ok(map) = std::env::var("LINK_MAP") {
        println!("cargo:rustc-link-arg-bins=/MAP:{map}");
    }
}

/// Workaround for ort-sys 2.0.0-rc.15 on newer Cargo versions: it waits for DirectML.dll in
/// `deps`, a folder Cargo no longer makes, so every build would compile the engine and the
/// app again. With the folder there, an unchanged build has nothing to do.
pub fn make_deps_folder() {
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    let build = out.ancestors().find(|folder| folder.ends_with("build"));
    if let Some(target) = build.and_then(|folder| folder.parent()) {
        let _ = std::fs::create_dir(target.join("deps"));
    }
}
