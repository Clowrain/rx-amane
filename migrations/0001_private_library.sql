CREATE TABLE users (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    singleton boolean UNIQUE NOT NULL DEFAULT true CHECK (singleton),
    username text NOT NULL,
    password_hash bytea NOT NULL,
    salt bytea NOT NULL,
    server_id text NOT NULL,
    source_revision text NOT NULL
);

CREATE TABLE access_tokens (
    digest bytea PRIMARY KEY,
    user_id bigint NOT NULL REFERENCES users,
    device text NOT NULL,
    last_used_at timestamptz NOT NULL DEFAULT now(),
    revoked_at timestamptz
);

CREATE TABLE scan_roots (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    logical_path text UNIQUE NOT NULL,
    enabled boolean NOT NULL DEFAULT true,
    source_revision text NOT NULL
);
CREATE TABLE scan_runs (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    root_id bigint NOT NULL REFERENCES scan_roots,
    source_revision text NOT NULL,
    status text NOT NULL CHECK (status IN ('running','completed','partial','failed','cancelled')),
    started_at timestamptz NOT NULL DEFAULT now(),
    finished_at timestamptz,
    scanned_count bigint NOT NULL DEFAULT 0,
    failure_kind text
);
CREATE UNIQUE INDEX one_scan_per_root ON scan_runs(root_id) WHERE status='running';

CREATE TABLE media_works (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    number text NOT NULL,
    number_key text UNIQUE NOT NULL,
    title text NOT NULL,
    content_type text,
    publication_state text NOT NULL DEFAULT 'draft' CHECK (publication_state IN ('draft','published')),
    updated_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX published_works ON media_works(updated_at DESC,id) WHERE publication_state='published';

CREATE TABLE media_versions (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    work_id bigint NOT NULL REFERENCES media_works,
    version_key text NOT NULL,
    label text NOT NULL,
    priority integer NOT NULL DEFAULT 0,
    expected_parts integer CHECK (expected_parts>=1),
    UNIQUE(work_id,version_key)
);
CREATE INDEX version_order ON media_versions(work_id,priority DESC,id);

CREATE TABLE media_files (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    root_id bigint NOT NULL REFERENCES scan_roots,
    logical_path text NOT NULL,
    path_hash bigint NOT NULL,
    remote_id text,
    size_bytes bigint,
    modified_at timestamptz,
    last_seen_run_id bigint NOT NULL REFERENCES scan_runs,
    availability text NOT NULL DEFAULT 'active' CHECK (availability IN ('active','missing')),
    match_state text NOT NULL DEFAULT 'pending' CHECK (match_state IN ('pending','review','bound')),
    binding_locked boolean NOT NULL DEFAULT false,
    version_id bigint REFERENCES media_versions,
    part_no integer CHECK (part_no>=1),
    container text NOT NULL,
    CHECK ((version_id IS NULL)=(part_no IS NULL)),
    CHECK ((version_id IS NOT NULL)=(match_state='bound')),
    UNIQUE(root_id,logical_path)
);
CREATE UNIQUE INDEX active_parts ON media_files(version_id,part_no) WHERE availability='active';
CREATE INDEX active_paths ON media_files(path_hash,logical_path) WHERE availability='active';
CREATE INDEX scan_seen ON media_files(root_id,last_seen_run_id);

CREATE TABLE media_subtitles (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    file_id bigint NOT NULL REFERENCES media_files,
    source text NOT NULL CHECK(source IN ('alist','xunlei','subtitlecat')),
    logical_path text,
    path_hash bigint,
    cache_key text,
    language text NOT NULL,
    format text NOT NULL,
    track_order integer NOT NULL CHECK (track_order>=0),
    CHECK (CASE WHEN source='alist' THEN logical_path IS NOT NULL AND path_hash IS NOT NULL AND cache_key IS NULL
                ELSE logical_path IS NULL AND path_hash IS NULL AND cache_key IS NOT NULL END),
    UNIQUE(file_id,logical_path), UNIQUE(file_id,cache_key), UNIQUE(file_id,track_order)
);
CREATE TABLE play_histories (
    user_id bigint NOT NULL REFERENCES users,
    version_id bigint NOT NULL REFERENCES media_versions,
    part_no integer NOT NULL,
    file_id bigint NOT NULL REFERENCES media_files,
    position_ticks bigint NOT NULL,
    runtime_ticks bigint,
    is_played boolean NOT NULL,
    last_played_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY(user_id,version_id,part_no)
);
CREATE INDEX resume_order ON play_histories(user_id,last_played_at DESC);

CREATE VIEW active_files AS
SELECT f.*, r.logical_path AS root_path
FROM media_files f JOIN scan_roots r ON r.id=f.root_id
WHERE r.enabled AND f.availability='active'
  AND starts_with(f.logical_path,r.logical_path || '/')
  AND r.source_revision=(SELECT source_revision FROM users);

-- 首段缺失的版本不参与起播，也不通过路径接口单独发布后续段。
CREATE VIEW playable_files AS
SELECT f.*,v.work_id,v.label,v.priority,v.expected_parts,w.number,w.title
FROM active_files f JOIN media_versions v ON v.id=f.version_id
JOIN media_works w ON w.id=v.work_id
WHERE w.publication_state='published'
  AND EXISTS (SELECT 1 FROM active_files first_part
              WHERE first_part.version_id=v.id AND first_part.part_no=1);

CREATE VIEW source_details AS
SELECT f.*, greatest(f.expected_parts, (SELECT max(part_no) FROM media_files WHERE version_id=f.version_id)) AS parts,
       coalesce(h.position_ticks,0) AS position_ticks,h.runtime_ticks,coalesce(h.is_played,false) AS is_played,h.last_played_at,
       coalesce((SELECT jsonb_agg(jsonb_build_object('path',s.logical_path,'format',s.format,'language',s.language,'index',s.track_order+2)
                     ORDER BY s.track_order)
                 FROM media_subtitles s WHERE s.file_id=f.id AND s.source='alist'
                   AND starts_with(s.logical_path,f.root_path || '/')),'[]'::jsonb) AS subtitles
FROM playable_files f LEFT JOIN play_histories h ON h.version_id=f.version_id AND h.part_no=f.part_no
AND h.user_id=(SELECT id FROM users);
