//! `sn-bench seed`: runs the generator and writes its rows with COPY, in one transaction, so a
//! seed that fails leaves no rows behind. SQL is written directly against `migrations/`; no
//! server crate is involved (DESIGN: `sn-bench -> sn-core, sn-mls` only).

use std::collections::BTreeMap;

use argon2::{Algorithm, Argon2, Params, PasswordHasher, Version};
use sha2::{Digest, Sha256};
use sqlx::{Connection, PgConnection};
use tokio::sync::mpsc;

use crate::cli::{Common, Seed};
use crate::dataset;
use crate::seed::{LOGIN_PASSWORD, Sink, Table, generate};

/// Bytes a table buffers before its rows go to the database.
const FLUSH_BYTES: usize = 1 << 20;

/// The hash every login user's `password_credentials` row holds: Argon2id with the parameters
/// of `deploy/bench.toml` (19456 KiB, 2 passes, 1 lane) and a salt taken from the seed, so
/// the seed stays reproducible. The server verifies with the parameters inside the hash.
pub fn login_phc(seed: u64) -> Result<String, String> {
    let salt = Sha256::digest(format!("sn-bench password salt {seed}").as_bytes());
    let params = Params::new(19_456, 2, 1, None).map_err(|e| format!("argon2 parameters: {e}"))?;
    let argon = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
    argon
        .hash_password_with_salt(
            LOGIN_PASSWORD.as_bytes(),
            salt.get(..16).unwrap_or_default(),
        )
        .map(|h| h.to_string())
        .map_err(|e| format!("hashing the login password: {e}"))
}

/// Buffers rows per table and hands full buffers to the writer task. A table's buffer is sent
/// only after every table before it in `Table::ALL`, which are the ones its rows refer to.
struct ChannelSink {
    tx: mpsc::Sender<(Table, Vec<u8>)>,
    buffers: BTreeMap<Table, Vec<u8>>,
}

impl ChannelSink {
    fn flush_through(&mut self, last: Table) -> Result<(), String> {
        for table in Table::ALL {
            if table > last {
                break;
            }
            if let Some(bytes) = self.buffers.remove(&table)
                && !bytes.is_empty()
            {
                self.tx
                    .blocking_send((table, bytes))
                    .map_err(|_| "the database writer stopped".to_owned())?;
            }
        }
        Ok(())
    }
}

impl Sink for ChannelSink {
    fn row(&mut self, table: Table, row: &str) -> Result<(), String> {
        let buffer = self.buffers.entry(table).or_default();
        buffer.extend_from_slice(row.as_bytes());
        buffer.push(b'\n');
        if buffer.len() >= FLUSH_BYTES {
            self.flush_through(table)?;
        }
        Ok(())
    }
}

pub struct Summary {
    pub rows: BTreeMap<&'static str, u64>,
    pub folder: std::path::PathBuf,
    pub manifest: crate::seed::Manifest,
    pub followees: crate::seed::Followees,
}

pub async fn run(args: &Seed, common: &Common) -> Result<Summary, String> {
    let seed = common.seed;
    let phc = login_phc(seed)?;
    let mut conn = PgConnection::connect(&args.db)
        .await
        .map_err(|e| format!("connecting to the database: {e}"))?;
    let existing: i64 = sqlx::query_scalar("SELECT count(*) FROM users")
        .fetch_one(&mut conn)
        .await
        .map_err(|e| format!("reading users (is the schema migrated?): {e}"))?;
    if existing != 0 {
        return Err(format!(
            "the database already holds {existing} users; seed an empty one"
        ));
    }

    let (tx, mut rx) = mpsc::channel::<(Table, Vec<u8>)>(8);
    let params = args.clone();
    let generator = tokio::task::spawn_blocking(move || {
        let mut sink = ChannelSink {
            tx,
            buffers: BTreeMap::new(),
        };
        let set = generate(&params, seed, &phc, &mut sink)?;
        sink.flush_through(Table::PasswordCredentials)?;
        Ok::<_, String>(set)
    });

    let mut rows: BTreeMap<&'static str, u64> = BTreeMap::new();
    let written = async {
        let mut tx = conn.begin().await.map_err(|e| format!("beginning: {e}"))?;
        while let Some((table, bytes)) = rx.recv().await {
            let statement = format!("COPY {} ({}) FROM STDIN", table.name(), table.columns());
            let mut copy = tx
                .copy_in_raw(&statement)
                .await
                .map_err(|e| format!("starting COPY into {}: {e}", table.name()))?;
            copy.send(bytes)
                .await
                .map_err(|e| format!("copying into {}: {e}", table.name()))?;
            let n = copy
                .finish()
                .await
                .map_err(|e| format!("finishing COPY into {}: {e}", table.name()))?;
            *rows.entry(table.name()).or_default() += n;
        }
        Ok::<_, String>(tx)
    }
    .await;
    // The generator's own error is the better one when the writer only saw its channel close.
    let set = generator
        .await
        .map_err(|e| format!("the generator panicked: {e}"))?;
    let mut tx = match (written, set.as_ref()) {
        (Ok(tx), Ok(_)) => tx,
        (_, Err(e)) => return Err(e.clone()),
        (Err(e), _) => return Err(e),
    };
    let set = set?;
    // `upload.gc` releases a media row that stayed unattached for 24 hours, by the clock of the
    // server. The unattached rows are the publishers' images, so they are dated now: the one
    // column of the dataset that is not a function of the seed.
    sqlx::query(
        "UPDATE media_assets SET created_at = now(), updated_at = now() WHERE attached_at IS NULL",
    )
    .execute(&mut *tx)
    .await
    .map_err(|e| format!("dating the publisher media: {e}"))?;
    tx.commit().await.map_err(|e| format!("committing: {e}"))?;
    for table in Table::ALL {
        sqlx::query(sqlx::AssertSqlSafe(format!("ANALYZE {}", table.name())))
            .execute(&mut conn)
            .await
            .map_err(|e| format!("analyzing {}: {e}", table.name()))?;
    }
    let folder = dataset::folder(&common.data_dir, seed);
    dataset::write(&folder, &set)?;
    Ok(Summary {
        rows,
        folder,
        followees: set.followees,
        manifest: set.manifest,
    })
}
