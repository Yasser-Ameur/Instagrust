//! `gen --seed N --rows N --out FILE [--label] [--nan]`: writes synthetic `FEATURES_V1` rows.
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let value = |name: &str| {
        args.iter()
            .position(|a| a == name)
            .and_then(|i| args.get(i + 1))
    };
    let (Some(seed), Some(rows), Some(out)) = (value("--seed"), value("--rows"), value("--out"))
    else {
        eprintln!("usage: gen --seed N --rows N --out FILE [--label] [--nan]");
        return ExitCode::from(2);
    };
    let (Ok(seed), Ok(rows)) = (seed.parse::<u64>(), rows.parse::<usize>()) else {
        eprintln!("--seed and --rows are whole numbers");
        return ExitCode::from(2);
    };
    let text = tree_scorer::synth::dataset(
        seed,
        rows,
        args.iter().any(|a| a == "--label"),
        args.iter().any(|a| a == "--nan"),
    );
    match std::fs::write(out, text) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{out}: {e}");
            ExitCode::FAILURE
        }
    }
}
