"""Run the real upgrade against legacy owners without reassigning business rows."""
import sqlite3
import unittest
from pathlib import Path

MIGRATIONS = Path(__file__).resolve().parents[1] / "migrations"


class PersonalWorkspaceMigrationTest(unittest.TestCase):
    def test_legacy_ownership_and_new_user_initialization(self):
        with sqlite3.connect(":memory:") as db:
            db.execute("PRAGMA foreign_keys=ON")
            for path in sorted(MIGRATIONS.glob("*.sql")):
                if int(path.name.split("_", 1)[0]) < 24:
                    db.executescript(path.read_text(encoding="utf-8"))
            db.executescript("""
                INSERT INTO users(id,username,password_hash) VALUES ('a','a','test'),('b','b','test');
                INSERT INTO tasks(id,user_id,title) VALUES ('task-a','a','Private A'),('task-b','b','Private B');
            """)
            before = db.execute("SELECT * FROM tasks ORDER BY id").fetchall()
            db.executescript((MIGRATIONS / "0024_personal_workspaces.sql").read_text(encoding="utf-8"))
            self.assertEqual(before, db.execute("SELECT * FROM tasks ORDER BY id").fetchall())
            self.assertEqual(db.execute("SELECT owner_user_id FROM workspaces ORDER BY owner_user_id").fetchall(), [('a',), ('b',)])
            db.execute("INSERT INTO users(id,username,password_hash) VALUES ('c','c','test')")
            self.assertEqual(db.execute("SELECT count(*) FROM workspaces WHERE owner_user_id='c'").fetchone(), (1,))
            self.assertEqual(db.execute("SELECT count(*) FROM user_preferences").fetchone(), (3,))
            with self.assertRaises(sqlite3.IntegrityError):
                db.execute("INSERT INTO workspaces(id,owner_user_id) VALUES ('second','a')")
            with self.assertRaises(sqlite3.IntegrityError):
                db.execute("UPDATE users SET status='unknown' WHERE id='a'")
            self.assertEqual(db.execute("PRAGMA foreign_key_check").fetchall(), [])


if __name__ == "__main__":
    unittest.main()
