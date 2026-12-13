-- 对齐 rx-emby 登录设备凭据记录：补充 device_name / client_name 与活跃令牌索引
ALTER TABLE access_tokens
    ADD COLUMN IF NOT EXISTS device_name text NOT NULL DEFAULT '',
    ADD COLUMN IF NOT EXISTS client_name text NOT NULL DEFAULT '';

CREATE INDEX IF NOT EXISTS access_tokens_active_user_idx
    ON access_tokens(user_id, last_used_at DESC)
    WHERE revoked_at IS NULL;
