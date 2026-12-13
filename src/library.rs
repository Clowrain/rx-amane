use crate::{alist, auth::Owner, path_hash, valid_path, App, Result, BAD, MISSING};
use axum::{
    extract::{Path, State},
    routing::{get, post},
    Extension, Json, Router,
};
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::types::Json as DbJson;
use std::collections::HashSet;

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
        .route("/Items/:item", get(detail))
        .route("/Videos/:item/AdditionalParts", get(additional))
        .route("/Users/:user/Videos/:item/AdditionalParts", get(additional))
        .route("/Users/:user/FavoriteItems/:item", post(favorite_item).delete(unfavorite_item))
        .route("/Search/Hints", get(search))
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
    pub size_bytes: Option<i64>,
    pub container: String,
    pub subtitles: DbJson<Vec<Subtitle>>,
    pub position_ticks: i64,
    pub runtime_ticks: Option<i64>,
    pub is_played: bool,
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
        json!({"PlaybackPositionTicks":if self.is_played {0} else {self.position_ticks},
            "Played":self.is_played,"LastPlayedDate":self.last_played_at,"PlayCount":i32::from(self.is_played)})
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

pub async fn resolve_source(
    app: &App,
    user_id: i64,
    item: &str,
    source: Option<&str>,
) -> Result<Source> {
    let (work, file) = if let Some(id) = item.strip_prefix("work_") {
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
    Ok(sqlx::query_as(
        "SELECT f.*,
                coalesce(h.position_ticks, 0) AS position_ticks,
                h.runtime_ticks,
                coalesce(h.is_played, false) AS is_played,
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
    number: String,
    original_title: Option<String>,
    plot: Option<String>,
    release_date: Option<String>,
    runtime_sec: Option<i32>,
    studio: Option<String>,
    series: Option<String>,
    scores: sqlx::types::Json<Value>,
    poster_rev: Option<i64>,
    thumb_rev: Option<i64>,
    preview_still_rev: Option<i64>,
    is_favorite: bool,
    actors: sqlx::types::Json<Value>,
    tags: sqlx::types::Json<Value>,
    custom_tags: sqlx::types::Json<Value>,
}

async fn load_work_meta(app: &App, ids: &[i64]) -> Result<std::collections::HashMap<i64, WorkMeta>> {
    if ids.is_empty() {
        return Ok(Default::default());
    }
    let rows: Vec<WorkMeta> = sqlx::query_as(
        "SELECT w.id AS work_id, w.number, w.original_title, w.plot, w.release_date,
                w.runtime_sec, st.name AS studio, se.name AS series, w.scores, w.is_favorite,
                (SELECT revision FROM media_images mi WHERE mi.work_id=w.id AND mi.kind='poster' AND mi.position=0 AND mi.status='ready' LIMIT 1) AS poster_rev,
                (SELECT revision FROM media_images mi WHERE mi.work_id=w.id AND mi.kind='thumb' AND mi.position=0 AND mi.status='ready' LIMIT 1) AS thumb_rev,
                (SELECT revision FROM media_images mi WHERE mi.work_id=w.id AND mi.kind='preview_still' AND mi.position=0 AND mi.status='ready' LIMIT 1) AS preview_still_rev,
                coalesce((SELECT jsonb_agg(jsonb_build_object('Name', a.name, 'Type', 'Actor') ORDER BY wa.position)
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
    let mut media = vec![];
    for version in files.chunk_by(|a, b| a.version_id == b.version_id) {
        let start = &version[0];
        media.push(start.media(owner, ""));
        if version.len() != start.parts as usize {
            missing.push(json!({"Version":start.label,"Expected":start.parts,"Available":version.iter().map(|s|s.part_no).collect::<Vec<_>>()}));
        } else if version.iter().all(|p| p.is_played) {
            played = true
        }
    }
    let mut user = recent.progress();
    user["Played"] = json!(played);
    user["PlayCount"] = json!(i32::from(played));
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
    let mut value = json!({"Id":first.item(),"Name":first.title,"Number":first.number,"ServerId":app.server_id,
        "Type":"Movie","MediaType":"Video","IsFolder":false,"ParentId":"movies","LocationType":"FileSystem",
        "Container":first.container,"HasSubtitles":files.iter().any(|f|!f.subtitles.is_empty()),
        "ImageTags":image_tags,"BackdropImageTags":backdrop_tags,
        "MediaSourceCount":media.len(),"MediaSources":media,"RunTimeTicks":runtime_ticks,"UserData":user,
        "PartCount":first.parts,"IncompleteVersions":missing});
    if let Some(m) = meta {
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
            value["Studios"] = json!([{"Name": studio}]);
        }
        if let Some(series) = &m.series {
            value["SeriesName"] = json!(series);
        }
        if let Some(arr) = m.tags.0.as_array() {
            if !arr.is_empty() {
                value["Genres"] = json!(arr);
            }
        }
        if let Some(arr) = m.custom_tags.0.as_array() {
            if !arr.is_empty() {
                value["Tags"] = json!(arr);
            }
        }
        if let Some(arr) = m.actors.0.as_array() {
            if !arr.is_empty() {
                value["People"] = json!(arr);
            }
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
        let _ = &m.number;
    }
    if details {
        value["Parts"] = Value::Array(files.iter().map(|f| f.part(app, owner)).collect());
    }
    value
}

fn folder(app: &App) -> Value {
    json!({"Id":"movies","Name":"私人影片","Type":"CollectionFolder","CollectionType":"movies","IsFolder":true,"ServerId":app.server_id})
}
async fn root(State(app): State<App>) -> Json<Value> {
    Json(folder(&app))
}
async fn views(State(app): State<App>) -> Json<Value> {
    Json(json!({"Items":[folder(&app)],"TotalRecordCount":1}))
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
        .map_err(|_| BAD)?;
    if let Some(parent) = q.get("ParentId").filter(|p| !p.is_empty()) {
        if !matches!(parent, "movies" | "root") {
            return Ok(json!({"Items":[],"StartIndex":start,"TotalRecordCount":0}));
        }
    }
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
    if had_type_filter && !types.iter().any(|t| matches!(*t, "Movie" | "Video")) {
        return Ok(json!({"Items":[],"StartIndex":start,"TotalRecordCount":0}));
    }
    let filters: HashSet<&str> = q
        .get("Filters")
        .unwrap_or("")
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    let resume = force_resume || filters.contains("IsResumable");
    let favorite_only = filters.contains("IsFavorite");
    let tag_filter = q.get("Tags").map(str::trim).unwrap_or("");
    let played_filter: Option<bool> =
        if filters.contains("IsPlayed") && !filters.contains("IsUnplayed") {
            Some(true)
        } else if filters.contains("IsUnplayed") && !filters.contains("IsPlayed") {
            Some(false)
        } else {
            None
        };
    let term = q.get("SearchTerm").unwrap_or("");
    let (total, page): (i64, Vec<i64>) = sqlx::query_as(
        "WITH visible AS (
            SELECT w.id,w.updated_at,h.last_played_at FROM media_works w
            LEFT JOIN LATERAL (
                SELECT ph.position_ticks,ph.is_played,ph.last_played_at
                FROM source_files sd
                LEFT JOIN play_histories ph
                  ON ph.version_id=sd.version_id AND ph.part_no=sd.part_no AND ph.user_id=$8
                WHERE sd.work_id=w.id AND $1 AND ph.last_played_at IS NOT NULL
                ORDER BY ph.last_played_at DESC LIMIT 1
            ) h ON true
            WHERE w.publication_state='published'
              AND (NOT $6 OR w.is_favorite)
              AND ($7 = '' OR EXISTS (
                  SELECT 1 FROM work_custom_tags wct
                  JOIN custom_tags ct ON ct.id = wct.tag_id
                  WHERE wct.work_id = w.id AND (ct.norm_key = lower($7) OR ct.name = $7)
              ))
              AND EXISTS (SELECT 1 FROM playable_files WHERE work_id=w.id AND part_no=1)
              AND (NOT $1 OR (h.position_ticks>0 AND NOT h.is_played))
              AND ($5::boolean IS NULL OR (EXISTS (
                  SELECT 1 FROM media_versions v
                  WHERE v.work_id=w.id
                    AND EXISTS (SELECT 1 FROM playable_files p WHERE p.version_id=v.id AND p.part_no=1)
                    AND NOT EXISTS (
                        SELECT 1 FROM generate_series(1, greatest(coalesce(v.expected_parts,1), coalesce((SELECT max(part_no) FROM media_files mf WHERE mf.version_id=v.id),1))) gs(part_no)
                        WHERE NOT EXISTS (
                            SELECT 1 FROM source_files sd
                            JOIN play_histories ph ON ph.version_id=sd.version_id AND ph.part_no=sd.part_no AND ph.user_id=$8
                            WHERE sd.version_id=v.id AND sd.part_no=gs.part_no AND ph.is_played
                        )
                    )
              ) = $5))
              AND (
                  strpos(lower(w.number),lower($2))>0
                  OR strpos(lower(w.title),lower($2))>0
                  OR strpos(lower(coalesce(w.original_title,'')),lower($2))>0
                  OR EXISTS (
                      SELECT 1 FROM work_actors wa
                      JOIN actor_aliases aa ON aa.actor_id=wa.actor_id
                      WHERE wa.work_id=w.id AND strpos(lower(aa.alias),lower($2))>0
                  )
              )
        )
        SELECT count(*),ARRAY(SELECT id FROM visible
            ORDER BY last_played_at DESC,updated_at DESC,id OFFSET $3 LIMIT $4) FROM visible",
    )
    .bind(resume)
    .bind(term)
    .bind(i64::from(start))
    .bind(i64::from(limit))
    .bind(played_filter)
    .bind(favorite_only)
    .bind(tag_filter)
    .bind(owner.id)
    .fetch_one(&app.db)
    .await?;
    let files = sources(app, owner.id, &page).await?;
    let metas = load_work_meta(app, &page).await?;
    let items: Vec<_> = files
        .chunk_by(|a, b| a.work_id == b.work_id)
        .map(|f| movie(app, owner, f, metas.get(&f[0].work_id), false))
        .collect();
    Ok(json!({"Items":items,"StartIndex":start,"TotalRecordCount":total}))
}

async fn counts(State(app): State<App>) -> Result<Json<Value>> {
    let movies: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM media_works w
         WHERE w.publication_state='published'
           AND EXISTS (SELECT 1 FROM playable_files WHERE work_id=w.id AND part_no=1)",
    )
    .fetch_one(&app.db)
    .await?;
    Ok(Json(json!({
        "MovieCount": movies,
        "SeriesCount": 0,
        "EpisodeCount": 0,
        "ArtistCount": 0,
        "ProgramCount": 0,
        "TrailerCount": 0,
        "SongCount": 0,
        "AlbumCount": 0,
        "MusicVideoCount": 0,
        "BoxSetCount": 0,
        "BookCount": 0,
        "ItemCount": movies
    })))
}

pub async fn items(
    State(app): State<App>,
    Extension(owner): Extension<Owner>,
) -> Result<Json<Value>> {
    Ok(Json(list(&app, &owner, false).await?))
}
async fn latest(State(app): State<App>, Extension(owner): Extension<Owner>) -> Result<Json<Value>> {
    Ok(Json(list(&app, &owner, false).await?["Items"].take()))
}
async fn resume(State(app): State<App>, Extension(owner): Extension<Owner>) -> Result<Json<Value>> {
    Ok(Json(list(&app, &owner, true).await?))
}
async fn search(State(app): State<App>, Extension(owner): Extension<Owner>) -> Result<Json<Value>> {
    let result = list(&app, &owner, false).await?;
    let hints:Vec<_>=result["Items"].as_array().unwrap().iter().map(|m|json!({"ItemId":m["Id"],"Id":m["Id"],"Name":m["Name"],"Type":"Movie","MediaType":"Video"})).collect();
    Ok(Json(
        json!({"SearchHints":hints,"TotalRecordCount":result["TotalRecordCount"]}),
    ))
}

async fn detail(State(app): State<App>, Extension(owner): Extension<Owner>) -> Result<Json<Value>> {
    let item = owner.query.get("ItemId").ok_or(BAD)?;
    if item == "movies" {
        return Ok(Json(folder(&app)));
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
    let metas = load_work_meta(&app, &[selected.work_id]).await?;
    Ok(Json(if item.starts_with("work_") {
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

async fn set_item_favorite(app: &App, item: &str, fav: bool) -> Result<Json<Value>> {
    let work_id: i64 = item
        .strip_prefix("work_")
        .unwrap_or(item)
        .parse()
        .map_err(|_| BAD)?;
    let updated: Option<bool> = sqlx::query_scalar(
        "UPDATE media_works
         SET is_favorite = $2,
             favorited_at = CASE WHEN $2 THEN coalesce(favorited_at, now()) ELSE NULL END
         WHERE id = $1
         RETURNING is_favorite",
    )
    .bind(work_id)
    .bind(fav)
    .fetch_optional(&app.db)
    .await?;
    let Some(is_favorite) = updated else {
        return Err(MISSING);
    };
    Ok(Json(json!({ "IsFavorite": is_favorite })))
}

async fn favorite_item(State(app): State<App>, Path((_, item)): Path<(String, String)>) -> Result<Json<Value>> {
    set_item_favorite(&app, &item, true).await
}

async fn unfavorite_item(State(app): State<App>, Path((_, item)): Path<(String, String)>) -> Result<Json<Value>> {
    set_item_favorite(&app, &item, false).await
}
