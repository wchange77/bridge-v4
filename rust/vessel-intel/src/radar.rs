use std::sync::LazyLock;

use axum::{
    Json, Router,
    extract::{Path, State},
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
}
