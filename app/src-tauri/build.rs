fn main() {
    // Windows test binaries that reference the manager (tauri's menu stack,
    // muda, is in the link) import TaskDialogIndirect from comctl32 — an API
    // that only exists in comctl32 v6, which Windows loads only for binaries
    // that embed a manifest declaring the dependency. The shipped binary
    // gets its manifest from tauri-build; the integration-test binaries need
    // their own, or they die at load with STATUS_ENTRYPOINT_NOT_FOUND.
    #[cfg(target_os = "windows")]
    {
        println!("cargo:rerun-if-changed=tests.manifest");
        println!("cargo:rustc-link-arg-tests=/MANIFEST:EMBED");
        println!("cargo:rustc-link-arg-tests=/MANIFESTINPUT:tests.manifest");
        println!("cargo:rustc-link-arg-tests=/MANIFESTUAC:NO");
    }
    tauri_build::build()
}
