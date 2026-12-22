//! Sending, fetching and acknowledging messages (DESIGN 4.10.3, 4.10.4).
//!
//! A send is one transaction. It takes the `users` rows it touches (the sender's and those of the
//! devices a commit adds) `FOR KEY SHARE` in ascending order, then the conversation row `FOR
//! UPDATE`, then reads and writes what hangs off it (DECISIONS Revision 53). The server reads only
//! the MLS header of a message, through `mls_header`, to route it; everything else in it is
//! ciphertext. Nothing of a message is logged.

use std::collections::{BTreeSet, HashSet};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use sn_core::{ApiError, ErrorCode, Id};
use sn_hub::{Envelope, ServerFrame, WelcomeView};

use crate::mls_header::{self, ContentType, MlsHeader, WireFormat};
use crate::pending::{device_is_live, lock_users};
use crate::{ACCEPTED, Chat, db, rfc3339};

/// The least that identifies "not found" on every route of this file and its neighbours: a
/// conversation, a device or a welcome that does not exist, and one the caller may not see,
/// answer with the same status and body.
pub(crate) fn missing() -> ApiError {
    ApiError::new(ErrorCode::NotFound, "not found")
}

/// SQL that is true when conversation `$conv` is direct and the user `$user` and the other member
/// block each other, either way (DECISIONS Revision 56): every route treats such a conversation as
/// one that does not exist.
macro_rules! direct_blocked {
    ($conv:literal, $user:literal) => {
        concat!(
            "EXISTS (SELECT 1 FROM conversations bc \
                JOIN conversation_members bo ON bo.conversation_id = bc.id AND bo.user_id <> ",
            $user,
            " JOIN blocks bb ON (bb.blocker_id = ",
            $user,
            " AND bb.blocked_id = bo.user_id) OR (bb.blocker_id = bo.user_id AND bb.blocked_id = ",
            $user,
            ") WHERE bc.id = ",
            $conv,
            " AND bc.is_direct)"
        )
    };
}
pub(crate) use direct_blocked;

/// Whether `cid` is a direct conversation that `me` and the other member block between them,
/// read on the caller's connection.
pub(crate) async fn blocked_direct(
    conn: &mut sqlx::PgConnection,
    cid: i64,
    me: i64,
) -> Result<bool, ApiError> {
    sqlx::query_scalar(concat!("SELECT ", direct_blocked!("$1", "$2")))
        .bind(cid)
        .bind(me)
        .fetch_one(conn)
        .await
        .map_err(db("reading blocks"))
}

fn invalid(message: &'static str) -> ApiError {
    ApiError::new(ErrorCode::ValidationFailed, message)
}

fn conflict(message: &'static str) -> ApiError {
    ApiError::new(ErrorCode::Conflict, message)
}

/// The settings of `chat.*` this crate reads, taken once at construction.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Settings {
    pub max_application_bytes: usize,
    pub max_commit_bytes: usize,
    pub max_welcome_bytes: usize,
    pub max_adds: usize,
    pub max_removes: usize,
    pub ws_push_max_bytes: usize,
    pub retention_days: i32,
}

impl Settings {
    pub(crate) fn of(cfg: &sn_core::ChatConfig) -> Settings {
        let devices = usize::try_from(
            cfg.max_group_members
                .saturating_mul(cfg.max_devices_per_user),
        )
        .unwrap_or(usize::MAX);
        Settings {
            max_application_bytes: cfg.max_application_bytes,
            max_commit_bytes: cfg.max_commit_bytes,
            max_welcome_bytes: cfg.max_welcome_bytes,
            max_adds: usize::try_from(cfg.max_adds_per_commit).unwrap_or(usize::MAX),
            max_removes: devices,
            ws_push_max_bytes: cfg.ws_push_max_bytes,
            retention_days: i32::try_from(cfg.message_retention_days).unwrap_or(i32::MAX),
        }
    }

    /// The cap of a content type, in decoded bytes (ADR-42).
    fn cap(&self, content: ContentType) -> usize {
        match content {
            ContentType::Application | ContentType::Proposal => self.max_application_bytes,
            ContentType::Commit => self.max_commit_bytes,
        }
    }
}

/// The base64 length of `n` bytes.
fn b64_len(n: usize) -> usize {
    n.div_ceil(3).saturating_mul(4)
}

/// The decoded size of a padded base64 string of valid length, from its length alone.
fn decoded_len(text: &str) -> Option<usize> {
    if !text.len().is_multiple_of(4) {
        return None;
    }
    let pad = text.bytes().rev().take_while(|b| *b == b'=').count().min(2);
    Some((text.len() / 4 * 3).saturating_sub(pad))
}

/// How much of a message's base64 the header needs: 256 characters, 192 bytes, hold the longest
/// header a conversation's group id (at most 64 bytes) allows.
const PREFIX_CHARS: usize = 256;

/// A send that passed every check that needs no database.
pub(crate) struct Prepared {
    pub device: Id,
    pub client_msg_id: [u8; 16],
    pub header: MlsHeader,
    pub mls: Vec<u8>,
    pub mls_b64: String,
    /// Commits only: the declared adds and removes, ascending and without repeats.
    pub adds: Vec<i64>,
    pub removes: Vec<i64>,
    pub welcome: Option<Vec<u8>>,
}

pub(crate) struct SendFields {
    pub device: Id,
    pub client_msg_id: String,
    pub mls_message: String,
    pub declared: Option<(Vec<Id>, Vec<Id>)>,
    pub welcome: Option<String>,
}

fn client_msg_id(text: &str) -> Result<[u8; 16], ApiError> {
    let bad = || invalid("client_msg_id must be 32 hex characters");
    if text.len() != 32 || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(bad());
    }
    let mut out = [0u8; 16];
    for (slot, pair) in out.iter_mut().zip(text.as_bytes().chunks(2)) {
        let pair = std::str::from_utf8(pair).map_err(|_| bad())?;
        *slot = u8::from_str_radix(pair, 16).map_err(|_| bad())?;
    }
    Ok(out)
}

fn sorted(ids: &[Id], limit: usize, what: &'static str) -> Result<Vec<i64>, ApiError> {
    let set: BTreeSet<i64> = ids.iter().map(|d| d.as_i64()).collect();
    if set.len() != ids.len() {
        return Err(invalid(what));
    }
    if set.len() > limit {
        return Err(invalid(what));
    }
    Ok(set.into_iter().collect())
}

/// Everything about a send that the bytes alone decide: the size caps by content type, before
/// the message is decoded or any lock taken, the header, and the shape of the declaration.
pub(crate) fn prepare(chat: &Chat, f: SendFields) -> Result<Prepared, ApiError> {
    let s = &chat.inner.settings;
    // The string is measured first, with the largest cap of any content type, so a body that is
    // too big for anything is refused before it is decoded.
    let widest = s.max_commit_bytes.max(s.max_application_bytes);
    if f.mls_message.len() > b64_len(widest) {
        return Err(too_large());
    }
    let size = decoded_len(&f.mls_message).ok_or_else(|| invalid("mls_message must be base64"))?;
    // The header sits in the first bytes: decode those, learn the content type, and apply its cap
    // before the rest is decoded.
    let prefix_chars = f.mls_message.len().min(PREFIX_CHARS);
    let prefix = f
        .mls_message
        .get(..prefix_chars)
        .ok_or_else(|| invalid("mls_message must be base64"))?;
    let prefix = STANDARD
        .decode(prefix)
        .map_err(|_| invalid("mls_message must be base64"))?;
    let header = mls_header::parse(&prefix).map_err(|_| invalid("not an MLS group message"))?;
    if header.wire_format != WireFormat::Private {
        return Err(invalid("only private MLS messages are accepted"));
    }
    if size > s.cap(header.content_type) {
        return Err(too_large());
    }
    let welcome_size = f.welcome.as_deref().and_then(decoded_len);
    if welcome_size.is_some_and(|n| n > s.max_welcome_bytes) {
        return Err(too_large());
    }
    let mls = STANDARD
        .decode(&f.mls_message)
        .map_err(|_| invalid("mls_message must be base64"))?;
    let commit = header.content_type == ContentType::Commit;
    let (adds, removes) = match (&f.declared, commit) {
        (None, _) => (Vec::new(), Vec::new()),
        (Some(_), false) => {
            return Err(invalid("only a commit declares adds and removes"));
        }
        (Some((adds, removes)), true) => (
            sorted(adds, s.max_adds, "declared adds: at most 64, each once")?,
            sorted(removes, s.max_removes, "declared removes: each once")?,
        ),
    };
    let welcome = f
        .welcome
        .as_deref()
        .map(|w| {
            let bytes = STANDARD
                .decode(w)
                .map_err(|_| invalid("welcome must be base64"))?;
            match mls_header::wire_format(&bytes) {
                Ok(WireFormat::Welcome) => Ok(bytes),
                _ => Err(invalid("welcome is not an MLS Welcome")),
            }
        })
        .transpose()?;
    match (adds.is_empty(), welcome.is_some()) {
        (false, false) => return Err(invalid("a commit that adds devices carries a welcome")),
        (true, true) => return Err(invalid("a welcome goes with declared adds")),
        _ => {}
    }
    Ok(Prepared {
        device: f.device,
        client_msg_id: client_msg_id(&f.client_msg_id)?,
        header,
        mls,
        mls_b64: f.mls_message,
        adds,
        removes,
        welcome,
    })
}

pub(crate) fn too_large() -> ApiError {
    ApiError::new(ErrorCode::PayloadTooLarge, "the message is too large")
}

/// What a send answers.
pub(crate) struct Sent {
    pub seq: i64,
    pub epoch: i64,
    /// False when the client message id had been accepted already.
    pub created: bool,
}

/// What happens after the commit of a new message.
struct Pushes {
    envelope: Envelope,
    recipients: Vec<i64>,
    welcomes: Vec<(i64, i64)>,
    welcome_b64: Option<String>,
    sender: i64,
}

const DELIVERABLE: &str = "\
    SELECT cd.device_id FROM conversation_devices cd \
    JOIN devices d ON d.id = cd.device_id AND d.revoked_at IS NULL \
    JOIN conversation_members m ON m.conversation_id = cd.conversation_id \
        AND m.user_id = d.user_id AND m.state IN (0, 1) \
    WHERE cd.conversation_id = $1 AND NOT cd.stale AND cd.added_at_seq <= $2 \
      AND cd.device_id <> $3 \
      AND NOT EXISTS (SELECT 1 FROM pending_removals r \
                      WHERE r.conversation_id = cd.conversation_id AND r.device_id = cd.device_id) \
    ORDER BY cd.device_id";

/// Runs `work` in a transaction: committed when it succeeds, rolled back when it fails.
pub(crate) async fn in_tx<T>(
    chat: &Chat,
    work: impl AsyncFnOnce(&mut sqlx::PgConnection) -> Result<T, ApiError>,
) -> Result<T, ApiError> {
    let mut tx = chat
        .inner
        .pool
        .begin()
        .await
        .map_err(db("starting a transaction"))?;
    match work(&mut tx).await {
        Ok(value) => {
            tx.commit().await.map_err(db("committing"))?;
            Ok(value)
        }
        Err(e) => {
            let _ = tx.rollback().await;
            Err(e)
        }
    }
}

fn content_name(code: i16) -> &'static str {
    match code {
        1 => "application",
        2 => "proposal",
        _ => "commit",
    }
}

fn content_code(content: ContentType) -> i16 {
    match content {
        ContentType::Application => 1,
        ContentType::Proposal => 2,
        ContentType::Commit => 3,
    }
}

fn epoch_conflict(current: i64) -> ApiError {
    ApiError::new(
        ErrorCode::EpochConflict,
        "the group is at another epoch than the message",
    )
    .with_extra(serde_json::json!({ "current_epoch": current }))
}

/// The leaves that are revoked or have a removal recorded: the devices an application message
/// must wait for the commit of a removal of.
async fn pending_removal_devices(
    conn: &mut sqlx::PgConnection,
    conversation: i64,
) -> Result<Vec<i64>, ApiError> {
    sqlx::query_scalar(
        "SELECT device_id FROM ( \
            SELECT r.device_id FROM pending_removals r WHERE r.conversation_id = $1 \
            UNION \
            SELECT cd.device_id FROM conversation_devices cd JOIN devices d ON d.id = cd.device_id \
            WHERE cd.conversation_id = $1 AND d.revoked_at IS NOT NULL) x \
         ORDER BY device_id",
    )
    .bind(conversation)
    .fetch_all(conn)
    .await
    .map_err(db("reading pending removals"))
}

/// `POST /conversations/{id}/messages`, after `prepare` and the rate rule.
pub(crate) async fn send(
    chat: &Chat,
    caller: Id,
    conversation: Id,
    p: Prepared,
) -> Result<Sent, ApiError> {
    let (me, cid, device) = (caller.as_i64(), conversation.as_i64(), p.device.as_i64());
    chat.inner
        .devices
        .owned_active(caller, p.device)
        .await
        .map_err(|_| missing())?;
    // The users of the devices a commit adds are locked with the sender, in one ascending list.
    let mut touched = vec![me];
    if !p.adds.is_empty() {
        let owners: Vec<i64> =
            sqlx::query_scalar("SELECT DISTINCT user_id FROM devices WHERE id = ANY($1)")
                .bind(&p.adds)
                .fetch_all(&chat.inner.pool)
                .await
                .map_err(db("reading devices"))?;
        touched.extend(owners);
        touched.sort_unstable();
        touched.dedup();
    }
    let welcome_ids: Vec<i64> = p
        .adds
        .iter()
        .map(|_| {
            chat.inner
                .ids
                .next_id()
                .map(|i| i.as_i64())
                .map_err(ApiError::from)
        })
        .collect::<Result<_, _>>()?;
    let s = chat.inner.settings;
    let (sent, pushes) = in_tx(chat, async |tx| {
        let locked = lock_users(tx, &touched).await?;
        if !locked.iter().any(|u| u.id == me && u.active) {
            return Err(missing());
        }
        let row: Option<(Vec<u8>, i64, i64, bool)> = sqlx::query_as(
            "SELECT group_id, epoch, next_seq, is_direct FROM conversations WHERE id = $1 FOR UPDATE",
        )
        .bind(cid)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db("locking a conversation"))?;
        let Some((group_id, epoch, next_seq, is_direct)) = row else {
            return Err(missing());
        };
        let members: Vec<(i64, i16)> = sqlx::query_as(
            "SELECT user_id, state FROM conversation_members WHERE conversation_id = $1 \
             ORDER BY user_id",
        )
        .bind(cid)
        .fetch_all(&mut *tx)
        .await
        .map_err(db("reading members"))?;
        let mine = members.iter().find(|m| m.0 == me).map(|m| m.1);
        if !mine.is_some_and(|s| s == crate::REQUESTED || s == ACCEPTED) {
            return Err(missing());
        }
        let leaf: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM conversation_devices \
             WHERE conversation_id = $1 AND device_id = $2 AND NOT stale)",
        )
        .bind(cid)
        .bind(device)
        .fetch_one(&mut *tx)
        .await
        .map_err(db("reading the roster"))?;
        if !leaf || !device_is_live(tx, me, device).await? {
            return Err(missing());
        }
        if is_direct && blocked_direct(tx, cid, me).await? {
            return Err(missing());
        }
        // A message accepted before is answered with its first result, whatever the group is
        // doing now: the retry of an ambiguous send must never turn into an epoch conflict.
        let earlier: Option<(i64, i64)> = sqlx::query_as(
            "SELECT seq, epoch FROM chat_messages \
             WHERE conversation_id = $1 AND sender_device_id = $2 AND client_msg_id = $3",
        )
        .bind(cid)
        .bind(device)
        .bind(&p.client_msg_id[..])
        .fetch_optional(&mut *tx)
        .await
        .map_err(db("reading an earlier message"))?;
        if let Some((seq, epoch)) = earlier {
            return Ok((Sent { seq, epoch, created: false }, None));
        }
        if p.header.group_id != group_id {
            return Err(invalid("the message is for another group"));
        }
        let message_epoch = i64::try_from(p.header.epoch).map_err(|_| epoch_conflict(epoch))?;
        let content = p.header.content_type;
        match content {
            ContentType::Commit | ContentType::Proposal => {
                // Only an accepted member's live leaf commits: a commit the others cannot
                // process wedges the group (DESIGN 4.10.4), and a requested member has not
                // agreed to be in it.
                if content == ContentType::Commit && mine != Some(ACCEPTED) {
                    return Err(ApiError::new(
                        ErrorCode::Forbidden,
                        "accept the conversation before committing to it",
                    ));
                }
                if message_epoch != epoch {
                    return Err(epoch_conflict(epoch));
                }
            }
            ContentType::Application => {
                if message_epoch > epoch || message_epoch < epoch - 2 {
                    return Err(epoch_conflict(epoch));
                }
                let waiting = pending_removal_devices(tx, cid).await?;
                if !waiting.is_empty() {
                    return Err(ApiError::new(
                        ErrorCode::RemovalPending,
                        "devices must be removed from the group first",
                    )
                    .with_extra(serde_json::json!({
                        "pending_removals": waiting.iter().map(|d| Id::from_i64(*d)).collect::<Vec<_>>()
                    })));
                }
            }
        }
        let seq = next_seq;
        let new_epoch = if content == ContentType::Commit { epoch + 1 } else { epoch };
        if content == ContentType::Commit {
            apply_commit(tx, cid, device, seq, &p).await?;
        }
        let declared = (content == ContentType::Commit).then(|| {
            serde_json::json!({
                "adds": p.adds.iter().map(|d| Id::from_i64(*d)).collect::<Vec<_>>(),
                "removes": p.removes.iter().map(|d| Id::from_i64(*d)).collect::<Vec<_>>(),
            })
        });
        let created_at: sn_core::Timestamp = sqlx::query_scalar(
            "INSERT INTO chat_messages (conversation_id, seq, sender_device_id, client_msg_id, \
                content_type, epoch, body, declared) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8::text::jsonb) RETURNING created_at",
        )
        .bind(cid)
        .bind(seq)
        .bind(device)
        .bind(&p.client_msg_id[..])
        .bind(content_code(content))
        .bind(message_epoch)
        .bind(&p.mls)
        .bind(declared.as_ref().map(ToString::to_string))
        .fetch_one(&mut *tx)
        .await
        .map_err(db("storing a message"))?;
        sqlx::query("UPDATE conversations SET next_seq = next_seq + 1, epoch = $2 WHERE id = $1")
            .bind(cid)
            .bind(new_epoch)
            .execute(&mut *tx)
            .await
            .map_err(db("advancing the conversation"))?;
        if let (Some(welcome), false) = (&p.welcome, p.adds.is_empty()) {
            store_welcomes(tx, cid, &group_id, new_epoch, seq, &p.adds, &welcome_ids, welcome).await?;
        }
        let recipients: Vec<i64> = sqlx::query_scalar(DELIVERABLE)
            .bind(cid)
            .bind(seq)
            .bind(device)
            .fetch_all(&mut *tx)
            .await
            .map_err(db("reading recipients"))?;
        let envelope = Envelope {
            conversation_id: conversation,
            seq,
            sender_device_id: p.device,
            content_type: content_name(content_code(content)).to_owned(),
            epoch: message_epoch,
            mls_message: p.mls_b64.clone(),
            declared,
            created_at: rfc3339(created_at),
        };
        let welcomes = p.adds.iter().copied().zip(welcome_ids.iter().copied()).collect();
        let pushes = Pushes {
            envelope,
            recipients,
            welcomes,
            welcome_b64: p.welcome.as_deref().map(|w| STANDARD.encode(w)),
            sender: device,
        };
        Ok((Sent { seq, epoch: message_epoch, created: true }, Some(pushes)))
    })
    .await?;
    if let Some(pushes) = pushes {
        push(chat, conversation, sent.seq, pushes, s.ws_push_max_bytes);
    }
    Ok(sent)
}

/// The effects of an accepted commit on the leaves, under the conversation lock: checks the
/// declaration against what the server holds, then adds, re-adds and removes (step 6 of 4.10.4).
async fn apply_commit(
    tx: &mut sqlx::PgConnection,
    cid: i64,
    sender: i64,
    seq: i64,
    p: &Prepared,
) -> Result<(), ApiError> {
    if p.adds.is_empty() && p.removes.is_empty() {
        return Ok(());
    }
    let adds: HashSet<i64> = p.adds.iter().copied().collect();
    let removes: HashSet<i64> = p.removes.iter().copied().collect();
    let readd: Vec<i64> = p
        .adds
        .iter()
        .copied()
        .filter(|d| removes.contains(d))
        .collect();
    let plain_adds: Vec<i64> = p
        .adds
        .iter()
        .copied()
        .filter(|d| !removes.contains(d))
        .collect();
    let plain_removes: Vec<i64> = p
        .removes
        .iter()
        .copied()
        .filter(|d| !adds.contains(d))
        .collect();
    if removes.contains(&sender) {
        return Err(invalid("a commit does not remove the device that sends it"));
    }
    let both: Vec<i64> = adds.union(&removes).copied().collect();
    let rows: Vec<i64> = sqlx::query_scalar(
        "SELECT device_id FROM conversation_devices WHERE conversation_id = $1 \
         AND device_id = ANY($2)",
    )
    .bind(cid)
    .bind(&both)
    .fetch_all(&mut *tx)
    .await
    .map_err(db("reading the roster"))?;
    let leaves: HashSet<i64> = rows.into_iter().collect();
    // A pending removal is the server's record of a leaf the MLS tree still holds, also when the
    // device row, and the leaf row with it, was deleted by a purge or `devices.gc`.
    let recorded: Vec<i64> = sqlx::query_scalar(
        "SELECT device_id FROM pending_removals WHERE conversation_id = $1 \
         AND device_id = ANY($2)",
    )
    .bind(cid)
    .bind(&both)
    .fetch_all(&mut *tx)
    .await
    .map_err(db("reading pending removals"))?;
    let in_tree: HashSet<i64> = leaves.iter().copied().chain(recorded).collect();
    if plain_adds.iter().any(|d| leaves.contains(d)) {
        return Err(invalid("a declared add is a leaf of the group already"));
    }
    if readd
        .iter()
        .chain(&plain_removes)
        .any(|d| !in_tree.contains(d))
    {
        return Err(invalid("a declared remove is not a leaf of the group"));
    }
    if !plain_removes.is_empty() {
        // A remove is accepted for a leaf the server was asked to remove (a removal is recorded)
        // or that is revoked, whose removal may not be recorded yet.
        let backed: Vec<i64> = sqlx::query_scalar(
            "SELECT device_id FROM pending_removals WHERE conversation_id = $1 \
               AND device_id = ANY($2) \
             UNION SELECT id FROM devices WHERE id = ANY($2) AND revoked_at IS NOT NULL",
        )
        .bind(cid)
        .bind(&plain_removes)
        .fetch_all(&mut *tx)
        .await
        .map_err(db("reading pending removals"))?;
        let backed: HashSet<i64> = backed.into_iter().collect();
        if plain_removes.iter().any(|d| !backed.contains(d)) {
            return Err(invalid("a declared remove has no removal recorded"));
        }
    }
    if !adds.is_empty() {
        // One rule for every add (ADR-55): the add is a pending add of this conversation held by
        // the sender's device, and the claim has not run out.
        let held: Vec<(i64, bool)> = sqlx::query_as(
            "SELECT device_id, readd FROM pending_device_adds \
             WHERE conversation_id = $1 AND device_id = ANY($2) AND claimed_by = $3 \
               AND claimed_until > now() ORDER BY device_id FOR UPDATE",
        )
        .bind(cid)
        .bind(&p.adds)
        .bind(sender)
        .fetch_all(&mut *tx)
        .await
        .map_err(db("reading pending adds"))?;
        let held_ok =
            held.len() == p.adds.len() && held.iter().all(|(d, again)| *again == readd.contains(d));
        if !held_ok {
            return Err(conflict("a declared add is not held by this device"));
        }
        let live: Vec<i64> = sqlx::query_scalar(
            "SELECT d.id FROM devices d \
             JOIN identities i ON i.user_id = d.user_id AND i.seq = d.identity_seq \
             JOIN conversation_members m ON m.conversation_id = $1 AND m.user_id = d.user_id \
                AND m.state IN (0, 1) \
             WHERE d.id = ANY($2) AND d.revoked_at IS NULL AND d.certified_at IS NOT NULL \
               AND d.expires_at_ms >= $3",
        )
        .bind(cid)
        .bind(&p.adds)
        .bind(crate::pending::now_ms())
        .fetch_all(&mut *tx)
        .await
        .map_err(db("reading devices"))?;
        if live.len() != p.adds.len() {
            return Err(conflict("a declared add is not a device that can join now"));
        }
    }
    if !p.removes.is_empty() {
        sqlx::query(
            "DELETE FROM conversation_devices WHERE conversation_id = $1 AND device_id = ANY($2)",
        )
        .bind(cid)
        .bind(&plain_removes)
        .execute(&mut *tx)
        .await
        .map_err(db("removing leaves"))?;
        sqlx::query(
            "DELETE FROM pending_removals WHERE conversation_id = $1 AND device_id = ANY($2)",
        )
        .bind(cid)
        .bind(&p.removes)
        .execute(&mut *tx)
        .await
        .map_err(db("clearing removals"))?;
        sqlx::query(
            "UPDATE pending_device_adds SET claimed_by = NULL, claimed_until = NULL \
             WHERE conversation_id = $1 AND claimed_by = ANY($2)",
        )
        .bind(cid)
        .bind(&plain_removes)
        .execute(&mut *tx)
        .await
        .map_err(db("releasing claims"))?;
    }
    if !readd.is_empty() {
        // A re-added leaf starts at the commit: what came before it is counted as read.
        sqlx::query(
            "UPDATE conversation_devices SET stale = false, added_at_seq = $3 + 1, acked_seq = $3 \
             WHERE conversation_id = $1 AND device_id = ANY($2)",
        )
        .bind(cid)
        .bind(&readd)
        .bind(seq)
        .execute(&mut *tx)
        .await
        .map_err(db("re-adding leaves"))?;
    }
    if !plain_adds.is_empty() {
        sqlx::query(
            "INSERT INTO conversation_devices (conversation_id, device_id, added_at_seq) \
             SELECT $1, d, $3 + 1 FROM unnest($2::bigint[]) AS d",
        )
        .bind(cid)
        .bind(&plain_adds)
        .bind(seq)
        .execute(&mut *tx)
        .await
        .map_err(db("adding leaves"))?;
    }
    if !adds.is_empty() {
        sqlx::query(
            "DELETE FROM pending_device_adds WHERE conversation_id = $1 AND device_id = ANY($2)",
        )
        .bind(cid)
        .bind(&p.adds)
        .execute(&mut *tx)
        .await
        .map_err(db("spending pending adds"))?;
    }
    Ok(())
}

/// One welcome row per added device, with what the server knows at this commit: the group, the
/// epoch after it, every leaf and the devices this commit added. The Welcome bytes are sent to
/// the database once.
#[allow(clippy::too_many_arguments, reason = "one row's columns")]
async fn store_welcomes(
    tx: &mut sqlx::PgConnection,
    cid: i64,
    group_id: &[u8],
    epoch: i64,
    seq: i64,
    adds: &[i64],
    ids: &[i64],
    welcome: &[u8],
) -> Result<(), ApiError> {
    // Device ids only, as decimal strings in ascending order: no user id sits in a row that
    // outlives a purge. The roster is every leaf the MLS tree holds, which is the leaf rows and
    // the devices a pending removal records after their row was deleted with the device.
    let roster: String = sqlx::query_scalar(
        "SELECT coalesce(jsonb_agg(r.device_id::text ORDER BY r.device_id), '[]'::jsonb)::text \
         FROM (SELECT device_id FROM conversation_devices WHERE conversation_id = $1 \
               UNION SELECT device_id FROM pending_removals WHERE conversation_id = $1) r",
    )
    .bind(cid)
    .fetch_one(&mut *tx)
    .await
    .map_err(db("reading the roster"))?;
    let added = serde_json::to_string(&adds.iter().map(i64::to_string).collect::<Vec<_>>())
        .map_err(|_| invalid("the added devices cannot be recorded"))?;
    sqlx::query(
        "INSERT INTO chat_welcomes (id, device_id, conversation_id, commit_seq, body, group_id, \
            epoch, roster, added) \
         SELECT u.id, u.device, $3, $4, $5, $6, $7, $8::text::jsonb, $9::text::jsonb \
         FROM unnest($1::bigint[], $2::bigint[]) AS u(id, device)",
    )
    .bind(ids)
    .bind(adds)
    .bind(cid)
    .bind(seq)
    .bind(welcome)
    .bind(group_id)
    .bind(epoch)
    .bind(roster)
    .bind(added)
    .execute(&mut *tx)
    .await
    .map_err(db("storing welcomes"))?;
    Ok(())
}

/// The frame that carries an envelope to a device: the envelope, or a `fetch` frame when its
/// JSON is over `max_bytes` (DESIGN 4.5.1).
pub fn push_frame(envelope: Envelope, max_bytes: usize) -> ServerFrame {
    let size = serde_json::to_vec(&envelope).map_or(usize::MAX, |v| v.len());
    if size > max_bytes {
        ServerFrame::Fetch {
            conversation_id: envelope.conversation_id,
            seq: envelope.seq,
        }
    } else {
        ServerFrame::Msg { envelope }
    }
}

/// Tells the online devices after the commit: a hint, since each can read the rows over REST.
fn push(chat: &Chat, conversation: Id, seq: i64, pushes: Pushes, limit: usize) {
    let hub = &chat.inner.hub;
    let frame = push_frame(pushes.envelope, limit);
    for device in &pushes.recipients {
        hub.send_to_device(Id::from_i64(*device), frame.clone());
    }
    let Some(welcome) = pushes.welcome_b64 else {
        return;
    };
    for (device, id) in pushes.welcomes {
        let device = Id::from_i64(device);
        if welcome.len() > limit {
            // A Welcome is not pushed whole past the limit of an envelope; the device reads it
            // over REST when it learns it was added.
            hub.send_to_device(device, ServerFrame::Resync);
            continue;
        }
        hub.send_to_device(
            device,
            ServerFrame::Welcome {
                welcome: WelcomeView {
                    id: Id::from_i64(id),
                    conversation_id: conversation,
                    commit_seq: seq,
                    welcome: welcome.clone(),
                },
            },
        );
    }
    let _ = pushes.sender;
}

// Reading.

#[derive(Debug)]
pub(crate) struct Window {
    pub items: Vec<Envelope>,
    pub last_seq: i64,
    pub gap: Option<(i64, i64)>,
}

/// The leaf of `device` the caller may read and acknowledge for: its first seq and last ack,
/// None when the conversation, the membership or the leaf is not there for them.
pub(crate) async fn reader_leaf(
    conn: &mut sqlx::PgConnection,
    cid: i64,
    me: i64,
    device: i64,
) -> Result<Option<(i64, i64)>, ApiError> {
    sqlx::query_as(
        "SELECT cd.added_at_seq, cd.acked_seq FROM conversation_devices cd \
         JOIN conversation_members m ON m.conversation_id = cd.conversation_id \
            AND m.user_id = $2 AND m.state IN (0, 1) \
         JOIN devices d ON d.id = cd.device_id AND d.user_id = $2 AND d.revoked_at IS NULL \
         WHERE cd.conversation_id = $1 AND cd.device_id = $3 AND NOT cd.stale",
    )
    .bind(cid)
    .bind(me)
    .bind(device)
    .fetch_optional(conn)
    .await
    .map_err(db("reading a leaf"))
}

/// `GET /conversations/{id}/messages`: the messages after `after_seq` that `device` may read, in
/// order, and the range that retention took from it, if any.
pub(crate) async fn fetch(
    chat: &Chat,
    caller: Id,
    conversation: Id,
    device: Id,
    after_seq: i64,
    limit: i64,
) -> Result<Window, ApiError> {
    let (me, cid) = (caller.as_i64(), conversation.as_i64());
    chat.inner
        .devices
        .owned_active(caller, device)
        .await
        .map_err(|_| missing())?;
    // One snapshot for the leaf, the block check, the last seq and the rows: a message that
    // commits while the fetch runs is in all of them or in none.
    let mut tx = chat
        .inner
        .pool
        .begin()
        .await
        .map_err(db("starting a transaction"))?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *tx)
        .await
        .map_err(db("starting a snapshot"))?;
    let conn = &mut *tx;
    let Some((added_at, _)) = reader_leaf(conn, cid, me, device.as_i64()).await? else {
        return Err(missing());
    };
    if blocked_direct(conn, cid, me).await? {
        return Err(missing());
    }
    let next_seq: i64 = sqlx::query_scalar("SELECT next_seq FROM conversations WHERE id = $1")
        .bind(cid)
        .fetch_one(&mut *conn)
        .await
        .map_err(db("reading a conversation"))?;
    let last_seq = next_seq - 1;
    let from = after_seq.max(0).saturating_add(1).max(added_at);
    type Row = (
        i64,
        i64,
        i16,
        i64,
        Vec<u8>,
        Option<String>,
        sn_core::Timestamp,
    );
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT seq, sender_device_id, content_type, epoch, body, declared::text, created_at \
         FROM chat_messages WHERE conversation_id = $1 AND seq >= $2 ORDER BY seq LIMIT $3",
    )
    .bind(cid)
    .bind(from)
    .bind(limit)
    .fetch_all(&mut *conn)
    .await
    .map_err(db("reading messages"))?;
    let first = rows.first().map_or(last_seq + 1, |r| r.0);
    let gap = (first > from).then(|| (from, first - 1));
    let items = rows
        .into_iter()
        .map(
            |(seq, sender, content, epoch, body, declared, at)| Envelope {
                conversation_id: conversation,
                seq,
                sender_device_id: Id::from_i64(sender),
                content_type: content_name(content).to_owned(),
                epoch,
                mls_message: STANDARD.encode(body),
                declared: declared.and_then(|d| serde_json::from_str(&d).ok()),
                created_at: rfc3339(at),
            },
        )
        .collect();
    Ok(Window {
        items,
        last_seq,
        gap,
    })
}

/// `POST /conversations/{id}/ack`, and the `ack` frame of the socket: raises the leaf's ack
/// point, never lowers it. It takes the user's row `FOR KEY SHARE` and the conversation row `FOR
/// SHARE`, so the acks of many devices do not queue behind each other and only a send waits.
pub(crate) async fn ack(
    chat: &Chat,
    caller: Id,
    conversation: Id,
    device: Id,
    seq: i64,
) -> Result<(), ApiError> {
    let (me, cid) = (caller.as_i64(), conversation.as_i64());
    chat.inner
        .devices
        .owned_active(caller, device)
        .await
        .map_err(|_| missing())?;
    in_tx(chat, async |tx| {
        let locked = lock_users(tx, &[me]).await?;
        if !locked.iter().any(|u| u.id == me && u.active) {
            return Err(missing());
        }
        let next_seq: Option<i64> =
            sqlx::query_scalar("SELECT next_seq FROM conversations WHERE id = $1 FOR SHARE")
                .bind(cid)
                .fetch_optional(&mut *tx)
                .await
                .map_err(db("locking a conversation"))?;
        let Some(next_seq) = next_seq else {
            return Err(missing());
        };
        if reader_leaf(tx, cid, me, device.as_i64()).await?.is_none()
            || blocked_direct(tx, cid, me).await?
        {
            return Err(missing());
        }
        if seq < 0 || seq >= next_seq {
            return Err(invalid("seq is beyond the last message"));
        }
        sqlx::query(
            "UPDATE conversation_devices SET acked_seq = greatest(acked_seq, $3) \
             WHERE conversation_id = $1 AND device_id = $2",
        )
        .bind(cid)
        .bind(device.as_i64())
        .bind(seq)
        .execute(&mut *tx)
        .await
        .map_err(db("acknowledging"))?;
        Ok(())
    })
    .await
}

impl Chat {
    /// For message reports: the stored envelope at (conversation, seq) if still retained, as
    /// (sender device, epoch, body).
    pub async fn envelope(
        &self,
        conversation_id: Id,
        seq: i64,
    ) -> Result<Option<(Id, i64, Vec<u8>)>, sqlx::Error> {
        let row: Option<(i64, i64, Vec<u8>)> = sqlx::query_as(
            "SELECT sender_device_id, epoch, body FROM chat_messages \
             WHERE conversation_id = $1 AND seq = $2",
        )
        .bind(conversation_id.as_i64())
        .bind(seq)
        .fetch_optional(&self.inner.pool)
        .await?;
        Ok(row.map(|(device, epoch, body)| (Id::from_i64(device), epoch, body)))
    }
}
