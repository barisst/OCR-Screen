// Exe simgesini (Dosya Gezgini, Görev Yöneticisi) ve sürüm bilgisini gömer.
fn main() {
    println!("cargo:rerun-if-changed=assets/icon.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/icon.ico")
            .set("FileDescription", "OCR Screen")
            .set("ProductName", "OCR Screen");
        if let Err(e) = res.compile() {
            println!("cargo:warning=icon could not be embedded: {e}");
        }
    }
}
