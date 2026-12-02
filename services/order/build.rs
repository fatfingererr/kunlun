//! Build date: writes `KUNLUN_BUILD_DATE` (UTC `YYYYMMDD`) at compile time, used by the startup log's `build.at=`.

#[path = "../../common/build_boot.rs"]
mod build_boot;

fn main() {
    build_boot::emit_build_date();
}
