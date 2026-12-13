-- Emby API 完整兼容扩展：多用户收藏隔离、继续观看隐藏、播放计数、显示偏好、播放列表与合集
ALTER TABLE play_histories
    ADD COLUMN IF NOT EXISTS play_count integer NOT NULL DEFAULT 0,
    ADD COLUMN IF NOT EXISTS resume_hidden boolean NOT NULL DEFAULT false;

UPDATE play_histories
SET play_count = 1
WHERE is_played AND play_count = 0;

CREATE TABLE IF NOT EXISTS user_favorites (
    user_id bigint NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    work_id bigint NOT NULL REFERENCES media_works(id) ON DELETE CASCADE,
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (user_id, work_id)
);

INSERT INTO user_favorites (user_id, work_id, created_at)
SELECT u.id, w.id, coalesce(w.favorited_at, now())
FROM media_works w
CROSS JOIN (SELECT id FROM users ORDER BY id ASC LIMIT 1) u
WHERE w.is_favorite = true
ON CONFLICT DO NOTHING;

CREATE TABLE IF NOT EXISTS user_display_preferences (
    user_id bigint NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    client text NOT NULL,
    display_prefs_id text NOT NULL,
    prefs_json jsonb NOT NULL DEFAULT '{}'::jsonb,
    updated_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (user_id, client, display_prefs_id)
);

CREATE TABLE IF NOT EXISTS playlists (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    user_id bigint NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    name text NOT NULL,
    media_type text NOT NULL DEFAULT 'Video',
    is_locked boolean NOT NULL DEFAULT false,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS playlist_items (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    playlist_id bigint NOT NULL REFERENCES playlists(id) ON DELETE CASCADE,
    work_id bigint NOT NULL REFERENCES media_works(id) ON DELETE CASCADE,
    position integer NOT NULL DEFAULT 0,
    created_at timestamptz NOT NULL DEFAULT now(),
    UNIQUE (playlist_id, work_id)
);
CREATE INDEX IF NOT EXISTS playlist_items_order_idx ON playlist_items(playlist_id, position, id);

CREATE TABLE IF NOT EXISTS collections (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    user_id bigint REFERENCES users(id) ON DELETE SET NULL,
    name text NOT NULL,
    is_locked boolean NOT NULL DEFAULT false,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS collection_items (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    collection_id bigint NOT NULL REFERENCES collections(id) ON DELETE CASCADE,
    work_id bigint NOT NULL REFERENCES media_works(id) ON DELETE CASCADE,
    created_at timestamptz NOT NULL DEFAULT now(),
    UNIQUE (collection_id, work_id)
);
CREATE INDEX IF NOT EXISTS collection_items_order_idx ON collection_items(collection_id, id);
