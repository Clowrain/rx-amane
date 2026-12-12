//! 字段级多源聚合引擎，移植自 Amane aggregate/engine.py 与 TECH.md 优先级规则。

use crate::net::ScrapingNetworkConfig;
use crate::sites::{SiteActor, SiteMetadata};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SourcedScore {
    pub site: String,
    pub score: f64,
    pub max: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FieldLock {
    pub locked: bool,
    pub value: Option<Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct AggregatedWork {
    pub number: String,
    pub title: Option<String>,
    pub original_title: Option<String>,
    pub plot: Option<String>,
    pub original_plot: Option<String>,
    pub release: Option<String>,
    pub runtime_min: Option<i32>,
    pub studio: Option<String>,
    pub publisher: Option<String>,
    pub series: Option<String>,
    pub directors: Vec<String>,
    pub actors: Vec<SiteActor>,
    pub tags: Vec<String>,
    pub poster_urls: Vec<String>,
    pub thumb_urls: Vec<String>,
    pub extrafanart: HashMap<String, Vec<String>>,
    pub scores: Vec<SourcedScore>,
    pub external_ids: HashMap<String, String>,
    pub source_urls: HashMap<String, String>,
    pub field_sources: HashMap<String, Vec<String>>,
    pub poster_source: Option<String>,
    pub thumb_source: Option<String>,
}

pub fn eligible_sites(content_type: &str) -> &'static [&'static str] {
    match content_type {
        "censored" => &["dmm", "javdb", "javbus", "official", "jav321", "airav"],
        "uncensored" | "amateur" => &["javdb", "javbus"],
        "fc2" | "chinese" => &["javdb", "airav"],
        "western" => &["javdb"],
        "hentai" => &["dmm", "javdb"],
        _ => &[],
    }
}

pub fn compile_chain(
    route: &[&str],
    default_order: &[&str],
    prefer: Option<&Vec<String>>,
    exclude: Option<&Vec<String>>,
    enabled_check: impl Fn(&str) -> bool,
) -> Vec<String> {
    let route_set: HashSet<&str> = route.iter().copied().collect();
    let excluded: HashSet<&str> = exclude
        .map(|v| v.iter().map(String::as_str).collect())
        .unwrap_or_default();

    let mut out = Vec::new();
    let mut seen = HashSet::new();

    if let Some(pref) = prefer {
        for s in pref {
            let site = s.as_str();
            if route_set.contains(site)
                && !excluded.contains(site)
                && enabled_check(site)
                && seen.insert(site.to_owned())
            {
                out.push(site.to_owned());
            }
        }
    }
    for &site in default_order {
        if route_set.contains(site)
            && !excluded.contains(site)
            && enabled_check(site)
            && seen.insert(site.to_owned())
        {
            out.push(site.to_owned());
        }
    }
    for &site in route {
        if !excluded.contains(site) && enabled_check(site) && seen.insert(site.to_owned()) {
            out.push(site.to_owned());
        }
    }
    out
}

fn default_field_order(field: &str, chinese_preference: bool) -> &'static [&'static str] {
    match field {
        // 中文来源（javdb / airav）严禁写入日文原题
        "original_title" => &["dmm", "official", "jav321", "javbus"],
        "title" => {
            if chinese_preference {
                &["javdb", "airav", "dmm", "official", "jav321", "javbus"]
            } else {
                &["dmm", "official", "jav321", "javbus", "javdb"]
            }
        }
        "original_plot" => &["dmm", "official", "jav321"],
        "plot" => {
            if chinese_preference {
                &["airav", "dmm", "official", "jav321"]
            } else {
                &["dmm", "official", "jav321"]
            }
        }
        "actors" => &["javdb", "dmm", "javbus", "official", "jav321", "airav"],
        "tags" => &["javdb", "dmm", "javbus", "official", "jav321", "airav"],
        "studio" => &["dmm", "official", "javbus", "javdb", "jav321", "airav"],
        "publisher" => &["dmm", "official", "javbus", "javdb"],
        "series" => &["dmm", "official", "javbus", "javdb", "jav321"],
        "runtime" => &["dmm", "official", "javbus", "javdb", "jav321"],
        "directors" => &["dmm", "official", "javbus", "javdb"],
        "release" => &["dmm", "official", "javbus", "javdb", "jav321", "airav"],
        "poster_urls" => &["dmm", "official", "javbus", "jav321"],
        "thumb_urls" => &["javdb", "dmm", "official", "javbus", "jav321", "airav"],
        "extrafanart" => &["dmm", "official", "javdb", "javbus", "jav321"],
        "scores" => &["javdb", "dmm"],
        _ => &["dmm", "javdb", "javbus", "official", "jav321", "airav"],
    }
}

fn is_locked(locks: &HashMap<String, FieldLock>, field: &str) -> bool {
    locks.get(field).is_some_and(|l| l.locked)
}

fn locked_str(locks: &HashMap<String, FieldLock>, field: &str) -> Option<String> {
    let lock = locks.get(field).filter(|l| l.locked)?;
    lock.value
        .as_ref()?
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn locked_i32(locks: &HashMap<String, FieldLock>, field: &str) -> Option<i32> {
    let lock = locks.get(field).filter(|l| l.locked)?;
    lock.value.as_ref()?.as_i64().map(|n| n as i32)
}

fn locked_string_list(locks: &HashMap<String, FieldLock>, field: &str) -> Option<Vec<String>> {
    let lock = locks.get(field).filter(|l| l.locked)?;
    let arr = lock.value.as_ref()?.as_array()?;
    Some(
        arr.iter()
            .filter_map(|v| v.as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned))
            .collect(),
    )
}

pub fn aggregate_snapshots(
    number: &str,
    content_type: &str,
    cfg: &ScrapingNetworkConfig,
    snapshots: &HashMap<String, SiteMetadata>,
    locks: &HashMap<String, FieldLock>,
) -> AggregatedWork {
    let route = eligible_sites(content_type);
    let chain_for = |field: &str| {
        compile_chain(
            route,
            default_field_order(field, cfg.chinese_preference),
            cfg.field_priority.get(field),
            cfg.field_blacklist.get(field),
            |s| cfg.site(s).enabled,
        )
    };

    let mut out = AggregatedWork {
        number: number.to_owned(),
        ..Default::default()
    };

    // original_title（严禁中文标题覆盖日文原题）
    if let Some(v) = locked_str(locks, "original_title") {
        out.original_title = Some(v);
        out.field_sources.insert("original_title".into(), vec!["locked".into()]);
    } else if !is_locked(locks, "original_title") {
        for site in chain_for("original_title") {
            if let Some(t) = snapshots.get(&site).and_then(|m| m.title.as_deref()).filter(|s| !s.trim().is_empty()) {
                out.original_title = Some(t.trim().to_owned());
                out.field_sources.insert("original_title".into(), vec![site]);
                break;
            }
        }
    }

    // title（展示标题）
    if let Some(v) = locked_str(locks, "title") {
        out.title = Some(v);
        out.field_sources.insert("title".into(), vec!["locked".into()]);
    } else if !is_locked(locks, "title") {
        for site in chain_for("title") {
            if let Some(t) = snapshots.get(&site).and_then(|m| m.title.as_deref()).filter(|s| !s.trim().is_empty()) {
                out.title = Some(t.trim().to_owned());
                out.field_sources.insert("title".into(), vec![site]);
                break;
            }
        }
    }

    // original_plot（供 Jav321 补查判定）
    for site in chain_for("original_plot") {
        if let Some(p) = snapshots.get(&site).and_then(|m| m.plot.as_deref()).filter(|s| !s.trim().is_empty()) {
            out.original_plot = Some(p.trim().to_owned());
            break;
        }
    }

    // plot（展示简介）
    if let Some(v) = locked_str(locks, "plot") {
        out.plot = Some(v);
        out.field_sources.insert("plot".into(), vec!["locked".into()]);
    } else if !is_locked(locks, "plot") {
        for site in chain_for("plot") {
            if let Some(p) = snapshots.get(&site).and_then(|m| m.plot.as_deref()).filter(|s| !s.trim().is_empty()) {
                out.plot = Some(p.trim().to_owned());
                out.field_sources.insert("plot".into(), vec![site]);
                break;
            }
        }
    }

    // release / studio / publisher / series / runtime
    if let Some(v) = locked_str(locks, "release") {
        out.release = Some(v);
        out.field_sources.insert("release".into(), vec!["locked".into()]);
    } else if !is_locked(locks, "release") {
        for site in chain_for("release") {
            if let Some(r) = snapshots.get(&site).and_then(|m| m.release.as_deref()).filter(|s| !s.is_empty()) {
                out.release = Some(r.to_owned());
                out.field_sources.insert("release".into(), vec![site]);
                break;
            }
        }
    }
    if let Some(v) = locked_str(locks, "studio") {
        out.studio = Some(v);
        out.field_sources.insert("studio".into(), vec!["locked".into()]);
    } else if !is_locked(locks, "studio") {
        for site in chain_for("studio") {
            if let Some(s) = snapshots.get(&site).and_then(|m| m.studio.as_deref()).filter(|s| !s.is_empty()) {
                out.studio = Some(s.to_owned());
                out.field_sources.insert("studio".into(), vec![site]);
                break;
            }
        }
    }
    if let Some(v) = locked_str(locks, "publisher") {
        out.publisher = Some(v);
        out.field_sources.insert("publisher".into(), vec!["locked".into()]);
    } else if !is_locked(locks, "publisher") {
        for site in chain_for("publisher") {
            if let Some(s) = snapshots.get(&site).and_then(|m| m.publisher.as_deref()).filter(|s| !s.is_empty()) {
                out.publisher = Some(s.to_owned());
                out.field_sources.insert("publisher".into(), vec![site]);
                break;
            }
        }
    }
    if let Some(v) = locked_str(locks, "series") {
        out.series = Some(v);
        out.field_sources.insert("series".into(), vec!["locked".into()]);
    } else if !is_locked(locks, "series") {
        for site in chain_for("series") {
            if let Some(s) = snapshots.get(&site).and_then(|m| m.series.as_deref()).filter(|s| !s.is_empty()) {
                out.series = Some(s.to_owned());
                out.field_sources.insert("series".into(), vec![site]);
                break;
            }
        }
    }
    if let Some(v) = locked_i32(locks, "runtime") {
        out.runtime_min = Some(v);
        out.field_sources.insert("runtime".into(), vec!["locked".into()]);
    } else if !is_locked(locks, "runtime") {
        for site in chain_for("runtime") {
            if let Some(rt) = snapshots.get(&site).and_then(|m| m.runtime_min).filter(|n| *n > 0) {
                out.runtime_min = Some(rt);
                out.field_sources.insert("runtime".into(), vec![site]);
                break;
            }
        }
    }

    // directors / tags / actors（选中组内去重）
    if let Some(list) = locked_string_list(locks, "directors") {
        out.directors = list;
        out.field_sources.insert("directors".into(), vec!["locked".into()]);
    } else if !is_locked(locks, "directors") {
        for site in chain_for("directors") {
            if let Some(m) = snapshots.get(&site) {
                let dedup = dedupe_strings(&m.directors);
                if !dedup.is_empty() {
                    out.directors = dedup;
                    out.field_sources.insert("directors".into(), vec![site]);
                    break;
                }
            }
        }
    }

    if let Some(list) = locked_string_list(locks, "tags") {
        out.tags = list;
        out.field_sources.insert("tags".into(), vec!["locked".into()]);
    } else if !is_locked(locks, "tags") {
        for site in chain_for("tags") {
            if let Some(m) = snapshots.get(&site) {
                let dedup = dedupe_strings(&m.tags);
                if !dedup.is_empty() {
                    out.tags = dedup;
                    out.field_sources.insert("tags".into(), vec![site]);
                    break;
                }
            }
        }
    }

    if let Some(list) = locked_string_list(locks, "actors") {
        out.actors = list
            .into_iter()
            .map(|name| SiteActor {
                name,
                gender: "unknown".into(),
            })
            .collect();
        out.field_sources.insert("actors".into(), vec!["locked".into()]);
    } else if !is_locked(locks, "actors") {
        for site in chain_for("actors") {
            if let Some(m) = snapshots.get(&site) {
                let mut dedup: Vec<SiteActor> = Vec::new();
                for a in &m.actors {
                    let name = a.name.trim();
                    if name.is_empty() {
                        continue;
                    }
                    if let Some(existing) = dedup.iter_mut().find(|x| x.name == name) {
                        if existing.gender == "unknown" && a.gender != "unknown" {
                            existing.gender = a.gender.clone();
                        }
                    } else {
                        dedup.push(SiteActor {
                            name: name.to_owned(),
                            gender: a.gender.clone(),
                        });
                    }
                }
                if !dedup.is_empty() {
                    out.actors = dedup;
                    out.field_sources.insert("actors".into(), vec![site]);
                    break;
                }
            }
        }
        // 用其他站点的性别信息补齐未知性别，不增删已选演员名单
        for m in snapshots.values() {
            for src in &m.actors {
                if src.gender == "unknown" {
                    continue;
                }
                if let Some(dst) = out.actors.iter_mut().find(|a| a.name == src.name) {
                    if dst.gender == "unknown" {
                        dst.gender = src.gender.clone();
                    }
                }
            }
        }
    }

    // 图片候选按优先级合并去重
    let mut poster_seen = HashSet::new();
    for site in chain_for("poster_urls") {
        if let Some(m) = snapshots.get(&site) {
            for u in &m.poster_urls {
                if !u.is_empty() && poster_seen.insert(u.clone()) {
                    if out.poster_source.is_none() {
                        out.poster_source = Some(site.clone());
                    }
                    out.poster_urls.push(u.clone());
                }
            }
        }
    }
    let mut thumb_seen = HashSet::new();
    for site in chain_for("thumb_urls") {
        if let Some(m) = snapshots.get(&site) {
            for u in &m.thumb_urls {
                if !u.is_empty() && thumb_seen.insert(u.clone()) {
                    if out.thumb_source.is_none() {
                        out.thumb_source = Some(site.clone());
                    }
                    out.thumb_urls.push(u.clone());
                }
            }
        }
    }

    for site in chain_for("extrafanart") {
        if let Some(m) = snapshots.get(&site) {
            let urls = dedupe_strings(&m.extrafanart);
            if !urls.is_empty() {
                out.extrafanart.insert(site, urls);
            }
        }
    }

    for site in chain_for("scores") {
        if let Some(m) = snapshots.get(&site) {
            if let (Some(score), Some(max)) = (m.score, m.score_max) {
                if max > 0.0 {
                    out.scores.push(SourcedScore {
                        site,
                        score: (score * 100.0).round() / 100.0,
                        max,
                    });
                }
            }
        }
    }

    for (site, m) in snapshots {
        if let Some(id) = &m.external_id {
            out.external_ids.insert(site.clone(), id.clone());
        }
        if let Some(url) = &m.source_url {
            out.source_urls.insert(site.clone(), url.clone());
        }
    }

    out
}

pub fn needs_jav321(agg: &AggregatedWork, locks: &HashMap<String, FieldLock>) -> bool {
    let missing_orig_title = agg.original_title.is_none() && !is_locked(locks, "original_title");
    let missing_orig_plot = agg.original_plot.is_none() && !is_locked(locks, "plot");
    let missing_poster = agg.poster_urls.is_empty();
    missing_orig_title || missing_orig_plot || missing_poster
}

pub fn needs_airav(
    _agg: &AggregatedWork,
    locks: &HashMap<String, FieldLock>,
    snapshots: &HashMap<String, SiteMetadata>,
    chinese_preference: bool,
) -> bool {
    if !chinese_preference || is_locked(locks, "title") {
        return false;
    }
    let has_zh_title = snapshots
        .get("javdb")
        .and_then(|m| m.title.as_deref())
        .is_some_and(|s| !s.trim().is_empty())
        || snapshots
            .get("airav")
            .and_then(|m| m.title.as_deref())
            .is_some_and(|s| !s.trim().is_empty());
    !has_zh_title
}

fn dedupe_strings(items: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for item in items {
        let t = item.trim();
        if !t.is_empty() && seen.insert(t.to_owned()) {
            out.push(t.to_owned());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{aggregate_snapshots, needs_airav, needs_jav321, FieldLock};
    use crate::net::ScrapingNetworkConfig;
    use crate::sites::SiteMetadata;
    use serde_json::json;
    use std::collections::HashMap;

    fn snap(site: &str, title: Option<&str>, plot: Option<&str>, poster: Option<&str>, tags: &[&str]) -> SiteMetadata {
        SiteMetadata {
            site: site.into(),
            number: "SONE-123".into(),
            title: title.map(str::to_owned),
            plot: plot.map(str::to_owned),
            poster_urls: poster.into_iter().map(str::to_owned).collect(),
            tags: tags.iter().map(|s| (*s).to_owned()).collect(),
            ..Default::default()
        }
    }

    #[test]
    fn honors_field_priority_and_locks_regardless_of_insert_order() {
        let mut cfg = ScrapingNetworkConfig::default();
        let mut snaps = HashMap::new();
        snaps.insert("javbus".into(), snap("javbus", Some("Bus Title"), None, Some("https://bus/p.jpg"), &["T_Bus", "T_Bus"]));
        snaps.insert("dmm".into(), snap("dmm", Some("日文原题"), Some("原文简介"), Some("https://dmm/p.jpg"), &["T_Dmm"]));
        snaps.insert("javdb".into(), snap("javdb", Some("中文标题"), None, None, &["T_Db", "T_Db"]));

        let mut locks = HashMap::new();
        locks.insert("title".into(), FieldLock { locked: true, value: Some(json!("人工锁定标题")) });

        let agg = aggregate_snapshots("SONE-123", "censored", &cfg, &snaps, &locks);
        assert_eq!(agg.title.as_deref(), Some("人工锁定标题"));
        assert_eq!(agg.original_title.as_deref(), Some("日文原题"));
        assert_eq!(agg.tags, vec!["T_Db"]);
        assert!(!needs_jav321(&agg, &locks));
        assert!(!needs_airav(&agg, &locks, &snaps, true));

        // 修改标签优先级后重新聚合
        cfg.field_priority.insert("tags".into(), vec!["dmm".into(), "javdb".into()]);
        let agg2 = aggregate_snapshots("SONE-123", "censored", &cfg, &snaps, &locks);
        assert_eq!(agg2.tags, vec!["T_Dmm"]);
        assert_eq!(agg2.title.as_deref(), Some("人工锁定标题"));
    }

    #[test]
    fn triggers_jav321_and_airav_only_when_needed() {
        let cfg = ScrapingNetworkConfig::default();
        let locks = HashMap::new();

        // 完整时跳过两处补查
        let mut complete = HashMap::new();
        complete.insert("dmm".into(), snap("dmm", Some("原题"), Some("简介"), Some("https://dmm/p.jpg"), &[]));
        complete.insert("javdb".into(), snap("javdb", Some("中字标题"), None, None, &[]));
        let agg_full = aggregate_snapshots("SONE-123", "censored", &cfg, &complete, &locks);
        assert!(!needs_jav321(&agg_full, &locks));
        assert!(!needs_airav(&agg_full, &locks, &complete, true));

        // 缺原文简介或竖版图时触发 Jav321
        let mut missing_plot = HashMap::new();
        missing_plot.insert("dmm".into(), snap("dmm", Some("原题"), None, Some("https://dmm/p.jpg"), &[]));
        missing_plot.insert("javdb".into(), snap("javdb", Some("中字标题"), None, None, &[]));
        let agg_no_plot = aggregate_snapshots("SONE-123", "censored", &cfg, &missing_plot, &locks);
        assert!(needs_jav321(&agg_no_plot, &locks));
        assert!(!needs_airav(&agg_no_plot, &locks, &missing_plot, true));

        // 仅缺中文标题时：中文偏好开启才查 AirAV
        let mut no_zh = HashMap::new();
        no_zh.insert("dmm".into(), snap("dmm", Some("原题"), Some("简介"), Some("https://dmm/p.jpg"), &[]));
        let agg_no_zh = aggregate_snapshots("SONE-123", "censored", &cfg, &no_zh, &locks);
        assert!(!needs_jav321(&agg_no_zh, &locks));
        assert!(needs_airav(&agg_no_zh, &locks, &no_zh, true));
        assert!(!needs_airav(&agg_no_zh, &locks, &no_zh, false));
    }
}
