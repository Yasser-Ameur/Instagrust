//! The tree scorer spike (DESIGN 4.8.5).
//!
//! Everything here is synthetic. No number the spike prints says anything about ranking quality.
//!
//! * `synth`: a seeded generator of `FEATURES_V1` rows with a planted non linear label.
//! * `model`: our own evaluator of a LightGBM text model.
//! * `binding` (feature `binding`): the `lightgbm3` binding loading the same file.

pub mod model;
pub mod synth;

#[cfg(feature = "binding")]
pub mod binding;

/// Reads a tab separated file of `FEATURES_V1` rows written by `synth` (a header line, then rows
/// of 13 numbers; a leading label column is dropped when `has_label` is set).
///
/// # Errors
/// A message naming the line that does not parse.
pub fn read_rows(text: &str, has_label: bool) -> Result<Vec<f64>, String> {
    let skip = usize::from(has_label);
    let mut out = Vec::new();
    for (i, line) in text.lines().enumerate().skip(1) {
        let cells: Vec<&str> = line.split('\t').collect();
        if cells.len() != synth::FEATURES.len() + skip {
            return Err(format!("line {}: {} columns", i + 1, cells.len()));
        }
        for cell in cells.iter().skip(skip) {
            out.push(
                cell.parse::<f64>()
                    .map_err(|e| format!("line {}: {cell:?}: {e}", i + 1))?,
            );
        }
    }
    Ok(out)
}

/// Reads the CLI's `predict` output, one number per line.
///
/// # Errors
/// A message naming the line that does not parse.
pub fn read_predictions(text: &str) -> Result<Vec<f64>, String> {
    text.lines()
        .enumerate()
        .map(|(i, l)| {
            l.trim()
                .parse::<f64>()
                .map_err(|e| format!("line {}: {l:?}: {e}", i + 1))
        })
        .collect()
}
