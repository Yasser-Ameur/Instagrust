//! Group roles, login roles and databases, created only when missing (DESIGN 4.3.0).
//!
//! Role and database names reach SQL as identifiers, which cannot be bound as parameters. Each
//! name is checked against a strict pattern, and the statement is built by PostgreSQL's own
//! `format()` with `%I` for identifiers and `%L` for the password literal, from bound values.

/// Creates the NOLOGIN group roles sn_owner and sn_app if missing, and the login roles `owner_login` (member of sn_owner)
/// and `app_login` (member of sn_app) if missing, with the given passwords. A role that already exists is never altered:
/// its password and memberships stay as they are. Used by tests (login roles snd_owner_test and snd_app_test) and by
/// `snd admin bootstrap` (login roles snd_owner and snd_app); deploy/roles.sql is the psql equivalent.
pub async fn ensure_roles(
    superuser: &sqlx::PgPool,
    owner_login: &str,
    owner_password: &str,
    app_login: &str,
    app_password: &str,
) -> Result<(), sqlx::Error> {
    for group in ["sn_owner", "sn_app"] {
        if !role_exists(superuser, group).await? {
            ddl(superuser, "CREATE ROLE %I NOLOGIN", &[group]).await?;
        }
    }
    for (login, password, group) in [
        (owner_login, owner_password, "sn_owner"),
        (app_login, app_password, "sn_app"),
    ] {
        check_name(login)?;
        if !role_exists(superuser, login).await? {
            create_login(superuser, login, password, group).await?;
        }
    }
    Ok(())
}

/// Creates one login role without its password reaching a log: on a connection of its own whose
/// statement logging is off in sqlx, inside a transaction that turns PostgreSQL's statement,
/// duration and error statement logging off for itself (superuser settings).
async fn create_login(
    superuser: &sqlx::PgPool,
    login: &str,
    password: &str,
    group: &str,
) -> Result<(), sqlx::Error> {
    use sqlx::{ConnectOptions, Connection};

    let options = (*superuser.connect_options())
        .clone()
        .disable_statement_logging();
    let mut conn = sqlx::PgConnection::connect_with(&options).await?;
    let created = async {
        let mut tx = conn.begin().await?;
        sqlx::raw_sql(
            "SET LOCAL log_statement = 'none'; \
             SET LOCAL log_min_duration_statement = -1; \
             SET LOCAL log_min_error_statement = 'panic'",
        )
        .execute(&mut *tx)
        .await?;
        let statement: String = sqlx::query_scalar(
            "SELECT format('CREATE ROLE %I LOGIN PASSWORD %L IN ROLE %I', $1::text, $2::text, $3::text)",
        )
        .bind(login)
        .bind(password)
        .bind(group)
        .fetch_one(&mut *tx)
        .await?;
        sqlx::raw_sql(sqlx::AssertSqlSafe(statement))
            .execute(&mut *tx)
            .await?;
        tx.commit().await
    }
    .await;
    // The connection is ours alone; closing it is tidy, and its failure changes nothing.
    let _ = conn.close().await;
    created
}

/// Creates the database with owner sn_owner if missing.
pub async fn ensure_database(superuser: &sqlx::PgPool, name: &str) -> Result<(), sqlx::Error> {
    check_name(name)?;
    if !database_exists(superuser, name).await? {
        ddl(superuser, "CREATE DATABASE %I OWNER sn_owner", &[name]).await?;
    }
    Ok(())
}

async fn role_exists(pool: &sqlx::PgPool, name: &str) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar::<_, bool>("SELECT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = $1)")
        .bind(name)
        .fetch_one(pool)
        .await
}

pub(crate) async fn database_exists(pool: &sqlx::PgPool, name: &str) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar::<_, bool>("SELECT EXISTS (SELECT 1 FROM pg_database WHERE datname = $1)")
        .bind(name)
        .fetch_one(pool)
        .await
}

/// Refuses a name that is not 1 to 63 characters of `a-z`, `0-9` and `_`, starting with a
/// letter or `_`.
pub(crate) fn check_name(name: &str) -> Result<(), sqlx::Error> {
    let mut chars = name.chars();
    let first_ok = chars
        .next()
        .is_some_and(|c| c.is_ascii_lowercase() || c == '_');
    let rest_ok = chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
    if first_ok && rest_ok && name.len() <= 63 {
        Ok(())
    } else {
        Err(sqlx::Error::InvalidArgument(format!(
            "not a plain lower case identifier: {name:?}"
        )))
    }
}

/// Runs the statement `format(template, args...)` builds. Every argument that `template` uses
/// with `%I` must have passed `check_name`. The statement goes through the simple query
/// protocol, because CREATE DATABASE and DROP DATABASE cannot run in a transaction block.
pub(crate) async fn ddl(
    pool: &sqlx::PgPool,
    template: &'static str,
    args: &[&str],
) -> Result<(), sqlx::Error> {
    let statement: String = sqlx::query_scalar("SELECT format($1, VARIADIC $2::text[])")
        .bind(template)
        .bind(args)
        .fetch_one(pool)
        .await?;
    sqlx::raw_sql(sqlx::AssertSqlSafe(statement))
        .execute(pool)
        .await?;
    Ok(())
}
