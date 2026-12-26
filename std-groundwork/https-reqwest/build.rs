//! aws-lc calls these functions if a program has them and tests their address.
//! The AROS linker refuses weak symbols nobody defines, so they get address 0.
fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("aros") {
        for f in ["sdallocx", "OPENSSL_memory_alloc", "OPENSSL_memory_free", "OPENSSL_memory_get_size", "OPENSSL_memory_realloc"] {
            println!("cargo:rustc-link-arg=-Wl,--defsym={f}=0");
        }
    }
}
