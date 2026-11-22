//! The UI thread compiles TextMate grammars and runs `fancy-regex` matches, which recurse deeply for large
//! grammars (Go, C++). Windows gives the main thread only 1 MB by default (Linux/macOS: 8 MB), which
//! overflowed when opening a `.go` file; reserve 8 MB like the other platforms.
fn main() {
    let target = std::env::var("TARGET").unwrap_or_default();
    if target.contains("windows-msvc") {
        println!("cargo:rustc-link-arg-bins=/STACK:8388608");
    } else if target.contains("windows-gnu") {
        println!("cargo:rustc-link-arg-bins=-Wl,--stack,8388608");
    }
}
