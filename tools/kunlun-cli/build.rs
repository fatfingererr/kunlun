//! For a Windows target, embeds the trading App's icon (`apps/kunlun-trading-app/assets/icon.ico`,
//! the package `kunlun-cli.exe` ships in) and the version information Explorer shows
//! (`common/build_windows_resource.rs`). Other targets get nothing.

#[path = "../../common/build_windows_resource.rs"]
mod build_windows_resource;

use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let crate_dir = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR"));
    let icon = crate_dir
        .join("..")
        .join("..")
        .join("apps")
        .join("kunlun-trading-app")
        .join("assets")
        .join("icon.ico");
    build_windows_resource::embed(
        &icon,
        &build_windows_resource::VersionText {
            product_name: "Kunlun",
            file_description: "kunlun command-line client",
        },
    );
}
