//! The passkey routes of DESIGN 4.4.3: sign up and sign in with a passkey, the passkey step up,
//! and adding, listing and removing passkeys.
//!
//! Every ceremony has a start, which answers the WebAuthn options and keeps the ceremony's state
//! (a visitor's sign up or sign in sealed in the token the client holds, a signed in user's step
//! up or passkey add in the challenge cache), and a finish, which uses that state once and checks
//! the answer through webauthn-rs: the challenge, the origin (`auth.rp_origin` exactly, no other port or
//! subdomain), the relying party id and user verification, which every passkey ceremony
//! requires. A passkey is stored in its webauthn-rs serde form; its signature counter is
//! written back after each use, and a counter that did not grow (when either is above zero) is
//! refused as a possible clone. The user handle of every passkey is the user id, so a
//! discoverable sign in names the user and the server checks that the credential is theirs.

use std::time::Instant;

use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::{Deserialize, Serialize};
use sn_core::{ApiError, ErrorCode, Id, Json, RateAction, RateKey, SignupMode, Timestamp};
use webauthn_rs::prelude::{
    CreationChallengeResponse, DiscoverableAuthentication, Passkey, PasskeyAuthentication,
    PasskeyRegistration, PublicKeyCredential, RegisterPublicKeyCredential, Uuid, WebauthnError,
};

use crate::challenges::Owner;
use crate::routes::{
    ClientAddr, Empty, Identity, NewCredential, NewUser, SignupFields, check_invite, check_signup,
    id_error, invalid, new_me, refused_in_text, rfc3339, signed_in, signed_up, username_taken,
};
use crate::sealed::Kind;
use crate::security::{Proof, audit_user, begin, finish, lock_user, session_ended};
use crate::session::{insert_session, new_token, user_agent};
use crate::{Accounts, CurrentUser, codes};

/// The longest passkey name, in characters (`passkeys.name`).
const NAME_MAX_CHARS: usize = 64;

/// The most passkeys one user holds (design choice): enough for a phone, a computer, a security
/// key and their replacements, few enough that a stolen session cannot fill the table.
const MAX_PASSKEYS: usize = 10;

/// 409 for a user at `MAX_PASSKEYS`, with `extra` `{"limit":"passkeys"}` like the count
/// limit of DESIGN 4.12 (50 unpublished posts).
fn too_many_passkeys() -> ApiError {
    ApiError::new(
        ErrorCode::Conflict,
        "an account holds at most 10 passkeys; remove one first",
    )
    .with_extra(serde_json::json!({ "limit": "passkeys" }))
}

/// The state of a signed in user's ceremony between its start and its finish, kept by the server.
pub(crate) enum Ceremony {
    StepUp(Box<StepUpCeremony>),
    Add(Box<AddCeremony>),
}

/// A passkey sign up, sealed in its token: the checked fields and the identity upload, written
/// by the finish, so the token is bound to the identity it was started with.
#[derive(Serialize, Deserialize)]
pub(crate) struct SignupCeremony {
    state: PasskeyRegistration,
    user_id: Id,
    username: String,
    terms_version: i32,
    identity_key: Vec<u8>,
    escrow: Vec<u8>,
    escrow_salt: Vec<u8>,
    invite_hash: Option<Vec<u8>>,
    /// `adult_from` as a Julian day number.
    adult_from: i32,
    minor: bool,
}

/// A passkey step up, bound to the session that started it.
pub(crate) struct StepUpCeremony {
    state: PasskeyAuthentication,
    user_id: Id,
    session_id: Id,
}

/// A passkey being added, bound to the session that started it and to the step up it passed.
pub(crate) struct AddCeremony {
    state: PasskeyRegistration,
    user_id: Id,
    session_id: Id,
    name: String,
    proof: Proof,
}

// Request bodies. None derives Debug.

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SignupPasskeyBody {
    username: String,
    birth_month: String,
    terms_version: i32,
    invite_code: Option<String>,
    identity: crate::routes::IdentityUpload,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RegistrationFinish {
    challenge_id: Id,
    credential: RegisterPublicKeyCredential,
}

/// The finish of a visitor ceremony: `challenge_id` is the sealed token its start gave.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct VisitorFinish<C> {
    challenge_id: String,
    credential: C,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct AssertionFinish {
    challenge_id: Id,
    credential: PublicKeyCredential,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct AddStart {
    name: String,
    password: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RemoveBody {
    password: Option<String>,
}

// Response shapes of DESIGN 4.4.2 and 4.4.3.

#[derive(Serialize)]
pub(crate) struct Started<O> {
    challenge_id: Id,
    options: O,
}

/// The start of a visitor ceremony: `challenge_id` is the sealed token.
#[derive(Serialize)]
pub(crate) struct VisitorStarted<O> {
    challenge_id: String,
    options: O,
}

#[derive(Serialize)]
pub(crate) struct PasskeyView {
    credential_id: String,
    name: String,
    created_at: Option<String>,
    last_used_at: Option<String>,
}

/// The WebAuthn user handle of a user: the 16 bytes of a UUID holding the user id.
fn user_handle(user_id: Id) -> Uuid {
    Uuid::from_u64_pair(0, user_id.as_i64().cast_unsigned())
}

/// A challenge that is unknown, already used, expired, of another kind or started by another
/// session: one answer for all of them.
pub(crate) fn no_challenge() -> ApiError {
    ApiError::new(
        ErrorCode::NotFound,
        "this passkey request has expired; start again",
    )
}

/// One answer for every assertion that does not sign the user in or step them up.
fn not_accepted() -> ApiError {
    ApiError::new(
        ErrorCode::InvalidCredentials,
        "the passkey was not accepted",
    )
}

/// An assertion that verified but lost a race to another use of the same passkey, which stored a
/// higher counter first: refused without a suspected clone, and the client starts again.
fn race_lost() -> ApiError {
    ApiError::new(
        ErrorCode::Conflict,
        "this passkey was used elsewhere at the same moment; start again",
    )
}

/// The refusal of a registration that failed verification.
const NOT_REGISTERED: &str = "the passkey could not be registered";

fn not_registered() -> ApiError {
    invalid(NOT_REGISTERED)
}

fn webauthn_failed(context: &str, e: &webauthn_rs::prelude::WebauthnError) -> ApiError {
    ApiError::internal(context, e)
}

/// The signature counter stored with a passkey (its serde form keeps it at `cred.counter`).
fn stored_counter(passkey_json: &serde_json::Value) -> u64 {
    passkey_json
        .get("cred")
        .and_then(|c| c.get("counter"))
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0)
}

/// Whether a presented counter fails to pass `stored`: at or below it, unless both are 0 (an
/// authenticator that keeps no counter always sends 0).
fn not_above(counter: u64, stored: u64) -> bool {
    (counter > 0 || stored > 0) && counter <= stored
}

/// The counter a sign in is checked against: the one stored when its token was issued. The row
/// knows its counter now and the one before its last use, with the times of its last two uses
/// (`last_used_at`, `prior_used_at`, microseconds on the database's clock). With no use since the
/// token was issued, that is the counter now; with one, the counter before it; with two or more
/// it is not known, and 0 lets every counter through to the race check, so such a finish is
/// never taken for a clone.
fn counter_at_start(
    issued_us: i64,
    now: u64,
    prior: Option<i64>,
    last_used_us: Option<i64>,
    prior_used_us: Option<i64>,
) -> u64 {
    let since = |used: Option<i64>| used.is_some_and(|used| used >= issued_us);
    if !since(last_used_us) {
        now
    } else if !since(prior_used_us) {
        prior.map_or(0, i64::cast_unsigned)
    } else {
        0
    }
}

/// A passkey row as a sign in reads it: the passkey, the sealer and sequence number of the last
/// token it accepted, the counter before its last use, the times of its last two uses, and the
/// database's now, times in microseconds since 1970.
type StoredPasskey = (
    String,
    Option<i64>,
    Option<i64>,
    Option<i64>,
    Option<i64>,
    Option<i64>,
    i64,
);

/// Whether the clock went back since the token was issued or the passkey was last used: one of
/// those times is after the database's now. The order of uses and issues, which the counter
/// check relies on, is then not known.
fn clock_went_back(
    db_now_us: i64,
    issued_us: i64,
    last_used_us: Option<i64>,
    prior_used_us: Option<i64>,
) -> bool {
    let after_now = |t: Option<i64>| t.is_some_and(|t| t > db_now_us);
    after_now(Some(issued_us)) || after_now(last_used_us) || after_now(prior_used_us)
}

fn to_json(passkey: &Passkey) -> Result<String, ApiError> {
    serde_json::to_string(passkey).map_err(|e| ApiError::internal("storing a passkey", &e))
}

fn from_json(text: &str) -> Result<Passkey, ApiError> {
    serde_json::from_str(text).map_err(|e| ApiError::internal("reading a stored passkey", &e))
}

impl Accounts {
    /// The challenge cache's entry `id`.
    fn take_ceremony(&self, id: Id) -> Option<Ceremony> {
        self.inner.challenges.take(id, Instant::now())
    }

    fn keep_ceremony(&self, user: &CurrentUser, ceremony: Ceremony) -> Result<Id, ApiError> {
        let owner = Owner {
            user: user.user_id,
            session: user.session_id,
        };
        self.inner
            .challenges
            .insert(owner, ceremony, Instant::now())
    }

    /// The user's passkeys as stored, oldest first.
    async fn passkeys_of(&self, user_id: Id) -> Result<Vec<Passkey>, ApiError> {
        let rows: Vec<String> = sqlx::query_scalar(
            "SELECT passkey::text FROM passkeys WHERE user_id = $1 ORDER BY created_at, credential_id",
        )
        .bind(user_id.as_i64())
        .fetch_all(&self.inner.pool)
        .await
        .map_err(|e| sn_db::map_err("reading passkeys", e))?;
        rows.iter().map(|text| from_json(text)).collect()
    }
}

/// `POST /auth/signup/passkey/start`: the checks of a password sign up in the same order, the
/// `signup` rate check, the invite and the name; then the creation options. Nothing is written:
/// the finish writes the user with the identity sealed in the token.
pub(crate) async fn signup_start(
    State(accounts): State<Accounts>,
    ClientAddr(ip): ClientAddr,
    Json(body): Json<SignupPasskeyBody>,
) -> Result<Json<VisitorStarted<serde_json::Value>>, ApiError> {
    let inner = &accounts.inner;
    let fields = check_signup(
        &inner.cfg,
        &body.username,
        None,
        &body.birth_month,
        body.terms_version,
        body.invite_code.as_deref(),
        &body.identity,
    )?;
    inner.limiter.check(RateAction::Signup, &RateKey::Ip(ip))?;
    if let Some(hash) = &fields.invite_hash {
        check_invite(&inner.pool, hash).await?;
    }
    let taken: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM users WHERE username_lower = lower($1))")
            .bind(&body.username)
            .fetch_one(&inner.pool)
            .await
            .map_err(|e| sn_db::map_err("checking a username", e))?;
    if taken {
        return Err(username_taken());
    }
    let user_id = inner.ids.next_id().map_err(id_error)?;
    let (options, state) = inner
        .webauthn
        .start_passkey_registration(user_handle(user_id), &body.username, &body.username, None)
        .map_err(|e| webauthn_failed("starting a passkey sign up", &e))?;
    let challenge_id = inner.sealer.seal(
        Kind::Signup,
        SignupCeremony {
            state,
            user_id,
            username: body.username,
            terms_version: body.terms_version,
            identity_key: fields.identity.key,
            escrow: fields.identity.escrow,
            escrow_salt: fields.identity.salt,
            invite_hash: fields.invite_hash,
            adult_from: fields.adult_from.to_julian_day(),
            minor: fields.minor,
        },
    )?;
    Ok(Json(VisitorStarted {
        challenge_id,
        options: creation_options(&options)?,
    }))
}

fn options_json<O: Serialize>(options: &O) -> Result<serde_json::Value, ApiError> {
    serde_json::to_value(options).map_err(|e| ApiError::internal("writing passkey options", &e))
}

/// Reseals sign up token `token` for `username` and a fresh user id.
#[cfg(test)]
impl Accounts {
    pub(crate) fn rename_signup(&self, token: &str, username: &str) -> String {
        let opened = self
            .inner
            .sealer
            .open::<SignupCeremony>(Kind::Signup, token)
            .expect("a sign up token");
        let mut ceremony = opened.ceremony;
        ceremony.username = username.to_owned();
        ceremony.user_id = self.inner.ids.next_id().unwrap();
        self.inner.sealer.seal(Kind::Signup, ceremony).unwrap()
    }
}

/// Reseals sign in token `token` as issued `ahead_us` microseconds later, as a token issued
/// before the clock went back by that much is.
#[cfg(test)]
impl Accounts {
    pub(crate) fn reseal_login_ahead(&self, token: &str, ahead_us: i64) -> String {
        let sealer = &self.inner.sealer;
        let opened = sealer
            .open::<DiscoverableAuthentication>(Kind::Login, token)
            .expect("a sign in token");
        sealer.seal_issued_at(
            Kind::Login,
            opened.ceremony,
            opened.issued_unix_us + ahead_us,
        )
    }
}

/// Reseals sign up token `token` as one started under other terms, or without an invite.
#[cfg(test)]
impl Accounts {
    pub(crate) fn alter_signup(
        &self,
        token: &str,
        terms_version: i32,
        keep_invite: bool,
    ) -> String {
        let opened = self
            .inner
            .sealer
            .open::<SignupCeremony>(Kind::Signup, token)
            .expect("a sign up token");
        let mut ceremony = opened.ceremony;
        ceremony.terms_version = terms_version;
        if !keep_invite {
            ceremony.invite_hash = None;
        }
        self.inner.sealer.seal(Kind::Signup, ceremony).unwrap()
    }
}

/// Creation options that ask for a discoverable credential (`residentKey` required) and for the
/// browser to say whether it made one (`credProps`): sign in starts with no username, so a
/// passkey the authenticator cannot offer by itself would never sign the user in. webauthn-rs
/// asks for neither, and its finish does not depend on them.
fn creation_options(options: &CreationChallengeResponse) -> Result<serde_json::Value, ApiError> {
    let mut json = options_json(&options.public_key)?;
    if let Some(object) = json.as_object_mut() {
        let selection = object
            .entry("authenticatorSelection")
            .or_insert_with(|| serde_json::json!({}));
        if let Some(selection) = selection.as_object_mut() {
            selection.insert("residentKey".to_owned(), "required".into());
            selection.insert("requireResidentKey".to_owned(), true.into());
        }
        let extensions = object
            .entry("extensions")
            .or_insert_with(|| serde_json::json!({}));
        if let Some(extensions) = extensions.as_object_mut() {
            extensions.insert("credProps".to_owned(), true.into());
        }
    }
    Ok(json)
}

/// 422 for a credential whose browser reports it is not discoverable (`credProps.rk` false),
/// with `extra` `{"reason":"not_discoverable"}` so the page can say why. The report is unsigned:
/// it only spares the user a passkey that could never sign them in. A browser that reports
/// nothing is believed to have honoured `residentKey` required.
fn refuse_not_discoverable(credential: &RegisterPublicKeyCredential) -> Result<(), ApiError> {
    let reported = credential.extensions.cred_props.as_ref().and_then(|p| p.rk);
    if reported == Some(false) {
        return Err(invalid(
            "this passkey cannot sign you in without a username; use one your device or password manager keeps",
        )
        .with_extra(serde_json::json!({ "reason": "not_discoverable" })));
    }
    Ok(())
}

/// `POST /auth/signup/passkey/finish`: the passkey is checked against the kept challenge, then
/// the user, identity, passkey, recovery codes, session and audit rows are written in one
/// transaction, as a password sign up writes them.
pub(crate) async fn signup_finish(
    State(accounts): State<Accounts>,
    ClientAddr(ip): ClientAddr,
    headers: HeaderMap,
    Json(body): Json<VisitorFinish<RegisterPublicKeyCredential>>,
) -> Result<Response, ApiError> {
    finish_ceiling(&accounts, ip)?;
    spend_on_failure(
        &accounts,
        ip,
        signup_finish_checked(&accounts, &headers, body).await,
        |e| e.message == NOT_REGISTERED,
    )
}

/// The address key of `passkey_finish_ceiling` is checked and spent by every visitor finish,
/// before any database or verification work, so one address causes at most its burst and then
/// one verification every 100 ms.
fn finish_ceiling(accounts: &Accounts, ip: std::net::IpAddr) -> Result<(), ApiError> {
    accounts
        .inner
        .limiter
        .check(RateAction::PasskeyFinishCeiling, &RateKey::Ip(ip))?;
    Ok(())
}

/// The address key of `passkey_finish` is spent by a visitor finish whose passkey failed
/// verification (`spends`: a sign in's 401, a sign up's registration refused), and by no other
/// answer: not a lost race (409), a per user 429, a token that expired (404), a body refused
/// before verification, or an error after it. Once the key is spent, such a finish answers 429
/// in place of its own refusal; a finish that succeeds is never refused by this rule. A finish
/// under `passkey_finish_ceiling` is still checked in full: this rule bounds the answers one
/// address learns, the ceiling bounds the work it causes.
fn spend_on_failure<T>(
    accounts: &Accounts,
    ip: std::net::IpAddr,
    out: Result<T, ApiError>,
    spends: fn(&ApiError) -> bool,
) -> Result<T, ApiError> {
    if out.as_ref().err().is_some_and(spends) {
        accounts
            .inner
            .limiter
            .check(RateAction::PasskeyFinish, &RateKey::Ip(ip))?;
    }
    out
}

async fn signup_finish_checked(
    accounts: &Accounts,
    headers: &HeaderMap,
    body: VisitorFinish<RegisterPublicKeyCredential>,
) -> Result<Response, ApiError> {
    let sealer = &accounts.inner.sealer;
    let Some(opened) = sealer.open::<SignupCeremony>(Kind::Signup, &body.challenge_id) else {
        return Err(no_challenge());
    };
    let SignupCeremony {
        state,
        user_id,
        username,
        terms_version,
        identity_key,
        escrow,
        escrow_salt,
        invite_hash,
        adult_from,
        minor,
    } = opened.ceremony;
    let fields = SignupFields {
        identity: Identity {
            key: identity_key,
            escrow,
            salt: escrow_salt,
        },
        invite_hash,
        adult_from: time::Date::from_julian_day(adult_from)
            .map_err(|e| ApiError::internal("reading a sign up token", &e))?,
        minor,
    };
    // The terms and the sign up mode may have changed since the start.
    let cfg = &accounts.inner.cfg;
    if terms_version != cfg.terms_version {
        return Err(invalid("accept the current terms first"));
    }
    match (cfg.signup_mode, &fields.invite_hash) {
        (SignupMode::Closed, _) => {
            return Err(ApiError::new(ErrorCode::Forbidden, "sign up is closed"));
        }
        (SignupMode::Invite, None) => {
            return Err(ApiError::new(
                ErrorCode::Forbidden,
                "sign up needs an invite code",
            ));
        }
        _ => {}
    }
    refuse_not_discoverable(&body.credential)?;
    accounts.inner.visitor_verifications.inc();
    let passkey = accounts
        .inner
        .webauthn
        .finish_passkey_registration(&body.credential, &state)
        .map_err(|_| not_registered())?;
    let (shown, canonical) =
        crate::security::fresh_codes(codes::RECOVERY_COUNT, codes::RECOVERY_LEN)
            .map_err(|e| ApiError::internal("drawing a recovery code", &e))?;
    let new = NewUser {
        user_id,
        username,
        credential: NewCredential::Passkey {
            credential_id: passkey.cred_id().clone(),
            passkey: to_json(&passkey)?,
        },
        identity: fields.identity,
        adult_from: fields.adult_from,
        minor: fields.minor,
        terms_version,
        invite_hash: fields.invite_hash,
        recovery_codes: canonical,
        token: new_token()?,
        user_agent: user_agent(headers),
    };
    accounts.create_user(&new).await?;
    let me = new_me(user_id, new.username, new.minor, false);
    Ok(signed_up(
        me,
        &new.token,
        shown,
        accounts.inner.cfg.session_absolute_days,
    ))
}

/// `POST /auth/login/passkey/start`: request options with no credential list, so the
/// authenticator offers the passkeys it holds for this site. Spends the address key of the
/// `passkey_login` rule, its own, so a page that starts a ceremony when it loads does not spend
/// the password login budget.
pub(crate) async fn login_start(
    State(accounts): State<Accounts>,
    ClientAddr(ip): ClientAddr,
    Json(Empty {}): Json<Empty>,
) -> Result<Json<VisitorStarted<serde_json::Value>>, ApiError> {
    let inner = &accounts.inner;
    inner
        .limiter
        .check(RateAction::PasskeyLogin, &RateKey::Ip(ip))?;
    let (options, state) = inner
        .webauthn
        .start_discoverable_authentication()
        .map_err(|e| webauthn_failed("starting a passkey sign in", &e))?;
    let challenge_id = inner.sealer.seal(Kind::Login, state)?;
    Ok(Json(VisitorStarted {
        challenge_id,
        options: options_json(&options.public_key)?,
    }))
}

/// `POST /auth/login/passkey/finish`: the answer names the credential and the user; the
/// credential must be that user's, and the assertion is checked against the stored passkey
/// under the user and passkey row locks, so two sign ins with one passkey see each other's
/// counter. A suspended user is told so only after the assertion verified, as password login
/// does.
pub(crate) async fn login_finish(
    State(accounts): State<Accounts>,
    ClientAddr(ip): ClientAddr,
    headers: HeaderMap,
    Json(body): Json<VisitorFinish<PublicKeyCredential>>,
) -> Result<Response, ApiError> {
    finish_ceiling(&accounts, ip)?;
    spend_on_failure(
        &accounts,
        ip,
        login_finish_checked(&accounts, &headers, body).await,
        |e| e.code == ErrorCode::InvalidCredentials,
    )
}

async fn login_finish_checked(
    accounts: &Accounts,
    headers: &HeaderMap,
    body: VisitorFinish<PublicKeyCredential>,
) -> Result<Response, ApiError> {
    let inner = &accounts.inner;
    let Some(opened) = inner
        .sealer
        .open::<DiscoverableAuthentication>(Kind::Login, &body.challenge_id)
    else {
        return Err(no_challenge());
    };
    let seq = i64::try_from(opened.seq).unwrap_or(i64::MAX);
    let (handle, credential_id) = inner
        .webauthn
        .identify_discoverable_authentication(&body.credential)
        .map_err(|_| not_accepted())?;
    let credential_id = credential_id.to_vec();
    let owner: Option<i64> =
        sqlx::query_scalar("SELECT user_id FROM passkeys WHERE credential_id = $1")
            .bind(&credential_id)
            .fetch_optional(&inner.pool)
            .await
            .map_err(|e| sn_db::map_err("looking up a passkey", e))?;
    let Some(user_id) = owner
        .map(Id::from_i64)
        .filter(|id| user_handle(*id) == handle)
    else {
        return Err(not_accepted());
    };

    let token = new_token()?;
    let session_id = inner.ids.next_id().map_err(id_error)?;
    let agent = user_agent(headers);
    let mut suspected = false;
    let mut tx = begin(&inner.pool, "starting a passkey sign in").await?;
    let out = async {
        let failed = |e| sn_db::map_err("signing in with a passkey", e);
        // A user deleted since the lookup is as unknown as a credential never registered.
        let Some(state_now) = lock_user(&mut tx, user_id).await.map_err(failed)? else {
            return Err(not_accepted());
        };
        // The row keeps the sealer id and the sequence number of the last token it accepted. A
        // token of the same sealer that is not newer was answered before, or lost a race to a
        // newer one: refused, and nothing recorded.
        let stored: Option<StoredPasskey> = sqlx::query_as(
            "SELECT passkey::text, last_sealer, last_token_seq, prior_counter, \
                    (extract(epoch FROM last_used_at) * 1000000)::bigint, \
                    (extract(epoch FROM prior_used_at) * 1000000)::bigint, \
                    (extract(epoch FROM now()) * 1000000)::bigint \
             FROM passkeys WHERE credential_id = $1 AND user_id = $2 FOR UPDATE",
        )
        .bind(&credential_id)
        .bind(user_id.as_i64())
        .fetch_optional(&mut *tx)
        .await
        .map_err(failed)?;
        let Some((stored, last_sealer, last_seq, prior, last_used, prior_used, db_now)) = stored
        else {
            return Err(not_accepted());
        };
        // A clock that went back: answered as a lost race, to try again once the clock is past
        // those times. Nothing is checked or recorded, so no clone is flagged on a false order.
        if clock_went_back(db_now, opened.issued_unix_us, last_used, prior_used) {
            return Err(race_lost());
        }
        if last_sealer == Some(inner.sealer.id()) && last_seq.is_some_and(|last| seq <= last) {
            return Err(race_lost());
        }
        // The row last accepted a token of another process, which overlaps this one: a token of
        // this process is accepted only if issued after the passkey's last use, so a finish
        // answered here and recorded cannot be replayed here once the passkey signed in there.
        if last_sealer.is_some_and(|other| other != inner.sealer.id())
            && last_used.is_some_and(|used| used >= opened.issued_unix_us)
        {
            return Err(race_lost());
        }
        let mut stored_json: serde_json::Value = serde_json::from_str(&stored)
            .map_err(|e| ApiError::internal("reading a stored passkey", &e))?;
        let now = stored_counter(&stored_json);
        let at_start = counter_at_start(opened.issued_unix_us, now, prior, last_used, prior_used);
        // Checked against the passkey as it was when the token was issued, as a step up is: a
        // counter at or below that one is a suspected clone.
        if let Some(cred) = stored_json.get_mut("cred") {
            cred["counter"] = at_start.into();
        }
        let as_started = from_json(&stored_json.to_string())?;
        inner.visitor_verifications.inc();
        let result = inner
            .webauthn
            .finish_discoverable_authentication_v2(&body.credential, opened.ceremony, &as_started)
            .map_err(|e| {
                suspected = matches!(e, WebauthnError::CredentialPossibleCompromise);
                not_accepted()
            })?;
        // Above the start's but not above the stored one: another use of this passkey finished
        // since the start, and this one lost the race.
        if not_above(u64::from(result.counter()), now) {
            return Err(race_lost());
        }
        let mut passkey = from_json(&stored)?;
        // One credential cannot make sessions and audit rows without bound.
        inner
            .limiter
            .check(RateAction::PasskeyLogin, &RateKey::User(user_id))?;
        // Only the holder of the passkey learns that the account is suspended.
        if !matches!(state_now, 0 | 2) {
            return Err(ApiError::new(
                ErrorCode::Forbidden,
                "this account is suspended",
            ));
        }
        passkey.update_credential(&result);
        mark_used(&mut tx, &credential_id, &passkey).await?;
        sqlx::query(
            "UPDATE passkeys SET last_sealer = $2, last_token_seq = $3 WHERE credential_id = $1",
        )
        .bind(&credential_id)
        .bind(inner.sealer.id())
        .bind(seq)
        .execute(&mut *tx)
        .await
        .map_err(failed)?;
        insert_session(
            &mut tx,
            session_id,
            user_id,
            &token,
            inner.cfg.session_absolute_days,
            &agent,
        )
        .await
        .map_err(failed)?;
        audit_user(
            &mut tx,
            &inner.ids,
            Some(user_id),
            "auth.login",
            user_id,
            serde_json::json!({ "method": "passkey" }),
        )
        .await
        .map_err(failed)?;
        // Loaded before the commit: if it fails, the sign in is rolled back, so no session
        // exists behind an error.
        Accounts::load_me_in(&mut *tx, user_id, None).await
    }
    .await;
    let out = finish(tx, out, "committing a passkey sign in").await;
    if suspected {
        record_clone_suspected(accounts, user_id, &credential_id, "login").await;
    }
    let me = out?;
    Ok(signed_in(me, &token, inner.cfg.session_absolute_days))
}

/// Records `auth.passkey_clone_suspected` about the user: a passkey answered with a counter
/// at or below the one stored when its ceremony started, which a copy of the key used elsewhere
/// would do. Written in a transaction of its own, since the refused use rolls its own back. The
/// passkey stays usable: the user decides whether to remove it. A row that cannot be written is
/// logged and counted, and the use is still refused with 401.
async fn record_clone_suspected(
    accounts: &Accounts,
    user_id: Id,
    credential_id: &[u8],
    method: &str,
) {
    if let Err(e) = write_clone_suspected(accounts, user_id, credential_id, method).await {
        accounts.inner.clone_audit_failed.inc();
        tracing::warn!(error = %e.message, method, "a suspected passkey clone could not be audited");
    }
}

async fn write_clone_suspected(
    accounts: &Accounts,
    user_id: Id,
    credential_id: &[u8],
    method: &str,
) -> Result<(), ApiError> {
    let inner = &accounts.inner;
    let mut tx = begin(&inner.pool, "starting to record a suspected passkey clone").await?;
    let out = audit_user(
        &mut tx,
        &inner.ids,
        Some(user_id),
        "auth.passkey_clone_suspected",
        user_id,
        serde_json::json!({
            "credential_id": URL_SAFE_NO_PAD.encode(credential_id),
            "method": method,
        }),
    )
    .await
    .map_err(|e| sn_db::map_err("recording a suspected passkey clone", e));
    finish(tx, out, "committing a suspected passkey clone").await?;
    Ok(())
}

/// Writes back a passkey after a use: its counter and backup flags, and `last_used_at`, keeping
/// the counter and the time of the use before as `prior_counter` and `prior_used_at`.
async fn mark_used(
    conn: &mut sqlx::PgConnection,
    credential_id: &[u8],
    passkey: &Passkey,
) -> Result<(), ApiError> {
    sqlx::query(
        "UPDATE passkeys SET prior_counter = COALESCE((passkey #>> '{cred,counter}')::bigint, 0), \
                prior_used_at = last_used_at, passkey = $2::jsonb, last_used_at = now() \
         WHERE credential_id = $1",
    )
    .bind(credential_id)
    .bind(to_json(passkey)?)
    .execute(conn)
    .await
    .map_err(|e| sn_db::map_err("recording a passkey use", e))?;
    Ok(())
}

/// `POST /me/step-up/passkey/start`: request options listing the user's passkeys. Spends one
/// unit of the user's `step_up` budget; a user with no passkey answers 404.
pub(crate) async fn step_up_start(
    State(accounts): State<Accounts>,
    user: CurrentUser,
    Json(Empty {}): Json<Empty>,
) -> Result<Json<Started<serde_json::Value>>, ApiError> {
    let inner = &accounts.inner;
    accounts.spend_step_up(&user)?;
    let passkeys = accounts.passkeys_of(user.user_id).await?;
    if passkeys.is_empty() {
        return Err(ApiError::new(
            ErrorCode::NotFound,
            "this account has no passkey",
        ));
    }
    let (options, state) = inner
        .webauthn
        .start_passkey_authentication(&passkeys)
        .map_err(|e| webauthn_failed("starting a passkey step up", &e))?;
    let challenge_id = accounts.keep_ceremony(
        &user,
        Ceremony::StepUp(Box::new(StepUpCeremony {
            state,
            user_id: user.user_id,
            session_id: user.session_id,
        })),
    )?;
    Ok(Json(Started {
        challenge_id,
        options: options_json(&options.public_key)?,
    }))
}

/// `POST /me/step-up/passkey/finish`: a verified assertion sets `sessions.stepped_up_at` on the
/// caller's session, which must be the one that started the ceremony. Under the user lock the
/// session must still be live and the passkey still the user's, with a counter above the
/// stored one, read under its row lock.
pub(crate) async fn step_up_finish(
    State(accounts): State<Accounts>,
    user: CurrentUser,
    Json(body): Json<AssertionFinish>,
) -> Result<StatusCode, ApiError> {
    let inner = &accounts.inner;
    let ceremony = match accounts.take_ceremony(body.challenge_id) {
        Some(Ceremony::StepUp(c))
            if c.user_id == user.user_id && c.session_id == user.session_id =>
        {
            c
        }
        _ => return Err(no_challenge()),
    };
    let result = match inner
        .webauthn
        .finish_passkey_authentication(&body.credential, &ceremony.state)
    {
        Ok(result) => result,
        Err(WebauthnError::CredentialPossibleCompromise) => {
            // Raised only once the assertion verified against one of the user's passkeys.
            let credential_id = body.credential.raw_id.to_vec();
            record_clone_suspected(&accounts, user.user_id, &credential_id, "step_up").await;
            return Err(not_accepted());
        }
        Err(_) => return Err(not_accepted()),
    };
    let credential_id = result.cred_id().clone();
    let mut tx = begin(&inner.pool, "starting a passkey step up").await?;
    let out = async {
        let failed = |e| sn_db::map_err("recording a passkey step up", e);
        // Purged since the request began: the session went with the user. Suspended or pending
        // deletion: no step up.
        match lock_user(&mut tx, user.user_id).await.map_err(failed)? {
            None => return Err(session_ended()),
            Some(0) => {}
            Some(_) => {
                return Err(ApiError::new(
                    ErrorCode::Forbidden,
                    "this account cannot step up now",
                ));
            }
        }
        let marked = sqlx::query(
            "UPDATE sessions SET stepped_up_at = now() \
             WHERE id = $1 AND user_id = $2 AND ended_at IS NULL AND expires_at > now() \
               AND last_seen_at > now() - make_interval(days => $3)",
        )
        .bind(user.session_id.as_i64())
        .bind(user.user_id.as_i64())
        .bind(i32::try_from(inner.cfg.session_idle_days).unwrap_or(i32::MAX))
        .execute(&mut *tx)
        .await
        .map_err(failed)?;
        if marked.rows_affected() != 1 {
            return Err(session_ended());
        }
        let stored: Option<String> = sqlx::query_scalar(
            "SELECT passkey::text FROM passkeys WHERE credential_id = $1 AND user_id = $2 FOR UPDATE",
        )
        .bind(&credential_id)
        .bind(user.user_id.as_i64())
        .fetch_optional(&mut *tx)
        .await
        .map_err(failed)?;
        let Some(stored) = stored else {
            return Err(not_accepted());
        };
        let stored_json: serde_json::Value = serde_json::from_str(&stored)
            .map_err(|e| ApiError::internal("reading a stored passkey", &e))?;
        // The ceremony checked the counter against the passkey as it was at the start, and a
        // counter at or below that one was a suspected clone. Another use since the start may
        // have moved it: a counter above the start's but not above the stored one lost a race.
        if not_above(u64::from(result.counter()), stored_counter(&stored_json)) {
            return Err(race_lost());
        }
        let mut passkey = from_json(&stored)?;
        passkey.update_credential(&result);
        mark_used(&mut tx, &credential_id, &passkey).await?;
        audit_user(
            &mut tx,
            &inner.ids,
            Some(user.user_id),
            "auth.step_up",
            user.user_id,
            serde_json::json!({ "method": "passkey" }),
        )
        .await
        .map_err(failed)?;
        Ok(())
    }
    .await;
    finish(tx, out, "committing a passkey step up").await?;
    Ok(StatusCode::NO_CONTENT)
}

/// The body of a passkey removal: a request with no Content-Type and no body at all is one with
/// a password of null; any other body goes through the JSON rules of every route.
async fn remove_body(request: axum::extract::Request) -> Result<RemoveBody, ApiError> {
    use axum::extract::FromRequest;
    if request
        .headers()
        .contains_key(axum::http::header::CONTENT_TYPE)
    {
        let Json(body) = Json::<RemoveBody>::from_request(request, &()).await?;
        return Ok(body);
    }
    let bytes = axum::body::Bytes::from_request(request, &())
        .await
        .map_err(|_| ApiError::new(ErrorCode::BadRequest, "the request body could not be read"))?;
    if bytes.is_empty() {
        Ok(RemoveBody { password: None })
    } else {
        Err(ApiError::new(
            ErrorCode::UnsupportedMediaType,
            "expected Content-Type: application/json",
        ))
    }
}

/// `GET /me/passkeys`: the user's passkeys, oldest first.
pub(crate) async fn list(
    State(accounts): State<Accounts>,
    user: CurrentUser,
) -> Result<Json<Vec<PasskeyView>>, ApiError> {
    let rows: Vec<(Vec<u8>, String, Timestamp, Option<Timestamp>)> = sqlx::query_as(
        "SELECT credential_id, name, created_at, last_used_at FROM passkeys \
         WHERE user_id = $1 ORDER BY created_at, credential_id",
    )
    .bind(user.user_id.as_i64())
    .fetch_all(&accounts.inner.pool)
    .await
    .map_err(|e| sn_db::map_err("listing passkeys", e))?;
    Ok(Json(
        rows.into_iter()
            .map(|(id, name, created_at, last_used_at)| PasskeyView {
                credential_id: URL_SAFE_NO_PAD.encode(id),
                name,
                created_at: rfc3339(created_at),
                last_used_at: last_used_at.and_then(rfc3339),
            })
            .collect(),
    ))
}

/// `POST /me/passkeys/start`: needs step up (the password, or a passkey step up on this
/// session), then creation options that exclude the user's passkeys. Every start spends one unit
/// of the user's `step_up` budget: the password check's, or without a password its own. A user
/// who already holds `MAX_PASSKEYS` gets 409; the finish counts again under the user lock.
pub(crate) async fn add_start(
    State(accounts): State<Accounts>,
    user: CurrentUser,
    Json(body): Json<AddStart>,
) -> Result<Json<Started<serde_json::Value>>, ApiError> {
    let inner = &accounts.inner;
    if body.name.chars().count() > NAME_MAX_CHARS || body.name.chars().any(refused_in_text) {
        return Err(invalid(
            "name must be at most 64 characters, without control, bidirectional control or separator characters",
        ));
    }
    if body.password.is_none() {
        accounts.spend_step_up(&user)?;
    }
    let proof = accounts
        .step_up_proof(&user, body.password.as_deref())
        .await?;
    // A user purged since the request was authenticated has no row: the session is gone with it.
    let username: String = sqlx::query_scalar("SELECT username FROM users WHERE id = $1")
        .bind(user.user_id.as_i64())
        .fetch_optional(&inner.pool)
        .await
        .map_err(|e| sn_db::map_err("reading a username", e))?
        .ok_or_else(session_ended)?;
    let existing: Vec<Vec<u8>> =
        sqlx::query_scalar("SELECT credential_id FROM passkeys WHERE user_id = $1")
            .bind(user.user_id.as_i64())
            .fetch_all(&inner.pool)
            .await
            .map_err(|e| sn_db::map_err("reading passkeys", e))?;
    if existing.len() >= MAX_PASSKEYS {
        return Err(too_many_passkeys());
    }
    let (options, state) = inner
        .webauthn
        .start_passkey_registration(
            user_handle(user.user_id),
            &username,
            &username,
            Some(existing),
        )
        .map_err(|e| webauthn_failed("starting to add a passkey", &e))?;
    let challenge_id = accounts.keep_ceremony(
        &user,
        Ceremony::Add(Box::new(AddCeremony {
            state,
            user_id: user.user_id,
            session_id: user.session_id,
            name: body.name,
            proof,
        })),
    )?;
    Ok(Json(Started {
        challenge_id,
        options: creation_options(&options)?,
    }))
}

/// `POST /me/passkeys/finish`: the new passkey, written under the credential write rule (the
/// user lock, the session live, the step up of the start still holding) and audited as
/// `auth.passkey_added`.
pub(crate) async fn add_finish(
    State(accounts): State<Accounts>,
    user: CurrentUser,
    Json(body): Json<RegistrationFinish>,
) -> Result<StatusCode, ApiError> {
    let inner = &accounts.inner;
    let ceremony = match accounts.take_ceremony(body.challenge_id) {
        Some(Ceremony::Add(c)) if c.user_id == user.user_id && c.session_id == user.session_id => c,
        _ => return Err(no_challenge()),
    };
    refuse_not_discoverable(&body.credential)?;
    let passkey = inner
        .webauthn
        .finish_passkey_registration(&body.credential, &ceremony.state)
        .map_err(|_| not_registered())?;
    let credential_id = passkey.cred_id().clone();
    let stored = to_json(&passkey)?;
    let mut tx = begin(&inner.pool, "starting to add a passkey").await?;
    let out = async {
        accounts
            .lock_for_credential_write(&mut tx, &user, &ceremony.proof)
            .await?;
        let failed = |e| sn_db::map_err("adding a passkey", e);
        // Counted under the user lock, so adds started together cannot pass the cap.
        let held: i64 = sqlx::query_scalar("SELECT count(*) FROM passkeys WHERE user_id = $1")
            .bind(user.user_id.as_i64())
            .fetch_one(&mut *tx)
            .await
            .map_err(failed)?;
        if usize::try_from(held).unwrap_or(usize::MAX) >= MAX_PASSKEYS {
            return Err(too_many_passkeys());
        }
        let added = sqlx::query(
            "INSERT INTO passkeys (credential_id, user_id, passkey, name) \
             VALUES ($1, $2, $3::jsonb, $4) ON CONFLICT (credential_id) DO NOTHING",
        )
        .bind(&credential_id)
        .bind(user.user_id.as_i64())
        .bind(&stored)
        .bind(&ceremony.name)
        .execute(&mut *tx)
        .await
        .map_err(failed)?;
        if added.rows_affected() != 1 {
            return Err(invalid("this passkey is already registered"));
        }
        audit_user(
            &mut tx,
            &inner.ids,
            Some(user.user_id),
            "auth.passkey_added",
            user.user_id,
            serde_json::json!({ "credential_id": URL_SAFE_NO_PAD.encode(&credential_id) }),
        )
        .await
        .map_err(failed)?;
        Ok(())
    }
    .await;
    finish(tx, out, "committing a new passkey").await?;
    Ok(StatusCode::NO_CONTENT)
}

/// `DELETE /me/passkeys/{credential_id}`: a credential write, so it needs step up (the
/// password, or a passkey step up on this session) and runs under the credential write rule, as
/// adding one does. The last sign in factor (the only passkey of a user without a password)
/// stays: 409. Another user's passkey, an unknown id and text that is no id answer the same 404.
/// As a password change does, it ends every other session of the user and clears their step up.
pub(crate) async fn remove(
    State(accounts): State<Accounts>,
    user: CurrentUser,
    Path(credential_id): Path<String>,
    request: axum::extract::Request,
) -> Result<StatusCode, ApiError> {
    let body = remove_body(request).await?;
    let inner = &accounts.inner;
    let not_found = || ApiError::new(ErrorCode::NotFound, "no such passkey");
    let proof = accounts
        .step_up_proof(&user, body.password.as_deref())
        .await?;
    let Ok(credential_id) = URL_SAFE_NO_PAD.decode(credential_id.as_bytes()) else {
        return Err(not_found());
    };
    let mut tx = begin(&inner.pool, "starting to remove a passkey").await?;
    let out = async {
        accounts
            .lock_for_credential_write(&mut tx, &user, &proof)
            .await?;
        let failed = |e| sn_db::map_err("removing a passkey", e);
        let (owned, has_password, passkeys): (bool, bool, i64) = sqlx::query_as(
            "SELECT EXISTS (SELECT 1 FROM passkeys WHERE credential_id = $1 AND user_id = $2), \
                    EXISTS (SELECT 1 FROM password_credentials WHERE user_id = $2), \
                    (SELECT count(*) FROM passkeys WHERE user_id = $2)",
        )
        .bind(&credential_id)
        .bind(user.user_id.as_i64())
        .fetch_one(&mut *tx)
        .await
        .map_err(failed)?;
        if !owned {
            return Err(not_found());
        }
        if !has_password && passkeys <= 1 {
            return Err(ApiError::new(
                ErrorCode::Conflict,
                "this passkey is your last way to sign in; add another passkey or a password first",
            ));
        }
        sqlx::query("DELETE FROM passkeys WHERE credential_id = $1 AND user_id = $2")
            .bind(&credential_id)
            .bind(user.user_id.as_i64())
            .execute(&mut *tx)
            .await
            .map_err(failed)?;
        // The user's other sessions end; the caller's stays, without its step up.
        sqlx::query(
            "UPDATE sessions \
             SET ended_at = CASE WHEN id = $2 THEN NULL ELSE now() END, stepped_up_at = NULL \
             WHERE user_id = $1 AND ended_at IS NULL",
        )
        .bind(user.user_id.as_i64())
        .bind(user.session_id.as_i64())
        .execute(&mut *tx)
        .await
        .map_err(failed)?;
        audit_user(
            &mut tx,
            &inner.ids,
            Some(user.user_id),
            "auth.passkey_removed",
            user.user_id,
            serde_json::json!({ "credential_id": URL_SAFE_NO_PAD.encode(&credential_id) }),
        )
        .await
        .map_err(failed)?;
        Ok(())
    }
    .await;
    finish(tx, out, "committing a passkey removal").await?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::{clock_went_back, counter_at_start, not_above};

    /// The clock went back when the token's issue or a recorded use is after the database's now;
    /// a time equal to now is not after it.
    #[test]
    fn the_clock_went_back_when_a_time_is_after_now() {
        let now = 1_700_000_000_000_000;
        assert!(!clock_went_back(now, now, Some(now), Some(now - 1)));
        assert!(!clock_went_back(now, now - 5, None, None));
        assert!(clock_went_back(now, now + 1, None, None));
        assert!(clock_went_back(now, now - 5, Some(now + 1), None));
        assert!(clock_went_back(now, now - 5, Some(now - 1), Some(now + 1)));
    }

    /// A use stamped at the very microsecond the token was issued counts as a use since it.
    #[test]
    fn a_use_at_the_issue_microsecond_counts_as_one_since_the_start() {
        let issued = 1_700_000_000_000_000;
        assert_eq!(
            counter_at_start(issued, 7, Some(3), Some(issued - 1), None),
            7
        );
        assert_eq!(counter_at_start(issued, 7, Some(3), Some(issued), None), 3);
        assert_eq!(
            counter_at_start(issued, 7, Some(3), Some(issued + 5), Some(issued - 1)),
            3
        );
        assert_eq!(
            counter_at_start(issued, 7, Some(3), Some(issued + 5), Some(issued)),
            0
        );
    }

    /// The counter rule of every passkey check, against the counter at the start (webauthn-rs
    /// applies the same rule there) and against the stored one (the race check): a presented
    /// counter at or below the other fails, unless both are 0, which is an authenticator that
    /// keeps no counter.
    #[test]
    fn a_counter_fails_at_or_below_the_other_unless_both_are_zero() {
        assert!(!not_above(0, 0), "an authenticator without a counter");
        assert!(not_above(0, 5));
        assert!(not_above(4, 5));
        assert!(not_above(5, 5));
        assert!(!not_above(6, 5));
        assert!(!not_above(1, 0));
    }
}
