use std::sync::LazyLock;

use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    routing::{get, post},
};
use regex::Regex;
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::{
    App, Error, Identity, Permission, Result, acl::slug, outbound::public_url, write_intent,
};

const MAX_ITEMS: usize = 100;
const NEWS: &[&str] = &[
    "id",
    "kind",
    "tag",
    "pioneer",
    "who",
    "author",
    "at",
    "time",
    "date",
    "published",
    "updated",
    "title",
    "summary",
    "desc",
    "takeaway",
    "note",
    "url",
    "link",
    "repo",
];

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Brief {
    source: String,
    id: String,
    title: String,
    summary: String,
    url: String,
    published_at: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Delivery {
    items: Vec<Brief>,
}

/// 风向摘要要几条：1 到 10，不给是 3。
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Latest {
    limit: Option<usize>,
}

static UTC: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
    r"^20[0-9]{2}-(?:0[1-9]|1[0-2])-(?:0[1-9]|[12][0-9]|3[01])T(?:[01][0-9]|2[0-3]):[0-5][0-9]:[0-5][0-9]Z$"
).unwrap()
});

impl Brief {
    fn checked(&self, app: &App) -> Result<()> {
        if !matches!(self.source.as_str(), "trendradar" | "agents-radar")
            || !slug(&self.id)
            || !public_url(&self.url)
            || !UTC.is_match(&self.published_at)
            || self.title.trim().is_empty()
            || self.title.len() > 480
            || self.summary.len() > 2_400
            || self.title.contains(['<', '>'])
            || self.summary.contains(['<', '>'])
        {
            return Err(Error::Invalid);
        }
        app.safe(
            None,
            &format!(
                "{}\n{}\n{}\n{}",
                self.id, self.title, self.summary, self.url
            ),
        )
    }

    fn legacy_news(&self) -> Value {
        json!({"id":format!("{}-{}",self.source,self.id),"who":self.source,"title":self.title,
            "summary":self.summary,"url":self.url,"date":self.published_at})
    }
}

fn pick(app: &App, project: &str, row: &Value, fields: &[&str]) -> Option<Value> {
    if !row.get("project_id").is_some_and(|value| {
        value.as_str() == Some(project)
            || value.as_u64().is_some_and(|id| id.to_string() == project)
    }) || row["visibility"].as_str() != Some("public")
    {
        return None;
    }
    for field in ["url", "link"] {
        if let Some(value) = row.get(field) {
            let text = value.as_str()?;
            if !public_url(text) || app.safe(Some(project), text).is_err() {
                return None;
            }
        }
    }
    let mut public = Map::new();
    for &field in fields {
        let Some(value) = row.get(field) else {
            continue;
        };
        let allowed = match value {
            Value::String(text) => {
                if text.len() > 2_400 || app.safe(Some(project), text).is_err() {
                    return None;
                }
                true
            }
            Value::Number(_) | Value::Bool(_) => true,
            _ => false,
        };
        if allowed {
            public.insert(field.to_owned(), value.clone());
        }
    }
    if public.is_empty() {
        return None;
    }
    // Stored snapshots are checked again on read as project grants change.
    public.insert("project_id".into(), json!(project));
    public.insert("visibility".into(), json!("public"));
    Some(Value::Object(public))
}

fn list(value: Option<&Value>) -> impl Iterator<Item = &Value> {
    value
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .take(MAX_ITEMS)
}

fn clean_list(app: &App, project: &str, value: Option<&Value>, fields: &[&str]) -> Vec<Value> {
    list(value)
        .filter_map(|row| pick(app, project, row, fields))
        .collect()
}

fn clean(app: &App, project: &str, snapshot: &Value) -> Value {
    let original = &snapshot["pioneers"];
    let raw = if original.get("pioneers").is_some() || original.get("dispatches").is_some() {
        original
    } else {
        original.get("ubuntu").unwrap_or(original)
    };
    let mut pioneers = Vec::new();
    for row in list(if raw.is_array() {
        Some(raw)
    } else {
        raw.get("pioneers")
    }) {
        let Some(mut public) = pick(
            app,
            project,
            row,
            &[
                "id",
                "name",
                "handle",
                "short",
                "url",
                "role",
                "method",
                "methodology",
            ],
        ) else {
            continue;
        };
        if public
            .get("id")
            .or_else(|| public.get("name"))
            .or_else(|| public.get("handle"))
            .is_none()
        {
            continue;
        }
        for (key, fields) in [
            ("projects", &["name", "repo", "url", "upstream", "desc"][..]),
            ("adopted", &["title", "name", "note", "detail"]),
            ("next_ideas", &["title", "name", "detail", "note"]),
        ] {
            let raw = row.get(key).or_else(|| {
                if key == "next_ideas" {
                    row.get("next_idea")
                } else {
                    None
                }
            });
            let ideas = raw
                .filter(|item| !item.is_array() && key == "next_ideas")
                .and_then(|item| pick(app, project, item, fields));
            let values: Vec<_> = list(raw)
                .filter_map(|item| pick(app, project, item, fields))
                .chain(ideas)
                .collect();
            public[key] = json!(values);
        }
        pioneers.push(public);
    }
    let upstream = &snapshot["upstream"];
    let upstream = upstream.get("ubuntu").unwrap_or(upstream);
    let repos = clean_list(
        app,
        project,
        upstream.get("repos"),
        &[
            "name", "role", "pin", "latest", "state", "why", "card", "url",
        ],
    );
    let commits = clean_list(
        app,
        project,
        upstream.get("recent_commits"),
        &[
            "repo", "name", "sha", "hash", "id", "subject", "message", "title", "author", "at",
            "time", "date", "url", "link", "pioneer",
        ],
    );
    let feeds = clean_list(app, project, upstream.get("feed_items"), NEWS);
    let dispatches = clean_list(app, project, raw.get("dispatches"), NEWS);
    let ideas = clean_list(
        app,
        project,
        snapshot.get("ideas"),
        &["id", "title", "summary", "status", "date", "url"],
    );
    json!({"pioneers":{"pioneers":pioneers,"dispatches":dispatches},
        "upstream":{"ubuntu":{"repos":repos,"recent_commits":commits,"feed_items":feeds,
                                "collected_at":upstream["collected_at"].as_u64().unwrap_or(0)}},"ideas":ideas})
}

impl App {
    pub fn import_radar_snapshot(&self, project: &str, snapshot: &Value) -> Result<()> {
        if !self
            .0
            .access
            .project(project)
            .is_some_and(|project| project.public_engineering)
        {
            return Err(Error::Forbidden);
        }
        if !snapshot.is_object() || snapshot.to_string().len() > 2_097_152 {
            return Err(Error::Invalid);
        }
        let sanitized = clean(self, project, snapshot);
        self.0.database.lock()?.execute("INSERT INTO radar_legacy VALUES (?,?) ON CONFLICT(project_id) DO UPDATE SET payload=excluded.payload",
            params![project, sanitized.to_string()])?;
        Ok(())
    }

    pub(crate) fn radar(&self, project: &str) -> Result<Value> {
        let db = self.0.database.lock()?;
        let snapshot: Option<String> = db
            .query_row(
                "SELECT payload FROM radar_legacy WHERE project_id=?",
                [project],
                |row| row.get(0),
            )
            .optional()?;
        let mut result = clean(
            self,
            project,
            &snapshot
                .as_deref().map(serde_json::from_str::<Value>).transpose().map_err(|_| Error::Storage)?
                .unwrap_or_default(),
        );
        let mut statement = db.prepare(
            "SELECT payload FROM radar_public ORDER BY published_at DESC,source,id LIMIT ?",
        )?;
        let feed = result["upstream"]["ubuntu"]["feed_items"]
            .as_array_mut()
            .ok_or(Error::Storage)?;
        for row in statement.query_map([MAX_ITEMS as i64], |row| row.get::<_, String>(0))? {
            let item: Brief = serde_json::from_str(&row?).map_err(|_| Error::Storage)?;
            if item.checked(self).is_ok() {
                feed.push(item.legacy_news());
            }
        }
        Ok(result)
    }

    /// 每日一帖用：这段时间（UTC，左闭右开）发布的简报标题，新的在前，最多 `limit` 条。
    pub(crate) fn radar_titles(&self, since: &str, until: &str, limit: usize) -> Result<Vec<String>> {
        Ok(briefs(self, limit, Some(since), Some(until))?.into_iter().map(|item| item.title).collect())
    }
}

/// 收件箱里的简报，新的在前；过不了检查的跳过，最多 `limit` 条。给了起止（UTC，左闭右开）就只要这段时间发布的。
fn briefs(app: &App, limit: usize, since: Option<&str>, until: Option<&str>) -> Result<Vec<Brief>> {
    let db = app.0.database.lock()?;
    let mut statement = db.prepare(
        "SELECT payload FROM radar_public WHERE (?1 IS NULL OR published_at>=?1) AND (?2 IS NULL OR published_at<?2)
        ORDER BY published_at DESC,source,id",
    )?;
    let mut found = Vec::new();
    for row in statement.query_map(params![since, until], |row| row.get::<_, String>(0))? {
        if found.len() >= limit {
            break;
        }
        let item: Brief = serde_json::from_str(&row?).map_err(|_| Error::Storage)?;
        if item.checked(app).is_ok() {
            found.push(item);
        }
    }
    Ok(found)
}

async fn inbox(
    State(app): State<App>,
    headers: HeaderMap,
    Json(payload): Json<Value>,
) -> Result<StatusCode> {
    if !matches!(app.identity(&headers)?, Identity::RadarFeeder) {
        return Err(Error::Forbidden);
    }
    write_intent(&headers)?;
    let delivery: Delivery = serde_json::from_value(payload).map_err(|_| Error::Invalid)?;
    if delivery.items.is_empty() || delivery.items.len() > 50 {
        return Err(Error::Invalid);
    }
    for item in &delivery.items {
        item.checked(&app)?;
    }
    let mut db = app.0.database.lock()?;
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    for item in delivery.items {
        tx.execute("INSERT INTO radar_public VALUES (?,?,?,?) ON CONFLICT(source,id) DO UPDATE
            SET published_at=excluded.published_at,payload=excluded.payload WHERE excluded.published_at>=radar_public.published_at",
            params![item.source, item.id, item.published_at, json!(item).to_string()])?;
    }
    tx.execute("DELETE FROM radar_public WHERE (source,id) IN
        (SELECT source,id FROM radar_public ORDER BY published_at DESC,source,id LIMIT -1 OFFSET 500)", [])?;
    tx.commit()?;
    Ok(StatusCode::ACCEPTED)
}

/// 风向摘要：舰桥「今天」页底下那几条。成员（bm、bvl 都行）在哪个项目里有权限就能看，别的 403。
async fn latest(
    State(app): State<App>,
    Query(query): Query<Latest>,
    headers: HeaderMap,
) -> Result<Json<Value>> {
    let caller = app.identity(&headers)?;
    let access = &app.0.access;
    if !access.projects().iter().any(|project| access.authorized(&caller, project, Permission::Read)) {
        return Err(Error::Forbidden);
    }
    let limit = query.limit.unwrap_or(3).clamp(1, 10);
    Ok(Json(json!({"items": briefs(&app, limit, None, None)?})))
}

async fn project_radar(
    State(app): State<App>,
    Path(project): Path<String>,
    headers: HeaderMap,
) -> Result<Json<Value>> {
    app.project(&headers, &project, Permission::Read)?;
    Ok(Json(app.radar(&project)?))
}

pub(crate) fn routes() -> Router<App> {
    Router::new()
        .route("/v1/projects/{project}/radar", get(project_radar))
        .route("/v1/radar/inbox", post(inbox))
        .route("/v1/radar/digest", get(latest))
}

#[cfg(test)]
mod tests {
    use axum::{body::Body, http::Request};
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    use super::*;

    const ALICE: &str = concat!("bm_", "radar_fixture_alice_member_0123456789a");
    const BOB_LINK: &str = concat!("bvl_", "radar_fixture_bob_link_0123456789abcd");
    const NOBODY: &str = concat!("bm_", "radar_fixture_nobody_member_012345678");
    const FEED: &str = concat!("brf_", "radar_fixture_feed_0123456789abcdefgh");

    /// alice 只读一个项目，bob 用设备令牌，nobody 哪个项目都没有。
    fn fixture() -> App {
        let cfg: crate::AccessConfig = serde_json::from_value(json!({
            "projects": { "alpha": { "public_engineering": true, "repos": ["demo/alpha"] },
                "beta": { "public_engineering": true, "repos": ["demo/beta"] } },
            "grants": { "alice": { "alpha": "read" }, "bob": { "beta": "write" }, "nobody": {} },
            "tokens": [
                { "kind": "member", "member": "alice", "sha256": crate::digest(ALICE) },
                { "kind": "link", "member": "bob", "sha256": crate::digest(BOB_LINK) },
                { "kind": "member", "member": "nobody", "sha256": crate::digest(NOBODY) },
                { "kind": "radar", "sha256": crate::digest(FEED) }
            ],
            "private_fingerprints": [crate::digest("restricted-fixture")]
        }))
        .unwrap();
        App::new(crate::Database::memory().unwrap(), cfg, crate::Outbound::default()).unwrap()
    }

    async fn send(app: &App, method: &str, uri: &str, bearer: &str, payload: Option<Value>) -> (u16, Value) {
        let req = Request::builder()
            .method(method)
            .uri(uri)
            .header("authorization", format!("Bearer {bearer}"))
            .header("x-bridge", "1")
            .header("content-type", "application/json");
        let body = payload.map_or_else(Body::empty, |v| Body::from(v.to_string()));
        let resp = crate::router(app.clone()).oneshot(req.body(body).unwrap()).await.unwrap();
        let code = resp.status().as_u16();
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        (code, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }

    fn brief(id: &str, at: &str) -> Value {
        json!({"source":"trendradar","id":id,"title":format!("Headline {id}"),"summary":"Public release",
            "url":format!("https://example.org/news/{id}"),"published_at":at})
    }

    fn ids(body: &Value) -> Vec<String> {
        body["items"].as_array().unwrap().iter().map(|item| item["id"].as_str().unwrap().to_owned()).collect()
    }

    #[tokio::test]
    async fn the_digest_lists_the_newest_public_briefs_to_members() {
        let app = fixture();
        // 收件箱收 12 条，发布时间各不相同，送来的顺序是乱的。
        let mut items: Vec<_> = (1..=12).map(|n| brief(&format!("story-{n:02}"), &format!("2026-12-{n:02}T08:00:00Z"))).collect();
        items.reverse();
        items.swap(0, 7);
        assert_eq!(send(&app, "POST", "/v1/radar/inbox", FEED, Some(json!({"items": items}))).await.0, 202);
        // 过不了隐私检查的是最新的一条，直接写进库里（收件箱会拒收）：摘要里跳过它。
        let leak = json!({"source":"agents-radar","id":"leak","title":"restricted-fixture notes","summary":"",
            "url":"https://example.org/leak","published_at":"2026-12-20T00:00:00Z"});
        app.0.database.lock().unwrap()
            .execute("INSERT INTO radar_public VALUES ('agents-radar','leak','2026-12-20T00:00:00Z',?1)", [leak.to_string()])
            .unwrap();

        // 不给条数是 3 条，新的在前，字段和收件箱收的一样。
        let (code, body) = send(&app, "GET", "/v1/radar/digest", ALICE, None).await;
        assert_eq!(code, 200, "{body}");
        assert_eq!(ids(&body), ["story-12", "story-11", "story-10"]);
        assert_eq!(body["items"][0], brief("story-12", "2026-12-12T08:00:00Z"));
        assert_eq!(body.as_object().unwrap().len(), 1);
        // 给了条数照给的，最多 10 条、最少 1 条；设备令牌也能看。
        let (code, body) = send(&app, "GET", "/v1/radar/digest?limit=5", BOB_LINK, None).await;
        assert_eq!((code, ids(&body)), (200, vec!["story-12".into(), "story-11".into(), "story-10".into(),
            "story-09".into(), "story-08".into()]));
        assert_eq!(ids(&send(&app, "GET", "/v1/radar/digest?limit=50", ALICE, None).await.1).len(), 10);
        assert_eq!(ids(&send(&app, "GET", "/v1/radar/digest?limit=0", ALICE, None).await.1), ["story-12"]);
        // 不认识的参数、条数不是数：400。
        assert_eq!(send(&app, "GET", "/v1/radar/digest?limit=3&all=1", ALICE, None).await.0, 400);
        assert_eq!(send(&app, "GET", "/v1/radar/digest?limit=many", ALICE, None).await.0, 400);
        // 哪个项目都没有的成员、采集器：403。
        assert_eq!(send(&app, "GET", "/v1/radar/digest", NOBODY, None).await.0, 403);
        assert_eq!(send(&app, "GET", "/v1/radar/digest", FEED, None).await.0, 403);
        // 没有简报：空的。
        app.0.database.lock().unwrap().execute("DELETE FROM radar_public", []).unwrap();
        assert_eq!(send(&app, "GET", "/v1/radar/digest", ALICE, None).await, (200, json!({"items": []})));
    }

    #[test]
    fn titles_for_a_day_keep_to_its_window() {
        let app = fixture();
        {
            let db = app.0.database.lock().unwrap();
            for (id, at) in [("early", "2026-12-04T15:59:59Z"), ("first", "2026-12-04T16:00:00Z"),
                ("last", "2026-12-05T15:59:59Z"), ("late", "2026-12-05T16:00:00Z")] {
                db.execute("INSERT INTO radar_public VALUES ('trendradar',?1,?2,?3)", params![id, at, brief(id, at).to_string()])
                    .unwrap();
            }
        }
        let titles = app.radar_titles("2026-12-04T16:00:00Z", "2026-12-05T16:00:00Z", 3).unwrap();
        assert_eq!(titles, ["Headline last", "Headline first"]);
        assert_eq!(app.radar_titles("2026-12-04T16:00:00Z", "2026-12-05T16:00:00Z", 1).unwrap(), ["Headline last"]);
    }
}
