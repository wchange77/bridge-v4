#![cfg(unix)]

use std::{
    fs::{self, DirBuilder},
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    process::{Command, Output},
    time::{SystemTime, UNIX_EPOCH},
};

use serde_json::{Value, json};

fn scratch() -> PathBuf {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!("bridge-status-{}-{stamp}", std::process::id()));
    DirBuilder::new().mode(0o700).create(&root).unwrap();
    root
}

fn status(state: &Path, extra: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_bridge"))
        .env_clear()
        .current_dir(if state.is_dir() {
            state
        } else {
            state.parent().unwrap()
        })
        .args(["git-gate", "status", "--state"])
        .arg(state)
        .args(extra)
        .output()
        .unwrap()
}

#[test]
fn status_only_emits_seven_counters_and_leaves_the_registry_untouched() {
    let root = scratch();
    let members = root.join("members");
    fs::create_dir(&members).unwrap();
    let table = members.join("members.json");
    let key = format!("ssh-ed25519 {} marker", "C".repeat(68));
    let data = json!({
        "members":{
            "owner":{"role":"owner","status":"active","keys":[
                {"key":key,"id":"000000000001","comment":"hidden-marker"},
                {"key":key,"id":"000000000002","project":"alpha"},
                {"key":key,"id":"invalid"},
                {"key":"broken","id":"000000000003"}
            ]},
            "inactive":{"role":"member","status":"disabled","keys":[{"key":key,"id":"000000000004"}]},
            "guest":{"role":"guest","status":"active","keys":[{"key":key,"id":"000000000005"}]},
            "empty":{"role":"member","status":"active"}
        },
        "grants":{},"projects":{"alpha":{}}
    });
    fs::write(&table, data.to_string()).unwrap();
    let before = table.metadata().unwrap().modified().unwrap();
    let out = status(&root, &[]);
    assert!(out.status.success() && out.stderr.is_empty());
    let result: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(
        result
            == json!({"members":4,"active_members":2,"registered":6,
        "disabled":2,"invalid":2,"usable":2,"project_only":1})
    );
    // Even a stray generation flag must not create a file or echo its name.
    let bad = status(&root, &["--out", "forbidden-marker"]);
    assert!(!bad.status.success() && bad.stdout.is_empty());
    assert!(!String::from_utf8_lossy(&bad.stderr).contains("forbidden-marker"));
    assert_eq!(table.metadata().unwrap().modified().unwrap(), before);
    assert_eq!(fs::read_dir(&root).unwrap().count(), 1);
    assert_eq!(fs::read_dir(&members).unwrap().count(), 1);
}

#[test]
fn status_distinguishes_an_empty_table_from_a_missing_or_damaged_one() {
    let root = scratch();
    let absent = root.join("missing-marker");
    let output = status(&absent, &[]);
    assert!(!output.status.success() && output.stdout.is_empty());
    assert!(!String::from_utf8_lossy(&output.stderr).contains("missing-marker"));
    assert!(!absent.exists());
    let members = root.join("members");
    fs::create_dir(&members).unwrap();
    fs::write(members.join("members.json"), "damaged-marker").unwrap();
    let broken = status(&root, &[]);
    assert!(!broken.status.success() && broken.stdout.is_empty());
    assert_eq!(broken.stderr, output.stderr);

    let empty = scratch();
    fs::create_dir(empty.join("members")).unwrap();
    fs::write(
        empty.join("members/members.json"),
        r#"{"members":{},"projects":{},"grants":{}}"#,
    )
    .unwrap();
    let zero = status(&empty, &[]);
    assert!(zero.status.success() && zero.stderr.is_empty());
    let result: Value = serde_json::from_slice(&zero.stdout).unwrap();
    let fields = result.as_object().unwrap();
    assert!(fields.len() == 7 && fields.values().all(|count| count == 0));
}
