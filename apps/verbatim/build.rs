fn main() {
    // Explorer and unpinned taskbar entries use the executable's icon resource.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows")
        && std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc")
    {
        println!("cargo:rerun-if-changed=assets/verbatim.ico");
        let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
        let script = out.join("verbatim.rc");
        let resource = out.join("verbatim.res");
        std::fs::write(&script, "1 ICON \"assets/verbatim.ico\"\n").unwrap();
        let status = std::process::Command::new("rc.exe")
            .args(["/nologo", "/fo"])
            .arg(&resource)
            .arg(&script)
            .status()
            .expect("Run in a Visual Studio developer shell with the Windows SDK on PATH");
        assert!(status.success(), "Failed to compile the Windows icon");
        println!("cargo:rustc-link-arg-bins={}", resource.display());
    }

    #[cfg(all(target_os = "windows", feature = "vulkan"))]
    {
        // Workaround for whisper-rs-sys 0.15.0 + Vulkan SDK 1.4.370+:
        // ggml-vulkan.cpp references 16 set_rows_*_rte SPIR-V shader blobs whose _rte
        // variants are omitted by vulkan-shaders-gen, while the standard non-_rte
        // shaders are compiled into ggml-vulkan.lib. Alias each missing _rte symbol
        // directly in the MSVC linker to its corresponding standard shader.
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
}
