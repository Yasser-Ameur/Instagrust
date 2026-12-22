-- The date a person turns 18 reveals their birth month and year for as long as it is kept. It is
-- needed only while it is ahead: every reader compares it with today and nothing else. From here
-- a person who is 18 at sign up gets one date for everyone, 1970-01-01, and a minor's date is
-- replaced by that one on the day it passes (the `users.adult_date` job). This coarsens the
-- rows that already hold a date that has passed. Running it again changes nothing, because only
-- a date other than 1970-01-01 that is today or earlier is touched. It is one statement over
-- `users`, which is a small table next to the posts and the events.
UPDATE users SET adult_from = DATE '1970-01-01'
 WHERE adult_from > DATE '1970-01-01' AND adult_from <= (now() AT TIME ZONE 'UTC')::date;
-- The rows that still hold a real date: minors, and anyone whose day came since the last run of
-- the job. The job reads this index and nothing else.
CREATE INDEX IF NOT EXISTS users_minor_until ON users (adult_from) WHERE adult_from > DATE '1970-01-01';
