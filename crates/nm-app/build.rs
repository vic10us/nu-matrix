//! Windows resources of nu-matrix.exe: the brand icon (assets/brand/nu-matrix.ico) and version
//! information.

fn main() {
    println!("cargo:rerun-if-changed=../../assets/brand/nu-matrix.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("../../assets/brand/nu-matrix.ico");
        res.set("ProductName", "nu-matrix");
        res.set("FileDescription", "nu-matrix audio routing matrix");
        res.set("CompanyName", "vic10us");
        res.set("LegalCopyright", "MIT OR Apache-2.0");
        if let Err(e) = res.compile() {
            println!("cargo:warning=could not embed the Windows resources: {e}");
        }
    }
}
