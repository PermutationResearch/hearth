-- Historical email addresses have no verification provenance. Keep the
-- identity and every existing grant/session, but require a verified login
-- before an address may identify a permission recipient again.
ALTER TABLE users ADD COLUMN email_verified boolean NOT NULL DEFAULT false;
