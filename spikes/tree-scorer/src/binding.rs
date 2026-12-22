//! Scorer one: the `lightgbm3` binding of the LightGBM C library loading the text model.

use lightgbm3::Booster;

pub struct Binding(Booster);

impl Binding {
    /// # Errors
    /// The library's message when the file does not load.
    pub fn load(path: &str) -> Result<Self, String> {
        Booster::from_file(path)
            .map(Self)
            .map_err(|e| e.to_string())
    }

    /// Scores rows laid out row after row, `features` values each.
    ///
    /// # Errors
    /// The library's message.
    pub fn predict_page(&self, rows: &[f64], features: i32) -> Result<Vec<f64>, String> {
        self.0
            .predict(rows, features, true)
            .map_err(|e| e.to_string())
    }
}
