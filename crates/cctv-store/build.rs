fn main() {
    // `sqlx::migrate!` does not notice new files by itself.
    println!("cargo:rerun-if-changed=migrations");
}
