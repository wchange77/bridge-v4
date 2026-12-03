use std::path::Path;
use std::sync::LazyLock;

use fancy_regex::Regex;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::config::truthy;
use crate::gate::addr_in;
use crate::py::{self, Fail, Res, py_str};
use crate::sign;

pub(super) const ACTIONS: [&str; 2] = ["add-agent", "upgrade-node"];
// onboard::hosts still imports this symbol for its unconfigured case.
pub(super) static FOUR: [&str; 0] = [];
pub(super) const CLI: [(&str, Option<&str>, &str); 3] = [
    ("codex", Some("@openai/codex"), "在那台终端执行 codex login --device-auth，按屏幕上的码在手机或浏览器确认"),
    ("claude", Some("@anthropic-ai/claude-code"), "在那台终端执行 claude，按提示登录（/login）"),
    ("agy", None, "在那台桌面会话终端执行 agy，按屏幕提示完成独立 Google 账号登录"),
];
static NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-z][a-z0-9-]{1,30}\z").unwrap());
static USER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z0-9._-]{1,32}\z").unwrap());
static PUBKEY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^ssh-ed25519 [A-Za-z0-9+/]{60,100}={0,2}( [\w.@-]{1,60})?\z").unwrap());

pub(super) fn s(v: &Value) -> String {
    if truthy(Some(v)) { py_str(v) } else { String::new() }
}

pub(super) fn list(v: &Value) -> &[Value] {
    v.as_array().map(Vec::as_slice).unwrap_or(&[])
}

pub(super) fn sorted(value: &Value) -> Value {
    match value {
        Value::Object(m) => {
            let mut rows: Vec<_> = m.iter().collect();
            rows.sort_by(|a, b| a.0.cmp(b.0));
            Value::Object(rows.into_iter().map(|(k, v)| (k.clone(), sorted(v))).collect())
        }
        Value::Array(a) => Value::Array(a.iter().map(sorted).collect()),
        v => v.clone(),
    }
}

pub(super) fn make(action: &str, params: Value, title: String, steps: Vec<Value>, rec: String) -> Value {
    let ordered = py::py_json(&sorted(&json!(steps)));
    let sha = sign::hex(&Sha256::digest(ordered.as_bytes()));
    json!({"action": action, "params": params, "title": title, "steps": steps, "sha": &sha[..16], "rec_why": rec})
}

pub(super) fn reason(plan: &Value) -> String {
    let mut out = String::from("会做这几步（现在什么都还没做，点「照做」才开始）：");
    for (i, step) in list(&plan["steps"]).iter().enumerate() {
        use std::fmt::Write;
        let (at, title, cmd) = (s(&step["where"]), s(&step["title"]), s(&step["cmd"]));
        write!(out, "\n{}. [{at}] {title}", i + 1).unwrap();
        if step["kind"] == "kitconf" { write!(out, "：写入 {cmd}").unwrap(); }
        else if !cmd.is_empty() { write!(out, "：{cmd}").unwrap(); }
        if step["kind"] == "human" { out.push_str("（要人做）"); }
    }
    out
}

fn step(kind: &str, place: &str, title: &str, cmd: &str) -> Value {
    json!({"kind": kind, "where": place, "title": title, "cmd": cmd})
}

fn tool(place: &str, title: &str, name: &str, args: &[&str]) -> Value {
    let command = [name, &args.join(" ")].join(" ");
    let mut v = step("tool", place, title, &command);
    v["tool"] = json!(name);
    v["args"] = json!(args);
    v
}

fn collect(place: &str, title: &str, key: &str) -> Value {
    let mut v = step("collect", place, title, &format!("kit-collect {key} {place}"));
    v["collector"] = json!(key);
    v
}

fn job(place: &str, title: &str, cmd: &str, name: &str) -> Value {
    let mut v = step("job", place, title, cmd);
    v["name"] = json!(name);
    v
}

fn conf(place: &str, title: &str, cmd: &str, file: &str) -> Value {
    let mut v = step("kitconf", place, title, cmd);
    v["file"] = json!(file);
    v
}

pub(super) fn add(params: &Value, hosts: &[String], status: &Value) -> Res<Value> {
    let (host, agent) = (s(&params["host"]), s(&params["agent"]));
    if hosts.is_empty() { return Err(Fail::value("先配置主机，再添加 agent")); }
    if !hosts.contains(&host) { return Err(Fail::value(format!("只能给已配置的主机加：{}", hosts.join("、")))); }
    let Some((_, package, login)) = CLI.iter().find(|(id, _, _)| id == &agent) else {
        return Err(Fail::value("只能加 codex、claude、agy（新电脑只接 codex，在节点页接入）"));
    };
    let a = &status["agents"][&host]["agents"][&agent];
    let p = json!({"host": host, "agent": agent});
    let installed = truthy(a.get("installed"));
    if !installed && package.is_none() {
        let steps = vec![
            step("human", &host, &format!("先在那台装好 {agent} 命令行（~/.local/bin/{agent}）并完成登录"), &format!("{agent} --version")),
            collect(&host, "重采这台的 agent 信息（装好后更新环境页）", "kit-agents"),
        ];
        return Ok(make("add-agent", p, format!("给 {host} 准备 {agent}（先装 CLI）"), steps,
            format!("{agent} 尚未安装：先提示安装并重采，确认 CLI 就绪")));
    }
    let mut steps = vec![if installed {
        let ver = a["version"].as_str().filter(|v| !v.is_empty()).unwrap_or("版本没报");
        step("note", &host, &format!("{agent} 已经装了（{ver}），不重装"), "")
    } else {
        job(&host, &format!("装 {agent}"), &format!("npm install -g {}", package.unwrap()), &format!("onboard-{agent}"))
    }];
    steps.extend([
        tool(&host, "同步自带技能（kit-skills own，含合规隔离过滤）", "kit-skills", &["own"]),
        tool(&host, "同步规则（AGENTS-global.md 生成各 agent 的规则文件）", "kit-skills", &["rules"]),
        collect(&host, "重采这台的 agent 信息（环境页跟着变）", "kit-agents"),
        tool(&host, "网络与出口准入预检（kit-net-verify --gate）", "kit-net-verify", &["--gate"]),
    ]);
    steps.push(step("human", &host, &format!("登录 {agent}（凭证留在那台，不经舰桥）"), login));
    Ok(make("add-agent", p, format!("给 {host} 加 {agent}"), steps, "只装 CLI、同步规则、核对网络闸门，不删东西；登录要你在那台点".into()))
}

pub(super) struct Network<'a> {
    pub hub: &'a str,
    pub kit: &'a Path,
    pub guests: &'a [String],
    pub hosts: &'a [String],
    pub known: &'a [String],
    pub stage1: &'a Value,
}

pub(super) fn upgrade(params: &Value, nodes: &Value, net: Network<'_>) -> Res<Value> {
    let id = s(&params["node"]);
    let n = list(&nodes["nodes"]).iter().find(|x| x["id"] == id).ok_or_else(|| Fail::value("没有这个节点"))?;
    if truthy(n.get("guest")) || [&n["ip"], &n["paired_ip"], &params["ip"]].into_iter()
        .filter_map(Value::as_str).any(|ip| addr_in(ip, net.guests))
    {
        return Err(Fail::value("这台是访客（朋友的机器，地址在 guest_cidrs 里）：访客只能接节点、只能有时效，不能升为正式成员。真要把它当自己的机器，先在 Tailscale 给它换成成员标签、从 guest_cidrs 去掉，再重新接入"));
    }
    if truthy(n.get("expired")) { return Err(Fail::value("这台的有效期到了：先在节点页「有效期」里续期，再升为正式成员")); }
    if !net.known.iter().any(|h| h == net.hub) {
        return Err(Fail::value("先配置主机并登记中枢，再升级节点"));
    }
    let name = s(&params["name"]);
    let user = s(&params["user"]);
    let (name, user) = (py::strip(&name), py::strip(&user));
    let hello_os = s(&n["hello"]["os"]).to_lowercase();
    let os = params.get("os").filter(|v| truthy(Some(v))).map(s).unwrap_or_else(|| if hello_os == "darwin" { "mac".into() } else { hello_os });
    let os = py::strip(&os);
    let ip = [&params["ip"], &n["ip"], &n["paired_ip"]].into_iter().find(|v| truthy(Some(v))).map_or(String::new(), s);
    let ip = py::strip(&ip);
    let pubkey = s(&params["pubkey"]).split_whitespace().collect::<Vec<_>>().join(" ");
    if !NAME.is_match(name).unwrap_or(false) { return Err(Fail::value("机器名用小写字母开头，只用小写字母、数字、-（2–31 个字）")); }
    if name == net.hub || matches!(name, "sandbox" | "hub") { return Err(Fail::value(format!("已经有叫 {name} 的机器了，换个名字"))); }
    if !USER.is_match(user).unwrap_or(false) { return Err(Fail::value("那台的登录用户名只能是字母、数字、. _ -")); }
    if !matches!(os, "windows" | "mac" | "linux") { return Err(Fail::value("系统要选 windows / mac / linux")); }
    if ip.split('.').count() != 4 || !ip.split('.').all(|p| p.len() <= 3 && p.bytes().all(|b| b.is_ascii_digit()) && p.parse::<u8>().is_ok()) {
        return Err(Fail::value("要那台的 IPv4 地址（节点连着时自动带上）"));
    }
    if !pubkey.is_empty() && !PUBKEY.is_match(&pubkey).unwrap_or(false) {
        return Err(Fail::value("公钥要是一行 ssh-ed25519 AAAA… 注释（那台 ~/.ssh/id_ed25519.pub 的内容，不是私钥）"));
    }
    let win = os == "windows";
    let host_line = if win { format!("{name} {ip} {user} shell=cmd") } else { format!("{name} {ip} {user}") };
    let table = std::fs::read_to_string(net.kit.join("net/hosts.conf")).unwrap_or_default();
    let existing = table.lines().map(|line| line.split('#').next().unwrap_or("").split_whitespace().collect::<Vec<_>>())
        .find(|row| row.first() == Some(&name));
    let same = existing.as_ref().is_some_and(|r| r.iter().copied().eq(host_line.split_whitespace()));
    if !same && (existing.is_some() || net.known.iter().any(|h| h == name)) {
        return Err(Fail::value(format!("已经有叫 {name} 的机器了，换个名字")));
    }
    let mut p = json!({"node": id, "name": name, "user": user, "os": os, "ip": ip});
    if !pubkey.is_empty() { p["pubkey"] = json!(pubkey); }
    let node_name = n["name"].as_str().filter(|x| !x.is_empty()).unwrap_or(&id);
    let hub = net.hub;
    if same && (list(net.stage1).iter().any(|n| n == name) || truthy(params.get("verify"))) {
        let table = std::fs::read_to_string(net.kit.join("net/kitenv.conf")).unwrap_or_default();
        if !table.lines().any(|ln| ln.split_whitespace().next() == Some(name)) && !net.known.iter().any(|h| h == name) {
            return Err(Fail::value(format!("先按上张卡把 {name} 的 python 路径写进中枢 net/kitenv.conf，再出准入验收卡")));
        }
        let steps = vec![
            tool(name, "目标机网络与出口准入硬闸门（kit-net-verify --gate，不通则中止）", "kit-net-verify", &["--gate"]),
            collect(name, "中枢采集网络准入凭证（kit-collect kit-net-verify）", "kit-net-verify"),
            collect(name, "中枢第一次采集环境（kit-collect kit-env）", "kit-env"),
            collect(name, "中枢第一次采集项目（kit-collect kit-projects）", "kit-projects"),
            step("human", hub, "首次全盘索引与文件同步（较慢，按需跑）", &format!("kit-collect kit-scan {name}；要同步文件就把那台加进 Syncthing")),
            step("note", "舰桥", &format!("{name} 过闸门并采完后，可在环境页点「添加」把 {name}·codex 加进协作室名单；节点「{node_name}」可在节点页停用"), ""),
        ];
        return Ok(make("upgrade-node", p, format!("验收正式成员 {name}（准入闸门与首次采集）"), steps,
            "先在目标机真跑 kit-net-verify --gate 硬闸门，通过才做首次采集".into()));
    }
    let mut steps = Vec::new();
    if pubkey.is_empty() {
        steps.push(step("human", name, "在那台生成钥匙，把公钥填回来再出一次卡", r#"ssh-keygen -t ed25519 -N "" -f ~/.ssh/id_ed25519 && cat ~/.ssh/id_ed25519.pub"#));
    }
    steps.push(conf(hub, "登记机器（net/hosts.conf）", &host_line, "net/hosts.conf"));
    let home = format!("C:/Users/{user}");
    if win {
        steps.push(step("human", hub, "登记采集命令（net/kitenv.conf）：Windows 要写那台 python 的完整路径",
            &format!("{name}\t<那台 python.exe 的完整路径> {home}/work/agent-kit/bin/kit-env")));
    } else {
        steps.push(conf(hub, "登记采集命令（net/kitenv.conf）", &format!("{name}\tpython3 ~/work/agent-kit/bin/kit-env"), "net/kitenv.conf"));
    }
    let roots = if win { format!("{home}|D:/") } else { "~".into() };
    steps.push(conf(hub, "登记要扫的目录（net/scan.conf）", &format!("{name}\t{roots}"), "net/scan.conf"));
    if !pubkey.is_empty() {
        let path = format!("net/keys/{name}.pub");
        steps.push(conf(hub, &format!("登记公钥（{path}）"), &pubkey, &path));
    }
    steps.push(tool(hub, "中枢按新的机器表重写 ssh 设置", "kit-net", &["apply"]));
    for host in net.hosts.iter().filter(|h| h.as_str() != name && h.as_str() != hub) {
        steps.push(job(host, "拉最新的 agent-kit，按新的机器表重写 ssh 设置", "cd ~/work/agent-kit && git pull --ff-only && kit-net apply", "onboard-kit-net"));
    }
    let gate = if win { format!(r#"ssh {name} "python {home}/work/agent-kit/bin/kit-net-verify --gate""#) }
        else { format!("ssh {name} '~/work/agent-kit/bin/kit-net-verify --gate'") };
    steps.extend([
        step("human", name, &format!("在那台取一份 {hub} 的 agent-kit 正本，在仓库内运行安装"), &format!("./install.sh --host {name}")),
        step("human", hub, "管理员把那台的公钥加进 authorized_keys（要人确认）", ""),
        step("human", hub, "那台装好并配通钥匙后，再点一次「升为正式成员」出准入验收卡（舰桥真跑 --gate 闸门并做首次采集；中枢手动等价命令如下）",
            &format!("kit-net test && {gate} && kit-collect kit-net-verify {name} && kit-collect kit-env {name} && kit-collect kit-projects {name} && kit-collect kit-scan {name}")),
        step("human", name, "要同步文件的话把那台加进 Syncthing", ""),
        step("note", "舰桥", &format!("节点「{node_name}」留着；正式接好后可以在节点页停用它"), ""),
    ]);
    Ok(make("upgrade-node", p, format!("把节点「{node_name}」升为正式成员 {name}"), steps, "只往 agent-kit 加几行配置、重写 ssh 设置，不删东西".into()))
}

#[test]
fn add_agent_requires_a_registered_host() {
    let params = json!({"host": "box-c", "agent": "codex"});
    let status = json!({});
    assert!(add(&params, &[], &status).unwrap_err().text().contains("先配置主机"));
    let hosts = ["box-a".into(), "box-b".into()];
    assert!(add(&params, &hosts, &status).unwrap_err().text().contains("box-a、box-b"));
    let plan = add(&params, &["box-c".into()], &status).unwrap();
    assert!(list(&plan["steps"]).iter().all(|s| s["where"] == "box-c"));
}

#[test]
fn upgrade_uses_the_registered_hub_and_checks_name_conflicts() {
    let kit = Path::new("unused-fixture");
    let hosts = ["box-a".into(), "box-b".into()];
    let nodes = json!({"nodes": [{"id": "sample", "ip": "192.0.2.21", "hello": {"os": "linux"}}]});
    let stage1 = Value::Null;
    let net = |known| Network { hub: "box-a", kit, guests: &[], hosts: &hosts, known, stage1: &stage1 };
    let mut params = json!({"node": "sample", "name": "box-b", "user": "operator"});
    assert!(upgrade(&params, &nodes, net(&[])).unwrap_err().text().contains("先配置主机"));
    assert!(upgrade(&params, &nodes, net(&hosts)).unwrap_err().text().contains("已经有叫 box-b"));
    params["name"] = json!("box-c");
    let plan = upgrade(&params, &nodes, net(&hosts)).unwrap();
    assert!(list(&plan["steps"]).iter().any(|s| s["where"] == "box-c"
        && s["title"].as_str().unwrap().contains("box-a") && s["cmd"] == "./install.sh --host box-c"));
}

#[test]
fn matches_python_plans_and_card_text() {
    let fixture: Value = serde_json::from_str(include_str!("../../tests-data/onboard_cases.json")).unwrap();
    let dir = std::env::temp_dir().join(format!("bridge-onboard-{}", sign::hex(&sign::random(6))));
    std::fs::create_dir_all(dir.join("net")).unwrap();
    for (name, value) in fixture["files"].as_object().unwrap() {
        std::fs::write(dir.join("net").join(name), value.as_str().unwrap()).unwrap();
    }
    let strings = |k| list(&fixture[k]).iter().map(s).collect::<Vec<_>>();
    let hosts = strings("hosts");
    let known = strings("known");
    let guests = strings("guests");
    let hub = fixture["hub"].as_str().unwrap();
    for case in list(&fixture["steps"]) {
        let plan = if case[0] == "add-agent" { add(&case[1], &hosts, &fixture["status"]) }
        else { upgrade(&case[1], &fixture["nodes"], Network { hub, kit: &dir,
            guests: &guests, hosts: &hosts, known: &known, stage1: &fixture["stage1"] }) };
        let got = match plan {
            Ok(v) => json!({"reason": reason(&v), "plan": v}),
            Err(e) => json!({"error": e.text()}),
        };
        if case[0] == "add-agent" && got["plan"].is_object() {
            let steps = list(&got["plan"]["steps"]);
            assert!(!steps.iter().any(|step| step["kind"] == "roster"));
            assert!(steps.iter().any(|step| step["kind"] == "collect" && step["collector"] == "kit-agents"));
            if steps.iter().any(|step| step["kind"] == "tool") {
                assert!(steps.iter().any(|step| step["tool"] == "kit-net-verify" && step["args"] == json!(["--gate"])));
            }
        } else {
            let mut expected = case[2].clone();
            if let Some(error) = expected["error"].as_str().filter(|text| text.starts_with("只能给四台加")) {
                expected["error"] = json!(error.replacen("只能给四台加", "只能给已配置的主机加", 1));
            }
            let old = &expected["plan"];
            let mut steps = list(&old["steps"]).to_vec();
            if let Some(install) = steps.iter_mut().find(|s| s["title"] == "在那台装 agent-kit") {
                let name = old["params"]["name"].as_str().unwrap();
                *install = step("human", name, &format!("在那台取一份 {hub} 的 agent-kit 正本，在仓库内运行安装"), &format!("./install.sh --host {name}"));
                let plan = make("upgrade-node", old["params"].clone(), s(&old["title"]), steps, s(&old["rec_why"]));
                expected = json!({"plan": plan, "reason": reason(&plan)});
            }
            assert_eq!(got, expected, "{} {}", case[0], case[1]);
        }
    }
    std::fs::remove_dir_all(dir).unwrap();
}
