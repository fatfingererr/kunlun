#[path = "../../common/build_boot.rs"]
mod build_boot;

fn main() {
    build_boot::emit_build_date();
}
