// Prompt-prefix cache stability tests inspired by sandogeek / cursor-byok-next (MIT).

use std::time::Duration;

use serde_json::json;

use super::ProjectContext;
use crate::{AccessConfig, App, Database, Outbound, digest};

const TEST_TOKEN: &str = concat!("bm_", "fixture_prefix_stability_tests_01");

fn fixture_app() -> App {
    let cfg: AccessConfig = serde_json::from_value(json!({
        "projects": {
            "alpha": {
                "public_engineering": true,
                "repos": ["example/alpha", "example/beta"],
                "allow_deepseek": true
            }
        },
        "grants": { "alice": { "alpha": "write" } },
        "tokens": [{ "kind": "member", "member": "alice", "sha256": digest(TEST_TOKEN) }]
    }))
    .unwrap();
    App::new(Database::memory().unwrap(), cfg, Outbound::default()).unwrap()
}

#[test]
fn project_context_canonicalize_produces_byte_identical_json_across_permutations() {
    let sha_a = "a".repeat(40);
    let sha_b = "b".repeat(40);
    let sha_c = "c".repeat(40);

    let mut ctx_a: ProjectContext = serde_json::from_value(json!({
        "repos": [
            {
                "repo": "example/beta",
                "paths": ["src/z.rs", "src/a.rs", "src/m.rs"],
                "docs": [
                    { "path": "docs/z.md", "text": "Z doc" },
                    { "path": "docs/a.md", "text": "A doc" }
                ],
                "commits": [
                    { "sha": sha_c, "subject": "third" },
                    { "sha": sha_a, "subject": "first" }
                ]
            },
            {
                "repo": "example/alpha",
                "paths": ["Cargo.toml", "src/lib.rs"],
                "docs": [
                    { "path": "docs/plan.md", "text": "Plan" },
                    { "path": "docs/arch.md", "text": "Arch" }
                ],
                "commits": [
                    { "sha": sha_b, "subject": "second" },
                    { "sha": sha_a, "subject": "init" }
                ]
            }
        ]
    }))
    .unwrap();

    let mut ctx_b: ProjectContext = serde_json::from_value(json!({
        "repos": [
            {
                "repo": "example/alpha",
                "paths": ["src/lib.rs", "Cargo.toml"],
                "docs": [
                    { "path": "docs/arch.md", "text": "Arch" },
                    { "path": "docs/plan.md", "text": "Plan" }
                ],
                "commits": [
                    { "sha": sha_a, "subject": "init" },
                    { "sha": sha_b, "subject": "second" }
                ]
            },
            {
                "repo": "example/beta",
                "paths": ["src/m.rs", "src/z.rs", "src/a.rs"],
                "docs": [
                    { "path": "docs/a.md", "text": "A doc" },
                    { "path": "docs/z.md", "text": "Z doc" }
                ],
                "commits": [
                    { "sha": sha_a, "subject": "first" },
                    { "sha": sha_c, "subject": "third" }
                ]
            }
        ]
    }))
    .unwrap();

    ctx_a.canonicalize();
    ctx_b.canonicalize();

    let json_a = serde_json::to_string(&ctx_a).unwrap();
    let json_b = serde_json::to_string(&ctx_b).unwrap();
    assert_eq!(json_a.as_bytes(), json_b.as_bytes());
}

#[tokio::test]
async fn model_context_keeps_byte_identical_approved_context_and_knowledge_across_calls() {
    let app = fixture_app();
    app.index_markdown(
        "alpha",
        "docs/knowledge/handover.md",
        "# BundleHandover\nDeterministic prefix guide for handover state.",
        &[],
    )
    .unwrap();
    app.index_markdown(
        "alpha",
        "docs/knowledge/spill.md",
        &format!("# BundleHandover Spill\n{}", "Long stable note. ".repeat(180)),
        &[],
    )
    .unwrap();

    let sha1 = "1".repeat(40);
    let sha2 = "2".repeat(40);
    let long_excerpt = "Stable architecture paragraph. ".repeat(85); // > 2048B triggers content-addressed spill

    let ctx_perm1: ProjectContext = serde_json::from_value(json!({
        "repos": [
            {
                "repo": "example/beta",
                "paths": ["src/b.rs", "src/a.rs"],
                "docs": [{ "path": "docs/overview.md", "text": long_excerpt }],
                "commits": [{ "sha": sha2, "subject": "feat: two" }, { "sha": sha1, "subject": "feat: one" }]
            },
            {
                "repo": "example/alpha",
                "paths": ["src/z.rs", "src/lib.rs"],
                "docs": [{ "path": "docs/guide.md", "text": "Guide body" }],
                "commits": [{ "sha": sha1, "subject": "init" }]
            }
        ]
    }))
    .unwrap();

    let ctx_perm2: ProjectContext = serde_json::from_value(json!({
        "repos": [
            {
                "repo": "example/alpha",
                "paths": ["src/lib.rs", "src/z.rs"],
                "docs": [{ "path": "docs/guide.md", "text": "Guide body" }],
                "commits": [{ "sha": sha1, "subject": "init" }]
            },
            {
                "repo": "example/beta",
                "paths": ["src/a.rs", "src/b.rs"],
                "docs": [{ "path": "docs/overview.md", "text": long_excerpt }],
                "commits": [{ "sha": sha1, "subject": "feat: one" }, { "sha": sha2, "subject": "feat: two" }]
            }
        ]
    }))
    .unwrap();

    app.import_project_context("alpha", &ctx_perm1).unwrap();
    let first = app.model_context("alpha", "handover").await.unwrap();

    // Wait briefly to prove no wall-clock timestamp or nonce drifts into the prompt prefix.
    tokio::time::sleep(Duration::from_millis(20)).await;
    let second = app.model_context("alpha", "handover").await.unwrap();

    // Re-import permuted equivalent context and query again.
    app.import_project_context("alpha", &ctx_perm2).unwrap();
    let third = app.model_context("alpha", "handover").await.unwrap();

    assert_eq!(
        first["approved_context"].to_string().as_bytes(),
        second["approved_context"].to_string().as_bytes()
    );
    assert_eq!(
        first["approved_context"].to_string().as_bytes(),
        third["approved_context"].to_string().as_bytes()
    );
    assert_eq!(
        first["knowledge"].to_string().as_bytes(),
        second["knowledge"].to_string().as_bytes()
    );
    assert_eq!(
        first["knowledge"].to_string().as_bytes(),
        third["knowledge"].to_string().as_bytes()
    );
    assert_eq!(first.to_string().as_bytes(), third.to_string().as_bytes());
}
