-- 为 115 跨子目录移动对账补充缺失文件查询部分索引，加速同根目录下按 remote_id 或文件特征匹配迁移
CREATE INDEX IF NOT EXISTS media_files_missing_remote_idx
    ON media_files(root_id, remote_id)
    WHERE availability = 'missing' AND remote_id IS NOT NULL AND version_id IS NOT NULL;

CREATE INDEX IF NOT EXISTS media_files_missing_container_size_idx
    ON media_files(root_id, container, size_bytes)
    WHERE availability = 'missing' AND version_id IS NOT NULL;
