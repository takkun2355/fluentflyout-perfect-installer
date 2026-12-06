
fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut resource = winres::WindowsResource::new();
        resource.set_manifest_file("app.manifest");

        resource.compile().expect("Failed to embed Windows manifest");
    }
}
