fn main() {
    verbatim_build::embed_icon("assets/verbatim.ico");
    verbatim_build::alias_vulkan_shaders();
    verbatim_build::make_deps_folder();
    verbatim_build::load_only_own_libraries();
    verbatim_build::list_functions();
}
