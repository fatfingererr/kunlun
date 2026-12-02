//! At compile time, writes the build date (UTC) into `KUNLUN_BUILD_DATE` for the startup log.

#[path = "../../common/build_boot.rs"]
mod build_boot;

fn main() {
    build_boot::emit_build_date();
}
