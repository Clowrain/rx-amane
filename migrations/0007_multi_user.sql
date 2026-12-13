-- 支持多用户账号与独立播放历史：移除 users.singleton 约束，补充角色权限与外键级联删除，修复单行子查询视图
ALTER TABLE users
    DROP COLUMN IF EXISTS singleton,
    ADD COLUMN IF NOT EXISTS is_admin boolean NOT NULL DEFAULT false,
    ADD COLUMN IF NOT EXISTS created_at timestamptz NOT NULL DEFAULT now();

UPDATE users
SET is_admin = true
WHERE id = (SELECT id FROM users ORDER BY id ASC LIMIT 1);

CREATE UNIQUE INDEX IF NOT EXISTS users_username_lower_idx
    ON users (lower(username));

ALTER TABLE access_tokens
    DROP CONSTRAINT IF EXISTS access_tokens_user_id_fkey,
    ADD CONSTRAINT access_tokens_user_id_fkey
        FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE;

ALTER TABLE play_histories
    DROP CONSTRAINT IF EXISTS play_histories_user_id_fkey,
    ADD CONSTRAINT play_histories_user_id_fkey
        FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE;

CREATE OR REPLACE VIEW active_files AS
SELECT f.id,
       f.root_id,
       f.logical_path,
       f.path_hash,
       f.remote_id,
       f.size_bytes,
       f.modified_at,
       f.last_seen_run_id,
       f.availability,
       f.match_state,
       f.binding_locked,
       f.version_id,
       f.part_no,
       f.container,
       r.logical_path AS root_path
FROM media_files f
JOIN scan_roots r ON r.id = f.root_id
WHERE r.enabled
  AND f.availability = 'active'
  AND starts_with(f.logical_path, r.logical_path || '/')
  AND r.source_revision = (SELECT source_revision FROM users ORDER BY id ASC LIMIT 1);

CREATE OR REPLACE VIEW source_files AS
SELECT f.*,
       greatest(
           f.expected_parts,
           (SELECT max(part_no) FROM media_files WHERE version_id = f.version_id)
       ) AS parts,
       coalesce((
           SELECT jsonb_agg(jsonb_build_object(
               'source', s.source,
               'path', s.logical_path,
               'cache_key', s.cache_key,
               'format', s.format,
               'language', s.language,
               'index', s.track_order + 2
           ) ORDER BY s.track_order)
           FROM media_subtitles s
           WHERE s.file_id = f.id
             AND ((s.source = 'alist' AND starts_with(s.logical_path, f.root_path || '/'))
               OR (s.source IN ('xunlei', 'subtitlecat') AND s.cache_key IS NOT NULL))
       ), '[]'::jsonb) AS subtitles
FROM playable_files f;

CREATE OR REPLACE VIEW source_details AS
SELECT f.*,
       greatest(
           f.expected_parts,
           (SELECT max(part_no) FROM media_files WHERE version_id = f.version_id)
       ) AS parts,
       coalesce(h.position_ticks, 0) AS position_ticks,
       h.runtime_ticks,
       coalesce(h.is_played, false) AS is_played,
       h.last_played_at,
       coalesce((
           SELECT jsonb_agg(jsonb_build_object(
               'source', s.source,
               'path', s.logical_path,
               'cache_key', s.cache_key,
               'format', s.format,
               'language', s.language,
               'index', s.track_order + 2
           ) ORDER BY s.track_order)
           FROM media_subtitles s
           WHERE s.file_id = f.id
             AND ((s.source = 'alist' AND starts_with(s.logical_path, f.root_path || '/'))
               OR (s.source IN ('xunlei', 'subtitlecat') AND s.cache_key IS NOT NULL))
       ), '[]'::jsonb) AS subtitles
FROM playable_files f
LEFT JOIN play_histories h
  ON h.version_id = f.version_id
 AND h.part_no = f.part_no
 AND h.user_id = (SELECT id FROM users ORDER BY id ASC LIMIT 1);
