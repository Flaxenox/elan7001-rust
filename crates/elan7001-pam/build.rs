use std::path::Path;

fn main() {
    // Link directly against runtime `libpam.so.0` without requiring `-dev` headers.
    // Support both standard FHS layouts (Arch, Fedora, openSUSE) and Debian/Ubuntu multiarch.
    for dir in [
        "/usr/lib",
        "/lib",
        "/usr/lib64",
        "/lib/x86_64-linux-gnu",
        "/usr/lib/x86_64-linux-gnu",
    ] {
        if Path::new(dir).is_dir() {
            println!("cargo:rustc-link-arg=-L{dir}");
        }
    }
    println!("cargo:rustc-link-arg=-l:libpam.so.0");
}
