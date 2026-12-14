use crate::{
    loopback,
    orca::Orca,
    prisoner::{Enrollment, Grant, Lease, Prison, Tick},
};
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, State},
    http::{HeaderMap, StatusCode},
    routing::post,
};
use parking_lot::Mutex;
use std::{sync::Arc, time::Instant};

#[derive(Clone)]
struct Local {
    address: String,
    prison: Arc<Prison>,
    enrollment: Arc<Mutex<()>>,
}

pub fn router(address: String, prison: Arc<Prison>, _orca: Arc<Orca>) -> Router {
    Router::new()
        .route("/api/cell/enroll", post(enroll))
        .route("/api/cell/tick", post(tick))
        .layer(DefaultBodyLimit::max(loopback::MAX_REQUEST_BYTES))
        .with_state(Local {
            address,
            prison,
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

#[tokio::test]
async fn former_mailbox_route_returns_not_found() {
    let temp = tempfile::tempdir().unwrap();
    let listener = tokio::net::TcpListener::bind(std::net::SocketAddr::from((std::net::Ipv4Addr::LOCALHOST, 0))).await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = router(
        addr.to_string(),
        Arc::new(Prison::open(temp.path()).unwrap()),
        Arc::new(Orca::new(temp.path())),
    );
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let http = crate::brain::local_client(std::time::Duration::from_secs(2)).unwrap();
    for method in [reqwest::Method::GET, reqwest::Method::POST] {
        let response = http
            .request(method, format!("http://{addr}/api/mailbox/wk-20261202-0100-0012"))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }
    server.abort();
}
