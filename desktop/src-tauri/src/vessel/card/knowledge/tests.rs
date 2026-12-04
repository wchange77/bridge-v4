use super::*;
use axum::{Json, Router, http::StatusCode, response::IntoResponse, routing::post};
use std::sync::{Arc, Mutex};

const WORK: &str = "wk-20261204-0100-abcd";
const DOC: &str = "practice/docs/knowledge/setup.md";

fn args(value: Value) -> Args {
    serde_json::from_value(value).unwrap()
}

#[test]
fn paths_are_docs_skills_or_recall_and_nothing_else() {
    assert_eq!(target(DOC), Some(Target::Doc(DOC.into())));
    assert_eq!(target(" skills/review "), Some(Target::Skill { id: "review".into(), version: None }));
    assert_eq!(
        target("skills/review@1.1.0"),
        Some(Target::Skill { id: "review".into(), version: Some("1.1.0".into()) })
    );
    assert_eq!(target("recall:rc-0123456789abcdef"), Some(Target::Recall("rc-0123456789abcdef".into())));
    for bad in [
        "", "/etc/passwd.md", "docs/../x.md", "docs/.hidden.md", "docs//x.md", "docs\\x.md", "skills/../x",
        "skills/a b", "skills/x@", "recall:", "recall:a/b", "docs/\u{7}.md",
    ] {
        assert_eq!(target(bad), None, "{bad:?}");
    }
    assert_eq!(target(&"a".repeat(301)), None);
    assert!(serde_json::from_value::<Args>(json!({ "op": "write" })).is_err());
    assert!(serde_json::from_value::<Args>(json!({ "op": "read", "project": "other" })).is_err(), "不能换项目");
}

#[test]
fn what_it_read_is_kept_once_newest_last_and_capped() {
    let item = |n: usize| Used { kind: UsedKind::Doc, path: format!("d{n}.md"), title: String::new(), at: n as i64 };
    let mut used = vec![];
    for n in 0..35 {
        record(&mut used, item(n));
    }
    assert_eq!(used.len(), USED_KEEP);
    assert_eq!(used[0].path, "d5.md");
    record(&mut used, item(10));
    assert_eq!(used.len(), USED_KEEP);
    assert_eq!(used.last().unwrap().path, "d10.md");
    assert_eq!(used.iter().filter(|item| item.path == "d10.md").count(), 1);
    // 文档和 Skill 同名也分开记。
    record(&mut used, Used { kind: UsedKind::Skill, path: "d10.md".into(), title: String::new(), at: 0 });
    assert_eq!(used.iter().filter(|item| item.path == "d10.md").count(), 2);
}

#[test]
fn long_text_comes_in_pieces_cut_on_character_boundaries() {
    let text = "知".repeat(TEXT_LIMIT);
    let first = slice(&text, 0);
    let piece = first["text"].as_str().unwrap();
    assert!(piece.contains("offset="), "{}", &piece[piece.len() - 80..]);
    let next: usize = piece.rsplit("offset=").next().unwrap().trim_end_matches(" 接着读）").parse().unwrap();
    assert!(text.is_char_boundary(next) && next <= TEXT_LIMIT);
    let second = slice(&text, next + 1);
    assert_eq!(second["offset"], next + 3, "从字符中间开始就往后挪到边界");
    assert_eq!(slice(&text, text.len())["text"], "（已经读完了）");
    assert_eq!(slice("短", 0)["text"], "短");
}

#[test]
fn replies_read_like_short_notes() {
    let found = json!({"hits":[
        {"path": DOC, "trail": ["安装", "端口"], "excerpt": "用 18795。"},
        {"path": "practice/docs/knowledge/long.md", "trail": [], "excerpt": "摘要", "recall_id": "rc-1", "spilled": true},
    ]});
    let text = search_text("端口", &found)["text"].as_str().unwrap().to_owned();
    assert!(text.starts_with("在知识库里找到 2 段"), "{text}");
    assert!(text.contains("1. practice/docs/knowledge/setup.md › 安装 › 端口\n   用 18795。"), "{text}");
    assert!(text.contains("2. practice/docs/knowledge/long.md\n"), "{text}");
    assert!(text.contains("read recall:rc-1"), "{text}");
    assert!(search_text("端口", &json!({"hits": []}))["text"].as_str().unwrap().contains("没找到「端口」"));

    let docs = json!({"documents":[{"path": DOC, "title": "安装", "sections": 2}, {"path": "a.md", "title": "", "sections": 1}], "truncated": true});
    let lock = json!({"skills":[{"id": "review", "version": "1.0.0"}]});
    let text = list_text(&docs, &lock)["text"].as_str().unwrap().to_owned();
    assert!(text.contains("- practice/docs/knowledge/setup.md · 安装（2 段）"), "{text}");
    assert!(text.contains("- a.md（1 段）"), "{text}");
    assert!(text.contains("只列了前 500 篇"), "{text}");
    assert!(text.contains("- skills/review@1.0.0"), "{text}");
    assert!(list_text(&Value::Null, &Value::Null)["text"].as_str().unwrap().contains("还是空的"));

    let page = json!({"withheld": 1, "sections": [
        {"trail": ["安装"], "excerpt": "先装 Node。"},
        {"trail": ["安装", "端口"], "excerpt": "摘要", "recall_id": "rc-9"},
        {"trail": [], "excerpt": "尾巴"},
    ]});
    let text = page_text(DOC, &page);
    assert!(text.starts_with("practice/docs/knowledge/setup.md\n\n## 安装\n先装 Node。\n\n## 安装 › 端口\n摘要\n"), "{text}");
    assert!(text.contains("read recall:rc-9 读全文"), "{text}");
    assert!(text.contains("\n尾巴\n"), "{text}");
    assert!(text.contains("有 1 段带私密内容"), "{text}");
    assert_eq!(recall_text("rc-9", &json!({"content": "全文"}))["text"], "全文");
    assert!(recall_text("rc-9", &json!({"content": "前半", "next_offset": 6}))["text"].as_str().unwrap().contains("offset=6"));
    assert_eq!(short("一二三", 2), "一二…");
}

/// 假的舰艇智力中枢：记下每次请求，按请求回话。
fn intel(seen: Arc<Mutex<Vec<Value>>>) -> Router {
    Router::new().route(
        "/mcp",
        post(move |Json(body): Json<Value>| {
            let seen = seen.clone();
            async move {
                seen.lock().unwrap().push(body.clone());
                let ok = |result: Value| (StatusCode::OK, Json(json!({"jsonrpc": "2.0", "id": 1, "result": result})));
                let resource = |uri: &str, mime: &str, text: String| {
                    ok(json!({"contents": [{"uri": uri, "mimeType": mime, "text": text}]}))
                };
                let uri = body["params"]["uri"].as_str().unwrap_or_default().to_owned();
                match (body["method"].as_str().unwrap_or_default(), body["params"]["name"].as_str()) {
                    ("tools/call", Some("search_kb")) => ok(json!({"isError": false, "structuredContent": {
                        "mode": "fts5",
                        "hits": [{"path": DOC, "trail": ["安装", "端口"], "excerpt": "用 18795。"}],
                    }})),
                    ("tools/call", Some("recall")) => ok(json!({"isError": false, "content": [{"type": "text",
                        "text": json!({"content": "全文前半", "next_offset": 12}).to_string()}]})),
                    ("resources/read", _) if uri == "vessel://kb-docs/practice" => resource(&uri, "application/json",
                        json!({"documents": [{"path": DOC, "title": "安装", "sections": 2}], "truncated": false}).to_string()),
                    ("resources/read", _) if uri == "vessel://skills/practice/skills.lock" => resource(&uri, "application/json",
                        json!({"skills": [
                            {"id": "review", "version": "1.0.0", "sha256": sha256("# Review 1.0")},
                            {"id": "review", "version": "1.1.0", "sha256": sha256("# Review 1.1")},
                            {"id": "bad", "version": "1", "sha256": "0".repeat(64)},
                        ]}).to_string()),
                    ("resources/read", _) if uri == "vessel://skills/practice/review/1.1.0" =>
                        resource(&uri, "text/markdown", "# Review 1.1".into()),
                    ("resources/read", _) if uri == "vessel://skills/practice/bad/1" =>
                        resource(&uri, "text/markdown", "# 被改过".into()),
                    ("resources/read", _) if uri == format!("vessel://kb/practice/{DOC}") => resource(&uri, "application/json",
                        json!({"path": DOC, "withheld": 0, "sections": [{"trail": ["安装"], "excerpt": "先装 Node。"}]}).to_string()),
                    ("resources/read", _) if uri.ends_with("/hot.md") => (StatusCode::CONFLICT, Json(json!({"jsonrpc": "2.0", "id": 1,
                        "error": {"code": -32009, "message": "confirm", "data": {"needs_confirm": true, "risk_flags": ["fragment_burst"]}}}))),
                    _ => (StatusCode::NOT_FOUND, Json(json!({"jsonrpc": "2.0", "id": 1, "error": {"code": -32000, "message": "Not Found"}}))),
                }
                .into_response()
            }
        }),
    )
}

#[tokio::test]
async fn reads_go_to_the_card_project_with_the_work_id() {
    let seen = Arc::new(Mutex::new(vec![]));
    let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(axum::serve(listener, intel(seen.clone())).into_future());
    let client = VesselClient::new(&format!("http://{address}"), format!("bvl_{}", "A".repeat(43))).unwrap();
    let text = |reply: &(Value, Option<Used>)| reply.0["text"].as_str().unwrap().to_owned();

    let found = fetch(&client, "practice", WORK, args(json!({"op": "search", "query": " 端口 "}))).await.unwrap();
    assert!(text(&found).contains("用 18795。"), "{}", text(&found));
    assert!(found.1.is_none(), "搜不算用过");
    let listed = fetch(&client, "practice", WORK, args(json!({"op": "list"}))).await.unwrap();
    assert!(text(&listed).contains("skills/review@1.1.0"), "{}", text(&listed));

    let doc = fetch(&client, "practice", WORK, args(json!({"op": "read", "path": DOC}))).await.unwrap();
    assert!(text(&doc).contains("## 安装\n先装 Node。"), "{}", text(&doc));
    let used = doc.1.unwrap();
    assert_eq!((used.kind, used.path.as_str(), used.title.as_str()), (UsedKind::Doc, DOC, "安装"));

    // Skill 不写版本就读最新的，正文要和清单里的摘要对得上。
    let skill = fetch(&client, "practice", WORK, args(json!({"op": "read", "path": "skills/review"}))).await.unwrap();
    assert_eq!(text(&skill), "# Review 1.1");
    assert_eq!(skill.1.unwrap().path, "skills/review@1.1.0");
    let tampered = fetch(&client, "practice", WORK, args(json!({"op": "read", "path": "skills/bad"}))).await;
    assert!(tampered.unwrap_err().contains("对不上"));
    let missing = fetch(&client, "practice", WORK, args(json!({"op": "read", "path": "skills/none"}))).await;
    assert!(missing.unwrap_err().contains("没有这个 Skill"));

    let part = fetch(&client, "practice", WORK, args(json!({"op": "read", "path": "recall:rc-9", "offset": 0}))).await.unwrap();
    assert!(text(&part).contains("offset=12"), "{}", text(&part));
    assert!(part.1.is_none());

    // 舰艇不给：没有这篇、要机主点头；参数不对就不去舰艇。
    let gone = fetch(&client, "practice", WORK, args(json!({"op": "read", "path": "docs/missing.md"}))).await;
    assert_eq!(gone.unwrap_err(), "舰艇上没有这一项");
    let hot = fetch(&client, "practice", WORK, args(json!({"op": "read", "path": "docs/hot.md"}))).await;
    assert!(hot.unwrap_err().contains("机主点头"));
    let before = seen.lock().unwrap().len();
    for bad in [json!({"op": "search"}), json!({"op": "search", "query": "a\u{7}"}), json!({"op": "read"}), json!({"op": "read", "path": "../x.md"})] {
        assert!(fetch(&client, "practice", WORK, args(bad)).await.is_err());
    }
    assert_eq!(seen.lock().unwrap().len(), before);

    // 每次都带着这张卡的工作号，项目都是这张卡的项目。
    for body in seen.lock().unwrap().iter() {
        let params = &body["params"];
        let work = params["work_id"].as_str().or(params["arguments"]["work_id"].as_str());
        assert_eq!(work, Some(WORK), "{body}");
        let project = params["arguments"]["project_id"].as_str().map(str::to_owned).unwrap_or_else(|| {
            params["uri"].as_str().unwrap().split('/').nth(3).unwrap().to_owned()
        });
        assert_eq!(project, "practice", "{body}");
    }
    server.abort();
}
