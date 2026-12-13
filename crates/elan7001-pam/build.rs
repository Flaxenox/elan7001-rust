fn main() {
    // Ubuntu ships runtime `libpam.so.0` without requiring `libpam0g-dev` (`libpam.so`).
    println!("cargo:rustc-link-arg=-L/lib/x86_64-linux-gnu");
    println!("cargo:rustc-link-arg=-L/usr/lib/x86_64-linux-gnu");
    println!("cargo:rustc-link-arg=-l:libpam.so.0");
}
