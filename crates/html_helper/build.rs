fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    // The static WebView2 loader uses the registry and ETW APIs.
    println!("cargo:rustc-link-lib=advapi32");
    println!("cargo:rerun-if-changed=../../assets/icon.ico");
    winresource::WindowsResource::new()
        .set_icon("../../assets/icon.ico")
        .set("ProductName", "RustSteam")
        .set("CompanyName", "RustSteam")
        .set("FileDescription", "RustSteam HTML")
        .set("OriginalFilename", "ruststeam-html-helper.exe")
        .compile()
        .expect("RustSteam HTML resources");
}
