// Links the static Tesseract and Leptonica built by build/Dockerfile.
//
// We link statically so the binary runs on any DSM 7 x86_64 box regardless
// of its libc/libstdc++ (DSM 7.1 ships glibc 2.26).

fn main() {
    let prefix = std::env::var("TESSERACT_PREFIX").unwrap_or_else(|_| "/opt/static".into());
    println!("cargo:rerun-if-env-changed=TESSERACT_PREFIX");
    println!("cargo:rustc-link-search=native={prefix}/lib");
    println!("cargo:rustc-link-lib=static=tesseract");
    println!("cargo:rustc-link-lib=static=leptonica");
    println!("cargo:rustc-link-lib=static=png");
    println!("cargo:rustc-link-lib=static=z");
    // Resolved to libstdc++.a since musl targets link with -static.
    println!("cargo:rustc-link-lib=stdc++");
}
