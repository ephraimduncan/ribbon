fn main() {
    println!("cargo:rerun-if-changed=assets/logo/icon.ico");
    #[cfg(windows)]
    winresource::WindowsResource::new()
        .set_icon("assets/logo/icon.ico")
        .set("ProductName", "Ribbon")
        .set("FileDescription", "Ribbon")
        .compile()
        .expect("the icon goes into the executable");
}
