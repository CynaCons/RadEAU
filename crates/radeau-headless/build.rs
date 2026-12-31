fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    main_thread_stack();
}

/// Windows gives the main thread 1 MiB of stack where Linux gives 8. Debug
/// frames of the capture start need more than 1 MiB.
fn main_thread_stack() {
    const BYTES: u32 = 8 * 1024 * 1024;
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        println!("cargo:rustc-link-arg-bins=/STACK:{BYTES}");
    } else {
        println!("cargo:rustc-link-arg-bins=-Wl,--stack,{BYTES}");
    }
}
