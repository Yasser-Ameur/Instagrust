//! Engagement writes racing other writes: a like or a comment racing a block or an unfollow
//! (THREAT-MODEL T10), and comments on one post whose ids would otherwise commit out of order.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a test fails loudly on the first broken expectation"
)]

mod support;

use std::sync::Arc;
use std::time::Duration;

use serde_json::json;
use support::*;
use tokio::sync::Notify;

macro_rules! db_app {
    () => {{
        let slot = db_slot().await;
        let Some(db) = sn_db::testing::test_db(module_path!()).await else {
            return;
        };
        (slot, app(db).await)
    }};
}

fn comment_req(post: i64, body: &str, sid: &str) -> axum::http::Request<axum::body::Body> {
    request(
        "POST",
        &format!("/api/v1/posts/{post}/comments"),
        Some(&json!({"body": body, "request_id": null})),
        Some(sid),
    )
}

/// A page of the post's comments for `who`, after `cursor`: its ids.
async fn page(app: &App, who: &User, post: i64, cursor: Option<i64>, limit: u32) -> Vec<i64> {
    let q = cursor.map_or(String::new(), |c| format!("&cursor={c}"));
    let r = get(
        app,
        &format!("/api/v1/posts/{post}/comments?limit={limit}{q}"),
        who,
    )
    .await;
    assert_eq!(r.status, 200, "{}", r.body);
    r.ids()
}

/// Scenario m1: a block takes both users rows `FOR UPDATE` in id order and is
/// committed while a like, then a comment, of the blocked user waits. The write must wait for
/// the block and then answer 404, storing nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn engagement_racing_a_block_waits_and_answers_404() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let bob = seed(&app, "bob").await;
    let post = published(&app, &ana).await;
    for kind in ["like", "comment", "not-interested"] {
        let mut blk = app.db.owner.begin().await.unwrap();
        let mut ids = vec![ana.id, bob.id];
        ids.sort_unstable();
        sqlx::query("SELECT id FROM users WHERE id = ANY($1) ORDER BY id FOR UPDATE")
            .bind(&ids)
            .execute(&mut *blk)
            .await
            .unwrap();
        let (router, sid) = (app.router.clone(), bob.sid.clone());
        let k = kind.to_owned();
        let t = tokio::spawn(async move {
            let null = json!({"request_id": null});
            match k.as_str() {
                "like" => {
                    let path = format!("/api/v1/posts/{post}/like");
                    send(&router, request("PUT", &path, Some(&null), Some(&sid))).await
                }
                "comment" => send(&router, comment_req(post, "raced", &sid)).await,
                _ => {
                    let path = format!("/api/v1/posts/{post}/not-interested");
                    send(&router, request("POST", &path, Some(&null), Some(&sid))).await
                }
            }
        });
        until_lock_wait(&app).await;
        sqlx::query("INSERT INTO blocks (blocker_id, blocked_id) VALUES ($1, $2)")
            .bind(ana.id)
            .bind(bob.id)
            .execute(&mut *blk)
            .await
            .unwrap();
        blk.commit().await.unwrap();
        let r = t.await.unwrap();
        let stored = scalar_i64(
            &app,
            &format!(
                "SELECT (SELECT count(*) FROM likes WHERE post_id = {post} AND user_id = {b}) \
                   + (SELECT count(*) FROM comments WHERE post_id = {post} AND author_id = {b}) \
                   + (SELECT count(*) FROM not_interested WHERE post_id = {post} AND user_id = {b}) \
                   + (SELECT count(*) FROM notifications WHERE user_id = {a} AND actor_id = {b})",
                b = bob.id,
                a = ana.id
            ),
        )
        .await;
        assert_eq!((kind, r.status, stored), (kind, 404, 0), "{}", r.body);
        exec(
            &app,
            &format!(
                "DELETE FROM blocks WHERE blocker_id = {} AND blocked_id = {}",
                ana.id, bob.id
            ),
        )
        .await;
    }
}

/// Scenario a5b: the first comment waits on its author's users row while a second
/// comment arrives and a client pages; the paging client still reaches every comment, in id
/// order.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_comment_waiting_on_its_author_row_is_not_skipped_by_paging() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let slow = seed(&app, "slow").await;
    let fast = seed(&app, "fast").await;
    let post = published(&app, &ana).await;
    let mut hold = app.db.owner.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM users WHERE id = $1 FOR UPDATE")
        .bind(slow.id)
        .execute(&mut *hold)
        .await
        .unwrap();
    let (router, sid) = (app.router.clone(), slow.sid.clone());
    let slow_task =
        tokio::spawn(async move { send(&router, comment_req(post, "slow", &sid)).await });
    until_lock_wait(&app).await;
    let (router, sid) = (app.router.clone(), fast.sid.clone());
    let fast_task =
        tokio::spawn(async move { send(&router, comment_req(post, "fast", &sid)).await });
    tokio::time::sleep(Duration::from_millis(300)).await;
    let first = page(&app, &ana, post, None, 1).await;
    hold.commit().await.unwrap();
    let s = slow_task.await.unwrap();
    let f = fast_task.await.unwrap();
    assert_eq!((s.status, f.status), (201, 201), "{} {}", s.body, f.body);
    let rest = page(&app, &ana, post, first.last().copied(), 20).await;
    let seen: Vec<i64> = first.into_iter().chain(rest).collect();
    let mut both = vec![s.id(), f.id()];
    both.sort_unstable();
    assert_eq!(seen, both, "slow {} fast {}", s.id(), f.id());
}

/// A seam that holds the first comment to reach `comment_minted` until `release`, and tells
/// `second` when another one reaches it.
fn hold_first_minted(
    reached: Arc<Notify>,
    release: Arc<Notify>,
    second: Arc<Notify>,
) -> sn_social::Seam {
    let arrivals = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    Arc::new(move |p| {
        let (reached, release, second, arrivals) = (
            reached.clone(),
            release.clone(),
            second.clone(),
            arrivals.clone(),
        );
        Box::pin(async move {
            if p != "comment_minted" {
                return;
            }
            if arrivals.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
                reached.notify_one();
                release.notified().await;
            } else {
                second.notify_one();
            }
        })
    })
}

/// Comment ids follow commit order on one post: while a comment holds its minted id, a second
/// comment on the same post does not mint one, so a page taken meanwhile never moves its cursor
/// past the held comment's id.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn comments_on_one_post_commit_in_id_order() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let slow = seed(&app, "slow").await;
    let fast = seed(&app, "fast").await;
    let post = published(&app, &ana).await;
    let (reached, release, second) = (
        Arc::new(Notify::new()),
        Arc::new(Notify::new()),
        Arc::new(Notify::new()),
    );
    app.social.set_seam(Some(hold_first_minted(
        reached.clone(),
        release.clone(),
        second.clone(),
    )));
    let (router, sid) = (app.router.clone(), slow.sid.clone());
    let slow_task =
        tokio::spawn(async move { send(&router, comment_req(post, "slow", &sid)).await });
    tokio::time::timeout(Duration::from_secs(5), reached.notified())
        .await
        .expect("the first comment reaches the seam");
    let (router, sid) = (app.router.clone(), fast.sid.clone());
    let fast_task =
        tokio::spawn(async move { send(&router, comment_req(post, "fast", &sid)).await });
    let minted_meanwhile = tokio::time::timeout(Duration::from_secs(2), second.notified())
        .await
        .is_ok();
    let first = page(&app, &ana, post, None, 50).await;
    release.notify_one();
    let s = slow_task.await.unwrap();
    let f = fast_task.await.unwrap();
    app.social.set_seam(None);
    assert!(
        !minted_meanwhile,
        "a second comment minted its id while the first held one"
    );
    assert_eq!((s.status, f.status), (201, 201));
    let rest = page(&app, &ana, post, first.last().copied(), 50).await;
    let seen: Vec<i64> = first.into_iter().chain(rest).collect();
    assert_eq!(seen, vec![s.id(), f.id()]);
    assert_eq!(
        app.social.comment_queues_in_use(),
        0,
        "an idle queue stayed"
    );
}

/// The order of one post's comments never holds up another post's: a comment on a post whose
/// id differs from a held post's only in bit 31 (its twin, which a key folded to 31 bits
/// shared) goes through at once.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_comment_order_of_one_post_never_holds_another_post() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let slow = seed(&app, "slow").await;
    let other = seed(&app, "other").await;
    let hot = published(&app, &ana).await;
    let twin = hot ^ (1_i64 << 31);
    exec(
        &app,
        &format!(
            "INSERT INTO posts (id, feed_id, author_id, kind, state, published_at) \
             VALUES ({twin}, {twin}, {}, 1, 1, now()); \
             INSERT INTO post_counters (post_id) VALUES ({twin});",
            ana.id
        ),
    )
    .await;
    let (reached, release, second) = (
        Arc::new(Notify::new()),
        Arc::new(Notify::new()),
        Arc::new(Notify::new()),
    );
    app.social.set_seam(Some(hold_first_minted(
        reached.clone(),
        release.clone(),
        second.clone(),
    )));
    let (router, sid) = (app.router.clone(), slow.sid.clone());
    let held = tokio::spawn(async move { send(&router, comment_req(hot, "held", &sid)).await });
    tokio::time::timeout(Duration::from_secs(5), reached.notified())
        .await
        .expect("the first comment reaches the seam");
    let (router, sid) = (app.router.clone(), other.sid.clone());
    let mut on_twin =
        tokio::spawn(async move { send(&router, comment_req(twin, "twin", &sid)).await });
    let early = tokio::time::timeout(Duration::from_secs(2), &mut on_twin).await;
    let waited = early.is_err();
    release.notify_one();
    assert_eq!(held.await.unwrap().status, 201);
    let t = match early {
        Ok(done) => done.unwrap(),
        Err(_) => on_twin.await.unwrap(),
    };
    app.social.set_seam(None);
    assert!(!waited, "the twin post's comment waited for the held one");
    assert_eq!(t.status, 201, "{}", t.body);
}

/// One engagement write of `kind` by `sid` on `post`, as a task.
fn write_task(app: &App, kind: &str, post: i64, sid: &str) -> tokio::task::JoinHandle<Resp> {
    let (router, sid, kind) = (app.router.clone(), sid.to_owned(), kind.to_owned());
    tokio::spawn(async move {
        let null = json!({"request_id": null});
        match kind.as_str() {
            "like" => {
                let path = format!("/api/v1/posts/{post}/like");
                send(&router, request("PUT", &path, Some(&null), Some(&sid))).await
            }
            "comment" => send(&router, comment_req(post, "raced", &sid)).await,
            _ => {
                let path = format!("/api/v1/posts/{post}/not-interested");
                send(&router, request("POST", &path, Some(&null), Some(&sid))).await
            }
        }
    })
}

/// What `who` stored on `post`: likes, live comments and not interested marks.
async fn stored_by(app: &App, post: i64, who: &User) -> i64 {
    scalar_i64(
        app,
        &format!(
            "SELECT (SELECT count(*) FROM likes WHERE post_id = {post} AND user_id = {u}) \
               + (SELECT count(*) FROM comments WHERE post_id = {post} AND author_id = {u} \
                  AND state = 1) \
               + (SELECT count(*) FROM not_interested WHERE post_id = {post} AND user_id = {u})",
            u = who.id
        ),
    )
    .await
}

/// Waits until `task` finished or a backend of this database waits on a lock, at most 2 s.
async fn until_waiting_or_done(app: &App, task: &tokio::task::JoinHandle<Resp>) {
    for _ in 0..200 {
        if task.is_finished() || someone_waits_on_a_lock(app).await {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// An unfollow (or a remove follower, the same statements) written as sn-graph writes it, held
/// open: both users rows `FOR SHARE` in id order, then the follow row deleted.
async fn open_unfollow(
    app: &App,
    follower: &User,
    followee: &User,
) -> sqlx::Transaction<'static, sqlx::Postgres> {
    let mut tx = app.db.owner.begin().await.unwrap();
    let mut ids = vec![follower.id, followee.id];
    ids.sort_unstable();
    sqlx::query("SELECT id FROM users WHERE id = ANY($1) ORDER BY id FOR SHARE")
        .bind(&ids)
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query("DELETE FROM follows WHERE follower_id = $1 AND followee_id = $2")
        .bind(follower.id)
        .bind(followee.id)
        .execute(&mut *tx)
        .await
        .unwrap();
    tx
}

/// Scenario r1: an unfollow of a private author is open when the follower's like,
/// comment or not interested mark arrives. The write waits for it, then answers 404 and stores
/// nothing, since its right to see the post rested on the follow row.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_engagement_write_waits_for_an_open_unfollow_and_answers_404() {
    let (_slot, app) = db_app!();
    let private = seed_with(
        &app,
        "private",
        Opts {
            private: true,
            ..Opts::default()
        },
    )
    .await;
    let viewer = seed(&app, "viewer").await;
    let post = published(&app, &private).await;
    for kind in ["like", "comment", "not-interested"] {
        follow_row(&app, &viewer, &private).await;
        let unfollow = open_unfollow(&app, &viewer, &private).await;
        let task = write_task(&app, kind, post, &viewer.sid);
        until_waiting_or_done(&app, &task).await;
        unfollow.commit().await.unwrap();
        let r = task.await.unwrap();
        let stored = stored_by(&app, post, &viewer).await;
        assert_eq!((kind, r.status, stored), (kind, 404, 0), "{}", r.body);
    }
}

/// Scenario r1b: the follower's write holds its locks first; an unfollow, or a
/// remove follower, that comes later waits until the write commits.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_unfollow_waits_for_an_engagement_write_already_holding_its_locks() {
    let (_slot, app) = db_app!();
    let private = seed_with(
        &app,
        "private",
        Opts {
            private: true,
            ..Opts::default()
        },
    )
    .await;
    let viewer = seed(&app, "viewer").await;
    let post = published(&app, &private).await;
    for kind in ["like", "comment", "not-interested"] {
        follow_row(&app, &viewer, &private).await;
        let (reached, release) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
        app.social.set_seam(Some(hold_at(
            "engage_locked",
            reached.clone(),
            release.clone(),
        )));
        let task = write_task(&app, kind, post, &viewer.sid);
        tokio::time::timeout(Duration::from_secs(5), reached.notified())
            .await
            .expect("the write reaches engage_locked");
        let (owner, v, a) = (app.db.owner.clone(), viewer.id, private.id);
        let mut unfollow = tokio::spawn(async move {
            let mut tx = owner.begin().await.unwrap();
            let mut ids = vec![v, a];
            ids.sort_unstable();
            sqlx::query("SELECT id FROM users WHERE id = ANY($1) ORDER BY id FOR SHARE")
                .bind(&ids)
                .execute(&mut *tx)
                .await
                .unwrap();
            sqlx::query("DELETE FROM follows WHERE follower_id = $1 AND followee_id = $2")
                .bind(v)
                .bind(a)
                .execute(&mut *tx)
                .await
                .unwrap();
            tx.commit().await.unwrap();
        });
        let early = tokio::time::timeout(Duration::from_millis(800), &mut unfollow).await;
        release.notify_one();
        let r = task.await.unwrap();
        if early.is_err() {
            unfollow.await.unwrap();
        }
        app.social.set_seam(None);
        assert!(
            early.is_err(),
            "{kind}: the unfollow committed while the write held its locks"
        );
        assert!(r.status == 204 || r.status == 201, "{kind}: {}", r.body);
        exec(
            &app,
            "DELETE FROM likes; DELETE FROM not_interested; UPDATE comments SET state = 3",
        )
        .await;
    }
}

/// An engagement write holds the viewer's users row `FOR SHARE` and the author's only `FOR KEY
/// SHARE`: while a write holds its locks, the author's own update of their row goes through and
/// the viewer's waits.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_engagement_write_never_holds_up_the_author_s_own_update() {
    let (_slot, app) = db_app!();
    let author = seed(&app, "author").await;
    let viewer = seed(&app, "viewer").await;
    let post = published(&app, &author).await;
    for kind in ["like", "comment", "not-interested"] {
        let (reached, release) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
        app.social.set_seam(Some(hold_at(
            "engage_locked",
            reached.clone(),
            release.clone(),
        )));
        let task = write_task(&app, kind, post, &viewer.sid);
        tokio::time::timeout(Duration::from_secs(5), reached.notified())
            .await
            .expect("the write reaches engage_locked");
        let update = |id: i64| {
            let owner = app.db.owner.clone();
            tokio::spawn(async move {
                sqlx::query("UPDATE users SET bio = 'changed' WHERE id = $1")
                    .bind(id)
                    .execute(&owner)
                    .await
                    .unwrap();
            })
        };
        let author_update = tokio::time::timeout(Duration::from_secs(2), update(author.id)).await;
        let mut viewer_update = update(viewer.id);
        let viewer_early =
            tokio::time::timeout(Duration::from_millis(500), &mut viewer_update).await;
        release.notify_one();
        let r = task.await.unwrap();
        if viewer_early.is_err() {
            viewer_update.await.unwrap();
        }
        app.social.set_seam(None);
        assert!(author_update.is_ok(), "{kind}: the author's row was locked");
        assert!(
            viewer_early.is_err(),
            "{kind}: the viewer's row was not locked"
        );
        assert!(r.status == 204 || r.status == 201, "{kind}: {}", r.body);
    }
}

/// A block of `blocked` by `blocker` as the block route writes it: both users rows `FOR UPDATE`
/// in ascending id order, then the follows of the pair deleted and the block inserted.
async fn block_tx(owner: &sqlx::PgPool, blocker: i64, blocked: i64) -> Result<(), String> {
    let mut tx = owner.begin().await.map_err(|e| e.to_string())?;
    let mut ids = vec![blocker, blocked];
    ids.sort_unstable();
    for id in ids {
        sqlx::query("SELECT 1 FROM users WHERE id = $1 FOR UPDATE")
            .bind(id)
            .execute(&mut *tx)
            .await
            .map_err(|e| format!("locking {id}: {e}"))?;
    }
    for sql in [
        "DELETE FROM follows WHERE (follower_id = $1 AND followee_id = $2) \
         OR (follower_id = $2 AND followee_id = $1)",
        "INSERT INTO blocks (blocker_id, blocked_id) VALUES ($1, $2)",
    ] {
        sqlx::query(sql)
            .bind(blocker)
            .bind(blocked)
            .execute(&mut *tx)
            .await
            .map_err(|e| format!("{sql}: {e}"))?;
    }
    tx.commit().await.map_err(|e| e.to_string())
}

/// A purge of `user` in the order Revision 28 gives the purge: the purged user's row
/// `FOR UPDATE` first, then their follows, their posts and their row.
async fn purge_tx(owner: &sqlx::PgPool, user: i64) -> Result<(), String> {
    let mut tx = owner.begin().await.map_err(|e| e.to_string())?;
    for sql in [
        "SELECT 1 FROM users WHERE id = $1 FOR UPDATE",
        "DELETE FROM follows WHERE follower_id = $1 OR followee_id = $1",
        "DELETE FROM posts WHERE author_id = $1",
        "DELETE FROM users WHERE id = $1",
    ] {
        sqlx::query(sql)
            .bind(user)
            .execute(&mut *tx)
            .await
            .map_err(|e| format!("{sql}: {e}"))?;
    }
    tx.commit().await.map_err(|e| e.to_string())
}

/// Scenario r9: an engagement write holds its locks (seam `engage_locked`) when its author
/// blocks the viewer or is purged, or the viewer is purged. The other side waits for the write
/// and nobody dies of a deadlock, in every variant: like and comment, follower or not, the
/// author's id below the viewer's.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_engagement_write_never_deadlocks_with_a_block_or_a_purge() {
    let (_slot, app) = db_app!();
    let cases = [
        ("like", true, "purge author"),
        ("comment", true, "purge author"),
        ("like", false, "purge author"),
        ("like", true, "purge viewer"),
        ("like", false, "block"),
        ("comment", false, "block"),
        ("like", true, "block"),
    ];
    for (n, (kind, follows, other)) in cases.into_iter().enumerate() {
        let author = seed(&app, &format!("author{n}")).await;
        let viewer = seed(&app, &format!("viewer{n}")).await;
        assert!(author.id < viewer.id);
        if follows {
            follow_row(&app, &viewer, &author).await;
        }
        let post = published(&app, &author).await;
        let (reached, release) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
        app.social.set_seam(Some(hold_at(
            "engage_locked",
            reached.clone(),
            release.clone(),
        )));
        let write = write_task(&app, kind, post, &viewer.sid);
        tokio::time::timeout(Duration::from_secs(5), reached.notified())
            .await
            .expect("the write reaches its seam");
        let (a, v) = (author.id, viewer.id);
        let owner = app.db.owner.clone();
        let side = tokio::spawn(async move {
            match other {
                "block" => block_tx(&owner, a, v).await,
                "purge author" => purge_tx(&owner, a).await,
                _ => purge_tx(&owner, v).await,
            }
        });
        tokio::time::sleep(Duration::from_millis(500)).await;
        let side_waited = !side.is_finished();
        release.notify_one();
        let w = write.await.unwrap();
        let s = side.await.unwrap();
        app.social.set_seam(None);
        let case = format!("{kind}, follower {follows}, {other}");
        assert!(s.is_ok(), "{case}: {s:?}");
        assert!(w.status < 500, "{case}: write {} {}", w.status, w.body);
        assert!(
            side_waited,
            "{case}: the other side did not wait for the write"
        );
    }
}

/// Two engagement writes by different viewers on posts of one author never wait for each other:
/// the author's row is held `FOR KEY SHARE`, which does not conflict with itself.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_viewers_engaging_with_one_author_never_wait_for_each_other() {
    let (_slot, app) = db_app!();
    let author = seed(&app, "author").await;
    let one = seed(&app, "one").await;
    let two = seed(&app, "two").await;
    let first = published(&app, &author).await;
    let second = published(&app, &author).await;
    let (reached, release) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
    app.social.set_seam(Some(hold_at(
        "engage_locked",
        reached.clone(),
        release.clone(),
    )));
    let held = write_task(&app, "comment", first, &one.sid);
    tokio::time::timeout(Duration::from_secs(5), reached.notified())
        .await
        .expect("the first write reaches its seam");
    let other = tokio::time::timeout(
        Duration::from_secs(2),
        write_task(&app, "like", second, &two.sid),
    )
    .await;
    release.notify_one();
    assert_eq!(held.await.unwrap().status, 201);
    app.social.set_seam(None);
    let other = other.expect("the second viewer's like waited for the first write");
    assert_eq!(other.unwrap().status, 204);
}

/// Scenario r10 storm found a write whose viewer is purged while it waits on the viewer's
/// row: the purge is open when the like or comment arrives (its session still valid), the
/// write waits, the purge commits, and the write answers 404 instead of failing on a foreign
/// key with a 500.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_write_whose_viewer_is_purged_meanwhile_answers_404() {
    let (_slot, app) = db_app!();
    let author = seed(&app, "author").await;
    let post = published(&app, &author).await;
    for (n, kind) in ["like", "comment"].into_iter().enumerate() {
        let viewer = seed(&app, &format!("viewer{n}")).await;
        let mut purge = app.db.owner.begin().await.unwrap();
        for sql in [
            "SELECT 1 FROM users WHERE id = $1 FOR UPDATE",
            "DELETE FROM follows WHERE follower_id = $1 OR followee_id = $1",
            "DELETE FROM posts WHERE author_id = $1",
            "DELETE FROM users WHERE id = $1",
        ] {
            sqlx::query(sql)
                .bind(viewer.id)
                .execute(&mut *purge)
                .await
                .unwrap();
        }
        let write = write_task(&app, kind, post, &viewer.sid);
        until_waiting_or_done(&app, &write).await;
        purge.commit().await.unwrap();
        let r = write.await.unwrap();
        assert!(
            r.status == 404 || r.status == 401,
            "{kind}: {} {}",
            r.status,
            r.body
        );
    }
}

/// Scenario r15 and a5b: one commenter's users row is held elsewhere for 4 s while ten
/// others comment on the same post. The stuck commenter gives up its place in the post's queue
/// once its locks take longer than 1 s and answers 503; the ten others are not held behind it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_commenter_stuck_on_its_locks_never_holds_the_post_s_queue() {
    let (_slot, app) = db_app!();
    let author = seed(&app, "author").await;
    let stuck = seed(&app, "stuck").await;
    let mut others = Vec::new();
    for i in 0..10 {
        others.push(seed(&app, &format!("other{i}")).await);
    }
    let post = published(&app, &author).await;
    let mut hold = app.db.owner.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM users WHERE id = $1 FOR UPDATE")
        .bind(stuck.id)
        .execute(&mut *hold)
        .await
        .unwrap();
    let t0 = std::time::Instant::now();
    let releaser = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(4)).await;
        hold.rollback().await.unwrap();
    });
    let stuck_task = write_task(&app, "comment", post, &stuck.sid);
    until_lock_wait(&app).await;
    let tasks: Vec<_> = others
        .iter()
        .map(|o| {
            let task = write_task(&app, "comment", post, &o.sid);
            async move {
                let r = task.await.unwrap();
                (r.status, t0.elapsed())
            }
        })
        .collect();
    let done = futures_util::future::join_all(tasks).await;
    let s = stuck_task.await.unwrap();
    let stuck_took = t0.elapsed();
    releaser.await.unwrap();
    let slowest = done.iter().map(|(_, t)| *t).max().unwrap();
    eprintln!(
        "QUEUE stuck {} after {stuck_took:?}; others {:?}, slowest {slowest:?}",
        s.status,
        done.iter().map(|(s, _)| *s).collect::<Vec<_>>()
    );
    assert_eq!(s.status, 503, "{}", s.body);
    assert!(
        stuck_took < Duration::from_millis(2500),
        "the stuck one took {stuck_took:?}"
    );
    assert!(done.iter().all(|(status, _)| *status == 201), "{done:?}");
    assert!(
        slowest < Duration::from_millis(2500),
        "another commenter waited {slowest:?}"
    );
}

/// A commenter waits at most 3 s for its turn on a post: behind a turn held longer (here at the
/// seam `comment_minted`, after its locks) it answers 503 and the held comment still commits.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_commenter_waits_at_most_3_s_for_its_turn() {
    let (_slot, app) = db_app!();
    let author = seed(&app, "author").await;
    let first = seed(&app, "first").await;
    let second = seed(&app, "second").await;
    let post = published(&app, &author).await;
    let (reached, release) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
    app.social.set_seam(Some(hold_at(
        "comment_minted",
        reached.clone(),
        release.clone(),
    )));
    let held = write_task(&app, "comment", post, &first.sid);
    tokio::time::timeout(Duration::from_secs(5), reached.notified())
        .await
        .expect("the first comment reaches the seam");
    let t0 = std::time::Instant::now();
    let mut waiting = write_task(&app, "comment", post, &second.sid);
    let early = tokio::time::timeout(Duration::from_secs(5), &mut waiting).await;
    let took = t0.elapsed();
    release.notify_one();
    assert_eq!(held.await.unwrap().status, 201);
    app.social.set_seam(None);
    let r = match early {
        Ok(r) => r.unwrap(),
        Err(_) => waiting.await.unwrap(),
    };
    assert_eq!(r.status, 503, "after {took:?}: {}", r.body);
    assert!(
        took >= Duration::from_millis(2900) && took < Duration::from_millis(4000),
        "{took:?}"
    );
}

/// Comments on one post commit in id order across processes, the reason for the order lock:
/// a second process (its own `Social`, id node and queues) comments while the first holds a
/// comment after minting its id. The second waits on the order lock, then mints a later id.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn comments_on_one_post_commit_in_id_order_across_processes() {
    let (_slot, app) = db_app!();
    let author = seed(&app, "author").await;
    let first = seed(&app, "first").await;
    let second = seed(&app, "second").await;
    let post = published(&app, &author).await;
    let other = sn_social::Social::new(
        app.db.app.clone(),
        Arc::new(sn_core::IdGen::new(1002).unwrap()),
        app.accounts.clone(),
        app.graph.clone(),
        app.media.clone(),
        app.jobs.clone(),
        app.bus.clone(),
        sn_core::Metrics::new(),
    );
    let other_router = mount(
        &app.accounts,
        &other,
        sn_core::RateLimiter::new(&open_rules()),
    );
    let (reached, release) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
    app.social.set_seam(Some(hold_at(
        "comment_minted",
        reached.clone(),
        release.clone(),
    )));
    let held = write_task(&app, "comment", post, &first.sid);
    tokio::time::timeout(Duration::from_secs(5), reached.notified())
        .await
        .expect("the first comment holds its minted id");
    let sid = second.sid.clone();
    let mut later =
        tokio::spawn(async move { send(&other_router, comment_req(post, "later", &sid)).await });
    let early = tokio::time::timeout(Duration::from_millis(500), &mut later).await;
    release.notify_one();
    app.social.set_seam(None);
    assert!(early.is_err(), "the other process did not wait: {early:?}");
    let (a, b) = (held.await.unwrap(), later.await.unwrap());
    assert_eq!((a.status, b.status), (201, 201), "{} {}", a.body, b.body);
    assert!(a.id() < b.id(), "ids {} then {}", a.id(), b.id());
}

/// Commenters waiting for one post's turn hold no connection: with a pool of 4 and a comment
/// held after its locks, six more commenters on the post wait in the process and a like on
/// another post still gets a connection at once. Then all six comment.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn commenters_waiting_for_a_turn_hold_no_connection() {
    let _slot = db_slot().await;
    let Some(db) = sn_db::testing::test_db(module_path!()).await else {
        return;
    };
    let pool = app_pool(&db, 4).await;
    let app = app_on(db, pool, &open_rules()).await;
    let author = seed(&app, "author").await;
    let first = seed(&app, "first").await;
    let liker = seed(&app, "liker").await;
    let mut others = Vec::new();
    for i in 0..6 {
        others.push(seed(&app, &format!("other{i}")).await);
    }
    let post = published(&app, &author).await;
    let elsewhere = published(&app, &author).await;
    let (reached, release) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
    app.social.set_seam(Some(hold_at(
        "comment_minted",
        reached.clone(),
        release.clone(),
    )));
    let held = write_task(&app, "comment", post, &first.sid);
    tokio::time::timeout(Duration::from_secs(5), reached.notified())
        .await
        .expect("the first comment holds its turn");
    let waiting: Vec<_> = others
        .iter()
        .map(|o| write_task(&app, "comment", post, &o.sid))
        .collect();
    tokio::time::sleep(Duration::from_millis(300)).await;
    let t = std::time::Instant::now();
    let liked = write_task(&app, "like", elsewhere, &liker.sid)
        .await
        .unwrap();
    let took = t.elapsed();
    release.notify_one();
    app.social.set_seam(None);
    assert_eq!(liked.status, 204, "{}", liked.body);
    assert!(
        took < Duration::from_millis(600),
        "the like waited {took:?} for a connection"
    );
    assert_eq!(held.await.unwrap().status, 201);
    for w in waiting {
        let r = w.await.unwrap();
        assert_eq!(r.status, 201, "{}", r.body);
    }
}

/// A write that passed the session layer while the account was active and reaches its locks
/// after a deletion request committed writes nothing: the actor's state is read under the
/// viewer's row lock. The request waits at that lock held by a transaction standing in for
/// `DELETE /me`, which then marks the row pending deletion and commits.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_engagement_in_flight_when_the_account_goes_pending_writes_nothing() {
    let (_slot, app) = db_app!();
    let author = seed(&app, "author").await;
    let viewer = seed(&app, "viewer").await;
    let post = published(&app, &author).await;
    for kind in ["like", "comment", "not-interested"] {
        let mut holder = app.db.owner.begin().await.unwrap();
        sqlx::query("SELECT 1 FROM users WHERE id = $1 FOR UPDATE")
            .bind(viewer.id)
            .fetch_one(&mut *holder)
            .await
            .unwrap();
        let task = write_task(&app, kind, post, &viewer.sid);
        until_waiting_or_done(&app, &task).await;
        assert!(!task.is_finished(), "{kind}: the write waits on the row");
        sqlx::query(
            "UPDATE users SET state = 2, deletion_due_at = now() + interval '30 days' \
             WHERE id = $1",
        )
        .bind(viewer.id)
        .execute(&mut *holder)
        .await
        .unwrap();
        holder.commit().await.unwrap();
        let r = task.await.unwrap();
        assert_eq!(r.status, 404, "{kind}: {}", r.body);
        assert_eq!(
            stored_by(&app, post, &viewer).await,
            0,
            "{kind}: a pending account wrote"
        );
        exec(
            &app,
            &format!(
                "UPDATE users SET state = 0, deletion_due_at = NULL WHERE id = {}",
                viewer.id
            ),
        )
        .await;
    }
}

/// Holds `user`'s row as a deletion request does, runs `ask` against it, and marks the row
/// pending deletion under the hold, so the request meets the row only after the state changed.
async fn asked_while_going_pending<T>(
    app: &App,
    user: &User,
    ask: impl std::future::Future<Output = T>,
) -> T {
    let mut holder = app.db.owner.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM users WHERE id = $1 FOR UPDATE")
        .bind(user.id)
        .fetch_one(&mut *holder)
        .await
        .unwrap();
    let flip = async {
        tokio::time::sleep(Duration::from_millis(1500)).await;
        sqlx::query(
            "UPDATE users SET state = 2, deletion_due_at = now() + interval '30 days' \
             WHERE id = $1",
        )
        .bind(user.id)
        .execute(&mut *holder)
        .await
        .unwrap();
        holder.commit().await.unwrap();
    };
    let (out, ()) = tokio::join!(ask, flip);
    out
}

/// A post created or deleted by a request that passed the session layer before the deletion
/// request committed is refused: the author's state is read under the author's row lock.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_post_write_in_flight_when_the_account_goes_pending_writes_nothing() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let bob = seed(&app, "bob").await;
    let kept = published(&app, &bob).await;
    let media = app.media.add(ana.id(), "post_image", "ready").await;
    let r = asked_while_going_pending(&app, &ana, create(&app, &ana, &[media])).await;
    assert_eq!(r.status, 401, "{}", r.body);
    assert_eq!(post_count(&app, &ana).await, 0, "a pending account posted");
    let mine = published(&app, &bob).await;
    let r = asked_while_going_pending(
        &app,
        &bob,
        delete(&app, &format!("/api/v1/posts/{mine}"), &bob),
    )
    .await;
    assert_eq!(r.status, 404, "{}", r.body);
    assert_eq!(post_row(&app, mine).await.0, 1, "the post is still there");
    assert_eq!(post_row(&app, kept).await.0, 1);
}

/// An avatar set by a request that passed the session layer before the account went pending
/// deletion changes nothing: the user's state is read under the user's row lock.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_avatar_set_in_flight_when_the_account_goes_pending_changes_nothing() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let medium = app.media.add(ana.id(), "avatar", "ready").await;
    let r = asked_while_going_pending(
        &app,
        &ana,
        put_json(
            &app,
            "/api/v1/me/avatar",
            &json!({"media_id": medium.to_string()}),
            &ana,
        ),
    )
    .await;
    assert_eq!(r.status, 401, "{}", r.body);
    assert_eq!(
        scalar_i64(
            &app,
            &format!(
                "SELECT count(*) FROM users WHERE id = {} AND avatar_media_id IS NOT NULL",
                ana.id
            )
        )
        .await,
        0,
        "a pending account set an avatar"
    );
}
