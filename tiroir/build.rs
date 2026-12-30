fn main() {
    println!("cargo:rerun-if-changed=icon.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        winresource::WindowsResource::new().set_icon("icon.ico").set("ProductName", "Tiroir").set("FileDescription", "Tiroir").compile().expect("ressources Windows");
    }
}
