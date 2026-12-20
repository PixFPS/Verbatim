fn main() {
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
