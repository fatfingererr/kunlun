//! Set `KUNLUN_BUILD_DATE` to the UTC build date for startup logs.

#[path = "../../common/build_boot.rs"]
mod build_boot;

fn main() {
    build_boot::emit_build_date();
}
