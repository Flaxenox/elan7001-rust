fn main() {
    println!("cargo:rustc-link-arg=-L/usr/lib/x86_64-linux-gnu");
    println!("cargo:rustc-link-arg=-L/lib/x86_64-linux-gnu");
    println!("cargo:rustc-link-arg=-l:libfprint-2.so.2");
    println!("cargo:rustc-link-arg=-l:libfprint-2-tod.so.1");
    println!("cargo:rustc-link-arg=-l:libgobject-2.0.so.0");
    println!("cargo:rustc-link-arg=-l:libglib-2.0.so.0");
    println!("cargo:rustc-link-arg=-l:libgio-2.0.so.0");
}
