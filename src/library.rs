use crate::{alist, auth::{self, Owner}, emby_compat, path_hash, valid_path, App, Result, BAD, MISSING};
use axum::{
    extract::{Path, State},
    http::StatusCode,
    routing::{get, post},
    Extension, Json, Router,
};
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::{postgres::PgArguments, Arguments, Encode, Postgres, types::Json as DbJson};
use std::collections::{HashMap, HashSet};
use xxhash_rust::xxh3::xxh3_64;

pub fn routes() -> Router<App> {
    Router::new()
        .route("/Users/:user/Views", get(views))
        .route("/Users/:user/Items/Root", get(root))
        .route("/Users/:user/Items", get(items))
        .route("/Items", get(items))
        .route("/Users/:user/Items/Latest", get(latest))
        .route("/Users/:user/Items/Resume", get(resume))
        .route("/Users/:user/Items/Counts", get(counts))
        .route("/Items/Counts", get(counts))
        .route("/Users/:user/Items/:item", get(detail))
        .route("/Items/:item", get(detail).delete(emby_compat::delete_emby_item))
        .route("/Videos/:item/AdditionalParts", get(additional))
        .route("/Users/:user/Videos/:item/AdditionalParts", get(additional))
        .route(
            "/Users/:user/PlayedItems/:item",
            post(mark_played).delete(unmark_played),
        )
        .route(
            "/Users/:user/FavoriteItems/:item",
            post(favorite_item).delete(unfavorite_item),
        )
        .route("/Users/:user/Items/:item/UserData", post(post_user_data))
        .route(
            "/Users/:user/Items/:item/HideFromResume",
            post(post_hide_from_resume),
        )
        .route("/Search/Hints", get(search))
}

/// 动态参数化 SQL 构建器（与 rx-emby 保持一致：仅拼接生效谓词，严格一一绑定 `$N`）。
pub(crate) struct DynSql {
    pub sql: String,
    pub args: PgArguments,
    pub n: usize,
}

impl DynSql {
    pub fn new(initial: &str) -> Self {
        Self {
            sql: initial.to_owned(),
            args: PgArguments::default(),
            n: 0,
        }
    }

    pub fn push(&mut self, sql: &str) {
        self.sql.push_str(sql);
    }

    pub fn next_param(&self) -> String {
        format!("${}", self.n + 1)
    }

    pub fn bind<T>(&mut self, value: T) -> Result<String>
    where
        T: Encode<'static, Postgres> + sqlx::Type<Postgres> + 'static,
    {
        self.n += 1;
        self.args
            .add(value)
            .map_err(|_| crate::Error(StatusCode::INTERNAL_SERVER_ERROR))?;
        Ok(format!("${}", self.n))
    }

    pub fn push_bind_push<T>(&mut self, prefix: &str, value: T, suffix: &str) -> Result<String>
    where
        T: Encode<'static, Postgres> + sqlx::Type<Postgres> + 'static,
    {
        self.push(prefix);
        let p = self.bind(value)?;
        self.push(&p);
        self.push(suffix);
        Ok(p)
    }
}

pub(crate) fn stable_tag_id(prefix: &str, name: &str) -> String {
    format!("{prefix}_{:016x}", xxh3_64(name.as_bytes()))
}

pub(crate) const SUBLIB_ROOT_ID: &str = "lib_root";

/// 从文件逻辑路径提取所属扫描根目录下的第一级子目录名；直接位于根目录下的文件返回空串 `""`。
pub(crate) fn sublibrary_name_from_paths<'a>(root_path: &str, logical_path: &'a str) -> Option<&'a str> {
    let base = root_path.trim_end_matches('/');
    let rel = logical_path.strip_prefix(base)?.strip_prefix('/')?;
    if rel.is_empty() {
        return None;
    }
    Some(match rel.split_once('/') {
        Some((first, _)) => first,
        None => "",
    })
}

pub(crate) fn sublibrary_id(raw_name: &str) -> String {
    if raw_name.is_empty() {
        SUBLIB_ROOT_ID.to_owned()
    } else {
        format!("lib_dir_{:016x}", xxh3_64(raw_name.as_bytes()))
    }
}

pub(crate) fn sublibrary_display_name(raw_name: &str) -> &str {
    if raw_name.is_empty() {
        "根目录"
    } else {
        raw_name
    }
}

pub(crate) fn sublibrary_id_from_paths(root_path: &str, logical_path: &str) -> String {
    sublibrary_name_from_paths(root_path, logical_path)
        .map(sublibrary_id)
        .unwrap_or_else(|| "movies".to_owned())
}

pub(crate) fn is_sublibrary_id(id: &str) -> bool {
    id == SUBLIB_ROOT_ID || id.starts_with("lib_dir_")
}

#[derive(Clone, Debug)]
pub(crate) struct SubLibrary {
    pub id: String,
    pub raw_name: String,
    pub name: String,
    pub count: i64,
    pub tag_rev: i64,
}

pub(crate) const SUBLIB_SQL_FROM_FILES: &str = "CASE
    WHEN position('/' in substring(pf.logical_path from length(pf.root_path) + 2)) > 0
    THEN split_part(substring(pf.logical_path from length(pf.root_path) + 2), '/', 1)
    ELSE ''
END";

pub(crate) async fn list_sublibraries(
    db: &sqlx::PgPool,
    published_only: bool,
) -> Result<Vec<SubLibrary>> {
    let rows: Vec<(String, i64, i64)> = if published_only {
        sqlx::query_as(&format!(
            "SELECT sub_name, COUNT(DISTINCT work_id)::bigint AS item_count,
                    COALESCE(MAX(work_id), 0)::bigint AS tag_rev
             FROM (
                 SELECT pf.work_id, {SUBLIB_SQL_FROM_FILES} AS sub_name
                 FROM playable_files pf
                 WHERE pf.part_no = 1
             ) t
             GROUP BY sub_name
             ORDER BY (sub_name = '') ASC, sub_name ASC"
        ))
        .fetch_all(db)
        .await?
    } else {
        sqlx::query_as(&format!(
            "SELECT sub_name, COUNT(DISTINCT work_id)::bigint AS item_count,
                    COALESCE(MAX(work_id), 0)::bigint AS tag_rev
             FROM (
                 SELECT v.work_id, {SUBLIB_SQL_FROM_FILES} AS sub_name
                 FROM active_files pf
                 JOIN media_versions v ON v.id = pf.version_id
                 WHERE pf.part_no = 1
             ) t
             GROUP BY sub_name
             ORDER BY (sub_name = '') ASC, sub_name ASC"
        ))
        .fetch_all(db)
        .await?
    };

    Ok(rows
        .into_iter()
        .map(|(raw_name, count, tag_rev)| SubLibrary {
            id: sublibrary_id(&raw_name),
            name: sublibrary_display_name(&raw_name).to_owned(),
            raw_name,
            count,
            tag_rev,
        })
        .collect())
}

pub(crate) async fn find_sublibrary_by_id(
    db: &sqlx::PgPool,
    lib_id: &str,
    published_only: bool,
) -> Result<Option<SubLibrary>> {
    Ok(list_sublibraries(db, published_only)
        .await?
        .into_iter()
        .find(|lib| lib.id == lib_id))
}

fn split_csv_or_pipe(raw: Option<&str>) -> Vec<String> {
    raw.unwrap_or("")
        .split(['|', ','])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

#[derive(Deserialize)]
pub struct Subtitle {
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub cache_key: Option<String>,
    pub format: String,
    pub language: String,
    pub index: i32,
}

#[derive(sqlx::FromRow)]
pub struct Source {
    pub id: i64,
    pub work_id: i64,
    pub version_id: i64,
    pub part_no: i32,
    pub logical_path: String,
    pub root_path: String,
    pub size_bytes: Option<i64>,
    pub container: String,
    pub subtitles: DbJson<Vec<Subtitle>>,
    pub position_ticks: i64,
    pub runtime_ticks: Option<i64>,
    pub is_played: bool,
    pub play_count: i32,
    last_played_at: Option<DateTime<Utc>>,
    label: String,
    pub title: String,
    number: String,
    parts: i32,
}

impl Source {
    pub fn item(&self) -> String {
        format!("work_{}", self.work_id)
    }
    pub fn source(&self) -> String {
        format!("src_{}", self.id)
    }
    fn name(&self) -> String {
        if self.parts > 1 {
            format!("{} · 第 {} / {} 段", self.label, self.part_no, self.parts)
        } else {
            self.label.clone()
        }
    }
    fn progress(&self) -> Value {
        json!({
            "PlaybackPositionTicks": if self.is_played { 0 } else { self.position_ticks },
            "Played": self.is_played,
            "LastPlayedDate": self.last_played_at,
            "PlayCount": if self.play_count > 0 { self.play_count } else { i32::from(self.is_played) }
        })
    }
    pub fn media(&self, owner: &Owner, session: &str) -> Value {
        let item = self.item();
        let src = self.source();
        let token = &owner.token;
        let mut streams = vec![
            json!({"Type":"Video","Index":0,"Codec":"h264","IsDefault":true,"IsExternal":false}),
            json!({"Type":"Audio","Index":1,"Codec":"aac","IsDefault":true,"IsExternal":false}),
        ];
        for s in self.subtitles.iter() {
            let language = if s.language.starts_with("zh") {
                "chi"
            } else {
                &s.language
            };
            let display_title = s
                .path
                .as_deref()
                .and_then(|p| p.rsplit('/').next())
                .map(str::to_owned)
                .unwrap_or_else(|| {
                    format!(
                        "{} ({})",
                        match s.source.as_deref() {
                            Some("xunlei") => "迅雷字幕",
                            Some("subtitlecat") => "SubtitleCat",
                            _ => "外挂字幕",
                        },
                        s.language
                    )
                });
            streams.push(json!({"Index":s.index,"Type":"Subtitle","Codec":s.format,"Language":language,
                "IsExternal":true,"IsTextSubtitleStream":true,"IsDefault":s.index==2,"IsForced":false,
                "SupportsExternalStream":true,"DeliveryMethod":"External",
                "DisplayTitle":display_title,
                "DeliveryUrl":format!("/Videos/{item}/{src}/Subtitles/{}/Stream.{}?api_key={token}",s.index,s.format)}));
        }
        json!({"Id":src,"Name":self.name(),"Type":"Default","Protocol":"File","Container":self.container,
            "Size":self.size_bytes,"SupportsDirectPlay":true,"SupportsDirectStream":true,"SupportsTranscoding":false,
            "IsRemote":false,"RequiresOpening":false,"RequiresClosing":false,"MediaStreams":streams,
            "Path":format!("/d{}",alist::encode(&self.logical_path)),
            "DirectStreamUrl":format!("/Videos/{item}/stream?MediaSourceId={src}&Static=true&PlaySessionId={session}&api_key={token}"),
            "RunTimeTicks":self.runtime_ticks,"UserData":self.progress(),"PartNumber":self.part_no,"Version":self.label})
    }

    fn part(&self, app: &App, owner: &Owner) -> Value {
        json!({"Id":self.source(),"Name":self.name(),"ServerId":app.server_id,"Type":"Movie","MediaType":"Video",
            "ParentId":self.item(),"IsFolder":false,"PartNumber":self.part_no,"Version":self.label,"UserData":self.progress(),
            "RunTimeTicks":self.runtime_ticks,"MediaSources":[self.media(owner,"")]})
    }
}

pub fn source_id(value: &str) -> Result<i64> {
    value
        .strip_prefix("src_")
        .unwrap_or(value)
        .parse()
        .map_err(|_| BAD)
}

pub(crate) async fn resolve_work_id(app: &App, raw: &str) -> Result<Option<i64>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if let Some(wid) = trimmed
        .strip_prefix("work_")
        .or_else(|| trimmed.strip_prefix("media_"))
    {
        return Ok(wid.parse::<i64>().ok().filter(|id| *id > 0));
    }
    if let Some(sid) = trimmed
        .strip_prefix("src_")
        .and_then(|s| s.parse::<i64>().ok())
    {
        let wid: Option<i64> =
            sqlx::query_scalar("SELECT work_id FROM source_files WHERE id = $1 LIMIT 1")
                .bind(sid)
                .fetch_optional(&app.db)
                .await?;
        return Ok(wid);
    }
    Ok(trimmed.parse::<i64>().ok().filter(|id| *id > 0))
}

pub async fn resolve_source(
    app: &App,
    user_id: i64,
    item: &str,
    source: Option<&str>,
) -> Result<Source> {
    let (work, file) = if let Some(id) = item
        .strip_prefix("work_")
        .or_else(|| item.strip_prefix("media_"))
    {
        (
            Some(id.parse::<i64>().map_err(|_| BAD)?),
            source.map(source_id).transpose()?,
        )
    } else {
        let id = source_id(item)?;
        if source.map(source_id).transpose()?.is_some_and(|s| s != id) {
            return Err(MISSING);
        }
        (None, Some(id))
    };
    sqlx::query_as(
        "SELECT f.*,
                coalesce(h.position_ticks, 0) AS position_ticks,
                h.runtime_ticks,
                coalesce(h.is_played, false) AS is_played,
                coalesce(h.play_count, 0) AS play_count,
                h.last_played_at
         FROM source_files f
         LEFT JOIN play_histories h
           ON h.version_id = f.version_id AND h.part_no = f.part_no AND h.user_id = $3
         WHERE ($1::bigint IS NULL OR f.work_id = $1)
           AND (CASE WHEN $2::bigint IS NULL THEN f.part_no = 1 ELSE f.id = $2 END)
         ORDER BY f.priority DESC, f.version_id LIMIT 1",
    )
    .bind(work)
    .bind(file)
    .bind(user_id)
    .fetch_optional(&app.db)
    .await?
    .ok_or(MISSING)
}

pub async fn by_path(app: &App, user_id: i64, path: &str) -> Result<Source> {
    if !valid_path(path) {
        return Err(BAD);
    }
    sqlx::query_as(
        "SELECT f.*,
                coalesce(h.position_ticks, 0) AS position_ticks,
                h.runtime_ticks,
                coalesce(h.is_played, false) AS is_played,
                coalesce(h.play_count, 0) AS play_count,
                h.last_played_at
         FROM source_files f
         LEFT JOIN play_histories h
           ON h.version_id = f.version_id AND h.part_no = f.part_no AND h.user_id = $3
         WHERE f.path_hash = $1 AND f.logical_path = $2",
    )
    .bind(path_hash(path))
    .bind(path)
    .bind(user_id)
    .fetch_optional(&app.db)
    .await?
    .ok_or(MISSING)
}

pub async fn sources(app: &App, user_id: i64, ids: &[i64]) -> Result<Vec<Source>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    Ok(sqlx::query_as(
        "SELECT f.*,
                coalesce(h.position_ticks, 0) AS position_ticks,
                h.runtime_ticks,
                coalesce(h.is_played, false) AS is_played,
                coalesce(h.play_count, 0) AS play_count,
                h.last_played_at
         FROM source_files f
         LEFT JOIN play_histories h
           ON h.version_id = f.version_id AND h.part_no = f.part_no AND h.user_id = $2
         WHERE f.work_id = ANY($1)
         ORDER BY array_position($1, f.work_id), f.priority DESC, f.version_id, f.part_no",
    )
    .bind(ids)
    .bind(user_id)
    .fetch_all(&app.db)
    .await?)
}

#[derive(sqlx::FromRow)]
struct WorkMeta {
    work_id: i64,
    original_title: Option<String>,
    plot: Option<String>,
    release_date: Option<String>,
    runtime_sec: Option<i32>,
    updated_at: DateTime<Utc>,
    studio: Option<String>,
    series: Option<String>,
    scores: DbJson<Value>,
    poster_rev: Option<i64>,
    thumb_rev: Option<i64>,
    preview_still_rev: Option<i64>,
    is_favorite: bool,
    actors: DbJson<Value>,
    tags: DbJson<Value>,
    custom_tags: DbJson<Value>,
}

async fn load_work_meta(app: &App, user_id: i64, ids: &[i64]) -> Result<HashMap<i64, WorkMeta>> {
    if ids.is_empty() {
        return Ok(Default::default());
    }
    let rows: Vec<WorkMeta> = sqlx::query_as(
        "SELECT w.id AS work_id, w.original_title, w.plot, w.release_date,
                w.runtime_sec, w.updated_at, st.name AS studio, se.name AS series, w.scores,
                EXISTS(SELECT 1 FROM user_favorites uf WHERE uf.user_id = $2 AND uf.work_id = w.id) AS is_favorite,
                (SELECT revision FROM media_images mi WHERE mi.work_id=w.id AND mi.kind='poster' AND mi.position=0 AND mi.status='ready' LIMIT 1) AS poster_rev,
                (SELECT revision FROM media_images mi WHERE mi.work_id=w.id AND mi.kind='thumb' AND mi.position=0 AND mi.status='ready' LIMIT 1) AS thumb_rev,
                (SELECT revision FROM media_images mi WHERE mi.work_id=w.id AND mi.kind='preview_still' AND mi.position=0 AND mi.status='ready' LIMIT 1) AS preview_still_rev,
                coalesce((SELECT jsonb_agg(a.name ORDER BY wa.position)
                          FROM work_actors wa JOIN actors a ON a.id=wa.actor_id WHERE wa.work_id=w.id), '[]'::jsonb) AS actors,
                coalesce((SELECT jsonb_agg(t.name ORDER BY t.id)
                          FROM work_tags wt JOIN tags t ON t.id=wt.tag_id WHERE wt.work_id=w.id), '[]'::jsonb) AS tags,
                coalesce((SELECT jsonb_agg(ct.name ORDER BY wct.created_at, ct.id)
                          FROM work_custom_tags wct JOIN custom_tags ct ON ct.id=wct.tag_id WHERE wct.work_id=w.id), '[]'::jsonb) AS custom_tags
         FROM media_works w
         LEFT JOIN studios st ON st.id = w.studio_id
         LEFT JOIN series se ON se.id = w.series_id
         WHERE w.id = ANY($1)",
    )
    .bind(ids)
    .bind(user_id)
    .fetch_all(&app.db)
    .await?;
    Ok(rows.into_iter().map(|m| (m.work_id, m)).collect())
}

fn movie(app: &App, owner: &Owner, files: &[Source], meta: Option<&WorkMeta>, details: bool) -> Value {
    let first = &files[0];
    let recent = files
        .iter()
        .filter(|f| f.last_played_at.is_some())
        .max_by_key(|f| f.last_played_at)
        .unwrap_or(first);
    let mut missing = Vec::new();
    let mut played = false;
    let mut max_play_count = 0i32;
    let mut media = vec![];
    for version in files.chunk_by(|a, b| a.version_id == b.version_id) {
        let start = &version[0];
        media.push(start.media(owner, ""));
        for p in version {
            max_play_count = max_play_count.max(p.play_count);
        }
        if version.len() != start.parts as usize {
            missing.push(json!({"Version":start.label,"Expected":start.parts,"Available":version.iter().map(|s|s.part_no).collect::<Vec<_>>()}));
        } else if version.iter().all(|p| p.is_played) {
            played = true
        }
    }
    let mut user = recent.progress();
    user["Played"] = json!(played);
    user["PlayCount"] = json!(if max_play_count > 0 { max_play_count } else { i32::from(played) });
    user["Key"] = json!(first.number);
    user["MediaSourceId"] = json!(recent.source());
    user["MediaSourceName"] = json!(recent.name());
    let mut image_tags = json!({});
    let mut backdrop_tags: Vec<String> = Vec::new();
    let mut runtime_ticks = recent.runtime_ticks;
    if let Some(m) = meta {
        user["IsFavorite"] = json!(m.is_favorite);
        if let Some(rev) = m.poster_rev.or(m.thumb_rev).or(m.preview_still_rev) {
            image_tags["Primary"] = json!(format!("p_{rev}"));
        }
        if let Some(rev) = m.thumb_rev.or(m.preview_still_rev) {
            backdrop_tags.push(format!("b_{rev}"));
        }
        if runtime_ticks.is_none() {
            runtime_ticks = m.runtime_sec.map(|s| i64::from(s) * 10_000_000);
        }
    }
    let etag = format!("{:016x}", xxh3_64(format!("{}:{}:{}", first.item(), first.title, media.len()).as_bytes()));
    let mut value = json!({
        "Id": first.item(),
        "Name": first.title,
        "Number": first.number,
        "ServerId": app.server_id,
        "Etag": etag,
        "Type": "Movie",
        "MediaType": "Video",
        "IsFolder": false,
        "ParentId": sublibrary_id_from_paths(&first.root_path, &first.logical_path),
        "LocationType": "FileSystem",
        "Container": first.container,
        "PrimaryImageAspectRatio": 0.6667,
        "HasSubtitles": files.iter().any(|f| !f.subtitles.is_empty()),
        "ImageTags": image_tags,
        "BackdropImageTags": backdrop_tags,
        "MediaSourceCount": media.len(),
        "MediaSources": media,
        "RunTimeTicks": runtime_ticks,
        "UserData": user,
        "ProviderIds": { "Number": first.number },
        "PartCount": first.parts,
        "IncompleteVersions": missing
    });
    if let Some(m) = meta {
        value["DateCreated"] = json!(m.updated_at);
        if let Some(ot) = &m.original_title {
            value["OriginalTitle"] = json!(ot);
        }
        if let Some(plot) = &m.plot {
            value["Overview"] = json!(plot);
        }
        if let Some(rel) = &m.release_date {
            value["PremiereDate"] = json!(rel);
            if let Some(y) = rel.get(..4).and_then(|s| s.parse::<i32>().ok()) {
                value["ProductionYear"] = json!(y);
            }
        }
        if let Some(studio) = &m.studio {
            value["Studios"] = json!([{ "Id": stable_tag_id("studio", studio), "Name": studio }]);
        }
        if let Some(series) = &m.series {
            value["SeriesName"] = json!(series);
        }
        if let Some(arr) = m.tags.0.as_array().filter(|a| !a.is_empty()) {
            let names: Vec<&str> = arr.iter().filter_map(Value::as_str).collect();
            let genre_items: Vec<Value> = names
                .iter()
                .map(|g| json!({ "Id": stable_tag_id("genre", g), "Name": g }))
                .collect();
            value["Genres"] = json!(names);
            value["GenreItems"] = json!(genre_items);
        }
        if let Some(arr) = m.custom_tags.0.as_array().filter(|a| !a.is_empty()) {
            let names: Vec<&str> = arr.iter().filter_map(Value::as_str).collect();
            let tag_items: Vec<Value> = names
                .iter()
                .map(|t| json!({ "Id": stable_tag_id("tag", t), "Name": t }))
                .collect();
            value["Tags"] = json!(names);
            value["TagItems"] = json!(tag_items);
        }
        if let Some(arr) = m.actors.0.as_array().filter(|a| !a.is_empty()) {
            let people: Vec<Value> = arr
                .iter()
                .filter_map(Value::as_str)
                .map(|name| {
                    json!({
                        "Id": stable_tag_id("person", name),
                        "Name": name,
                        "Type": "Actor"
                    })
                })
                .collect();
            value["People"] = json!(people);
        }
        if let Some(score) = m
            .scores
            .0
            .as_array()
            .and_then(|a| a.first())
            .and_then(|s| s["score"].as_f64())
        {
            value["CommunityRating"] = json!(score);
        }
    }
    if details {
        value["Parts"] = Value::Array(files.iter().map(|f| f.part(app, owner)).collect());
    }
    value
}

pub(crate) async fn render_works_by_ids(
    app: &App,
    owner: &Owner,
    ids: &[i64],
    details: bool,
) -> Result<Vec<Value>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let files = sources(app, owner.id, ids).await?;
    let metas = load_work_meta(app, owner.id, ids).await?;
    Ok(files
        .chunk_by(|a, b| a.work_id == b.work_id)
        .map(|f| movie(app, owner, f, metas.get(&f[0].work_id), details))
        .collect())
}

fn folder(app: &App) -> Value {
    json!({"Id":"movies","Name":"私人影片","Type":"CollectionFolder","CollectionType":"movies","IsFolder":true,"ServerId":app.server_id})
}
fn sublibrary_folder(app: &App, lib: &SubLibrary) -> Value {
    json!({
        "Id": lib.id,
        "Name": lib.name,
        "Type": "CollectionFolder",
        "CollectionType": "movies",
        "IsFolder": true,
        "ServerId": app.server_id,
        "ImageTags": { "Primary": format!("{}_{}", lib.id, lib.tag_rev) }
    })
}
async fn root(State(app): State<App>) -> Json<Value> {
    Json(folder(&app))
}
async fn views(State(app): State<App>) -> Result<Json<Value>> {
    let libs = list_sublibraries(&app.db, true).await?;
    let items: Vec<Value> = if libs.is_empty() {
        vec![folder(&app)]
    } else {
        libs.iter().map(|lib| sublibrary_folder(&app, lib)).collect()
    };
    let total = items.len();
    Ok(Json(json!({"Items": items, "StartIndex": 0, "TotalRecordCount": total})))
}

/// 将 `GenreIds` / `StudioIds` / `PersonIds` / `Genres` / `Studios` / `Persons` 中的 ID 还原为真实名称。
async fn resolve_names_from_table(
    app: &App,
    sql_all: &str,
    prefix: &str,
    raw_values: &[String],
) -> Result<Vec<String>> {
    if !raw_values.iter().any(|v| v.starts_with(&format!("{prefix}_"))) {
        return Ok(raw_values.to_vec());
    }
    let all_names: Vec<String> = sqlx::query_scalar(sql_all).fetch_all(&app.db).await?;
    let mut id_map: HashMap<String, String> = HashMap::with_capacity(all_names.len());
    for name in all_names {
        id_map.insert(stable_tag_id(prefix, &name), name);
    }
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for val in raw_values {
        let resolved = id_map.get(val).cloned().unwrap_or_else(|| val.clone());
        if seen.insert(resolved.clone()) {
            out.push(resolved);
        }
    }
    Ok(out)
}

/// 生成兼容 Emby 的 `SortBy` + `SortOrder` PostgreSQL ORDER BY 子句（对齐 rx-emby）。
fn build_emby_order_clause(
    sort_by: Option<&str>,
    sort_order: Option<&str>,
    user_param: &str,
) -> (String, usize) {
    let orders: Vec<bool> = sort_order
        .unwrap_or("")
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.eq_ignore_ascii_case("Ascending") || s.eq_ignore_ascii_case("asc"))
        .collect();

    let mut user_uses = 0usize;
    let mut clauses: Vec<String> = Vec::new();
    let mut first_is_asc: Option<bool> = None;

    for (idx, raw_field) in sort_by
        .unwrap_or("")
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("IsFolder"))
        .enumerate()
    {
        if clauses.len() >= 3 {
            break;
        }
        let default_asc = matches!(raw_field, "SortName" | "Name" | "OriginalTitle");
        let is_asc = orders
            .get(idx)
            .copied()
            .or_else(|| orders.last().copied())
            .unwrap_or(default_asc);
        if first_is_asc.is_none() {
            first_is_asc = Some(is_asc);
        }
        let dir = if is_asc { "ASC" } else { "DESC" };

        let expr = match raw_field {
            "DateCreated" | "DateLastContentAdded" => format!("w.updated_at {dir}"),
            "PremiereDate" => format!("NULLIF(w.release_date, '') {dir} NULLS LAST"),
            "ProductionYear" => {
                format!("(CASE WHEN w.release_date ~ '^[0-9]{{4}}' THEN substring(w.release_date, 1, 4)::int ELSE NULL END) {dir} NULLS LAST")
            }
            "CommunityRating" | "CriticRating" => {
                format!("coalesce((w.scores->0->>'score')::double precision, 0) {dir}")
            }
            "SortName" | "Name" => format!("w.title {dir}"),
            "OriginalTitle" => format!("coalesce(NULLIF(w.original_title, ''), w.title) {dir}"),
            "DatePlayed" => {
                user_uses += 1;
                format!(
                    "(SELECT MAX(ph.last_played_at) FROM source_files sd JOIN play_histories ph ON ph.version_id = sd.version_id AND ph.part_no = sd.part_no AND ph.user_id = {user_param} WHERE sd.work_id = w.id) {dir} NULLS LAST"
                )
            }
            "PlayCount" => {
                user_uses += 1;
                format!(
                    "(SELECT coalesce(MAX(ph.play_count), 0) FROM source_files sd JOIN play_histories ph ON ph.version_id = sd.version_id AND ph.part_no = sd.part_no AND ph.user_id = {user_param} WHERE sd.work_id = w.id) {dir}"
                )
            }
            "Random" => "RANDOM()".to_owned(),
            _ => continue,
        };
        clauses.push(expr);
    }

    if clauses.is_empty() {
        let fallback_asc = orders.first().copied().unwrap_or(false);
        let dir = if fallback_asc { "ASC" } else { "DESC" };
        return (format!("w.updated_at {dir}, w.id {dir}"), user_uses);
    }
    let tie_dir = if first_is_asc.unwrap_or(false) { "ASC" } else { "DESC" };
    clauses.push(format!("w.id {tie_dir}"));
    (clauses.join(", "), user_uses)
}

async fn list(app: &App, owner: &Owner, force_resume: bool) -> Result<Value> {
    let q = &owner.query;
    let start = q
        .get("StartIndex")
        .unwrap_or("0")
        .parse::<u32>()
        .map_err(|_| BAD)?;
    let limit = q
        .get("Limit")
        .unwrap_or("100")
        .parse::<u32>()
        .map_err(|_| BAD)?
        .clamp(1, 500);

    if let Some(parent) = q
        .get("ParentId")
        .filter(|p| p.starts_with("pl_") || p.starts_with("col_"))
    {
        return emby_compat::list_collection_or_playlist_items(app, owner, parent, start, limit)
            .await;
    }

    let sublib_raw: Option<String> = if let Some(parent) = q.get("ParentId").filter(|p| !p.is_empty()) {
        if is_sublibrary_id(parent) {
            let Some(lib) = find_sublibrary_by_id(&app.db, parent, true).await? else {
                return Ok(json!({"Items":[],"StartIndex":start,"TotalRecordCount":0}));
            };
            Some(lib.raw_name)
        } else if matches!(parent, "movies" | "root") {
            None
        } else {
            return Ok(json!({"Items":[],"StartIndex":start,"TotalRecordCount":0}));
        }
    } else {
        None
    };

    let mut types: HashSet<&str> = q
        .get("IncludeItemTypes")
        .unwrap_or("")
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    let had_type_filter = !types.is_empty();
    if let Some(excluded) = q.get("ExcludeItemTypes") {
        for item in excluded.split(',').map(str::trim).filter(|s| !s.is_empty()) {
            types.remove(item);
        }
    }

    let has_movie_type = types.iter().any(|t| matches!(*t, "Movie" | "Video"));
    if had_type_filter && !has_movie_type && (types.contains("Playlist") || types.contains("BoxSet")) {
        return emby_compat::discover_lists(
            app,
            owner,
            types.contains("Playlist"),
            types.contains("BoxSet"),
            start,
            limit,
            q.get("SearchTerm"),
        )
        .await;
    }
    if had_type_filter && !has_movie_type {
        return Ok(json!({"Items":[],"StartIndex":start,"TotalRecordCount":0}));
    }

    // 请求 Artists 时直接返回空集合（对齐 rx-emby）
    if !split_csv_or_pipe(q.get("Artists")).is_empty()
        || !split_csv_or_pipe(q.get("ArtistIds")).is_empty()
    {
        return Ok(json!({"Items":[],"StartIndex":start,"TotalRecordCount":0}));
    }

    let explicit_ids: Option<Vec<i64>> = if let Some(raw_ids) = q.get("Ids").filter(|s| !s.trim().is_empty()) {
        let mut parsed = Vec::new();
        for tok in raw_ids.split(',').map(str::trim).filter(|s| !s.is_empty()) {
            if let Some(wid) = resolve_work_id(app, tok).await? {
                parsed.push(wid);
            }
        }
        if parsed.is_empty() {
            return Ok(json!({"Items":[],"StartIndex":start,"TotalRecordCount":0}));
        }
        Some(parsed)
    } else {
        None
    };

    let filters: HashSet<&str> = q
        .get("Filters")
        .unwrap_or("")
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    let resume = force_resume || filters.contains("IsResumable");
    let favorite_only = filters.contains("IsFavorite")
        || matches!(q.get("IsFavorite"), Some(v) if v.eq_ignore_ascii_case("true"));
    let played_filter: Option<bool> =
        if filters.contains("IsPlayed") && !filters.contains("IsUnplayed") {
            Some(true)
        } else if filters.contains("IsUnplayed") && !filters.contains("IsPlayed") {
            Some(false)
        } else if let Some(v) = q.get("IsPlayed") {
            if v.eq_ignore_ascii_case("true") {
                Some(true)
            } else if v.eq_ignore_ascii_case("false") {
                Some(false)
            } else {
                None
            }
        } else {
            None
        };

    let genre_inputs = [
        split_csv_or_pipe(q.get("Genres")),
        split_csv_or_pipe(q.get("GenreIds")),
    ]
    .concat();
    let genres = resolve_names_from_table(app, "SELECT name FROM tags", "genre", &genre_inputs).await?;

    let studio_inputs = [
        split_csv_or_pipe(q.get("Studios")),
        split_csv_or_pipe(q.get("StudioIds")),
    ]
    .concat();
    let studios =
        resolve_names_from_table(app, "SELECT name FROM studios", "studio", &studio_inputs).await?;

    let tag_inputs = [split_csv_or_pipe(q.get("Tags")), split_csv_or_pipe(q.get("TagIds"))].concat();
    let tags =
        resolve_names_from_table(app, "SELECT name FROM custom_tags", "tag", &tag_inputs).await?;

    let person_inputs = [
        split_csv_or_pipe(q.get("Persons")),
        split_csv_or_pipe(q.get("PersonIds")),
    ]
    .concat();
    let persons =
        resolve_names_from_table(app, "SELECT name FROM actors", "person", &person_inputs).await?;

    let mut years = Vec::new();
    for y in split_csv_or_pipe(q.get("Years")) {
        let trimmed = y.strip_prefix("year_").unwrap_or(&y);
        let parsed = trimmed.parse::<i32>().map_err(|_| BAD)?;
        years.push(parsed);
    }

    let term = q.get("SearchTerm").map(str::trim).filter(|s| !s.is_empty());
    let name_starts_with = q.get("NameStartsWith").map(str::trim).filter(|s| !s.is_empty());
    let name_less_than = q.get("NameLessThan").map(str::trim).filter(|s| !s.is_empty());

    let append_filters = |sql: &mut DynSql| -> Result<()> {
        sql.push(
            "w.publication_state = 'published'
             AND EXISTS (SELECT 1 FROM playable_files pf WHERE pf.work_id = w.id AND pf.part_no = 1)",
        );
        if let Some(raw_sub) = &sublib_raw {
            let p = sql.bind(raw_sub.clone())?;
            sql.push(&format!(
                " AND EXISTS (
                    SELECT 1 FROM playable_files pf
                    WHERE pf.work_id = w.id AND pf.part_no = 1
                      AND {SUBLIB_SQL_FROM_FILES} = {p}
                )"
            ));
        }
        if let Some(ids) = &explicit_ids {
            sql.push_bind_push(" AND w.id = ANY(", ids.clone(), ")")?;
        }
        if resume {
            let uid = sql.bind(owner.id)?;
            sql.push(&format!(
                " AND EXISTS (
                    SELECT 1 FROM source_files sd
                    JOIN play_histories ph ON ph.version_id = sd.version_id AND ph.part_no = sd.part_no AND ph.user_id = {uid}
                    WHERE sd.work_id = w.id AND ph.position_ticks > 0 AND NOT ph.is_played AND NOT ph.resume_hidden
                )"
            ));
        }
        if favorite_only {
            sql.push_bind_push(
                " AND EXISTS (SELECT 1 FROM user_favorites uf WHERE uf.user_id = ",
                owner.id,
                " AND uf.work_id = w.id)",
            )?;
        }
        if let Some(played) = played_filter {
            let uid = sql.bind(owner.id)?;
            let flag = sql.bind(played)?;
            sql.push(&format!(
                " AND (EXISTS (
                    SELECT 1 FROM media_versions v
                    WHERE v.work_id = w.id
                      AND EXISTS (SELECT 1 FROM playable_files p WHERE p.version_id = v.id AND p.part_no = 1)
                      AND NOT EXISTS (
                          SELECT 1 FROM generate_series(1, greatest(coalesce(v.expected_parts,1), coalesce((SELECT max(part_no) FROM media_files mf WHERE mf.version_id = v.id),1))) gs(part_no)
                          WHERE NOT EXISTS (
                              SELECT 1 FROM source_files sd
                              JOIN play_histories ph ON ph.version_id = sd.version_id AND ph.part_no = sd.part_no AND ph.user_id = {uid}
                              WHERE sd.version_id = v.id AND sd.part_no = gs.part_no AND ph.is_played
                          )
                      )
                ) = {flag})"
            ));
        }
        if !genres.is_empty() {
            sql.push_bind_push(
                " AND EXISTS (SELECT 1 FROM work_tags wt JOIN tags t ON t.id = wt.tag_id WHERE wt.work_id = w.id AND t.name = ANY(",
                genres.clone(),
                "))",
            )?;
        }
        if !studios.is_empty() {
            sql.push_bind_push(
                " AND EXISTS (SELECT 1 FROM studios st WHERE st.id = w.studio_id AND st.name = ANY(",
                studios.clone(),
                "))",
            )?;
        }
        if !tags.is_empty() {
            let p = sql.bind(tags.clone())?;
            sql.push(&format!(
                " AND (EXISTS (SELECT 1 FROM work_custom_tags wct JOIN custom_tags ct ON ct.id = wct.tag_id WHERE wct.work_id = w.id AND (ct.name = ANY({p}) OR ct.norm_key = ANY({p})))
                  OR EXISTS (SELECT 1 FROM work_tags wt JOIN tags t ON t.id = wt.tag_id WHERE wt.work_id = w.id AND t.name = ANY({p})))"
            ));
        }
        if !persons.is_empty() {
            sql.push_bind_push(
                " AND EXISTS (SELECT 1 FROM work_actors wa JOIN actors a ON a.id = wa.actor_id WHERE wa.work_id = w.id AND a.name = ANY(",
                persons.clone(),
                "))",
            )?;
        }
        if !years.is_empty() {
            sql.push_bind_push(
                " AND w.release_date ~ '^[0-9]{4}' AND substring(w.release_date, 1, 4)::int = ANY(",
                years.clone(),
                ")",
            )?;
        }
        if let Some(prefix) = name_starts_with {
            sql.push_bind_push(
                " AND starts_with(lower(w.title), lower(",
                prefix.to_owned(),
                "))",
            )?;
        }
        if let Some(lt) = name_less_than {
            sql.push_bind_push(" AND lower(w.title) < lower(", lt.to_owned(), ")")?;
        }
        if let Some(t) = term {
            let p = sql.bind(t.to_owned())?;
            sql.push(&format!(
                " AND (
                    strpos(lower(w.number), lower({p})) > 0
                    OR strpos(lower(w.title), lower({p})) > 0
                    OR strpos(lower(coalesce(w.original_title, '')), lower({p})) > 0
                    OR EXISTS (
                        SELECT 1 FROM work_actors wa
                        JOIN actor_aliases aa ON aa.actor_id = wa.actor_id
                        WHERE wa.work_id = w.id AND strpos(lower(aa.alias), lower({p})) > 0
                    )
                )"
            ));
        }
        Ok(())
    };

    let mut count_sql = DynSql::new("SELECT COUNT(*) FROM media_works w WHERE ");
    append_filters(&mut count_sql)?;
    let total: i64 = sqlx::query_scalar_with(&count_sql.sql, count_sql.args)
        .fetch_one(&app.db)
        .await?;

    let mut list_sql = DynSql::new("SELECT w.id FROM media_works w WHERE ");
    append_filters(&mut list_sql)?;

    if resume && q.get("SortBy").is_none() {
        let uid = list_sql.bind(owner.id)?;
        list_sql.push(&format!(
            " ORDER BY (SELECT MAX(ph.last_played_at) FROM source_files sd JOIN play_histories ph ON ph.version_id = sd.version_id AND ph.part_no = sd.part_no AND ph.user_id = {uid} WHERE sd.work_id = w.id) DESC NULLS LAST, w.updated_at DESC, w.id DESC"
        ));
    } else {
        let user_param = list_sql.next_param();
        let (order_clause, user_uses) =
            build_emby_order_clause(q.get("SortBy"), q.get("SortOrder"), &user_param);
        if user_uses > 0 {
            list_sql.bind(owner.id)?;
        }
        list_sql.push(" ORDER BY ");
        list_sql.push(&order_clause);
    }
    list_sql.push_bind_push(" LIMIT ", i64::from(limit), "")?;
    list_sql.push_bind_push(" OFFSET ", i64::from(start), "")?;

    let page: Vec<i64> = sqlx::query_scalar_with(&list_sql.sql, list_sql.args)
        .fetch_all(&app.db)
        .await?;
    let items = render_works_by_ids(app, owner, &page, false).await?;
    Ok(json!({"Items":items,"StartIndex":start,"TotalRecordCount":total}))
}

async fn counts(State(app): State<App>, Extension(owner): Extension<Owner>) -> Result<Json<Value>> {
    let parent = owner.query.get("ParentId").unwrap_or("");
    let movies: i64 = if is_sublibrary_id(parent) {
        match find_sublibrary_by_id(&app.db, parent, true).await? {
            Some(lib) => lib.count,
            None => 0,
        }
    } else {
        sqlx::query_scalar(
            "SELECT count(*) FROM media_works w
             WHERE w.publication_state='published'
               AND EXISTS (SELECT 1 FROM playable_files WHERE work_id=w.id AND part_no=1)",
        )
        .fetch_one(&app.db)
        .await?
    };
    let box_sets: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM collections WHERE $1 OR user_id IS NULL OR user_id = $2",
    )
    .bind(owner.is_admin)
    .bind(owner.id)
    .fetch_one(&app.db)
    .await?;
    Ok(Json(json!({
        "MovieCount": movies,
        "SeriesCount": 0,
        "EpisodeCount": 0,
        "GameCount": 0,
        "ArtistCount": 0,
        "ProgramCount": 0,
        "TrailerCount": 0,
        "SongCount": 0,
        "AlbumCount": 0,
        "MusicVideoCount": 0,
        "BoxSetCount": box_sets,
        "BookCount": 0,
        "ItemCount": movies + box_sets
    })))
}

pub async fn items(
    State(app): State<App>,
    Extension(owner): Extension<Owner>,
) -> Result<Json<Value>> {
    Ok(Json(list(&app, &owner, false).await?))
}

async fn latest(State(app): State<App>, Extension(owner): Extension<Owner>) -> Result<Json<Value>> {
    let mut latest_owner = owner.clone();
    let mut map = serde_json::Map::new();
    if owner.query.get("Limit").is_none() {
        map.insert("Limit".into(), json!("20"));
    }
    if owner.query.get("SortBy").is_none() {
        map.insert("SortBy".into(), json!("DateCreated"));
        map.insert("SortOrder".into(), json!("Descending"));
    }
    if !map.is_empty() {
        latest_owner.query = owner.query.from_json_overlay(&map)?;
    }
    Ok(Json(list(&app, &latest_owner, false).await?["Items"].take()))
}

async fn resume(State(app): State<App>, Extension(owner): Extension<Owner>) -> Result<Json<Value>> {
    Ok(Json(list(&app, &owner, true).await?))
}

async fn search(State(app): State<App>, Extension(owner): Extension<Owner>) -> Result<Json<Value>> {
    let result = list(&app, &owner, false).await?;
    let hints: Vec<_> = result["Items"]
        .as_array()
        .map(|items| {
            items
                .iter()
                .map(|m| {
                    json!({
                        "ItemId": m["Id"],
                        "Id": m["Id"],
                        "Name": m["Name"],
                        "Type": m["Type"],
                        "MediaType": m["MediaType"],
                        "ProductionYear": m["ProductionYear"],
                        "PrimaryImageTag": m["ImageTags"]["Primary"],
                        "RunTimeTicks": m["RunTimeTicks"]
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(Json(json!({
        "SearchHints": hints,
        "TotalRecordCount": result["TotalRecordCount"]
    })))
}

async fn detail(State(app): State<App>, Extension(owner): Extension<Owner>) -> Result<Json<Value>> {
    let item = owner.query.get("ItemId").ok_or(BAD)?;
    if item == "movies" || item == "root" {
        return Ok(Json(folder(&app)));
    }
    if is_sublibrary_id(item) {
        let lib = find_sublibrary_by_id(&app.db, item, true)
            .await?
            .ok_or(MISSING)?;
        return Ok(Json(sublibrary_folder(&app, &lib)));
    }
    if item.starts_with("pl_") || item.starts_with("col_") {
        return Ok(Json(emby_compat::get_list_detail(&app, &owner, item).await?));
    }
    let selected = resolve_source(&app, owner.id, item, owner.query.get("MediaSourceId")).await?;
    let files = sources(&app, owner.id, &[selected.work_id]).await?;
    if files.is_empty() {
        return Err(MISSING);
    }
    let dirs: HashSet<_> = files
        .iter()
        .filter_map(|f| f.logical_path.rsplit_once('/').map(|p| p.0.to_owned()))
        .take(4)
        .collect();
    let service = app.clone();
    tokio::spawn(async move {
        for dir in dirs {
            service.alist.prewarm_dir(dir).await;
        }
    });
    let metas = load_work_meta(&app, owner.id, &[selected.work_id]).await?;
    Ok(Json(if item.starts_with("work_") || item.starts_with("media_") {
        movie(&app, &owner, &files, metas.get(&selected.work_id), true)
    } else {
        selected.part(&app, &owner)
    }))
}

async fn additional(
    State(app): State<App>,
    Extension(owner): Extension<Owner>,
) -> Result<Json<Value>> {
    let f = resolve_source(
        &app,
        owner.id,
        owner.query.get("ItemId").ok_or(BAD)?,
        owner.query.get("MediaSourceId"),
    )
    .await?;
    let parts: Vec<_> = sources(&app, owner.id, &[f.work_id])
        .await?
        .iter()
        .filter(|s| s.version_id == f.version_id && s.part_no > 1)
        .map(|s| s.part(&app, &owner))
        .collect();
    Ok(Json(json!({"Items":parts,"TotalRecordCount":parts.len()})))
}

async fn build_work_user_data(app: &App, owner: &Owner, work_id: i64, number: &str) -> Result<Value> {
    let files = sources(app, owner.id, &[work_id]).await?;
    let recent = files
        .iter()
        .filter(|f| f.last_played_at.is_some())
        .max_by_key(|f| f.last_played_at)
        .or_else(|| files.first());
    let mut played = false;
    let mut max_play_count = 0i32;
    for version in files.chunk_by(|a, b| a.version_id == b.version_id) {
        for p in version {
            max_play_count = max_play_count.max(p.play_count);
        }
        if !version.is_empty() && version.len() == version[0].parts as usize && version.iter().all(|p| p.is_played) {
            played = true;
        }
    }
    let is_favorite: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM user_favorites WHERE user_id = $1 AND work_id = $2)",
    )
    .bind(owner.id)
    .bind(work_id)
    .fetch_one(&app.db)
    .await?;
    let position_ticks = if played {
        0
    } else {
        recent.map(|r| r.position_ticks).unwrap_or(0)
    };
    let last_played_at = recent.and_then(|r| r.last_played_at);
    let data = json!({
        "PlaybackPositionTicks": position_ticks,
        "PlayCount": if max_play_count > 0 { max_play_count } else { i32::from(played) },
        "IsFavorite": is_favorite,
        "Played": played,
        "LastPlayedDate": last_played_at,
        "Key": number
    });
    auth::broadcast_user_data(app, owner.id, &format!("work_{work_id}"), &data);
    Ok(data)
}

async fn set_work_or_source_played(
    app: &App,
    owner: &Owner,
    item: &str,
    played: bool,
    last_played: Option<DateTime<Utc>>,
) -> Result<(i64, String)> {
    let src = resolve_source(app, owner.id, item, None).await?;
    let ts = last_played.unwrap_or_else(Utc::now);
    let mut tx = app.db.begin().await?;
    if item.starts_with("work_") || item.starts_with("media_") {
        sqlx::query(
            "INSERT INTO play_histories(user_id, version_id, part_no, file_id, position_ticks, runtime_ticks, is_played, play_count, resume_hidden, last_played_at)
             SELECT $1, f.version_id, f.part_no, f.id, 0, NULL, $3, CASE WHEN $3 THEN 1 ELSE 0 END, false, $4
             FROM source_files f
             WHERE f.work_id = $2
             ON CONFLICT (user_id, version_id, part_no) DO UPDATE SET
               file_id = EXCLUDED.file_id,
               position_ticks = 0,
               is_played = EXCLUDED.is_played,
               play_count = CASE WHEN EXCLUDED.is_played THEN greatest(play_histories.play_count, 1) ELSE 0 END,
               resume_hidden = false,
               last_played_at = $4",
        )
        .bind(owner.id)
        .bind(src.work_id)
        .bind(played)
        .bind(ts)
        .execute(&mut *tx)
        .await?;
    } else {
        sqlx::query(
            "INSERT INTO play_histories(user_id, version_id, part_no, file_id, position_ticks, runtime_ticks, is_played, play_count, resume_hidden, last_played_at)
             VALUES($1, $2, $3, $4, 0, $5, $6, CASE WHEN $6 THEN 1 ELSE 0 END, false, $7)
             ON CONFLICT (user_id, version_id, part_no) DO UPDATE SET
               file_id = EXCLUDED.file_id,
               position_ticks = 0,
               is_played = EXCLUDED.is_played,
               play_count = CASE WHEN EXCLUDED.is_played THEN greatest(play_histories.play_count, 1) ELSE 0 END,
               resume_hidden = false,
               last_played_at = $7",
        )
        .bind(owner.id)
        .bind(src.version_id)
        .bind(src.part_no)
        .bind(src.id)
        .bind(src.runtime_ticks)
        .bind(played)
        .bind(ts)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok((src.work_id, src.number))
}

async fn mark_played(
    State(app): State<App>,
    Extension(owner): Extension<Owner>,
    Path((_, item)): Path<(String, String)>,
) -> Result<Json<Value>> {
    let date_played = owner
        .query
        .get("DatePlayed")
        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        .map(|dt| dt.with_timezone(&Utc));
    let (work_id, number) = set_work_or_source_played(&app, &owner, &item, true, date_played).await?;
    Ok(Json(build_work_user_data(&app, &owner, work_id, &number).await?))
}

async fn unmark_played(
    State(app): State<App>,
    Extension(owner): Extension<Owner>,
    Path((_, item)): Path<(String, String)>,
) -> Result<Json<Value>> {
    let (work_id, number) = set_work_or_source_played(&app, &owner, &item, false, None).await?;
    Ok(Json(build_work_user_data(&app, &owner, work_id, &number).await?))
}

async fn set_item_favorite(app: &App, owner: &Owner, item: &str, fav: bool) -> Result<Json<Value>> {
    let Some(work_id) = resolve_work_id(app, item).await? else {
        return Err(BAD);
    };
    let number: Option<String> = sqlx::query_scalar("SELECT number FROM media_works WHERE id = $1")
        .bind(work_id)
        .fetch_optional(&app.db)
        .await?;
    let Some(number) = number else {
        return Err(MISSING);
    };

    let mut tx = app.db.begin().await?;
    if fav {
        sqlx::query("INSERT INTO user_favorites(user_id, work_id) VALUES($1, $2) ON CONFLICT DO NOTHING")
            .bind(owner.id)
            .bind(work_id)
            .execute(&mut *tx)
            .await?;
    } else {
        sqlx::query("DELETE FROM user_favorites WHERE user_id = $1 AND work_id = $2")
            .bind(owner.id)
            .bind(work_id)
            .execute(&mut *tx)
            .await?;
    }
    if owner.is_admin {
        sqlx::query(
            "UPDATE media_works
             SET is_favorite = $2,
                 favorited_at = CASE WHEN $2 THEN coalesce(favorited_at, now()) ELSE NULL END
             WHERE id = $1",
        )
        .bind(work_id)
        .bind(fav)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(Json(build_work_user_data(app, owner, work_id, &number).await?))
}

async fn favorite_item(
    State(app): State<App>,
    Extension(owner): Extension<Owner>,
    Path((_, item)): Path<(String, String)>,
) -> Result<Json<Value>> {
    set_item_favorite(&app, &owner, &item, true).await
}

async fn unfavorite_item(
    State(app): State<App>,
    Extension(owner): Extension<Owner>,
    Path((_, item)): Path<(String, String)>,
) -> Result<Json<Value>> {
    set_item_favorite(&app, &owner, &item, false).await
}

#[derive(Deserialize, Default)]
struct UserDataUpdatePayload {
    #[serde(rename = "PlaybackPositionTicks", alias = "playbackPositionTicks")]
    playback_position_ticks: Option<i64>,
    #[serde(rename = "Played", alias = "played")]
    played: Option<bool>,
    #[serde(rename = "IsFavorite", alias = "isFavorite")]
    is_favorite: Option<bool>,
    #[serde(rename = "PlayCount", alias = "playCount")]
    play_count: Option<i32>,
    #[serde(rename = "LastPlayedDate", alias = "lastPlayedDate")]
    last_played_date: Option<DateTime<Utc>>,
}

async fn post_user_data(
    State(app): State<App>,
    Extension(owner): Extension<Owner>,
    Path((_, item)): Path<(String, String)>,
    Json(payload): Json<UserDataUpdatePayload>,
) -> Result<Json<Value>> {
    let src = resolve_source(&app, owner.id, &item, None).await?;
    if let Some(played) = payload.played {
        set_work_or_source_played(&app, &owner, &item, played, payload.last_played_date).await?;
    }
    if let Some(pos) = payload.playback_position_ticks {
        let clamped_pos = if payload.played == Some(true) { 0 } else { pos.max(0) };
        sqlx::query(
            "INSERT INTO play_histories(user_id, version_id, part_no, file_id, position_ticks, runtime_ticks, is_played, play_count, resume_hidden, last_played_at)
             VALUES($1, $2, $3, $4, $5, $6, coalesce($7, false), coalesce($8, CASE WHEN coalesce($7, false) THEN 1 ELSE 0 END), false, coalesce($9, now()))
             ON CONFLICT (user_id, version_id, part_no) DO UPDATE SET
               file_id = EXCLUDED.file_id,
               position_ticks = EXCLUDED.position_ticks,
               is_played = coalesce($7, play_histories.is_played),
               play_count = coalesce($8, play_histories.play_count),
               resume_hidden = CASE WHEN EXCLUDED.position_ticks > 0 THEN false ELSE play_histories.resume_hidden END,
               last_played_at = coalesce($9, now())",
        )
        .bind(owner.id)
        .bind(src.version_id)
        .bind(src.part_no)
        .bind(src.id)
        .bind(clamped_pos)
        .bind(src.runtime_ticks)
        .bind(payload.played)
        .bind(payload.play_count)
        .bind(payload.last_played_date)
        .execute(&app.db)
        .await?;
    } else if payload.play_count.is_some() || payload.last_played_date.is_some() {
        sqlx::query(
            "INSERT INTO play_histories(user_id, version_id, part_no, file_id, position_ticks, runtime_ticks, is_played, play_count, resume_hidden, last_played_at)
             VALUES($1, $2, $3, $4, 0, $5, false, coalesce($6, 0), false, coalesce($7, now()))
             ON CONFLICT (user_id, version_id, part_no) DO UPDATE SET
               play_count = coalesce($6, play_histories.play_count),
               last_played_at = coalesce($7, play_histories.last_played_at)",
        )
        .bind(owner.id)
        .bind(src.version_id)
        .bind(src.part_no)
        .bind(src.id)
        .bind(src.runtime_ticks)
        .bind(payload.play_count)
        .bind(payload.last_played_date)
        .execute(&app.db)
        .await?;
    }
    if let Some(is_fav) = payload.is_favorite {
        return set_item_favorite(&app, &owner, &item, is_fav).await;
    }
    Ok(Json(build_work_user_data(&app, &owner, src.work_id, &src.number).await?))
}

async fn post_hide_from_resume(
    State(app): State<App>,
    Extension(owner): Extension<Owner>,
    Path((_, item)): Path<(String, String)>,
) -> Result<Json<Value>> {
    let hide = owner
        .query
        .get("Hide")
        .and_then(|v| v.parse::<bool>().ok())
        .unwrap_or(true);
    let src = resolve_source(&app, owner.id, &item, None).await?;
    sqlx::query(
        "UPDATE play_histories ph
         SET resume_hidden = $3
         FROM source_files sf
         WHERE ph.user_id = $1
           AND ph.version_id = sf.version_id
           AND ph.part_no = sf.part_no
           AND sf.work_id = $2",
    )
    .bind(owner.id)
    .bind(src.work_id)
    .bind(hide)
    .execute(&app.db)
    .await?;
    Ok(Json(build_work_user_data(&app, &owner, src.work_id, &src.number).await?))
}

#[cfg(test)]
mod tests {
    use super::{build_emby_order_clause, stable_tag_id};

    #[test]
    fn builds_emby_order_clauses_and_tracks_user_param_usage() {
        let (clause, uses) = build_emby_order_clause(Some("SortName,PremiereDate"), Some("Ascending,Descending"), "$3");
        assert_eq!(uses, 0);
        assert!(clause.contains("w.title ASC"));
        assert!(clause.contains("w.release_date"));
        assert!(clause.ends_with("w.id ASC"));

        let (played_clause, played_uses) = build_emby_order_clause(Some("DatePlayed"), None, "$5");
        assert_eq!(played_uses, 1);
        assert!(played_clause.contains("ph.user_id = $5"));

        assert_ne!(stable_tag_id("genre", "剧情"), stable_tag_id("studio", "剧情"));
    }

    #[test]
    fn extracts_first_level_sublibrary_names_and_ids() {
        assert_eq!(
            super::sublibrary_name_from_paths("/🏷️我的115/所有/其他", "/🏷️我的115/所有/其他/待看/abc.mp4"),
            Some("待看")
        );
        assert_eq!(
            super::sublibrary_name_from_paths(
                "/🏷️我的115/所有/其他",
                "/🏷️我的115/所有/其他/收藏/2025/SSIS-001.mp4"
            ),
            Some("收藏")
        );
        assert_eq!(
            super::sublibrary_name_from_paths("/🏷️我的115/所有/其他", "/🏷️我的115/所有/其他/root.mp4"),
            Some("")
        );
        assert_eq!(super::sublibrary_id(""), "lib_root");
        assert!(super::sublibrary_id("待看").starts_with("lib_dir_"));
        assert_ne!(super::sublibrary_id("待看"), super::sublibrary_id("收藏"));
        assert_eq!(super::sublibrary_display_name(""), "根目录");
        assert_eq!(super::sublibrary_display_name("待看"), "待看");
    }
}
