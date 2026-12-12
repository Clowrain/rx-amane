-- 个人收藏与自定义标签（与外网刮削的 work_tags 严格隔离，重刮不会覆盖个人标签）
ALTER TABLE media_works
    ADD COLUMN IF NOT EXISTS is_favorite boolean NOT NULL DEFAULT false,
    ADD COLUMN IF NOT EXISTS favorited_at timestamptz;

CREATE INDEX IF NOT EXISTS favorite_works_idx
    ON media_works(favorited_at DESC, id DESC)
    WHERE is_favorite;

CREATE TABLE IF NOT EXISTS custom_tags (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    name text NOT NULL,
    norm_key text UNIQUE NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS work_custom_tags (
    work_id bigint NOT NULL REFERENCES media_works ON DELETE CASCADE,
    tag_id bigint NOT NULL REFERENCES custom_tags ON DELETE CASCADE,
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (work_id, tag_id)
);

CREATE INDEX IF NOT EXISTS work_custom_tags_tag_idx
    ON work_custom_tags(tag_id, work_id);
