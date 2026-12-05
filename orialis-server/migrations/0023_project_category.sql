-- SQLx runs SQLite migrations in a transaction, where foreign_keys=OFF is a
-- no-op. Detach nullable references and save milestones before rebuilding the
-- parent, so ON DELETE actions cannot erase existing relationships or data.
CREATE TEMP TABLE project_task_links_0023 AS
SELECT id, project_id FROM tasks WHERE project_id IS NOT NULL;
CREATE TEMP TABLE project_milestones_0023 AS
SELECT * FROM project_milestones;
CREATE TEMP TABLE project_report_links_0023 AS
SELECT user_id, project_key, period, report_date, project_id
FROM news_project_reports WHERE project_id IS NOT NULL;

UPDATE tasks SET project_id = NULL WHERE project_id IS NOT NULL;
DELETE FROM project_milestones;
UPDATE news_project_reports SET project_id = NULL WHERE project_id IS NOT NULL;

CREATE TABLE projects_0023 (
    id TEXT NOT NULL PRIMARY KEY,
    user_id TEXT NOT NULL,
    name TEXT NOT NULL,
    goal TEXT,
    description TEXT,
    status TEXT NOT NULL DEFAULT 'active'
        CHECK (status IN ('not_started', 'active', 'completed', 'archived')),
    start_date TEXT,
    due TEXT,
    color TEXT,
    next_action_task_id TEXT,
    deleted_at TEXT,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    version INTEGER NOT NULL DEFAULT 1 CHECK (version > 0),
    manual_position INTEGER,
    category TEXT NOT NULL DEFAULT 'general',
    FOREIGN KEY (user_id) REFERENCES users (id) ON DELETE CASCADE
);

INSERT INTO projects_0023 (
    id,user_id,name,goal,description,status,start_date,due,color,
    next_action_task_id,deleted_at,created_at,updated_at,version,manual_position
)
SELECT id,user_id,name,goal,description,status,start_date,due,color,
       next_action_task_id,deleted_at,created_at,updated_at,version,manual_position
FROM projects;

DROP TABLE projects;
ALTER TABLE projects_0023 RENAME TO projects;
CREATE INDEX idx_projects_user_updated ON projects (user_id, updated_at, id);
CREATE INDEX idx_projects_user_active ON projects (user_id, deleted_at, status);

UPDATE tasks SET project_id = saved.project_id
FROM project_task_links_0023 AS saved WHERE saved.id = tasks.id;
INSERT INTO project_milestones SELECT * FROM project_milestones_0023;
UPDATE news_project_reports SET project_id = saved.project_id
FROM project_report_links_0023 AS saved
WHERE saved.user_id = news_project_reports.user_id
      AND saved.project_key = news_project_reports.project_key
      AND saved.period = news_project_reports.period
      AND saved.report_date = news_project_reports.report_date;

DROP TABLE project_task_links_0023;
DROP TABLE project_milestones_0023;
DROP TABLE project_report_links_0023;
