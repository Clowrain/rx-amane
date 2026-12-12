ALTER TABLE media_files
    ADD COLUMN candidates text[] NOT NULL DEFAULT '{}',
    ADD COLUMN match_reason text,
    ADD COLUMN detected_part integer,
    ADD COLUMN definition text,
    ADD COLUMN subtitle_in_name boolean NOT NULL DEFAULT false;

CREATE TABLE studios (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    name text UNIQUE NOT NULL
);

CREATE TABLE series (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    name text UNIQUE NOT NULL
);

CREATE TABLE tags (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    name text NOT NULL,
    norm_key text UNIQUE NOT NULL
);

CREATE TABLE actors (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    name text NOT NULL,
    bio text,
    updated_at timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE actor_aliases (
    actor_id bigint NOT NULL REFERENCES actors ON DELETE CASCADE,
    alias text NOT NULL,
    alias_key text NOT NULL,
    PRIMARY KEY (actor_id, alias_key)
);
CREATE INDEX actor_aliases_key_idx ON actor_aliases(alias_key, actor_id);

ALTER TABLE media_works
    ADD COLUMN original_title text,
    ADD COLUMN plot text,
    ADD COLUMN release_date text,
    ADD COLUMN runtime_sec integer,
    ADD COLUMN studio_id bigint REFERENCES studios,
    ADD COLUMN publisher_id bigint REFERENCES studios,
    ADD COLUMN series_id bigint REFERENCES series,
    ADD COLUMN directors text[] NOT NULL DEFAULT '{}',
    ADD COLUMN scores jsonb NOT NULL DEFAULT '[]',
    ADD COLUMN external_ids jsonb NOT NULL DEFAULT '{}',
    ADD COLUMN source_urls jsonb NOT NULL DEFAULT '{}',
    ADD COLUMN metadata jsonb NOT NULL DEFAULT '{}',
    ADD COLUMN metadata_revision bigint NOT NULL DEFAULT 0;

CREATE TABLE work_actors (
    work_id bigint NOT NULL REFERENCES media_works ON DELETE CASCADE,
    actor_id bigint NOT NULL REFERENCES actors ON DELETE CASCADE,
    position integer NOT NULL DEFAULT 0,
    gender text,
    PRIMARY KEY (work_id, actor_id)
);
CREATE INDEX work_actors_actor_idx ON work_actors(actor_id, work_id);

CREATE TABLE work_tags (
    work_id bigint NOT NULL REFERENCES media_works ON DELETE CASCADE,
    tag_id bigint NOT NULL REFERENCES tags ON DELETE CASCADE,
    PRIMARY KEY (work_id, tag_id)
);
CREATE INDEX work_tags_tag_idx ON work_tags(tag_id, work_id);

CREATE TABLE scrape_tasks (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    work_id bigint REFERENCES media_works ON DELETE CASCADE,
    actor_id bigint REFERENCES actors ON DELETE CASCADE,
    CHECK ((work_id IS NOT NULL) <> (actor_id IS NOT NULL)),
    kind text NOT NULL DEFAULT 'scrape' CHECK (kind IN ('scrape','force','aggregate')),
    status text NOT NULL DEFAULT 'queued' CHECK (status IN ('queued','running','retry_wait','failed','succeeded')),
    attempts integer NOT NULL DEFAULT 0,
    generation bigint NOT NULL DEFAULT 0,
    lease_until timestamptz,
    next_run_at timestamptz NOT NULL DEFAULT now(),
    error_kind text,
    error_detail text,
    results jsonb NOT NULL DEFAULT '{}',
    updated_at timestamptz NOT NULL DEFAULT now()
);
CREATE UNIQUE INDEX scrape_tasks_active_work
    ON scrape_tasks(work_id, kind)
    WHERE work_id IS NOT NULL AND status IN ('queued','running','retry_wait');
CREATE UNIQUE INDEX scrape_tasks_active_actor
    ON scrape_tasks(actor_id, kind)
    WHERE actor_id IS NOT NULL AND status IN ('queued','running','retry_wait');
CREATE INDEX scrape_ready ON scrape_tasks(next_run_at, id) WHERE status IN ('queued','retry_wait');

CREATE TABLE scrape_snapshots (
    work_id bigint NOT NULL REFERENCES media_works ON DELETE CASCADE,
    site text NOT NULL,
    language text NOT NULL DEFAULT '',
    fetched_at timestamptz NOT NULL DEFAULT now(),
    parser_revision integer NOT NULL DEFAULT 1,
    payload jsonb NOT NULL,
    PRIMARY KEY (work_id, site, language)
);

CREATE TABLE work_fields (
    work_id bigint NOT NULL REFERENCES media_works ON DELETE CASCADE,
    field text NOT NULL,
    sources jsonb NOT NULL DEFAULT '[]',
    locked boolean NOT NULL DEFAULT false,
    locked_value jsonb,
    updated_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (work_id, field)
);

CREATE TABLE media_images (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    work_id bigint REFERENCES media_works ON DELETE CASCADE,
    actor_id bigint REFERENCES actors ON DELETE CASCADE,
    CHECK ((work_id IS NOT NULL) <> (actor_id IS NOT NULL)),
    kind text NOT NULL CHECK (kind IN ('poster','thumb','extrafanart')),
    position integer NOT NULL DEFAULT 0,
    source_site text NOT NULL,
    source_url text NOT NULL DEFAULT '',
    cache_key text NOT NULL,
    content_type text NOT NULL,
    revision bigint NOT NULL DEFAULT 1,
    status text NOT NULL DEFAULT 'ready' CHECK (status IN ('ready','failed'))
);
CREATE UNIQUE INDEX media_images_work_pos
    ON media_images(work_id, kind, position)
    WHERE work_id IS NOT NULL;
CREATE UNIQUE INDEX media_images_actor_pos
    ON media_images(actor_id, kind, position)
    WHERE actor_id IS NOT NULL;

CREATE TABLE system_configs (
    key text PRIMARY KEY,
    value jsonb NOT NULL,
    revision bigint NOT NULL DEFAULT 1,
    updated_at timestamptz NOT NULL DEFAULT now()
);

CREATE OR REPLACE VIEW source_details AS
SELECT f.*, greatest(f.expected_parts, (SELECT max(part_no) FROM media_files WHERE version_id=f.version_id)) AS parts,
       coalesce(h.position_ticks,0) AS position_ticks,h.runtime_ticks,coalesce(h.is_played,false) AS is_played,h.last_played_at,
       coalesce((SELECT jsonb_agg(jsonb_build_object(
                     'source',s.source,
                     'path',s.logical_path,
                     'cache_key',s.cache_key,
                     'format',s.format,
                     'language',s.language,
                     'index',s.track_order+2
                 ) ORDER BY s.track_order)
                 FROM media_subtitles s WHERE s.file_id=f.id
                   AND ((s.source='alist' AND starts_with(s.logical_path,f.root_path || '/'))
                     OR (s.source IN ('xunlei','subtitlecat') AND s.cache_key IS NOT NULL))),'[]'::jsonb) AS subtitles
FROM playable_files f LEFT JOIN play_histories h ON h.version_id=f.version_id AND h.part_no=f.part_no
AND h.user_id=(SELECT id FROM users);
