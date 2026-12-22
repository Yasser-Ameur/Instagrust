-- The probe migration of extra_migrations under the same version with other content, so only
-- its checksum differs.
CREATE TABLE probe (id BIGINT PRIMARY KEY, changed TEXT);
