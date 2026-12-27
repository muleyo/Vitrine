fn main() {
    println!("cargo:rerun-if-changed=assets/vitrine.ico");
    #[cfg(windows)]
    winresource::WindowsResource::new()
        .set_icon("assets/vitrine.ico")
        .compile()
        .expect("the icon could not be added");
}
