//! The `MediaForPosts` fake. Its assets are rows of a scratch table of the test database, so its
//! row locks, its attachment and its releases follow the caller's transaction exactly as the
//! real adapter's do: `attach` locks the rows `FOR UPDATE`, a settle of the fake waits on that
//! lock like the media service's settle transaction, and a rolled back transaction undoes an
//! attachment or a release. Each `release` call is counted, idempotent or not, so a test sees
//! every call the service made.

use std::collections::HashSet;
use std::sync::Mutex;

use sn_core::{ApiError, BoxFut, ErrorCode, Id, IdGen, ImageRef, MediaView, SizedUrl};
use sn_social::{AttachedMedia, ImageBytes, MediaForPosts, PhotoPlace};

pub const TABLE_SQL: &str = "CREATE TABLE fake_media ( \
     id BIGINT PRIMARY KEY, owner_id BIGINT NOT NULL, purpose TEXT NOT NULL, \
     state TEXT NOT NULL, attached BOOLEAN NOT NULL DEFAULT false, \
     releases INTEGER NOT NULL DEFAULT 0, width INTEGER, height INTEGER, \
     failure TEXT NOT NULL DEFAULT 'corrupt')";

pub struct FakeMedia {
    pool: sqlx::PgPool,
    ids: IdGen,
    /// Media whose next releases fail, so a test can make a delete fail part way.
    pub fail_release: Mutex<HashSet<i64>>,
    /// How many times `read_image` found a photo to hand out.
    pub reads: std::sync::atomic::AtomicU64,
    /// Media whose largest rendition is longer than one read of the store returns.
    pub oversized: Mutex<HashSet<i64>>,
}

impl FakeMedia {
    pub fn new(pool: sqlx::PgPool) -> FakeMedia {
        FakeMedia {
            pool,
            ids: IdGen::new(1002).unwrap(),
            fail_release: Mutex::new(HashSet::new()),
            reads: std::sync::atomic::AtomicU64::new(0),
            oversized: Mutex::new(HashSet::new()),
        }
    }

    /// A new asset of `owner` with this purpose and state.
    pub async fn add(&self, owner: Id, purpose: &str, state: &str) -> Id {
        let id = self.ids.next_id().unwrap();
        sqlx::query(
            "INSERT INTO fake_media (id, owner_id, purpose, state, width, height) \
             VALUES ($1, $2, $3, $4, 1080, 1350)",
        )
        .bind(id.as_i64())
        .bind(owner.as_i64())
        .bind(purpose)
        .bind(state)
        .execute(&self.pool)
        .await
        .unwrap();
        id
    }

    pub async fn state(&self, id: Id) -> (String, bool, i32) {
        sqlx::query_as("SELECT state, attached, releases FROM fake_media WHERE id = $1")
            .bind(id.as_i64())
            .fetch_one(&self.pool)
            .await
            .unwrap()
    }

    pub async fn releases(&self, id: Id) -> i32 {
        self.state(id).await.2
    }
}

/// The blob key of the fake photo of media `id`, which a test holds as evidence by that key.
pub fn place_key(id: i64) -> Vec<u8> {
    let mut key = Vec::with_capacity(32);
    for _ in 0..4 {
        key.extend_from_slice(&id.to_be_bytes());
    }
    key
}

fn rendition(id: i64) -> SizedUrl {
    SizedUrl {
        url: format!("http://localhost/m/{id}.jpg"),
        width: 1080,
        height: 1350,
    }
}

impl MediaForPosts for FakeMedia {
    fn attach<'a>(
        &'a self,
        conn: &'a mut sqlx::PgConnection,
        owner: Id,
        ids: &'a [Id],
    ) -> BoxFut<'a, Result<Vec<AttachedMedia>, ApiError>> {
        Box::pin(async move {
            let raw: Vec<i64> = ids.iter().map(|i| i.as_i64()).collect();
            let distinct: HashSet<i64> = raw.iter().copied().collect();
            if raw.is_empty() || distinct.len() != raw.len() {
                return Err(ApiError::new(
                    ErrorCode::ValidationFailed,
                    "media ids must be distinct and not empty",
                ));
            }
            type Row = (i64, i64, String, String, bool, Option<i32>, Option<i32>);
            let rows: Vec<Row> = sqlx::query_as(
                "SELECT id, owner_id, purpose, state, attached, width, height FROM fake_media \
                 WHERE id = ANY($1) ORDER BY id FOR UPDATE",
            )
            .bind(&raw)
            .fetch_all(&mut *conn)
            .await
            .map_err(|e| sn_db::map_err("fake attach", e))?;
            let mut out = Vec::new();
            for id in &raw {
                let Some((id, _, purpose, state, attached, width, height)) = rows
                    .iter()
                    .find(|r| r.0 == *id && r.1 == owner.as_i64() && r.3 != "deleted")
                    .cloned()
                else {
                    return Err(ApiError::new(ErrorCode::NotFound, "media not found"));
                };
                if attached {
                    return Err(ApiError::new(
                        ErrorCode::ValidationFailed,
                        "media is attached already",
                    ));
                }
                out.push(AttachedMedia {
                    media_id: Id::from_i64(id),
                    purpose,
                    ready: state == "ready",
                    failed: state == "failed",
                    duration_ms: None,
                    width,
                    height,
                });
            }
            sqlx::query("UPDATE fake_media SET attached = true WHERE id = ANY($1)")
                .bind(&raw)
                .execute(&mut *conn)
                .await
                .map_err(|e| sn_db::map_err("fake attach", e))?;
            Ok(out)
        })
    }

    fn views<'a>(&'a self, ids: &'a [Id]) -> BoxFut<'a, Result<Vec<MediaView>, ApiError>> {
        Box::pin(async move {
            let raw: Vec<i64> = ids.iter().map(|i| i.as_i64()).collect();
            type ViewRow = (i64, String, Option<i32>, Option<i32>, String, String);
            let rows: Vec<ViewRow> = sqlx::query_as(
                "SELECT id, state, width, height, failure, purpose FROM fake_media \
                 WHERE id = ANY($1) AND state <> 'deleted'",
            )
            .bind(&raw)
            .fetch_all(&self.pool)
            .await
            .map_err(|e| sn_db::map_err("fake views", e))?;
            Ok(raw
                .iter()
                .filter_map(|id| rows.iter().find(|r| r.0 == *id))
                .map(|(id, state, width, height, failure, purpose)| {
                    // A port that lists an address for every photo: what keeps the address of an
                    // Instant's photo out of an answer is the module, not the port.
                    let _ = purpose;
                    let ready = state == "ready";
                    MediaView {
                        id: Id::from_i64(*id),
                        kind: "image".to_owned(),
                        state: state.clone(),
                        failure: (state == "failed").then(|| failure.clone()),
                        width: width.map(|w| w as u32),
                        height: height.map(|h| h as u32),
                        duration_ms: None,
                        thumbhash: ready.then(|| "AAAA".to_owned()),
                        renditions: if ready {
                            vec![rendition(*id)]
                        } else {
                            Vec::new()
                        },
                        poster: None,
                        hls: None,
                    }
                })
                .collect())
        })
    }

    fn image_ref<'a>(&'a self, media_id: Id) -> BoxFut<'a, Result<Option<ImageRef>, sqlx::Error>> {
        Box::pin(async move {
            let ready: Option<i64> =
                sqlx::query_scalar("SELECT id FROM fake_media WHERE id = $1 AND state = 'ready'")
                    .bind(media_id.as_i64())
                    .fetch_optional(&self.pool)
                    .await?;
            Ok(ready.map(|id| ImageRef {
                thumbhash: "AAAA".to_owned(),
                width: 1080,
                height: 1350,
                renditions: vec![rendition(id)],
            }))
        })
    }

    fn read_image<'a>(&'a self, media_id: Id) -> BoxFut<'a, Result<Option<ImageBytes>, ApiError>> {
        Box::pin(async move {
            let ready: Option<i64> = sqlx::query_scalar(
                "SELECT id FROM fake_media WHERE id = $1 AND state = 'ready' \
                 AND purpose = 'instant_image'",
            )
            .bind(media_id.as_i64())
            .fetch_optional(&self.pool)
            .await
            .map_err(|e| sn_db::map_err("fake read", e))?;
            Ok(ready.map(|id| {
                self.reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                ImageBytes {
                    bytes: format!("fake-jpeg-{id}").into_bytes(),
                    width: 1080,
                    height: 1350,
                }
            }))
        })
    }

    fn image_source<'a>(
        &'a self,
        conn: &'a mut sqlx::PgConnection,
        media_id: Id,
    ) -> BoxFut<'a, Result<Option<PhotoPlace>, sqlx::Error>> {
        Box::pin(async move {
            let found: Option<i64> = sqlx::query_scalar(
                "SELECT id FROM fake_media WHERE id = $1 AND purpose = 'instant_image'",
            )
            .bind(media_id.as_i64())
            .fetch_optional(conn)
            .await?;
            Ok(found.map(|id| PhotoPlace {
                key: place_key(id),
                ext: 7,
                width: 1080,
                height: 1350,
                bytes: if self.oversized.lock().unwrap().contains(&id) {
                    9 * 1024 * 1024
                } else {
                    100
                },
            }))
        })
    }

    fn release<'a>(
        &'a self,
        conn: &'a mut sqlx::PgConnection,
        media_id: Id,
    ) -> BoxFut<'a, Result<(), sqlx::Error>> {
        Box::pin(async move {
            if self
                .fail_release
                .lock()
                .unwrap()
                .contains(&media_id.as_i64())
            {
                return Err(sqlx::Error::Protocol("the fake release failed".to_owned()));
            }
            sqlx::query(
                "UPDATE fake_media SET releases = releases + 1, state = 'deleted' WHERE id = $1",
            )
            .bind(media_id.as_i64())
            .execute(conn)
            .await?;
            Ok(())
        })
    }
}
