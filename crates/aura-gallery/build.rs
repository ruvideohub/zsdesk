//! Gives `AuraGallery.exe` an icon and a version block.
//!
//! Same mechanism as `aura-dock`: without the `.rc` the gallery would show up in
//! Explorer and the Start menu as a blank generic program, and the file properties
//! would carry whatever version the resource happened to be built with.

fn main() {
    println!("cargo:rerun-if-changed=resources/aura-gallery.rc");
    println!("cargo:rerun-if-changed=resources/aura-gallery.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    embed_resource::compile("resources/aura-gallery.rc", embed_resource::NONE)
        .manifest_optional()
        .expect("failed to embed the gallery icon and version block");
}
