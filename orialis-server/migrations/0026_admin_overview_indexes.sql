-- admin/overview aggregates MAX() over these predicates; without indexes the
-- production news_publish_tasks scan (~200k rows) took >100s.
CREATE INDEX IF NOT EXISTS idx_news_publish_tasks_status_finished
    ON news_publish_tasks(status, finished_at);
CREATE INDEX IF NOT EXISTS idx_news_cache_stale_updated
    ON news_cache(stale, updated_at);
