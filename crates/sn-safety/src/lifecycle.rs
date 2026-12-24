//! The statements of reasons a user reads, and a user's purge and export of this crate's rows
//! (DESIGN 6.2 step 6, PRD R48).

use serde_json::{Map, Value, json};
use sn_core::{ApiError, Id, Timestamp};

use crate::Safety;
use crate::intake::{Category, rfc3339};

/// The keys of `StatementView` (DESIGN 4.4.2). A statement is answered with these alone, so a
/// field stored beside them, a reporter's above all, never reaches the affected user.
const STATEMENT_KEYS: [&str; 11] = [
    "id",
    "action",
    "target_type",
    "target_id",
    "ground",
    "reference",
    "facts",
    "automated",
    "redress",
    "duration",
    "created_at",
];

/// The user's statements below id $2 (all when NULL), newest first, through `statements_user`.
/// The LIMIT is appended as an integer literal.
fn statements_sql(limit: i64) -> String {
    format!(
        "SELECT id, body FROM statements_of_reasons WHERE user_id = $1 \
         AND ($2::BIGINT IS NULL OR id < $2) ORDER BY id DESC LIMIT {limit}"
    )
}

const STATEMENT_SQL: &str = "SELECT body FROM statements_of_reasons WHERE id = $1 AND user_id = $2";

const LOCK_USER_SQL: &str = "SELECT 1 FROM users WHERE id = $1 FOR UPDATE";
/// The user's reports, locked in id order, the order `reports.prune` takes them in too, so the
/// two never wait on each other in a cycle.
const LOCK_REPORTS_SQL: &str =
    "SELECT id FROM reports WHERE reporter_id = $1 ORDER BY id FOR UPDATE";
const PURGE_SQL: &str = "UPDATE reports SET reporter_id = NULL WHERE id = ANY($1)";
/// The job of a decision is keyed by the action's id, so the rows are found through the unique
/// index on (kind, dedup_key), whatever the state of the job.
const SCRUB_DECIDED_SQL: &str = "UPDATE jobs SET payload = jsonb_set(jsonb_set(payload, \
       '{suspended}', 'null'::jsonb), '{post_gone}', 'null'::jsonb) \
     WHERE id = ANY(ARRAY(SELECT id FROM jobs WHERE kind = 'moderation.decided' \
       AND dedup_key IN (SELECT id::text FROM moderation_actions WHERE target_owner_id = $1) \
       AND (payload->>'suspended' = $1::text OR payload #>> '{post_gone,author_id}' = $1::text) \
       ORDER BY id FOR UPDATE))";

const EXPORT_SNAPSHOT_SQL: &str = "SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY";
/// The reports the user made, oldest first, through `reports_reporter`: what they sent and the
/// state it reached. The ciphertext copied from chat and the target's owner are not theirs.
const EXPORT_REPORTS_SQL: &str = "SELECT id, target_type, target_id, category, explanation, \
       conversation_id, message_seq, message_plaintext, state, created_at, decided_at \
     FROM reports WHERE reporter_id = $1 ORDER BY id";
const EXPORT_STATEMENTS_SQL: &str =
    "SELECT body FROM statements_of_reasons WHERE user_id = $1 ORDER BY id";

type ExportRow = (
    i64,
    i16,
    Option<i64>,
    i16,
    String,
    Option<i64>,
    Option<i64>,
    Option<String>,
    i16,
    Timestamp,
    Option<Timestamp>,
);

/// The `StatementView` keys of a stored body.
pub(crate) fn statement_view(body: Value) -> Value {
    let Value::Object(mut stored) = body else {
        return Value::Object(Map::new());
    };
    let mut out = Map::new();
    for key in STATEMENT_KEYS {
        if let Some(v) = stored.remove(key) {
            out.insert(key.to_owned(), v);
        }
    }
    Value::Object(out)
}

fn target_name(v: i16) -> &'static str {
    match v {
        1 => "post",
        2 => "comment",
        3 => "user",
        4 => "message",
        5 => "note",
        6 => "instant",
        _ => "unknown",
    }
}

fn report_state(v: i16) -> &'static str {
    match v {
        1 => "actioned",
        2 => "dismissed",
        _ => "open",
    }
}

impl Safety {
    /// One page of the user's statements, newest first, and whether more follow.
    pub(crate) async fn statements(
        &self,
        user: Id,
        before: Option<Id>,
        limit: u32,
    ) -> Result<(Vec<Value>, Option<Id>), ApiError> {
        let rows: Vec<(i64, Value)> =
            sqlx::query_as(sqlx::AssertSqlSafe(statements_sql(i64::from(limit) + 1)))
                .bind(user.as_i64())
                .bind(before.map(Id::as_i64))
                .fetch_all(self.pool())
                .await
                .map_err(|e| sn_db::map_err("listing statements", e))?;
        let limit = usize::try_from(limit).unwrap_or(usize::MAX);
        let more = rows.len() > limit;
        let rows: Vec<(i64, Value)> = rows.into_iter().take(limit).collect();
        let next = more
            .then(|| rows.last().map(|(id, _)| Id::from_i64(*id)))
            .flatten();
        Ok((
            rows.into_iter().map(|(_, b)| statement_view(b)).collect(),
            next,
        ))
    }

    /// The user's statement `id`; None for a missing one and for anyone else's.
    pub(crate) async fn statement(&self, user: Id, id: Id) -> Result<Option<Value>, ApiError> {
        let body: Option<Value> = sqlx::query_scalar(STATEMENT_SQL)
            .bind(id.as_i64())
            .bind(user.as_i64())
            .fetch_optional(self.pool())
            .await
            .map_err(|e| sn_db::map_err("reading a statement", e))?;
        Ok(body.map(statement_view))
    }

    /// DESIGN 6.2 step 6: the reports the user made lose their reporter, and keep their content
    /// (the plaintext of a message report included), which moderation and the law still need.
    /// One transaction: the user's `users` row `FOR UPDATE` first and no other `users` row, then
    /// the reports, locked in id order. An unknown or already purged user is Ok and writes nothing, so a retry is
    /// safe. Statements and reports about the user keep the numeric id for their retention
    /// (DESIGN 6.2 retained columns). The `moderation.decided` jobs of the decisions against the
    /// user lose the id they carry (`suspended`, `post_gone`): a purged user has no sessions to
    /// close and no post left to announce, so nothing the job does is lost.
    pub async fn purge_user(&self, user_id: Id) -> Result<(), sqlx::Error> {
        let mut tx = self.pool().begin().await?;
        sn_db::purge::lock_purges(&mut tx).await?;
        let found: Option<i32> = sqlx::query_scalar(LOCK_USER_SQL)
            .bind(user_id.as_i64())
            .fetch_optional(&mut *tx)
            .await?;
        if found.is_some() {
            let ids: Vec<i64> = sqlx::query_scalar(LOCK_REPORTS_SQL)
                .bind(user_id.as_i64())
                .fetch_all(&mut *tx)
                .await?;
            sqlx::query(PURGE_SQL).bind(&ids).execute(&mut *tx).await?;
            sqlx::query(SCRUB_DECIDED_SQL)
                .bind(user_id.as_i64())
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await
    }

    /// The reports the user made and the statements they received, in one read only snapshot:
    /// `{"reports":[{"id","target_type","target_id","category","explanation","conversation_id",
    /// "message_seq","message_plaintext","state","created_at","decided_at"}],"statements":[StatementView]}`.
    pub async fn export_user(&self, user_id: Id) -> Result<Value, sqlx::Error> {
        let mut tx = self.pool().begin().await?;
        sqlx::query(EXPORT_SNAPSHOT_SQL).execute(&mut *tx).await?;
        let reports: Vec<ExportRow> = sqlx::query_as(EXPORT_REPORTS_SQL)
            .bind(user_id.as_i64())
            .fetch_all(&mut *tx)
            .await?;
        let statements: Vec<Value> = sqlx::query_scalar(EXPORT_STATEMENTS_SQL)
            .bind(user_id.as_i64())
            .fetch_all(&mut *tx)
            .await?;
        tx.commit().await?;
        let reports: Vec<Value> = reports
            .into_iter()
            .map(
                |(
                    id,
                    target_type,
                    target_id,
                    category,
                    explanation,
                    conversation,
                    seq,
                    plaintext,
                    state,
                    created,
                    decided,
                )| {
                    json!({
                        "id": Id::from_i64(id),
                        "target_type": target_name(target_type),
                        "target_id": target_id.map(Id::from_i64),
                        "category": Category::from_i16(category).map(Category::name),
                        "explanation": explanation,
                        "conversation_id": conversation.map(Id::from_i64),
                        "message_seq": seq,
                        "message_plaintext": plaintext,
                        "state": report_state(state),
                        "created_at": rfc3339(created),
                        "decided_at": decided.map(rfc3339),
                    })
                },
            )
            .collect();
        Ok(json!({
            "reports": reports,
            "statements": statements.into_iter().map(statement_view).collect::<Vec<_>>(),
        }))
    }
}

#[cfg(test)]
mod tests {
    use sn_social::TargetType;

    use super::target_name;

    /// The export names a report's target by the number the table stores; a number with no name
    /// of its own would read "unknown".
    #[test]
    fn every_target_type_has_its_name_in_the_export() {
        for (t, name) in [
            (TargetType::Post, "post"),
            (TargetType::Comment, "comment"),
            (TargetType::User, "user"),
            (TargetType::Message, "message"),
            (TargetType::Note, "note"),
            (TargetType::Instant, "instant"),
        ] {
            assert_eq!(target_name(t as i16), name);
        }
    }
}
