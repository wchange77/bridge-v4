use super::*;

pub(super) fn setup(mut raw: Map<String, Value>) -> (Nodes, PathBuf) {
    let dir = std::env::temp_dir().join(format!("bridge-nodes-{}", sign::hex(&sign::random(8))));
    std::fs::create_dir_all(&dir).unwrap();
    raw.insert("node_kit_dir".to_string(), json!(dir));
    let mut nodes = Nodes::new(&Config { raw, app: dir.clone() }, &dir);
    nodes.now = || 1_800_000_000.0;
    (nodes, dir)
}

fn sub(v: &mut Value, lookup: &HashMap<String, String>) {
    match v {
        Value::Array(a) => a.iter_mut().for_each(|x| sub(x, lookup)),
        Value::Object(o) => o.values_mut().for_each(|x| sub(x, lookup)),
        Value::String(s) => if let Some(replacement) = lookup.get(s) { s.clone_from(replacement); },
        _ => {}
    }
}

#[test]
fn same_as_python() {
    let data: Value = serde_json::from_str(include_str!("../../tests-data/nodes_cases.json")).unwrap();
    let (nodes, tmp) = setup(data["cfg"].as_object().unwrap().clone());
    std::fs::write(tmp.join("agentdock.exe"), b"fixture executable").unwrap();
    std::fs::write(tmp.join("node-v20.1.2-win-x64.zip"), b"fixture archive").unwrap();
    let mut refs = HashMap::<String, String>::new();
    assert_eq!((nodes.now)(), data["now"].as_f64().unwrap());
    for (i, step) in data["steps"].as_array().unwrap().iter().enumerate() {
        let mut a = step["args"].clone();
        sub(&mut a, &refs);
        let arg = |i: usize| a[i].as_str().unwrap();
        let result = match step["op"].as_str().unwrap() {
            "endpoints" => Ok(json!(nodes.endpoints())),
            "view" => Ok(nodes.view()),
            "handle_post" => nodes.post(arg(0), &a[1], arg(2)),
            "pair" => nodes.pair(&a[0], arg(1), arg(2)).map(|v| json!(v)),
            "plan" => Ok(nodes.plan(arg(0), arg(1), arg(2), arg(3))),
            op => panic!("未知步骤 {op}"),
        };
        let mut got = result.unwrap_or_else(|e| json!({"value_error": e.text()}));
        match step["save"].as_str() {
            Some("$code") => {
                let code = got["code"].as_str().unwrap();
                assert!(yes(&CODE, code));
                refs.insert("$code".into(), code.into());
            }
            Some("$node") => {
                let id = got[1]["node"]["id"].as_str().unwrap();
                let token = got[1]["device_token"].as_str().unwrap();
                let file = std::fs::read_to_string(&nodes.file.path).unwrap();
                assert!(!file.contains(token) && file.contains(&digest(token)));
                refs.insert("$node".into(), id.into());
                refs.insert("$token".into(), token.into());
            }
            _ => {}
        }
        sub(&mut got, &refs.iter().map(|(k, v)| (v.clone(), k.clone())).collect());
        assert_eq!(got, step["expected"], "步骤 {i} {}", step["op"]);
    }
    std::fs::remove_dir_all(tmp).unwrap();
}

#[test]
fn simultaneous_pairing_cannot_duplicate_a_device() {
    let (nodes, tmp) = setup(json!({"nodes_enabled": true}).as_object().unwrap().clone());
    let ready = std::sync::Barrier::new(2);
    let one = || {
        let code = nodes.post("/api/nodes/pair-code", &json!({}), "127.0.0.1").unwrap();
        ready.wait();
        nodes.pair(&json!({"code": code["code"], "device_id": "test-same-device", "name": "fixture"}),
            "127.0.0.1", "").unwrap().0
    };
    let mut codes = std::thread::scope(|s| {
        let a = s.spawn(&one);
        let b = s.spawn(&one);
        [a.join().unwrap(), b.join().unwrap()]
    });
    codes.sort();
    assert_eq!(codes, [201, 409]);
    assert_eq!(nodes.view()["codes"], 1);
    std::fs::remove_dir_all(tmp).unwrap();
}

#[test]
fn damaged_registry_stays_intact_and_does_not_spend_code() {
    let (nodes, tmp) = setup(json!({"nodes_enabled": true}).as_object().unwrap().clone());
    let path = &nodes.file.path;
    std::fs::write(path, b"{").unwrap();
    let code = nodes.post("/api/nodes/pair-code", &json!({}), "127.0.0.1").unwrap();
    let body = json!({"code": code["code"], "device_id": "fixture-device", "name": "fixture"});
    assert!(nodes.pair(&body, "127.0.0.1", "").is_err());
    assert_eq!(std::fs::read(path).unwrap(), b"{");
    std::fs::write(path, b"{\"nodes\":{}}").unwrap();
    assert_eq!(nodes.pair(&body, "127.0.0.1", "").unwrap().0, 201);
    std::fs::remove_dir_all(tmp).unwrap();
}

#[test]
fn each_pairing_reply_keeps_its_own_deadline() {
    let (mut nodes, tmp) = setup(json!({"nodes_enabled": true}).as_object().unwrap().clone());
    let ip = "127.0.0.1";
    let request = |device| {
        let code = nodes.post("/api/nodes/pair-code", &json!({}), ip).unwrap();
        json!({"code": code["code"], "device_id": device, "name": "fixture"})
    };
    let first = request("fixture-long-code");
    let second = request("fixture-short-code");
    nodes.memory.lock().unwrap().codes.get_mut(second["code"].as_str().unwrap()).unwrap().exp = (nodes.now)() + 3.0;
    assert_eq!(nodes.pair(&first, ip, "").unwrap().0, 201);
    assert_eq!(nodes.pair(&second, ip, "").unwrap().0, 201);
    nodes.now = || 1_800_000_004.0;
    assert_eq!(nodes.pair(&second, ip, "").unwrap().0, 403);
    assert_eq!(nodes.pair(&first, ip, "").unwrap().0, 201);
    std::fs::remove_dir_all(tmp).unwrap();
}

#[test]
fn guest_address_cannot_use_an_internal_nodes_longer_deadline() {
    let (nodes, tmp) = setup(json!({"guest_cidrs": ["127.0.0.2/32"]}).as_object().unwrap().clone());
    let cap = (nodes.now)() + (GUEST_MAX_DAYS * DAY) as f64;
    assert!(nodes.guest_expiry_ok("127.0.0.1", Some(cap + 1.0)));
    assert!(nodes.guest_expiry_ok("127.0.0.2", Some(cap)));
    assert!(!nodes.guest_expiry_ok("127.0.0.2", Some(cap + 1.0)));
    assert!(!nodes.guest_expiry_ok("127.0.0.2", None));
    std::fs::remove_dir_all(tmp).unwrap();
}
