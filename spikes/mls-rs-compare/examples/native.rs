//! `cargo run --release --target-dir target --example native`
fn main() {
    match mls_rs_compare::run(100) {
        Ok(lines) => lines.iter().for_each(|l| println!("{l}")),
        Err(e) => println!("error: {e}"),
    }
}
