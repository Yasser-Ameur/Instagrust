//! Small things several commands share: calendar dates, ids, tokens and hex.

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use sha2::{Digest, Sha256};
use sn_core::EPOCH_UNIX_MS;

const MS_PER_DAY: i64 = 86_400_000;

/// Days since 1970-01-01 of a civil date (Howard Hinnant's `days_from_civil`).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// The civil date of a day count since 1970-01-01 (Hinnant's `civil_from_days`).
fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// Unix milliseconds of `YYYY-MM-DD` at 00:00:00 UTC.
pub fn parse_date(text: &str) -> Result<i64, String> {
    let bad = || format!("{text:?} is not a date (use YYYY-MM-DD)");
    let mut parts = text.split('-');
    let mut next = || {
        parts
            .next()
            .and_then(|p| p.parse::<i64>().ok())
            .ok_or_else(bad)
    };
    let (y, m, d) = (next()?, next()?, next()?);
    if parts.next().is_some() || !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return Err(bad());
    }
    Ok(days_from_civil(y, m, d) * MS_PER_DAY)
}

/// `YYYY-MM-DD HH:MM:SS.mmm+00`, which PostgreSQL reads as a timestamptz in COPY text.
pub fn iso(unix_ms: i64) -> String {
    let days = unix_ms.div_euclid(MS_PER_DAY);
    let ms = unix_ms.rem_euclid(MS_PER_DAY);
    let (y, m, d) = civil_from_days(days);
    format!(
        "{y:04}-{m:02}-{d:02} {:02}:{:02}:{:02}.{:03}+00",
        ms / 3_600_000,
        ms / 60_000 % 60,
        ms / 1_000 % 60,
        ms % 1_000
    )
}

/// `YYYY-MM-DD` of today in UTC, for the name of a result folder.
pub fn today() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(0));
    iso(now).chars().take(10).collect()
}

/// The id of an object created at `unix_ms` on `node`, sequence 0: the layout of
/// `sn_core::Id` (41 bits of milliseconds since its epoch, 10 of node, 12 of sequence). The
/// seed mints from the index, not from a generator, so any id can be recomputed from it.
pub fn mint(unix_ms: i64, node: i64) -> Result<i64, String> {
    let elapsed = unix_ms - EPOCH_UNIX_MS;
    if elapsed < 0 {
        return Err(format!(
            "{} is before the id epoch 2026-01-01; move --end-date later or lower --days",
            iso(unix_ms)
        ));
    }
    Ok((elapsed << 22) | (node << 12))
}

/// Lower case hex.
pub fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    bytes
        .iter()
        .fold(String::with_capacity(bytes.len() * 2), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        })
}

/// A bytea in COPY text form: the value `\x<hex>` with its backslash doubled.
pub fn bytea(bytes: &[u8]) -> String {
    format!("{}x{}", "\\\\", hex(bytes))
}

/// The session token of user `index` of dataset `seed`: 32 bytes taken from a hash of the two,
/// base64url without padding (43 characters, as the server's tokens are). The seed step stores
/// SHA-256 of this text in `sessions.token_hash`.
pub fn token(seed: u64, index: u64) -> String {
    let mut h = Sha256::new();
    h.update(b"sn-bench session token v1");
    h.update(seed.to_le_bytes());
    h.update(index.to_le_bytes());
    URL_SAFE_NO_PAD.encode(h.finalize())
}

pub fn sha256_hex(data: &[u8]) -> String {
    hex(&Sha256::digest(data))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_round_trip_through_the_calendar() {
        assert_eq!(parse_date("1970-01-01"), Ok(0));
        assert_eq!(parse_date("2026-01-01"), Ok(EPOCH_UNIX_MS));
        assert_eq!(iso(EPOCH_UNIX_MS), "2026-01-01 00:00:00.000+00");
        assert_eq!(
            iso(parse_date("2028-02-29").unwrap() + 3_723_004),
            "2028-02-29 01:02:03.004+00"
        );
        assert!(parse_date("2026-13-01").is_err());
        assert!(parse_date("tomorrow").is_err());
    }

    #[test]
    fn minted_ids_follow_the_core_layout() {
        let id = mint(EPOCH_UNIX_MS + 5, 1001).unwrap();
        let core = sn_core::Id::from_i64(id);
        assert_eq!(core.unix_ms(), EPOCH_UNIX_MS + 5);
        assert!(mint(EPOCH_UNIX_MS - 1, 1).is_err());
        let gen_id = sn_core::IdGen::new(1001)
            .unwrap()
            .next_id_at(EPOCH_UNIX_MS + 5)
            .unwrap();
        assert_eq!(gen_id.as_i64(), id);
    }

    #[test]
    fn a_token_has_the_shape_of_a_session_token() {
        let t = token(1, 0);
        assert_eq!(t.len(), 43);
        assert!(
            t.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        );
        assert_ne!(t, token(1, 1));
        assert_ne!(t, token(2, 0));
        assert_eq!(t, token(1, 0));
    }

    #[test]
    fn a_bytea_is_written_for_copy_text() {
        assert_eq!(bytea(&[0xab, 0x01]), "\\\\xab01");
    }
}
