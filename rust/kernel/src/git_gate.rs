//! SSH forced command for the company Git account.
pub(crate) mod receive;

use std::io::{self, BufRead, BufReader, IsTerminal};
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::kitcall::shquote;
use crate::members::registry::{Level, Registry, WriteBy, active, level, list, low, map, repo_of, valid_id, valid_key};
use crate::members::store::{Result, invalid, write_private};
use crate::py;

const HEADER: &str = "# 由 bridge tools/git_gate.py 生成（公司舰桥的成员表）：手改会被下一次生成覆盖";
const DENIED: &str = "没有这个仓库或无权访问";
const OPTS: &str = "no-port-forwarding,no-X11-forwarding,no-agent-forwarding,no-pty";

fn norm_root(path: &str) -> String { path.replace('\\', "/").trim_end_matches('/').to_owned() }

fn repo_name(name: &str) -> bool {
    (1..=100).contains(&name.len()) && name.as_bytes()[0].is_ascii_alphanumeric() && !name.ends_with(".git")
        && name.bytes().all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
}

fn parse(original: &str, root: &str) -> std::result::Result<(&'static str, String), &'static str> {
    if original.trim().is_empty() { return Err("不给交互登录，只能用 git 拉 / 推"); }
    // Comments and line continuations are outside the forced-command grammar.
    if original.contains(['#', '\n', '\0']) { return Err("只能用 git 拉 / 推"); }
    let args = shlex::split(original.trim_matches([' ', '\t', '\r'])).ok_or("命令看不懂")?;
    let (op, path) = match args.as_slice() {
        [op, path] if op == "git-upload-pack" => ("git-upload-pack", path),
        [op, path] if op == "git-receive-pack" => ("git-receive-pack", path),
        [git, op, path] if git == "git" && op == "upload-pack" => ("git-upload-pack", path),
        [git, op, path] if git == "git" && op == "receive-pack" => ("git-receive-pack", path),
        _ => return Err("只能用 git 拉 / 推"),
    };
    let p = path.replace('\\', "/");
    let root = format!("{}/", norm_root(root));
    let path = if root != "/" && p.starts_with(&root) { &p[root.len()..] } else { p.strip_prefix("~/").unwrap_or(&p) };
    let name = path.trim_matches('/');
    let name = name.strip_suffix(".git").unwrap_or(name);
    if repo_name(name) { Ok((op, name.into())) } else { Err(DENIED) }
}

struct Access {
    op: &'static str,
    path: String,
    project: String,
    #[cfg_attr(not(unix), allow(dead_code))]
    level: Level,
}

fn decide(reg: &Registry, who: &str, original: &str, root: &str, ip: &str, key: &str) -> Result<Access> {
    let who = low(who);
    let (op, name) = parse(original, root).map_err(|msg| {
        reg.audit(&who, ip, "deny", &format!("git：{msg}"), false, 0);
        invalid(msg)
    })?;
    let action = if op == "git-receive-pack" { "push" } else { "pull" };
    let deny = |why: &str| {
        reg.audit(&who, ip, "deny", &format!("git {action} {name}：{why}"), false, 0);
        invalid(DENIED)
    };
    let d = reg.data()?;
    let m = active(&d, &who).filter(|m| m["role"] != "guest").ok_or_else(|| deny("账号停用、不存在或是访客"))?;
    let project = map(&d["projects"]).map(|(p, _)| p).find(|p| low(repo_of(&d, p)) == low(&name))
        .ok_or_else(|| deny("没有授权"))?;
    let lv = level(&d, &who, project).ok_or_else(|| deny("没有授权"))?;
    if lv == Level::Read && action == "push" { return Err(deny("只读，不能推")); }
    if !key.is_empty() {
        let k = list(&m["keys"]).iter().find(|k| k["id"] == key).ok_or_else(|| deny("这把钥匙已经去掉了"))?;
        match &k["project"] {
            Value::Null => {}
            Value::String(scope) if scope.is_empty() || low(scope) == low(project) => {}
            Value::String(scope) => return Err(deny(&format!("笼钥匙 {key} 只给 {scope}"))),
            _ => return Err(deny("笼钥匙的项目范围无效")),
        }
    }
    let repo = repo_of(&d, project);
    if !repo_name(repo) { return Err(deny("仓名不合规")); }
    let path = format!("{}/{repo}.git", norm_root(root));
    if Path::new(&path).is_symlink() { return Err(deny("仓目录不能是软链接")); }
    Ok(Access { op, path, project: project.clone(), level: lv })
}

fn safe_argument(arg: &str) -> bool {
    !arg.is_empty() && arg.bytes().all(|b| b.is_ascii_alphanumeric() || b"_./~:+-".contains(&b))
}

fn key_id(id: &str) -> bool {
    id.len() == 12 && id.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn key_lines(d: &Value, state: &str, root: &str, exe: &str) -> Result<Vec<String>> {
    for path in [state, root, exe] {
        if !safe_argument(path) { return Err(invalid(format!("路径里不能有空格、引号这类字符：{path}"))); }
    }
    let mut members: Vec<_> = map(&d["members"]).collect();
    members.sort_by(|(a, _), (b, _)| a.cmp(b));
    let mut out = Vec::new();
    for (id, m) in members {
        if !valid_id(id) || m["status"] != "active" || !matches!(m["role"].as_str(), Some("owner" | "member")) { continue; }
        for key in list(&m["keys"]) {
            let k = key["key"].as_str().unwrap_or("");
            let kid = key["id"].as_str().unwrap_or("");
            if !valid_key(k) || !key_id(kid) { continue; }
            let cmd = format!("{exe} git-gate serve --member {id} --key {kid} --state {state} --git-root {root}");
            out.push(format!("command=\"{cmd}\",{OPTS} {k} {id}-{kid}"));
        }
    }
    Ok(out)
}

fn write_keys(path: &Path, rows: &[String], force: bool) -> Result<()> {
    let io_error = |e: io::Error| invalid(e.to_string());
    let existing = crate::platform::open_readonly_nofollow(path);
    if !force {
        match existing {
            Ok(f) => {
                let mut line = String::new();
                use std::io::Read as _;
                BufReader::new(f.take(256)).read_line(&mut line).map_err(io_error)?;
                if line.trim_end_matches('\n') != HEADER {
                    return Err(invalid(format!("{} 已经有了、又不是门卫生成的：不覆盖（确认要覆盖加 --force）", path.display())));
                }
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(io_error(e)),
        }
    }
    let mut text = format!("{HEADER}\n");
    for row in rows { text.push_str(row); text.push('\n'); }
    write_private(path, &text).map_err(io_error)
}

#[derive(Default)]
struct Args {
    state: Option<PathBuf>,
    root: Option<String>,
    member: Option<String>,
    key: String,
    out: Option<PathBuf>,
    gate: Option<PathBuf>,
    dry: bool,
    force: bool,
}

impl Args {
    fn get(args: &[String]) -> Result<Self> {
        let mut a = Args::default();
        let mut it = args.iter();
        while let Some(flag) = it.next() {
            let mut value = || it.next().cloned().ok_or_else(|| invalid(format!("{flag} 后面要跟值")));
            match flag.as_str() {
                "--state" => a.state = Some(PathBuf::from(value()?)),
                "--git-root" => a.root = Some(value()?),
                "--member" => a.member = Some(value()?),
                "--key" => a.key = value()?,
                "--out" => a.out = Some(PathBuf::from(value()?)),
                "--gate" => a.gate = Some(PathBuf::from(value()?)),
                "--dry-run" => a.dry = true,
                "--force" => a.force = true,
                _ => return Err(invalid(format!("不认识的参数 {flag}"))),
            }
        }
        Ok(a)
    }
}

pub(crate) fn run(args: &[String]) -> Result<()> {
    let (action, rest) = args.split_first().ok_or_else(|| invalid("用 serve 或 keys"))?;
    if matches!(action.as_str(), "-h" | "--help") {
        println!("bridge git-gate serve --member ID --key ID --state DIR --git-root DIR [--dry-run]\nbridge git-gate keys --state DIR --git-root DIR --out FILE [--gate BRIDGE] [--force]");
        return Ok(());
    }
    let a = Args::get(rest)?;
    let state = std::path::absolute(a.state.ok_or_else(|| invalid("需要 --state"))?).map_err(|e| invalid(e.to_string()))?;
    let root = a.root.ok_or_else(|| invalid("需要 --git-root"))?;
    if root.is_empty() { return Err(invalid("需要 --git-root")); }
    let reg = Registry::new(&state, 12.0, 30.0);
    match action.as_str() {
        "keys" => {
            let out = a.out.ok_or_else(|| invalid("需要 --out"))?;
            let exe = match a.gate { Some(p) => std::path::absolute(p), None => std::env::current_exe() }.map_err(|e| invalid(e.to_string()))?;
            let d = reg.data()?;
            let rows = key_lines(&d, &state.to_string_lossy(), &root, &exe.to_string_lossy())?;
            write_keys(&out, &rows, a.force)?;
            println!("写好了：{} 行 → {}", rows.len(), out.display());
        }
        "serve" | "_receive" => {
            let who = low(&a.member.ok_or_else(|| invalid("需要 --member"))?);
            let command = std::env::var("SSH_ORIGINAL_COMMAND").unwrap_or_default();
            let connection = std::env::var("SSH_CONNECTION").unwrap_or_default();
            let ip = connection.split(' ').next().unwrap_or("");
            if !a.dry && !key_id(&a.key) {
                reg.audit(&who, ip, "deny", "git：缺少有效的钥匙 ID", false, 0);
                return Err(invalid(DENIED));
            }
            let access = decide(&reg, &who, &command, &root, ip, &a.key)?;
            if action == "_receive" {
                return receive::check(&reg, &state, &who, ip, &access);
            }
            if access.op == "git-receive-pack" && !a.dry {
                return receive::serve(&state, &root, &who, &a.key, &command, &connection, &access);
            }
            reg.audit(&who, ip, if access.op == "git-receive-pack" { "push" } else { "pull" }, &access.project, true, 0);
            if a.dry { println!("{} {}", access.op, shquote(&access.path)); }
            else { return receive::pull(&access); }
        }
        _ => return Err(invalid("用 serve 或 keys")),
    }
    Ok(())
}

pub(crate) fn members_cli(args: &[String]) -> Result<()> {
    if matches!(args, [x] if x == "-h" || x == "--help") {
        println!("bridge members --state DIR add-owner ID NAME\nbridge members --state DIR list\nbridge members --state DIR link-token MEMBER DEVICE");
        return Ok(());
    }
    let [flag, state, rest @ ..] = args else { return Err(invalid("需要 --state")); };
    if flag != "--state" { return Err(invalid("需要 --state")); }
    let reg = Registry::new(Path::new(state), 12.0, 30.0);
    match rest {
        [action, mid, name] if action == "add-owner" => {
            let pw = prompt_password("密码（至少 10 个字）：").map_err(|e| invalid(e.to_string()))?;
            reg.add_member(mid, name, "owner", &pw, WriteBy::Local)?;
            println!("加好了：{}（管理员）", low(mid));
        }
        [action] if action == "list" => {
            let data = reg.view()?;
            for m in list(&data["members"]) {
                let pairs: Vec<_> = map(&m["grants"]).map(|(p, lv)| format!("{p}:{}", py::py_str(lv))).collect();
                println!("{}\t{}\t{}\t{}\t{}", py::py_str(&m["id"]), py::py_str(&m["role_name"]), py::py_str(&m["status"]), py::py_str(&m["name"]), pairs.join(", "));
            }
        }
        [action, member, device] if action == "link-token" => {
            let (_, token) = reg.new_link_token(member, device, WriteBy::Local)?;
            println!("{token}");
        }
        _ => return Err(invalid("用 add-owner ID NAME、list 或 link-token MEMBER DEVICE")),
    }
    Ok(())
}

pub(crate) fn prompt_password(prompt: &str) -> io::Result<String> {
    if io::stdin().is_terminal() { return rpassword::prompt_password(prompt); }
    let mut pw = String::new();
    io::stdin().read_line(&mut pw)?;
    pw.truncate(pw.trim_end_matches(['\r', '\n']).len());
    Ok(pw)
}

#[test]
fn git_cases_match_python() {
    use std::os::unix::fs::PermissionsExt;

    let f = crate::members::registry::tests::fixture();
    let state = std::env::temp_dir().join(format!("bridge-gate-{}", crate::sign::hex(&crate::sign::random(8))));
    std::fs::create_dir_all(state.join("members")).unwrap();
    write_private(&state.join("members/members.json"), &py::py_json(&f["members"])).unwrap();
    let reg = Registry::new(&state, 12.0, 30.0);
    let root = f["root"].as_str().unwrap();
    for case in list(&f["git"]) {
        let got = decide(&reg, case[0].as_str().unwrap(), case[1].as_str().unwrap(), root, "192.0.2.7", case[2].as_str().unwrap());
        let want = &case[3];
        match got {
            Ok(access) => assert_eq!(serde_json::json!([access.op, access.path]), want["argv"], "{}", case[1]),
            Err(e) => assert_eq!(serde_json::json!(e.to_string()), want["error"], "{}", case[1]),
        }
    }
    let mut files = (*reg.data().unwrap()).clone();
    let rows = key_lines(&files, state.to_str().unwrap(), root, "/fixture/bin/bridge").unwrap();
    assert_eq!(rows.len(), 1);
    let out = state.join("authorized_keys");
    write_keys(&out, &rows, false).unwrap();
    assert_eq!(out.metadata().unwrap().permissions().mode() & 0o777, 0o600);
    assert!(std::fs::read_to_string(&out).unwrap().contains("git-gate serve --member alice --key"));
    std::fs::write(&out, "someone else's file").unwrap();
    assert!(write_keys(&out, &rows, false).is_err());
    assert_eq!(std::fs::read_to_string(&out).unwrap(), "someone else's file");
    let key = &mut files["members"]["alice"]["keys"][0];
    let id = key["id"].as_str().unwrap().to_owned();
    let command = "git-upload-pack core-repo.git";
    assert!(decide(&reg, "alice", command, root, "", &id).is_ok());
    key["project"] = serde_json::json!(false);
    write_private(&state.join("members/members.json"), &py::py_json(&files)).unwrap();
    let reg = Registry::new(&state, 12.0, 30.0);
    assert!(decide(&reg, "alice", command, root, "", &id).is_err());
    std::fs::remove_dir_all(state).unwrap();
}
