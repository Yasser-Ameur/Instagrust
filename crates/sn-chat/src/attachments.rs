//! Chat attachments (DESIGN 4.10.9): an encrypted file is uploaded through the media routes with
//! the purpose `chat_attachment`, then registered here. Chat keeps the registration for the
//! message retention and gives the blob back with `chat.gc`.

use sn_core::{ApiError, Id};
use sn_media::UploadPurpose;
use sn_store::BlobName;

use crate::messaging::{in_tx, missing};
use crate::pending::lock_users;
use crate::{Chat, db};

/// `POST /attachments`: the caller's own completed `chat_attachment` upload named `blob` is
/// registered. Anything else, a name that is not one, another user's upload, another purpose, an
/// upload registered before, is a 404 with one body. A blob the caller registered already (the
/// same bytes uploaded twice) is held once: the second registration is given back at once.
pub(crate) async fn register(chat: &Chat, caller: Id, blob: &str) -> Result<(), ApiError> {
    let name = BlobName::parse(blob).ok_or_else(missing)?;
    let me = caller.as_i64();
    in_tx(chat, async |tx| {
        let locked = lock_users(tx, &[me]).await?;
        if !locked.iter().any(|u| u.id == me && u.active) {
            return Err(missing());
        }
        let size = chat
            .inner
            .media
            .claim_ciphertext(tx, caller, name, UploadPurpose::ChatAttachment)
            .await
            .map_err(|_| missing())?;
        let inserted = sqlx::query(
            "INSERT INTO attachment_blobs (blob_key, uploader_id, byte_size) VALUES ($1, $2, $3) \
             ON CONFLICT (blob_key) DO NOTHING",
        )
        .bind(name.key.0.to_vec())
        .bind(me)
        .bind(i64::try_from(size).unwrap_or(i64::MAX))
        .execute(&mut *tx)
        .await
        .map_err(db("registering an attachment"))?
        .rows_affected();
        if inserted == 0 {
            // Held already, by this user or another: this registration is not needed.
            chat.inner
                .media
                .release_blob(tx, caller, name)
                .await
                .map_err(|_| missing())?;
        }
        Ok(())
    })
    .await
}
