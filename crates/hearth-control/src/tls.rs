/// reqwest is built without a default crypto provider (it would pull in a
/// CMake build of aws-lc); use rustls' ring provider, installed once.
pub fn install_provider() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        // Err means another provider is already installed, which is fine.
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
}
