//! The hooks moderation calls: removal, restriction, the moderators' hydration,
//! and the owner and media of a target.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a test fails loudly on the first broken expectation"
)]

mod support;

use serde_json::json;
use sn_core::Id;
use sn_social::TargetType;
use support::*;

macro_rules! db_app {
    () => {{
        let slot = db_slot().await;
        let Some(db) = sn_db::testing::test_db(module_path!()).await else {
            return;
        };
        (slot, app(db).await)
    }};
}

async fn comment(app: &App, post: i64, who: &User, body: &str) -> i64 {
    let r = post_json(
        app,
        &format!("/api/v1/posts/{post}/comments"),
        &json!({"body": body, "request_id": null}),
        who,
    )
    .await;
    assert_eq!(r.status, 201, "{}", r.body);
    r.id()
}

async fn like(app: &App, post: i64, who: &User) {
    let r = put_json(
        app,
        &format!("/api/v1/posts/{post}/like"),
        &json!({"request_id": null}),
        who,
    )
    .await;
    assert_eq!(r.status, 204, "{}", r.body);
}

fn ids(views: &[sn_social::PostView]) -> Vec<i64> {
    views.iter().map(|v| v.id.as_i64()).collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn remove_by_moderation_hides() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let bob = seed(&app, "bob").await;
    follow_row(&app, &bob, &ana).await;
    let (m, r) = create_with(&app, &ana, "ready").await;
    let post = r.id();
    let other = published(&app, &ana).await;
    like(&app, post, &bob).await;
    comment(&app, post, &bob, "on the removed post").await;
    assert_eq!(post_count(&app, &ana).await, 2);
    let mut rx = app.bus.subscribe();

    let removed = moderate_remove(&app, TargetType::Post, post)
        .await
        .expect("a live post is removed");
    assert_eq!(removed.owner_id, ana.id());
    assert_eq!(removed.media_ids, vec![m]);
    // Hidden from everyone but the author, who sees it removed, and moderators.
    let r = get(&app, &format!("/api/v1/posts/{post}"), &bob).await;
    assert_eq!((r.status, r.code()), (404, "not_found"), "{}", r.body);
    let r = get(&app, &format!("/api/v1/users/{}/posts", ana.id), &bob).await;
    assert_eq!(r.ids(), vec![other]);
    let r = home(&app, &bob, 20, None).await;
    assert_eq!(r.ids(), vec![other]);
    let r = put_json(
        &app,
        &format!("/api/v1/posts/{post}/like"),
        &json!({"request_id": null}),
        &bob,
    )
    .await;
    assert_eq!(r.status, 404);
    let r = get(&app, &format!("/api/v1/posts/{post}"), &ana).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(r.body["state"], "removed");
    let mods = app
        .social
        .hydrate_for_moderation(&[Id::from_i64(post)])
        .await
        .unwrap();
    assert_eq!(mods[0].state, "removed");
    assert!(
        app.social
            .post_meta(&[Id::from_i64(post)])
            .await
            .unwrap()
            .is_empty()
    );
    // Its medium is released, its notifications are gone, the author's count drops.
    assert_eq!(app.media.releases(m).await, 1);
    assert_eq!(
        scalar_i64(
            &app,
            &format!("SELECT count(*) FROM notifications WHERE post_id = {post}")
        )
        .await,
        0
    );
    assert_eq!(post_count(&app, &ana).await, 1);
    // The caller sends the event after its commit; the hook itself sends nothing.
    assert!(events(&mut rx).is_empty());
    // Removing it again finds nothing to remove.
    assert!(
        moderate_remove(&app, TargetType::Post, post)
            .await
            .is_none()
    );
    assert_eq!(app.media.releases(m).await, 1);

    // A comment: hidden from the page, off the count, its notification gone.
    let c = comment(&app, other, &bob, "removed by a moderator").await;
    let kept = comment(&app, other, &bob, "kept").await;
    let before = counts_of(&app, Id::from_i64(other)).await.comments;
    let removed = moderate_remove(&app, TargetType::Comment, c)
        .await
        .expect("a visible comment is removed");
    assert_eq!(removed.owner_id, bob.id());
    assert!(removed.media_ids.is_empty());
    let r = get(&app, &format!("/api/v1/posts/{other}/comments"), &ana).await;
    assert_eq!(r.ids(), vec![kept]);
    assert_eq!(
        counts_of(&app, Id::from_i64(other)).await.comments,
        before - 1
    );
    assert_eq!(
        scalar_i64(
            &app,
            &format!("SELECT count(*) FROM notifications WHERE comment_id = {c}")
        )
        .await,
        0
    );
    let r = delete(&app, &format!("/api/v1/comments/{c}"), &bob).await;
    assert_eq!(
        r.status, 404,
        "a removed comment is no longer the author's to delete"
    );
    assert!(
        moderate_remove(&app, TargetType::Comment, c)
            .await
            .is_none()
    );
    // A reconcile agrees with the count.
    run_handler(&app, "counters.reconcile", json!({}))
        .await
        .unwrap();
    assert_eq!(
        counts_of(&app, Id::from_i64(other)).await.comments,
        before - 1
    );

    // A user, a message or an unknown target is not this crate's to remove.
    for target in [TargetType::User, TargetType::Message, TargetType::Unknown] {
        assert!(moderate_remove(&app, target, ana.id).await.is_none());
    }
    assert!(
        moderate_remove(&app, TargetType::Post, 987_654_321)
            .await
            .is_none()
    );
    // A waiting post is removed too, and never publishes afterwards.
    let (w, r) = create_with(&app, &ana, "processing").await;
    let waiting = r.id();
    let removed = moderate_remove(&app, TargetType::Post, waiting)
        .await
        .unwrap();
    assert_eq!(removed.media_ids, vec![w]);
    settle_media(&app, w, "ready").await;
    for r in drain_settled(&app).await {
        r.unwrap();
    }
    assert_eq!(post_row(&app, waiting).await.0, 2);
    assert_eq!(post_count(&app, &ana).await, 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn restricted_post_off_surfaces() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let bob = seed(&app, "bob").await;
    follow_row(&app, &bob, &ana).await;
    let photo = published(&app, &ana).await;
    let reel = published_kind(&app, &ana, "reel", "reel_video").await;
    let s = story(&app, &ana).await;
    let reels = |app: &App| {
        let social = app.social.clone();
        async move {
            social
                .recent_public_reels(Id::from_i64(0), 100)
                .await
                .unwrap()
                .iter()
                .map(|m| m.post_id.as_i64())
                .collect::<Vec<_>>()
        }
    };
    assert_eq!(reels(&app).await, vec![reel]);
    assert_eq!(
        app.social.story_authors(&[ana.id()]).await.unwrap().len(),
        1
    );

    for p in [photo, reel, s] {
        assert_eq!(moderate_restrict(&app, p).await, Some(ana.id()));
    }
    // Off the reels and popular source and off the story tray.
    assert!(reels(&app).await.is_empty());
    assert!(
        app.social
            .story_authors(&[ana.id()])
            .await
            .unwrap()
            .is_empty()
    );
    let all = [photo, reel, s].map(Id::from_i64);
    let metas = app.social.post_meta(&all).await.unwrap();
    assert_eq!(metas.len(), 3);
    assert!(metas.iter().all(|m| m.restricted), "{metas:?}");
    // Still on the author's profile and open to followers.
    for p in [photo, reel, s] {
        let r = get(&app, &format!("/api/v1/posts/{p}"), &bob).await;
        assert_eq!(r.status, 200, "{}", r.body);
    }
    let r = get(&app, &format!("/api/v1/users/{}/posts", ana.id), &bob).await;
    assert_eq!(r.ids(), vec![photo]);
    let r = get(
        &app,
        &format!("/api/v1/users/{}/posts?kind=reels", ana.id),
        &bob,
    )
    .await;
    assert_eq!(r.ids(), vec![reel]);
    let r = get(&app, &format!("/api/v1/users/{}/stories", ana.id), &bob).await;
    assert_eq!(r.body.as_array().unwrap().len(), 1, "{}", r.body);
    // Restricting again answers the owner; a deleted or missing post answers none.
    assert_eq!(moderate_restrict(&app, photo).await, Some(ana.id()));
    assert_eq!(
        delete(&app, &format!("/api/v1/posts/{photo}"), &ana)
            .await
            .status,
        204
    );
    assert_eq!(moderate_restrict(&app, photo).await, None);
    assert_eq!(moderate_restrict(&app, 123_456).await, None);

    // A restricted user's posts are off the same surfaces.
    let carl = seed(&app, "carl").await;
    let carl_reel = published_kind(&app, &carl, "reel", "reel_video").await;
    story(&app, &carl).await;
    assert_eq!(reels(&app).await, vec![carl_reel]);
    exec(
        &app,
        &format!("UPDATE users SET restricted = true WHERE id = {}", carl.id),
    )
    .await;
    assert!(reels(&app).await.is_empty());
    assert!(
        app.social
            .story_authors(&[carl.id()])
            .await
            .unwrap()
            .is_empty()
    );
    let metas = app
        .social
        .post_meta(&[Id::from_i64(carl_reel)])
        .await
        .unwrap();
    assert!(metas[0].restricted);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn hydrate_for_moderation_sees_every_state() {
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
    let live = published(&app, &private).await;
    let (_, w) = create_with(&app, &private, "processing").await;
    let (fm, f) = create_with(&app, &private, "processing").await;
    settle_media(&app, fm, "failed").await;
    for r in drain_settled(&app).await {
        r.unwrap();
    }
    let removed = published(&app, &private).await;
    moderate_remove(&app, TargetType::Post, removed)
        .await
        .unwrap();
    let expired = story(&app, &private).await;
    exec(
        &app,
        &format!("UPDATE posts SET expires_at = now() - interval '1 minute' WHERE id = {expired}"),
    )
    .await;
    let gone = published(&app, &private).await;
    assert_eq!(
        delete(&app, &format!("/api/v1/posts/{gone}"), &private)
            .await
            .status,
        204
    );
    let ask: Vec<Id> = [removed, gone, w.id(), live, f.id(), expired, 42]
        .into_iter()
        .map(Id::from_i64)
        .collect();
    let views = app.social.hydrate_for_moderation(&ask).await.unwrap();
    // Order kept; a deleted post and a missing id are left out.
    assert_eq!(ids(&views), vec![removed, w.id(), live, f.id(), expired]);
    let states: Vec<&str> = views.iter().map(|v| v.state.as_str()).collect();
    assert_eq!(
        states,
        vec!["removed", "processing", "published", "failed", "published"]
    );
    assert!(views.iter().all(|v| !v.liked));
    assert!(
        app.social
            .hydrate_for_moderation(&[])
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn owner_and_media_of_targets() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let bob = seed(&app, "bob").await;
    let one = app.media.add(ana.id(), "post_image", "ready").await;
    let two = app.media.add(ana.id(), "post_image", "ready").await;
    let post = create(&app, &ana, &[two, one]).await.id();
    let c = comment(&app, post, &bob, "hello").await;
    let s = social_of(&app);
    assert_eq!(
        s.owner_of(TargetType::Post, Id::from_i64(post))
            .await
            .unwrap(),
        Some(ana.id())
    );
    assert_eq!(
        s.owner_of(TargetType::Comment, Id::from_i64(c))
            .await
            .unwrap(),
        Some(bob.id())
    );
    assert_eq!(
        s.owner_of(TargetType::User, ana.id()).await.unwrap(),
        Some(ana.id())
    );
    assert_eq!(
        s.owner_of(TargetType::User, Id::from_i64(5)).await.unwrap(),
        None
    );
    assert_eq!(
        s.owner_of(TargetType::Message, Id::from_i64(c))
            .await
            .unwrap(),
        None
    );
    assert_eq!(
        s.owner_of(TargetType::Unknown, Id::from_i64(c))
            .await
            .unwrap(),
        None
    );
    // The media of a post in position order; a comment has none.
    assert_eq!(
        s.media_of(TargetType::Post, Id::from_i64(post))
            .await
            .unwrap(),
        vec![two, one]
    );
    assert!(
        s.media_of(TargetType::Comment, Id::from_i64(c))
            .await
            .unwrap()
            .is_empty()
    );
    // A user's media: those of every post not deleted.
    let third = published(&app, &ana).await;
    let third_media: i64 = scalar_i64(
        &app,
        &format!("SELECT media_id FROM post_media WHERE post_id = {third}"),
    )
    .await;
    let mut all = s.media_of(TargetType::User, ana.id()).await.unwrap();
    all.sort();
    let mut want = vec![one, two, Id::from_i64(third_media)];
    want.sort();
    assert_eq!(all, want);
    // A deleted post and a deleted comment have no owner and no media.
    assert_eq!(
        delete(&app, &format!("/api/v1/comments/{c}"), &bob)
            .await
            .status,
        204
    );
    assert_eq!(
        delete(&app, &format!("/api/v1/posts/{post}"), &ana)
            .await
            .status,
        204
    );
    assert_eq!(
        s.owner_of(TargetType::Post, Id::from_i64(post))
            .await
            .unwrap(),
        None
    );
    assert_eq!(
        s.owner_of(TargetType::Comment, Id::from_i64(c))
            .await
            .unwrap(),
        None
    );
    assert!(
        s.media_of(TargetType::Post, Id::from_i64(post))
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        s.media_of(TargetType::User, ana.id()).await.unwrap(),
        vec![Id::from_i64(third_media)]
    );
}

fn social_of(app: &App) -> sn_social::Social {
    app.social.clone()
}

/// Restricting a user restricts all their posts (DESIGN 4.4.3): on every surface this crate
/// feeds, a post of a restricted user carries the restriction as its own. The followees' pull
/// and the chronological home leave it out, as they leave out a restricted post; the profile
/// read flags it; a publication says so in its event, at the creation and at the settle.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_restricted_user_counts_as_restricted_everywhere() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let bob = seed(&app, "bob").await;
    follow_row(&app, &bob, &ana).await;
    let before = published(&app, &ana).await;
    exec(
        &app,
        &format!("UPDATE users SET restricted = true WHERE id = {}", ana.id),
    )
    .await;
    let mut rx = app.bus.subscribe();
    let now = published(&app, &ana).await;
    let (m, r) = create_with(&app, &ana, "processing").await;
    let waiting = r.id();
    settle_media(&app, m, "ready").await;
    drain_settled(&app).await;
    let flags: Vec<(i64, bool)> = events(&mut rx)
        .into_iter()
        .filter_map(|e| match e {
            sn_core::SocialEvent::PostPublished {
                post_id,
                restricted,
                ..
            } => Some((post_id.as_i64(), restricted)),
            _ => None,
        })
        .collect();
    assert_eq!(flags, vec![(now, true), (waiting, true)]);
    let pulled = app.social.followee_posts(bob.id(), None, 20).await.unwrap();
    assert!(pulled.is_empty(), "{pulled:?}");
    let home = home(&app, &bob, 20, None).await;
    assert_eq!(home.status, 200, "{}", home.body);
    assert!(home.ids().is_empty(), "{}", home.body);
    let profile = app
        .social
        .author_posts(ana.id(), &[sn_core::PostKind::Photo], None, 20)
        .await
        .unwrap();
    assert_eq!(profile.len(), 3);
    assert!(profile.iter().all(|p| p.restricted), "{profile:?}");
    let meta = app.social.post_meta(&[Id::from_i64(before)]).await.unwrap();
    assert!(meta.iter().all(|p| p.restricted), "{meta:?}");
    // The profile itself still shows the posts to a follower.
    let grid = get(&app, &format!("/api/v1/users/{}/posts", ana.id), &bob).await;
    assert_eq!(grid.ids().len(), 3, "{}", grid.body);
}
