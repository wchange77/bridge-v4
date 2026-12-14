//! 舰桥的工具的小程序：在标准输入输出上一行一条说 MCP；不在卡的工作树里就拒绝。

use serde_json::Value;
use std::io::Cursor;

const INIT_REQ: &str = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"test","version":"1"}}}"#;
const INITIALIZED_NOTE: &str = r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#;
const LIST_REQ: &str = r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#;
const CALL_REQ: &str = r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"card_get","arguments":{}}}"#;

fn assert_mcp_transcript(replies: &[Value]) {
    assert_eq!(replies.len(), 3, "{replies:?}");

    let init = &replies[0];
    assert_eq!(init["id"], 1);
    assert_eq!(init["result"]["serverInfo"]["name"], "bridge");
    assert_eq!(init["result"]["protocolVersion"], "2025-06-18");

    // 通知不回话，第二条就是工具清单的回答。
    let listed = &replies[1];
    assert_eq!(listed["id"], 2);
    let names: Vec<_> = listed["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, bridge_v4_desktop::card_tools::TOOLS);

    // 临时目录不是卡的工作树：拒绝，不放行。
    let called = &replies[2];
    assert_eq!(called["id"], 3);
    assert_eq!(called["result"]["isError"], true);
    assert!(
        called["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("认不出")
    );
}

#[test]
fn the_shim_talks_mcp_over_stdio_and_refuses_outside_a_card() {
    let dir = tempfile::tempdir().unwrap();
    let input = format!("{INIT_REQ}\n{INITIALIZED_NOTE}\n{LIST_REQ}\n{CALL_REQ}\n");
    let mut out = Vec::new();
    let code = bridge_v4_desktop::card_tools::run_stdio_with(
        Cursor::new(input.as_bytes()),
        &mut out,
        dir.path(),
    );
    assert_eq!(code, 0);

    let replies: Vec<Value> = String::from_utf8(out)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_mcp_transcript(&replies);
}

#[cfg(feature = "native-ui")]
#[test]
fn the_shipped_binary_speaks_mcp_with_card_tools_flag() {
    use std::{
        io::{BufRead, BufReader, Write},
        process::{Command, Stdio},
    };

    let dir = tempfile::tempdir().unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_bridge-v4-desktop"))
        .arg(bridge_v4_desktop::card_tools::SHIM_FLAG)
        .current_dir(dir.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut out = BufReader::new(child.stdout.take().unwrap());

    let mut read = || -> Value {
        let mut line = String::new();
        out.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap()
    };

    let mut replies = Vec::new();
    writeln!(stdin, "{INIT_REQ}").unwrap();
    stdin.flush().unwrap();
    replies.push(read());

    writeln!(stdin, "{INITIALIZED_NOTE}").unwrap();
    writeln!(stdin, "{LIST_REQ}").unwrap();
    stdin.flush().unwrap();
    replies.push(read());

    writeln!(stdin, "{CALL_REQ}").unwrap();
    stdin.flush().unwrap();
    replies.push(read());

    drop(stdin);
    assert!(child.wait().unwrap().success());
    assert_mcp_transcript(&replies);
}
