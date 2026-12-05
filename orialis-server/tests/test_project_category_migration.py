"""Exercise the real 0023 SQL with foreign keys enabled inside a transaction."""

import sqlite3
import unittest
from pathlib import Path


MIGRATIONS = Path(__file__).resolve().parents[1] / "migrations"
UPGRADE = (MIGRATIONS / "0023_project_category.sql").read_text(encoding="utf-8")


class ProjectCategoryMigrationTest(unittest.TestCase):
    def setUp(self):
        self.db = sqlite3.connect(":memory:")
        self.db.execute("PRAGMA foreign_keys=ON")
        for path in sorted(MIGRATIONS.glob("*.sql")):
            if int(path.name.split("_", 1)[0]) <= 22:
                self.db.executescript(path.read_text(encoding="utf-8"))
        self.db.execute("INSERT INTO users (id,username,password_hash) VALUES ('owner','owner','test')")
        for i, status in enumerate(["active", "completed", "archived"]):
            self.db.execute(
                """INSERT INTO projects
                (id,user_id,name,goal,description,status,start_date,due,color,
                 next_action_task_id,deleted_at,created_at,updated_at,version,manual_position)
                VALUES (?,'owner','Name','Goal','Description',?,'2026-01-01','2026-12-01',
                        '#123456','task',?,'2026-01-01','2026-10-01',9,42)""",
                (f"p{i}", status, "2026-10-01" if i == 2 else None),
            )
        self.db.executescript("""
            INSERT INTO tasks (id,user_id,title,project_id,version,manual_position,deleted_at)
            VALUES ('task','owner','Task','p0',4,7,'2026-10-01'),
                   ('unlinked','owner','Unlinked',NULL,1,NULL,NULL);
            INSERT INTO project_milestones
                (id,project_id,title,completed,completed_at,position,deleted_at,version)
            VALUES ('m0','p0','Milestone',1,'2026-09-01',3,NULL,5),
                   ('m1','p2','Deleted milestone',0,NULL,7,'2026-10-01',6);
            INSERT INTO news_project_reports
                (user_id,project_key,project_id,period,report_date,report_json,source,task_id,generated_at,updated_at)
            VALUES ('owner','key','p2','daily','2026-10-01','{"keep":true}','test','report','2026-10-01','2026-10-01'),
                   ('owner','',NULL,'daily','2026-10-01','{}','test','other','2026-10-01','2026-10-01');
            INSERT INTO sync_events
                (id,user_id,cursor,entity_type,entity_id,operation,entity_version,payload_json)
            VALUES ('event','owner',1,'project','p0','upsert',9,'{"id":"p0","status":"active"}');
        """)
        self.project_columns = [r[1] for r in self.db.execute("PRAGMA table_info(projects)")]
        self.before = self.dump()

    def tearDown(self):
        self.db.close()

    def dump(self):
        return {
            table: self.db.execute(f"SELECT {columns} FROM {table} ORDER BY rowid").fetchall()
            for table, columns in [
                ("projects", ",".join(self.project_columns)),
                ("tasks", "*"),
                ("project_milestones", "*"),
                ("news_project_reports", "*"),
                ("sync_events", "*"),
            ]
        }

    def upgrade(self):
        self.db.executescript("BEGIN;\n" + UPGRADE + "\nCOMMIT;")

    def test_upgrade_preserves_all_columns_children_events_and_foreign_keys(self):
        self.upgrade()
        self.assertEqual(self.dump(), self.before)
        self.assertEqual(self.db.execute("SELECT DISTINCT category FROM projects").fetchall(), [("general",)])
        self.assertEqual(self.db.execute("PRAGMA foreign_keys").fetchone(), (1,))
        self.assertEqual(self.db.execute("PRAGMA foreign_key_check").fetchall(), [])
        self.assertEqual(
            {r[1] for r in self.db.execute("PRAGMA index_list(projects)")},
            {"sqlite_autoindex_projects_1", "idx_projects_user_updated", "idx_projects_user_active"},
        )
        for status in ["not_started", "active", "completed", "archived"]:
            self.db.execute("UPDATE projects SET status=? WHERE id='p0'", (status,))
        with self.assertRaises(sqlite3.IntegrityError):
            self.db.execute("UPDATE projects SET status='pending' WHERE id='p0'")
        self.db.execute("INSERT INTO projects(id,user_id,name,status) VALUES ('new','owner','New','not_started')")
        self.assertEqual(self.db.execute("SELECT category FROM projects WHERE id='new'").fetchone(), ("general",))
        self.db.execute("UPDATE projects SET category='future_category-v2' WHERE id='new'")
        with self.assertRaises(sqlite3.IntegrityError):
            self.db.execute("UPDATE projects SET category=NULL WHERE id='new'")
        self.db.execute("DELETE FROM projects WHERE id='p0'")
        self.assertEqual(self.db.execute("SELECT project_id FROM tasks WHERE id='task'").fetchone(), (None,))
        self.assertEqual(self.db.execute("SELECT COUNT(*) FROM project_milestones WHERE project_id='p0'").fetchone(), (0,))

    def test_failure_during_restore_rolls_back_schema_and_all_data(self):
        self.db.executescript("""CREATE TRIGGER fail_restore BEFORE INSERT ON project_milestones
            BEGIN SELECT RAISE(ABORT, 'injected restore failure'); END;""")
        with self.assertRaisesRegex(sqlite3.IntegrityError, "injected restore failure"):
            self.upgrade()
        self.db.rollback()
        self.assertEqual(self.dump(), self.before)
        self.assertNotIn("category", [r[1] for r in self.db.execute("PRAGMA table_info(projects)")])
        self.assertEqual(self.db.execute("PRAGMA foreign_key_check").fetchall(), [])
        self.assertEqual(self.db.execute("SELECT name FROM sqlite_temp_schema WHERE type='table'").fetchall(), [])


if __name__ == "__main__":
    unittest.main()
