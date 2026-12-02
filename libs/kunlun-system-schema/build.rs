//! Rebuild the crate when a migration file changes: `sqlx::migrate!` embeds `migrations/` into
//! the binary of the `db` feature.

fn main() {
    println!("cargo:rerun-if-changed=migrations");
}
