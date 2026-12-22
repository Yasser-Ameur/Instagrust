-- Creates the group roles, the login roles and the database, once, as a superuser:
--   psql -X -v db=snd -v owner_pw_file=/run/snd-setup/owner.pw -v app_pw_file=/run/snd-setup/app.pw -f deploy/roles.sql
-- The passwords are read from the two files by psql itself (the backquoted `cat` below), so they
-- are on no command line, where any user of the machine could read them in the process list. The
-- files must be readable by the user running psql (the postgres user: the runbook says where).
-- A role or database that already exists is never changed, so running it again leaves passwords and
-- memberships as they are (DESIGN 4.3.0). One transaction with statement logging off for itself,
-- so the passwords reach no server log.
\set ON_ERROR_STOP on
\set owner_password `cat :owner_pw_file`
\set app_password `cat :app_pw_file`
-- A file that is missing or empty leaves the variable empty: stop before anything is made, since an
-- empty password would create a role without one.
SELECT (:'owner_password' = '' OR :'app_password' = '') AS pw_missing \gset
\if :pw_missing
\echo roles.sql: owner_pw_file or app_pw_file is missing, unreadable or empty
SELECT 1/0;
\endif
BEGIN;
SET LOCAL log_statement = 'none';
SET LOCAL log_min_duration_statement = -1;
SET LOCAL log_min_error_statement = 'panic';
SELECT format('CREATE ROLE sn_owner NOLOGIN') WHERE NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'sn_owner') \gexec
SELECT format('CREATE ROLE sn_app NOLOGIN') WHERE NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'sn_app') \gexec
SELECT format('CREATE ROLE snd_owner LOGIN PASSWORD %L IN ROLE sn_owner', :'owner_password')
  WHERE NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'snd_owner') \gexec
SELECT format('CREATE ROLE snd_app LOGIN PASSWORD %L IN ROLE sn_app', :'app_password')
  WHERE NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'snd_app') \gexec
-- The monitoring role of postgres_exporter (the alert SndWalArchiveFailing reads
-- pg_stat_archiver through it). Least privilege: the built in pg_monitor group and nothing else, no
-- password at all: deploy/pg_hba.conf lets it in over the local socket by the operating system
-- user of the exporter, through the map of deploy/pg_ident.conf, and by no other way.
SELECT format('CREATE ROLE postgres_exporter LOGIN IN ROLE pg_monitor') WHERE NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'postgres_exporter') \gexec
-- CREATE DATABASE cannot run inside a transaction, and its statement holds no secret.
COMMIT;
SELECT format('CREATE DATABASE %I OWNER sn_owner', :'db') WHERE NOT EXISTS (SELECT 1 FROM pg_database WHERE datname = :'db') \gexec
