//! Reads the product name from `product.toml` at the repository root and hands it to the crate as
//! the `SN_PRODUCT_NAME` environment variable, so the name lives in that one file only.
//!
//! product.toml rule, shared with `scripts/check-product-name.sh`: exactly one line whose key is
//! `name`, of the form `name = "<value>"` with optional spaces and an optional trailing
//! `# comment`, where `<value>` is not empty and holds no `"` or backslash. Anything else stops
//! the build.

use std::path::Path;

fn main() {
    let manifest_dir = std::env::var("CARGO_MANIFEST_DIR")
        .unwrap_or_else(|_| fail("cargo sets CARGO_MANIFEST_DIR"));
    let path = Path::new(&manifest_dir).join("../../product.toml");
    println!("cargo:rerun-if-changed={}", path.display());

    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|err| fail(&format!("cannot read {}: {err}", path.display())));
    let keyed: Vec<&str> = text
        .lines()
        .filter(|line| {
            line.split_once('=')
                .is_some_and(|(key, _)| key.trim() == "name")
        })
        .collect();
    let name = match keyed.as_slice() {
        [line] => parse_name_line(line),
        _ => None,
    }
    .unwrap_or_else(|| {
        fail("product.toml must hold exactly one line: name = \"<value>\" (optionally followed by a # comment)")
    });
    println!("cargo:rustc-env=SN_PRODUCT_NAME={name}");
}

/// The value of a `name = "<value>"` line, or `None` when the line breaks the rule.
fn parse_name_line(line: &str) -> Option<String> {
    let (_, value) = line.split_once('=')?;
    let rest = value.trim_start().strip_prefix('"')?;
    let (name, after) = rest.split_once('"')?;
    let after = after.trim();
    let valid_name = !name.is_empty() && !name.contains('\\');
    let valid_after = after.is_empty() || after.starts_with('#');
    (valid_name && valid_after).then(|| name.to_owned())
}

fn fail(message: &str) -> ! {
    eprintln!("{message}");
    std::process::exit(1);
}
