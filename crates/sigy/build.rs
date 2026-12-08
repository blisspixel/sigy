fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        // Match Linux and macOS 8 MiB main-thread stack for unoptimized debug CLI builds.
        println!("cargo:rustc-link-arg=/STACK:8388608");
    }
}
