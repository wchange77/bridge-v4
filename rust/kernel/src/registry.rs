//! 插件注册表（计划 4.2）：每个插件一个目录、一份 plugin.toml，编进同一个二进制。
//! 内核按清单配路由：精确路径先于前缀、前缀最长的优先；同一个方法和路径登记两次，启动就报错。
//! 清单里没登记的请求转给原版（过渡期，计划 4.5）。

use serde::Deserialize;

#[derive(Deserialize, Debug, Clone)]
pub struct RouteSpec {
    pub method: String,
    pub path: String,
    /// trusted = 原版的 allowed()（白名单、allow_all、口令 cookie）；login = 设了口令时不要求已登录；four = 只收四台（白名单里的地址）
    pub who: String,
    pub handler: String,
    /// who = four 时拒绝的原话
    #[serde(default)]
    pub deny: Option<String>,
    /// 写接口的审计文件（state/ 下）：一行 {t, ip, path, body}
    #[serde(default)]
    pub audit: Option<String>,
    /// 审计只记哪些字段（原版 PostRoute 的 what）：memory = 项目、谁、id、正文多长（不记内容）
    #[serde(default)]
    pub audit_what: Option<String>,
    /// 阶段 6 整簇切换的路由（协作室一簇）：config kernel_cluster 写 false、成员模式时不接，照旧转给原版
    #[serde(default)]
    pub cluster: bool,
    /// 阶段 6 后半一个一个搬的模块（usage、records……，rust/PHASE6B.md）：config 的 kernel_off 里写了它、成员模式时不接，照旧转给原版
    #[serde(default)]
    pub module: Option<String>,
}

#[derive(Deserialize, Debug, Clone)]
pub struct StaticSpec {
    pub dir: String,
}

#[derive(Deserialize, Debug, Clone)]
pub struct Manifest {
    pub id: String,
    pub name: String,
    pub suite: String,
    #[serde(default)]
    pub required: bool,
    #[serde(default)]
    pub depends: Vec<String>,
    /// 这个插件的页面（static/views/<页>.js）：插件开着才出现（阶段 2，计划 4.4）
    #[serde(default)]
    pub pages: Vec<String>,
    #[serde(default)]
    pub route: Vec<RouteSpec>,
    #[serde(default, rename = "static")]
    pub static_dir: Option<StaticSpec>,
}

include!(concat!(env!("OUT_DIR"), "/manifests.rs"));   // build.rs 收的 plugins/*/plugin.toml
/// 套件的顺序（「插件」页照这个排）；第一个不能关。
pub const SUITES: &str = include_str!("../plugins/SUITES.txt");

pub fn suite_order() -> Vec<String> {
    SUITES.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')).map(str::to_string).collect()
}

#[derive(Debug, Clone)]
pub struct Route {
    pub plugin: String,
    pub spec: RouteSpec,
    prefix: bool,
    native: bool,
}

pub struct Registry {
    pub plugins: Vec<Manifest>,
    routes: Vec<Route>,
}

impl Registry {
    pub fn load() -> Result<Registry, String> {
        let mut plugins = Vec::new();
        for text in MANIFESTS.iter() {
            let m: Manifest = toml::from_str(text).map_err(|e| format!("插件清单写错了：{e}"))?;
            plugins.push(m);
        }
        let ids: Vec<&str> = plugins.iter().map(|p| p.id.as_str()).collect();
        let suites = suite_order();
        for p in &plugins {
            if !suites.contains(&p.suite) {
                return Err(format!("插件 {} 的套件「{}」不在 plugins/SUITES.txt 里", p.id, p.suite));
            }
            if let Some(x) = plugins.iter().find(|x| x.id != p.id && x.pages.iter().any(|g| p.pages.contains(g))) {
                return Err(format!("页面登记了两次：{} 和 {}", x.id, p.id));
            }
        }
        for p in &plugins {
            for d in &p.depends {
                if !ids.contains(&d.as_str()) {
                    return Err(format!("插件 {} 依赖的 {d} 没有", p.id));
                }
            }
        }
        let mut routes: Vec<Route> = Vec::new();
        for p in &plugins {
            for r in &p.route {
                if !["trusted", "login", "public", "four", "phone", "member"].contains(&r.who.as_str()) {
                    return Err(format!("插件 {} 的 {} {} 没写清谁能调（who = {}）", p.id, r.method, r.path, r.who));
                }
                if let Some(x) = routes.iter().find(|x| x.spec.method == r.method && x.spec.path == r.path) {
                    return Err(format!("{} {} 登记了两次：{} 和 {}", r.method, r.path, x.plugin, p.id));
                }
                routes.push(Route { plugin: p.id.clone(), spec: r.clone(), prefix: r.path.ends_with(['/', '*']), native: true });
            }
        }
        Ok(Registry { plugins, routes })
    }

    /// 找路由（HEAD 按 GET 找）：精确的先，前缀最长的次之。
    pub fn find(&self, method: &str, path: &str) -> Option<&Route> {
        self.find_route(method, path, true)
    }

    /// 套件开关也管回退给原版的已知路由。
    pub fn declared(&self, method: &str, path: &str) -> Option<&Route> {
        self.find_route(method, path, false)
    }

    fn find_route(&self, method: &str, path: &str, native_only: bool) -> Option<&Route> {
        let m = if method == "HEAD" { "GET" } else { method };
        let routes = self.routes.iter().filter(|r| r.spec.method == m && (!native_only || r.native));
        routes.clone().find(|r| !r.prefix && r.spec.path == path).or_else(|| {
            routes.filter(|r| r.prefix && path.starts_with(r.spec.path.trim_end_matches('*')))
                .max_by_key(|r| r.spec.path.trim_end_matches('*').len())
        })
    }

    /// 协作室一簇不归内核管时（config kernel_cluster = false）：这些路由去掉，照旧转给原版
    pub fn drop_cluster(&mut self) {
        for r in &mut self.routes {
            r.native &= !r.spec.cluster;
        }
    }

    /// 后半搬进来的模块都有哪些（清单里登记过的）
    pub fn modules(&self) -> Vec<String> {
        let mut out: Vec<String> = vec![];
        for r in &self.routes {
            if let Some(m) = &r.spec.module && !out.contains(m) {
                out.push(m.clone());
            }
        }
        out
    }

    /// 只留内核接的那几个模块的路由（别的照旧转给原版）
    pub fn keep_modules(&mut self, owned: &[String]) {
        for r in &mut self.routes {
            r.native &= r.spec.module.as_ref().is_none_or(|m| owned.contains(m));
        }
    }

    pub fn suite(&self, plugin: &str) -> Option<&str> {
        self.plugins.iter().find(|p| p.id == plugin).map(|p| p.suite.as_str())
    }

    pub fn static_dir(&self) -> Option<&str> {
        self.plugins.iter().find_map(|p| p.static_dir.as_ref().map(|s| s.dir.as_str()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn shell_pages_match_plugin_registry() {
        let registry = Registry::load().unwrap();
        let jamie = registry.plugins.iter().find(|plugin| plugin.id == "jamie")
            .expect("Jamie 线未登记");
        assert_eq!(jamie.suite, "协作");
        assert_eq!(jamie.pages, ["jamie"]);

        let shell = std::fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../static/core/shell.js"),
        ).expect("读取 shell.js");
        let (_, pages) = shell.split_once("export const PAGES =").expect("shell.js 未导出 PAGES");
        let (pages, _) = pages.split_once(';').expect("PAGES 声明缺少分号");
        let mut frontend: Vec<String> = serde_json::from_str(pages).expect("PAGES 不是字符串数组");
        let mut registered: Vec<_> = registry.plugins.iter()
            .flat_map(|plugin| &plugin.pages).cloned().collect();
        frontend.sort_unstable();
        registered.sort_unstable();
        assert_eq!(frontend, registered, "shell.js 与插件清单的页面登记不一致");
    }

    #[test]
    fn records_prefix_and_rollback() {
        let mut r = Registry::load().unwrap();
        for path in ["/api/records", "/api/records/search", "/api/recordsx"] {
            assert_eq!(r.find("GET", path).unwrap().spec.module.as_deref(), Some("records"));
        }
        assert!(r.find("GET", "/api/record").is_none());
        r.keep_modules(&["usage".into()]);
        assert!(r.find("GET", "/api/recordsx").is_none());
        assert!(r.find("POST", "/api/records/build").is_none());
        assert_eq!(r.declared("HEAD", "/api/recordsx").unwrap().plugin, "records");
        assert!(r.find("GET", "/api/usage").is_some());
    }

    #[test]
    fn live_prefixes_and_rollback() {
        let mut r = Registry::load().unwrap();
        let endpoints = [("GET", "/api/live"), ("GET", "/api/livex"), ("GET", "/api/live/stream"),
                         ("GET", "/api/jobsx"), ("GET", "/api/jobs/events"), ("POST", "/api/jobs"), ("POST", "/api/jobs/stop")];
        for (method, path) in endpoints {
            assert_eq!(r.find(method, path).unwrap().spec.module.as_deref(), Some("live"));
        }
        assert!(r.find("POST", "/api/jobsx").is_none());
        r.keep_modules(&["usage".into()]);
        for (method, path) in endpoints {
            assert!(r.find(method, path).is_none());
        }
        assert!(r.find("GET", "/api/tailscale").is_some());
    }

    #[test]
    fn cluster_routes_and_drop() {
        let mut r = Registry::load().unwrap();
        let want = [("GET", "/api/cards"), ("POST", "/api/cards/ask"), ("POST", "/api/cards/ask_close"),
                    ("POST", "/api/cards/decide"), ("POST", "/api/cards/decide_many"),
                    ("POST", "/api/cards/decide_rec"), ("POST", "/api/work")];
        for path in ["/api/rooms", "/api/duty", "/api/seat", "/api/fix", "/api/agents", "/api/office", "/api/inbox"] {
            assert!(r.declared("GET", path).is_none(), "{path}");
        }
        for (m, p) in want {
            let x = r.find(m, p).unwrap_or_else(|| panic!("{m} {p} 没登记"));
            assert!(x.spec.cluster, "{m} {p} 要标 cluster");
        }
        assert_eq!(r.find("POST", "/api/cards/decide").unwrap().spec.who, "phone");
        let before = r.routes.len();
        let others = r.routes.iter().filter(|x| !x.spec.cluster).count();
        r.drop_cluster();
        assert_eq!(r.routes.iter().filter(|r| r.native).count(), others);
        assert!(before > others);
        for (m, p) in want {
            assert!(r.find(m, p).is_none_or(|x| !x.spec.cluster), "{m} {p} 关掉后还在");
            assert!(r.declared(m, p).is_some_and(|x| x.spec.cluster));
        }
        assert!(r.find("GET", "/api/work").is_some(), "GET /api/work（阶段 4）不归这一簇");
        for name in ["busy", "wins"] {
            let route = r.find("GET", &format!("/api/{name}")).unwrap();
            assert_eq!(route.spec.module.as_deref(), Some(name));
        }
    }

    #[test]
    fn tailscale_tiered_routes_and_proxy_net_page() {
        let r = Registry::load().unwrap();
        let proxy = r.plugins.iter().find(|p| p.id == "proxy").unwrap();
        assert!(proxy.pages.contains(&"proxy".to_string()));
        assert!(proxy.pages.contains(&"net".to_string()));

        for path in ["/api/tailscale/netcheck", "/api/tailscale/ping", "/api/tailscale/clear-exit", "/api/tailscale/up"] {
            let route = r.find("POST", path).unwrap_or_else(|| panic!("POST {path} 没登记"));
            assert_eq!(route.spec.who, "four");
            assert_eq!(route.spec.handler, "tailscale_post");
            assert_eq!(route.spec.audit.as_deref(), Some("tailscale_audit.jsonl"));
            assert!(r.find("GET", path).is_none(), "GET {path} 不应开放");
        }
        assert!(r.find("POST", "/api/tailscale/down").is_none(), "严禁提供 down");
        assert!(r.find("POST", "/api/tailscale/set-exit").is_none(), "严禁设置任意 exit-node");
    }
}
