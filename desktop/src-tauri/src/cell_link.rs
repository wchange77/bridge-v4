use crate::{
    loopback,
    orca::{Note, Orca},
    prisoner::{Enrollment, Grant, Lease, Prison, Tick},
};
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Path, State},
    http::{HeaderMap, StatusCode},
    routing::{get, post},
};
use parking_lot::Mutex;
use serde::Deserialize;
use std::{sync::Arc, time::Instant};

#[derive(Clone)]
struct Local {
    address: String,
    prison: Arc<Prison>,
    orca: Arc<Orca>,
    enrollment: Arc<Mutex<()>>,
}

pub fn router(address: String, prison: Arc<Prison>, orca: Arc<Orca>) -> Router {
    Router::new()
        .route("/api/cell/enroll", post(enroll))
        .route("/api/cell/tick", post(tick))
        .route("/api/mailbox/{id}", get(inbox).post(send_note))
        .layer(DefaultBodyLimit::max(loopback::MAX_REQUEST_BYTES))
        .with_state(Local {
            address,
            prison,
            orca,
            enrollment: Arc::new(Mutex::new(())),
        })
}

async fn enroll(
    State(local): State<Local>,
    headers: HeaderMap,
    Json(input): Json<Enrollment>,
) -> Result<Json<Grant>, StatusCode> {
    loopback::check(&headers, &local.address)?;
    let _gate = local.enrollment.lock();
    // Prison permits a same-runner replay internally. At the HTTP boundary each
    // successful redemption is one-time, including simultaneous submissions.
    if local
        .prison
        .views()
        .iter()
        .any(|slot| slot.id == input.runner_id)
    {
        return Err(StatusCode::FORBIDDEN);
    }
    local
        .prison
        .enroll(input, Instant::now())
        .map(Json)
        .map_err(|_| StatusCode::FORBIDDEN)
}

async fn tick(
    State(local): State<Local>,
    headers: HeaderMap,
    Json(input): Json<Tick>,
) -> Result<Json<Lease>, StatusCode> {
    loopback::check(&headers, &local.address)?;
    let token = loopback::bearer(&headers)?;
    local
        .prison
        .tick(input, token, Instant::now())
        .map(Json)
        .map_err(|_| StatusCode::FORBIDDEN)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Message {
    round: u8,
    text: String,
}

async fn inbox(
    State(local): State<Local>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<Vec<Note>>, StatusCode> {
    mailbox(local, headers, id, None)
}

async fn send_note(
    State(local): State<Local>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(message): Json<Message>,
) -> Result<Json<Vec<Note>>, StatusCode> {
    mailbox(local, headers, id, Some((message.round, message.text)))
}

fn mailbox(
    local: Local,
    headers: HeaderMap,
    id: String,
    note: Option<(u8, String)>,
) -> Result<Json<Vec<Note>>, StatusCode> {
    loopback::check(&headers, &local.address)?;
    let token = loopback::bearer(&headers)?;
    local
        .orca
        .mail(&id, token, note)
        .map(Json)
        .map_err(|_| StatusCode::FORBIDDEN)
}
