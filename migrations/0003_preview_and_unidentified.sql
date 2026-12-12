-- 允许在 media_images 中分别存放播放抽帧动态预览 GIF (preview) 与静态封面回退图 (preview_still)，
-- 避免覆盖已有的外网刮削主海报 (poster / thumb)。
ALTER TABLE media_images DROP CONSTRAINT IF EXISTS media_images_kind_check;
ALTER TABLE media_images ADD CONSTRAINT media_images_kind_check
    CHECK (kind IN ('poster', 'thumb', 'extrafanart', 'preview', 'preview_still'));
