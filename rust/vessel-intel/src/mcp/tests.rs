use super::*;
use crate::{Database, EmbeddedAccess, Privacy, Project, router};
use axum::{body::Body, http::Request};
use http_body_util::BodyExt;
use std::sync::{Arc, atomic::{AtomicBool, Ordering}};
use tower::ServiceExt;

struct Fixture(AtomicBool);

impl EmbeddedAccess for Fixture {
    fn authenticate(&self, _: &HeaderMap) -> Result<Identity> { Ok(Identity::Member("fixture".into())) }
    fn project(&self, _: &str) -> Option<Project> {
        Some(Project { public_engineering: true, allow_deepseek: false, repos: vec![], aliases: vec![] })
    }
    fn permits(&self, _: &str, project: &str, _: Permission) -> bool { project != "denied" }
    fn projects(&self) -> Vec<String> {
        let mut rows = ["zeta", "alpha", "denied", "alpha"];
        if self.0.fetch_xor(true, Ordering::Relaxed) { rows.reverse(); }
        rows.map(str::to_owned).to_vec()
    }
    fn members(&self, _: &str) -> Vec<String> { vec!["fixture".into()] }
    fn other_project_labels(&self, _: Option<&str>) -> Result<Vec<String>> { Ok(vec![]) }
}

#[tokio::test]
async fn resources_list_bytes_ignore_provider_iteration_order() {
    let app = App::with_embedded_policy(Database::memory().unwrap(), Arc::new(Fixture(AtomicBool::new(false))),
        Privacy::new(vec![]), vec![], None).unwrap();
    let service = router(app);
    let mut first = None;
    for _ in 0..16 {
        let request = Request::post("/mcp").header("content-type", "application/json").body(Body::from(
            r#"{"jsonrpc":"2.0","id":71,"method":"resources/list","params":{}}"#)).unwrap();
        let response = service.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), 200);
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        let value: Value = serde_json::from_slice(&bytes).unwrap();
        let resources = value["result"]["resources"].as_array().unwrap();
        assert_eq!(resources.len(), 8);
        assert_eq!(resources[0]["uri"], "vessel://kb/alpha");
        assert_eq!(resources[4]["uri"], "vessel://kb/zeta");
        assert_eq!(&bytes, first.get_or_insert_with(|| bytes.clone()));
    }
}
