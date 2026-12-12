-- 将历史扫描遗留的未绑定文件自动发布到海报墙，消除待处理中间表积压。
DO $$
DECLARE
    rec RECORD;
    stem text;
    raw_key text;
    v_label text;
    w_id bigint;
    v_id bigint;
BEGIN
    FOR rec IN
        SELECT f.id, f.logical_path, f.path_hash, f.definition
        FROM media_files f
        WHERE f.version_id IS NULL
          AND f.availability = 'active'
    LOOP
        stem := btrim(regexp_replace(regexp_replace(rec.logical_path, '^.*/', ''), '\.[^.]+$', ''));
        IF stem = '' THEN
            stem := '未命名视频';
        END IF;
        raw_key := 'RAW_' || upper(lpad(to_hex(rec.path_hash), 16, '0'));
        v_label := coalesce(nullif(btrim(rec.definition), ''), '原盘');

        INSERT INTO media_works(number, number_key, title, content_type, publication_state)
        VALUES('本地视频', raw_key, stem, 'unidentified', 'published')
        ON CONFLICT(number_key) DO UPDATE SET updated_at = media_works.updated_at
        RETURNING id INTO w_id;

        INSERT INTO media_versions(work_id, version_key, label)
        VALUES(w_id, raw_key, v_label)
        ON CONFLICT(work_id, version_key) DO UPDATE SET label = media_versions.label
        RETURNING id INTO v_id;

        UPDATE media_files
        SET version_id = v_id,
            part_no = 1,
            match_state = 'bound',
            match_reason = NULL
        WHERE id = rec.id AND version_id IS NULL;
    END LOOP;
END $$;
