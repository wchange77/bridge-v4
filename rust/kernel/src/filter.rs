//! 过滤子进程（计划 4.6、ADR-006）：常驻的 `python3 -c filter.py`，一问一答（每行一个 JSON）。
//! 过滤结果由调用方按「数据版本、身份、名单版本」缓存；名单版本 = 几个文件的 (修改时间, inode, 大小)，
//! 和 kitvis.stamp 看的一样，外加受限清单和两个模块本身。模块文件变了就重起子进程（原版要重启才会换上新代码）。
//! 子进程起不来、回得不对：调用方按 3.1 的规矩拒绝输出（fail closed）。

use serde_json::{Value, json};
use std::path::PathBuf;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::Mutex;

use crate::config::{Config, expanduser};

const SOURCE: &str = include_str!("filter.py");

pub type Stamp = Vec<Option<(i64, u64, u64)>>;

struct Proc {
    _child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    code: Stamp,
}

pub struct Filter {
    python: String,
    pub kit: PathBuf,
    restricted: PathBuf,
    hidden: String,
    salt: PathBuf,
    proc: Mutex<Option<Proc>>,
}

fn stamp_of(p: &PathBuf) -> Option<(i64, u64, u64)> {
    std::fs::metadata(p).ok().map(|m| (crate::platform::mtime_ns(&m) as i64, crate::platform::dev_ino(&m).1, m.len()))
}

impl Filter {
    pub fn new(cfg: &Config, python: &str) -> Filter {
        let hub = cfg.hub();
        let kit = cfg.str("kit_dir").filter(|s| !s.is_empty()).map(str::to_string)
            .or_else(|| hub.get("kit").and_then(Value::as_str).map(str::to_string)).unwrap_or_else(|| "~/work/agent-kit".into());
        let hidden = serde_json::to_string(cfg.get("hidden_projects").filter(|v| v.is_array()).unwrap_or(&json!([]))).unwrap();
        let salt = std::env::var("KITVIS_SALT").ok().filter(|s| !s.is_empty()).map(PathBuf::from)
            .unwrap_or_else(|| expanduser("~/.config/agent-kit/repo-visibility.salt"));
        Filter {
            python: python.to_string(),
            kit: expanduser(&kit),
            restricted: expanduser(cfg.str("restricted_roots").unwrap_or("~/.config/agent-kit/restricted-roots.txt")),
            hidden,
            salt,
            proc: Mutex::new(None),
        }
    }

    fn code_stamp(&self) -> Stamp {
        ["kitvis.py", "kitrestrict.py"].iter().map(|f| stamp_of(&self.kit.join("bin").join(f))).collect()
    }

    /// 名单版本：两份可见性名单、盐、受限清单、两个模块。
    pub fn lists_stamp(&self) -> Stamp {
        let mut s = self.code_stamp();
        for p in [self.kit.join("net/repo-visibility.json"), self.kit.join("net/repo-visibility.hashed.json"), self.salt.clone(), self.restricted.clone()] {
            s.push(stamp_of(&p));
        }
        s
    }

    async fn spawn(&self) -> std::io::Result<Proc> {
        let mut child = Command::new(&self.python).arg("-c").arg(SOURCE).arg(&self.kit).arg(&self.restricted).arg(&self.hidden)
            .stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).kill_on_drop(true).spawn()?;
        let stdin = child.stdin.take().unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        Ok(Proc { _child: child, stdin, stdout, code: self.code_stamp() })
    }

    /// 问一句；出错（起不来、超时、回的不是 JSON、子进程自己报错）回 Err，调用方拒绝输出。
    pub async fn ask(&self, req: &Value) -> Result<Value, String> {
        let mut g = self.proc.lock().await;
        for attempt in 0..2 {
            // 一问一答没做完时取消，子进程一并丢掉，半截回复不能留给下一个身份。
            let mut p = match g.take() {
                Some(p) if p.code == self.code_stamp() => p,
                _ => self.spawn().await.map_err(|e| format!("过滤子进程起不来：{e}"))?,
            };
            let mut line = serde_json::to_string(req).unwrap();
            line.push('\n');
            let res = tokio::time::timeout(Duration::from_secs(60), async {
                p.stdin.write_all(line.as_bytes()).await?;
                p.stdin.flush().await?;
                let mut out = String::new();
                p.stdout.read_line(&mut out).await?;
                Ok::<String, std::io::Error>(out)
            }).await;
            match res {
                Ok(Ok(out)) if !out.is_empty() => {
                    let v: Value = serde_json::from_str(&out).map_err(|e| format!("过滤子进程回的不是 JSON：{e}"))?;
                    *g = Some(p);
                    if let Some(e) = v.get("error").and_then(Value::as_str) {
                        return Err(format!("过滤出错：{e}"));
                    }
                    return Ok(v);
                }
                // 超时不再重试：这里持着全局锁，卡一次已让所有要过滤的响应排队 60 秒，再起一轮只会翻倍到 120 秒。
                Err(_) => return Err("过滤子进程超时没回".into()),
                _ => {
                    if attempt == 1 {
                        return Err("过滤子进程没回".into());
                    }
                }
            }
        }
        Err("过滤子进程没回".into())
    }
}
