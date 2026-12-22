// `sqlx::migrate!` embeds the migration files; a new file must rebuild the crate too.
fn main() {
    println!("cargo:rerun-if-changed=../../migrations");
}
