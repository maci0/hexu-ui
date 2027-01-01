#[cfg(not(any(target_os = "android", target_arch = "wasm32")))]
fn main() -> eframe::Result {
    hexu_ui::run_native()
}

#[cfg(any(target_os = "android", target_arch = "wasm32"))]
fn main() {}
