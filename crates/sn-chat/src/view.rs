//! The `Conversation` shape of DESIGN 4.4.2 for a viewer.

use std::collections::HashMap;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde::Serialize;
use sn_accounts::UserBrief;
use sn_core::{ApiError, Id};

use crate::{ACCEPTED, Chat, DECLINED, LEFT, REMOVED, REQUESTED, db};

#[derive(Clone, Debug, Serialize)]
pub struct MemberView {
    pub user: UserBrief,
    pub state: &'static str,
}

#[derive(Clone, Debug, Serialize)]
pub struct ConversationView {
    pub id: Id,
    pub group_id: String,
    pub is_direct: bool,
    pub admin_user_id: Option<Id>,
    pub members: Vec<MemberView>,
    pub my_state: &'static str,
    pub epoch: i64,
    pub last_seq: i64,
    pub my_acked_seq: Option<i64>,
    pub pending_removals: Vec<Id>,
}

/// The name of a stored state, as the viewer may see it. A member who declined is shown to the
/// others as one who left, so the sender of a request is never told it was declined
/// (DESIGN 4.10.6); the member's own view says what it is.
pub(crate) fn state_name(state: i16, own: bool) -> &'static str {
    match state {
        REQUESTED => "requested",
        ACCEPTED => "accepted",
        LEFT => "left",
        DECLINED if own => "declined",
        DECLINED => "left",
        REMOVED => "removed",
        _ => "left",
    }
}

type ConversationRow = (i64, Vec<u8>, bool, Option<i64>, i64, i64);

/// The views of the conversations `ids` for `viewer`, in the order of `ids`; a conversation the
/// viewer has no membership row of is left out.
pub(crate) async fn views(
    chat: &Chat,
    viewer: Id,
    ids: &[i64],
) -> Result<Vec<ConversationView>, ApiError> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let pool = &chat.inner.pool;
    let rows: Vec<ConversationRow> = sqlx::query_as(
        "SELECT id, group_id, is_direct, admin_user_id, epoch, next_seq \
         FROM conversations WHERE id = ANY($1)",
    )
    .bind(ids)
    .fetch_all(pool)
    .await
    .map_err(db("reading conversations"))?;
    // A member pending deletion is hidden from the others at once (PRD R49, DECISIONS Revision
    // 66 amended in part 2): their row stays, and so do their devices in the group, so a restore
    // is a plain undo, but no list or brief shown to another user carries them.
    let members: Vec<(i64, i64, i16)> = sqlx::query_as(
        "SELECT m.conversation_id, m.user_id, m.state FROM conversation_members m \
         JOIN users u ON u.id = m.user_id \
         WHERE m.conversation_id = ANY($1) AND (u.state <> 2 OR m.user_id = $2) \
         ORDER BY m.conversation_id, m.joined_at, m.user_id",
    )
    .bind(ids)
    .bind(viewer.as_i64())
    .fetch_all(pool)
    .await
    .map_err(db("reading members"))?;
    let removals: Vec<(i64, i64)> = sqlx::query_as(
        "SELECT conversation_id, device_id FROM pending_removals \
         WHERE conversation_id = ANY($1) ORDER BY conversation_id, device_id",
    )
    .bind(ids)
    .fetch_all(pool)
    .await
    .map_err(db("reading pending removals"))?;
    let acked: Vec<(i64, i64)> = sqlx::query_as(
        "SELECT cd.conversation_id, max(cd.acked_seq) FROM conversation_devices cd \
         JOIN devices d ON d.id = cd.device_id \
         WHERE cd.conversation_id = ANY($1) AND d.user_id = $2 GROUP BY cd.conversation_id",
    )
    .bind(ids)
    .bind(viewer.as_i64())
    .fetch_all(pool)
    .await
    .map_err(db("reading acknowledged sequence numbers"))?;
    let mut user_ids: Vec<Id> = members.iter().map(|m| Id::from_i64(m.1)).collect();
    user_ids.sort_unstable();
    user_ids.dedup();
    let briefs: HashMap<Id, UserBrief> = chat
        .inner
        .accounts
        .briefs(&user_ids)
        .await?
        .into_iter()
        .map(|b| (b.id, b))
        .collect();

    let acked: HashMap<i64, i64> = acked.into_iter().collect();
    let mut by_id: HashMap<i64, ConversationRow> = rows.into_iter().map(|r| (r.0, r)).collect();
    let mut out = Vec::with_capacity(ids.len());
    for id in ids {
        let Some((id, group_id, is_direct, admin, epoch, next_seq)) = by_id.remove(id) else {
            continue;
        };
        let mine = members
            .iter()
            .find(|m| m.0 == id && m.1 == viewer.as_i64())
            .map(|m| m.2);
        let Some(mine) = mine else { continue };
        // An admin pending deletion is hidden like any member: the field is left null, as it is
        // for a conversation with no admin, and only the viewer's own id is ever shown as theirs.
        let admin = admin.filter(|a| members.iter().any(|m| m.0 == id && m.1 == *a));
        let members = members
            .iter()
            .filter(|m| m.0 == id)
            .filter_map(|m| {
                briefs.get(&Id::from_i64(m.1)).map(|user| MemberView {
                    user: user.clone(),
                    state: state_name(m.2, m.1 == viewer.as_i64()),
                })
            })
            .collect();
        out.push(ConversationView {
            id: Id::from_i64(id),
            group_id: STANDARD.encode(group_id),
            is_direct,
            admin_user_id: admin.map(Id::from_i64),
            members,
            my_state: state_name(mine, true),
            epoch,
            last_seq: next_seq - 1,
            my_acked_seq: acked.get(&id).copied(),
            pending_removals: removals
                .iter()
                .filter(|r| r.0 == id)
                .map(|r| Id::from_i64(r.1))
                .collect(),
        });
    }
    Ok(out)
}

/// The view of one conversation for `viewer`, or None when the viewer has no membership row.
pub(crate) async fn view(
    chat: &Chat,
    viewer: Id,
    id: Id,
) -> Result<Option<ConversationView>, ApiError> {
    Ok(views(chat, viewer, &[id.as_i64()]).await?.pop())
}
