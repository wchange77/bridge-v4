use std::io::{Read, Write};
use std::process::Command;
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use fancy_regex::Regex;
use serde_json::{Value, json};

use crate::modules::fail_of;
use crate::py::{self, Fail, Res};
use crate::sign::now_f64;

use super::{Onboarding, plan::{list, s}};
use crate::kitcall::CallErr;

static KIT_KEY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^net/keys/[a-z][a-z0-9-]{1,30}\.pub\z").unwrap());

fn call_fail(e: CallErr) -> Fail {
    match e {
        CallErr::Value(s) => Fail::value(s),
        CallErr::Runtime(s) => Fail::other("RuntimeError", s),
    }
}

fn tail(value: &str, limit: usize) -> String {
    value.chars().rev().take(limit).collect::<Vec<_>>().into_iter().rev().collect()
}

impl Onboarding<'_> {
    pub(super) fn execute(&self, cid: &str, plan: &Value, steps: &[Value], mut run: Value) -> Res<()> {
        let mut failed = false;
        let mut todo = 0;
        for (i, step) in steps.iter().enumerate() {
            match step["kind"].as_str().unwrap_or("") {
                "human" => { todo += 1; run["steps"][i]["state"] = json!("todo"); }
                "note" => run["steps"][i]["state"] = json!("info"),
                _ if failed => run["steps"][i] = json!({"state": "skip", "msg": "前一步没成，没做"}),
                _ => {
                    run["steps"][i]["state"] = json!("doing");
                    self.card_annotate(cid, json!({"run": run}))?;
                    let (ok, message) = self.perform(step).unwrap_or_else(|e| {
                        let msg = match &e { Fail::Other(k, _) if k != "RuntimeError" => e.named(), _ => e.text() };
                        (false, msg)
                    });
                    run["steps"][i] = json!({"state": if ok { "ok" } else { "fail" }, "msg": py::cut(&message, 600)});
                    failed |= !ok;
                    self.card_annotate(cid, json!({"run": run}))?;
                }
            }
        }
        if !failed && plan["action"] == "upgrade-node" && steps.iter().any(|s| s["kind"] == "kitconf") {
            if let Some(name) = plan["params"]["name"].as_str().filter(|s| !s.is_empty()) {
                self.append_once("stage1_done", name)?;
            }
        }
        run["state"] = json!(if failed { "fail" } else { "ok" });
        run["done"] = json!(now_f64());
        run["todo"] = json!(todo);
        self.card_annotate(cid, json!({"run": run}))?;
        let brief = if failed { "有一步没成，后面的没做" } else { "做完了" };
        let message = if todo > 0 { format!("{brief}；还有 {todo} 步要人做") } else { brief.into() };
        let title = py::cut(&format!("接入中心：{}", s(&plan["title"])), 200);
        if let Some(c) = self.k.cluster.get() {
            let _ = c.notify(&title, &message);
        } else if let Err(e) = self.k.py.call("cards/notify", &json!({"title": title, "message": message}), 30) {
            eprintln!("接入中心通知：{e}");
        }
        Ok(())
    }

    fn perform(&self, step: &Value) -> Res<(bool, String)> {
        let host = s(&step["where"]);
        match step["kind"].as_str().unwrap_or("") {
            "job" => self.job(&host, &s(&step["cmd"]), &s(&step["name"])),
            "tool" => {
                let name = s(&step["tool"]);
                let args = list(&step["args"]).iter().map(s).collect::<Vec<_>>();
                self.k.remote.kc.invalidate_hosts();
                let args = self.k.remote.kc.argv(&host, &name, &args).map_err(call_fail)?;
                let mut cmd = Command::new(&args[0]);
                cmd.args(&args[1..]);
                let result = crate::proc::run(&mut cmd, 600).map_err(|e| Fail::other("OSError", e))?
                    .ok_or_else(|| Fail::other("TimeoutExpired", format!("工具 {name} 600 秒没跑完")))?;
                let code = result.status.code().unwrap_or(-1);
                let raw = [result.out.as_slice(), result.err.as_slice()].concat();
                let text = String::from_utf8_lossy(&raw);
                let text = py::strip(&text);
                let gate = name == "kit-net-verify";
                let ok = result.status.success() && (!gate || text.contains("[PASS]"));
                let desc = if !text.is_empty() { tail(text, 300) }
                    else if gate { format!("退出码 {code}（未见 [PASS] 准入凭证）") }
                    else { format!("退出码 {code}") };
                Ok((ok, desc))
            }
            "collect" => self.collect(&host, &s(&step["collector"])),
            "kitconf" => self.kit_write(&s(&step["file"]), &s(&step["cmd"])),
            kind => Err(Fail::value(format!("不认识的步骤：{kind}"))),
        }
    }

    fn collect(&self, host: &str, collector: &str) -> Res<(bool, String)> {
        if !self.hosts().iter().any(|known| known == host) {
            return Err(Fail::value("采集目标不在本机声明的主机名单"));
        }
        let kc = &self.k.remote.kc;
        let args = [collector.to_string(), host.to_string(), "--force".into(), "--timeout".into(), "300".into()];
        let argv = kc.argv(&kc.hub, "kit-collect", &args).map_err(call_fail)?;
        let output = crate::proc::run(Command::new(&argv[0]).args(&argv[1..]), 360)
            .map_err(|e| Fail::other("OSError", e))?
            .ok_or_else(|| Fail::other("TimeoutExpired", "采集 360 秒没跑完"))?;
        let text = String::from_utf8_lossy(&output.out);
        let result = text.lines().find_map(|line| {
            let (name, rest) = line.split_once(char::is_whitespace)?;
            let (machine, result) = rest.trim_start().split_once(char::is_whitespace)?;
            (name == collector && machine == host).then(|| result.trim().to_string())
        });
        Ok(match result {
            Some(message) => (message.starts_with("ok"), message),
            None => (false, format!("没有这台的采集结果（退出状态 {}）", output.status)),
        })
    }

    fn job(&self, host: &str, cmd: &str, name: &str) -> Res<(bool, String)> {
        let body = json!({"host": host, "cmd": cmd, "name": name, "cwd": "~"});
        let start = if self.k.live.get().is_some() {
            self.rt.block_on(self.k.live_shell("live.job_start", &json!({"body": body, "ip": "舰桥接入中心"})))?
        } else {
            self.k.py.call("onboard/job_start", &body, 120).map_err(|e| fail_of(&e))?
        };
        let id = start["job"]["id"].as_str().filter(|v| !v.is_empty()).ok_or_else(|| Fail::value("没收到长任务编号"))?;
        let until = Instant::now() + Duration::from_secs(1800);
        while Instant::now() < until {
            let rows = self.k.remote.kc.call(host, "kit-jobs", &[], 30, &|out| self.k.decode_kit_error(&self.rt, out)).map_err(call_fail)?;
            let state = list(&rows["jobs"]).iter().find(|j| j["id"] == id).and_then(|j| j["state"].as_str()).unwrap_or("");
            let desc = match state {
                "" | "running" | "queued" => { std::thread::sleep(Duration::from_secs(10)); continue; }
                "finished" => "跑完了", "failed" => "失败了", "stopped" => "被停了", v => v,
            };
            return Ok((state == "finished", format!("长任务 {id}：{desc}（「实时」页看输出）")));
        }
        Ok((false, format!("长任务 {id} 30 分钟还没跑完：去「实时」页看")))
    }

    fn append_once(&self, key: &str, id: &str) -> Res<()> {
        self.app.file.update_checked(|db| {
            let list = py::setdefault(db, key, json!([]))?.as_array_mut().ok_or_else(|| Fail::value("接入中心状态格式不对"))?;
            if !list.iter().any(|x| x == id) { list.push(json!(id)); }
            Ok(())
        }).map(|_| ())
    }

    fn kit_write(&self, rel: &str, line: &str) -> Res<(bool, String)> {
        let is_key = KIT_KEY.is_match(rel).unwrap_or(false);
        if !is_key && !matches!(rel, "net/hosts.conf" | "net/kitenv.conf" | "net/scan.conf") {
            return Err(Fail::value(format!("接入中心不写这个文件：{rel}")));
        }
        let key = line.split_whitespace().next().ok_or_else(|| Fail::value("需要登记内容"))?;
        let path = self.k.filter.kit.join(rel);
        let os = |e: std::io::Error| py::os_fail(&e, &path);
        {
            let _guard = self.app.writes.lock().unwrap();
            let kit = self.k.filter.kit.canonicalize().map_err(os)?;
            let net = kit.join("net").canonicalize().map_err(os)?;
            if !net.starts_with(&kit) { return Err(Fail::value("登记目录不在 agent-kit 内")); }
            let parent = path.parent().unwrap();
            std::fs::create_dir_all(parent).map_err(os)?;
            if !parent.canonicalize().map_err(os)?.starts_with(net) { return Err(Fail::value("登记目录不在 agent-kit 内")); }
            let mut file = crate::platform::open_read_append_nofollow(&path).map_err(os)?;
            let mut old = String::new();
            file.read_to_string(&mut old).map_err(os)?;
            if is_key && !old.trim().is_empty() {
                return Ok(if old.split_whitespace().take(2).eq(line.split_whitespace().take(2)) {
                    (true, "公钥已经在了，一样".into())
                } else { (false, format!("{rel} 已经有另一把公钥：不覆盖，先人看一下")) });
            }
            if !is_key && old.lines().filter(|l| !l.trim_start().starts_with('#')).any(|l| l.split_whitespace().next() == Some(key)) {
                return Ok((true, format!("{rel} 里已经有 {key}，没写")));
            }
            let eol = if old.is_empty() || old.ends_with('\n') { "" } else { "\n" };
            file.write_all(format!("{eol}{line}\n").as_bytes()).map_err(os)?;
        }
        self.k.committer.kick(&format!("舰桥接入中心：{rel} 加 {key}"), rel).map_err(|e| Fail::other("RuntimeError", e))?;
        let until = Instant::now() + Duration::from_secs(120);
        while Instant::now() < until && self.k.committer.pending().iter().any(|p| p == rel) {
            std::thread::sleep(Duration::from_secs(1));
        }
        if self.k.committer.pending().iter().any(|p| p == rel) { return Ok((false, format!("写进了 {rel}，但 120 秒还没提交推送完"))); }
        let status = self.k.committer.state();
        if status["state"] == "error" {
            return Ok((false, format!("写进了 {rel}，提交推送没成：{}", s(&status["error"]))));
        }
        Ok((true, format!("写进 {rel} 并提交推送了")))
    }
}
