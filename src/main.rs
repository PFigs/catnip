fn main() {
    #[cfg(not(target_arch = "wasm32"))]
    if std::env::args().nth(1).as_deref() == Some("autopilot") {
        return catnip::autopilot::run();
    }
    catnip::run();
}
