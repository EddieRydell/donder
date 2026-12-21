fn main() {
    if std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() == Ok("xtensa") {
        println!("cargo:rerun-if-changed=rwtext_hook.x");
        println!(
            "cargo:rustc-link-search=native={}",
            std::env::var("CARGO_MANIFEST_DIR").unwrap()
        );
        println!("cargo:rustc-link-arg-bin=loader=-Wl,-Tlinkall.x");
    }
}
