fn main() {
    println!("cargo:rerun-if-changed=packaging/windows/app.rc");
    println!("cargo:rerun-if-changed=assets/app-icon.ico");
    // Does nothing unless the target is Windows.
    embed_resource::compile(
        "packaging/windows/app.rc",
        embed_resource::ParamsIncludeDirs(["assets"]),
    )
    .manifest_required()
    .unwrap();
}
