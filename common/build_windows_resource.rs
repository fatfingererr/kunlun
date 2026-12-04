//! Windows resources of a desktop executable, shared by the build scripts of `kunlun-trading-app`
//! and `kunlun-cli`: the icon Explorer shows for the file and the version information of its
//! Properties > Details tab (product name, description, company, copyright, and the file and product
//! versions, which `winresource` takes from the crate's version).
//!
//! A `build.rs` includes this file with
//! `#[path = "../../common/build_windows_resource.rs"] mod build_windows_resource;`, lists
//! `winresource` among its crate's build dependencies, and calls [`embed`]. Nothing is embedded when
//! the target system is not Windows, so the same build script serves every platform.

use std::path::Path;

/// Copyright line of the version information, the same as in `LICENSE` and the About window.
const COPYRIGHT: &str = "Copyright (c) 2026 Ruei-Ci Wang (Ricky Wang) and kunlun contributors";

/// Company field of the version information, the publisher the manager App's installer names.
const COMPANY: &str = "kunlun";

/// Text fields of the version information that differ between the executables.
pub struct VersionText<'a> {
    /// `ProductName`
    pub product_name: &'a str,
    /// `FileDescription`, the name Task Manager shows for the process
    pub file_description: &'a str,
}

/// Embeds the icon file `icon` (an `.ico` holding every size Windows picks from) and the version
/// information `text` into the executable when the target system is Windows, and asks cargo to run
/// the build script again when the icon changes. Panics when the resource compiler fails, so that a
/// Windows build never comes out without its icon.
pub fn embed(icon: &Path, text: &VersionText) {
    println!("cargo:rerun-if-changed={}", icon.display());
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let mut resource = winresource::WindowsResource::new();
    resource
        .set_icon(&icon.to_string_lossy())
        .set("ProductName", text.product_name)
        .set("FileDescription", text.file_description)
        .set("CompanyName", COMPANY)
        .set("LegalCopyright", COPYRIGHT);
    if let Err(e) = resource.compile() {
        panic!("embedding the Windows resources with {}: {e}", icon.display());
    }
}
