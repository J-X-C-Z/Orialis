-- Existing user_id ownership is retained; no business rows are reassigned.
ALTER TABLE users ADD COLUMN status TEXT NOT NULL DEFAULT 'active'
    CHECK(status IN ('active','suspended','disabled','pending_deletion'));
CREATE TABLE workspaces (
    id TEXT PRIMARY KEY NOT NULL,
    owner_user_id TEXT NOT NULL UNIQUE REFERENCES users(id) ON DELETE CASCADE,
    type TEXT NOT NULL DEFAULT 'personal' CHECK(type='personal'),
    name TEXT NOT NULL DEFAULT 'Personal',
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now'))
);
CREATE TABLE user_preferences (
    user_id TEXT PRIMARY KEY NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    preferences TEXT NOT NULL DEFAULT '{}'
);
INSERT INTO workspaces(id,owner_user_id) SELECT 'personal:' || id,id FROM users;
INSERT INTO user_preferences(user_id) SELECT id FROM users;
CREATE TRIGGER initialize_personal_workspace AFTER INSERT ON users BEGIN
    INSERT INTO workspaces(id,owner_user_id) VALUES('personal:' || NEW.id,NEW.id);
    INSERT INTO user_preferences(user_id) VALUES(NEW.id);
END;
