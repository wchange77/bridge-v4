#[cfg(unix)]
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::{
    collections::BTreeMap,
    fs,
    io::{self, BufRead, IsTerminal, Read, Write},
    net::{IpAddr, SocketAddr},
    path::{Component, Path, PathBuf},
};

use serde_json::{Map, Value, json};
use vessel_intel::Privacy;

use super::{clean_auth::ManifestSigner, intel_bridge, join};
use crate::{
    config::{self, Config, VESSEL_CONFIG, VESSEL_GIT_ROOT, VESSEL_PORT, VESSEL_SHARED_ROOT},
    git_gate::prompt_password,
    members::{
        registry::{Registry, valid_id},
        store::invalid,
    },
    platform,
};

type Result<T> = std::result::Result<T, String>;

const USAGE: &str = "\
bridge ops init-vessel [--state DIR] [--git-root DIR] [--shared-root DIR]
  [--bind IP:PORT] [--vessel-url ORIGIN] [--local-llm-url URL] [--local-llm-model MODEL]
  [--owner ID] [--project NAME] [--non-interactive] [--force]

首次登记需要管理员 ID 和至少 10 个字符的口令。非交互模式从
BRIDGE_VESSEL_OWNER_PASSWORD 或标准输入的一行读取口令。
--force 更新配置并轮换现有清理签名密钥。轮换后需重新核对公钥。";

#[derive(Default)]
struct Options<'a> {
    flags: BTreeMap<&'a str, &'a str>,
    force: bool,
    non_interactive: bool,
}

impl<'a> Options<'a> {
    fn parse(args: &'a [String]) -> Result<Self> {
        let mut options = Self::default();
        let mut args = args.iter().map(String::as_str);
        while let Some(flag) = args.next() {
            match flag {
                "--force" => options.force = true,
                "--non-interactive" => options.non_interactive = true,
                "--state" | "--git-root" | "--shared-root" | "--bind" | "--vessel-url"
                | "--local-llm-url" | "--local-llm-model" | "--owner" | "--project" => {
                    let value = args
                        .next()
                        .filter(|v| !v.is_empty() && !v.starts_with("--"))
                        .ok_or_else(|| format!("{flag} 需要值"))?;
                    if options.flags.insert(flag, value).is_some() {
                        return Err(format!("{flag} 重复设置"));
                    }
                }
                _ => {
                    return Err(
                        "不认识的初始化参数。用 bridge ops init-vessel --help 查看用法".into(),
                    );
                }
            }
        }
        Ok(options)
    }

    fn value(&self, flag: &str, variable: &str) -> Result<Option<String>> {
        if let Some(value) = self.flags.get(flag) {
            return Ok(Some((*value).to_owned()));
        }
        optional_env(variable)
    }
}

fn optional_env(key: &str) -> Result<Option<String>> {
    match std::env::var(key) {
        Ok(value) => Ok(Some(value)),
        Err(std::env::VarError::NotPresent) => Ok(None),
        Err(_) => Err(format!("{key} 须是 UTF-8 文本")),
    }
}

#[derive(Clone, PartialEq, Eq)]
struct Settings {
    bind: SocketAddr,
    vessel_url: String,
    git_root: PathBuf,
    shared_root: PathBuf,
    local_llm_url: Option<String>,
    local_llm_model: Option<String>,
}

impl Settings {
    fn read(raw: &Map<String, Value>) -> Result<Self> {
        if join::text(raw, "profile")?.is_some_and(|profile| profile != "vessel") {
            return Err("已有 config.json 不是舰艇配置".into());
        }
        let ip: IpAddr = join::text(raw, "bind")?
            .unwrap_or("127.0.0.1")
            .parse()
            .map_err(|_| "bind 须是 IP 地址")?;
        let port = match raw.get("port") {
            None => VESSEL_PORT,
            Some(port) => port
                .as_u64()
                .and_then(|n| u16::try_from(n).ok())
                .ok_or("端口无效")?,
        };
        let bind = checked_bind(SocketAddr::new(ip, port))?;
        let vessel_url = match join::text(raw, "vessel_url")? {
            Some(url) => join::origin(url)?,
            None => listen_url(bind)?,
        };
        if !join::is_cleartext_allowed_ip(bind.ip()) && !vessel_url.starts_with("https://") {
            return Err("公网或非私网监听地址须显式提供 https:// 开头的 vessel_url".into());
        }
        let model = join::text(raw, "local_llm_model")?;
        Ok(Self {
            bind,
            vessel_url,
            git_root: PathBuf::from(
                join::text(raw, "members_git_root")?.unwrap_or(VESSEL_GIT_ROOT),
            ),
            shared_root: PathBuf::from(
                join::text(raw, "vessel_shared_root")?.unwrap_or(VESSEL_SHARED_ROOT),
            ),
            local_llm_url: join::local_model(join::text(raw, "local_llm_url")?, model)?,
            local_llm_model: model.map(str::to_owned),
        })
    }

    fn apply(mut self, options: &Options<'_>) -> Result<Self> {
        let explicit_url = options.value("--vessel-url", "BRIDGE_VESSEL_URL")?;
        if let Some(bind) = options.value("--bind", "BRIDGE_VESSEL_BIND")? {
            let auto_url = listen_url(self.bind).ok().as_deref() == Some(self.vessel_url.as_str());
            self.bind = checked_bind(bind.parse().map_err(|_| "--bind 须是 IP:PORT")?)?;
            if auto_url && explicit_url.is_none() {
                self.vessel_url = listen_url(self.bind)?;
            }
        }
        if let Some(url) = explicit_url {
            self.vessel_url = join::origin(&url)?;
        }
        if !join::is_cleartext_allowed_ip(self.bind.ip()) && !self.vessel_url.starts_with("https://") {
            return Err("公网或非私网监听地址须显式提供 --vessel-url https://... 地址".into());
        }
        if let Some(dir) = options.value("--git-root", "BRIDGE_VESSEL_GIT_ROOT")? {
            self.git_root = PathBuf::from(dir);
        }
        if let Some(dir) = options.value("--shared-root", "BRIDGE_VESSEL_SHARED_ROOT")? {
            self.shared_root = PathBuf::from(dir);
        }
        let url = options
            .value("--local-llm-url", "VESSEL_LOCAL_LLM_URL")?
            .or(self.local_llm_url);
        self.local_llm_model = options
            .value("--local-llm-model", "VESSEL_LOCAL_LLM_MODEL")?
            .or(self.local_llm_model);
        self.local_llm_url = join::local_model(url.as_deref(), self.local_llm_model.as_deref())?;
        Ok(self)
    }

    fn write(&self, state: &Path, mut raw: Map<String, Value>, replace: bool) -> Result<()> {
        raw.extend([
            ("profile".into(), json!("vessel")),
            ("bind".into(), json!(self.bind.ip())),
            ("port".into(), json!(self.bind.port())),
            ("vessel_url".into(), json!(self.vessel_url)),
            ("members_git_root".into(), json!(self.git_root)),
            ("vessel_shared_root".into(), json!(self.shared_root)),
            (
                "members_cookie_secure".into(),
                json!(self.vessel_url.starts_with("https://")),
            ),
            ("local_llm_url".into(), json!(self.local_llm_url)),
            ("local_llm_model".into(), json!(self.local_llm_model)),
        ]);
        let mut bytes = serde_json::to_vec_pretty(&raw).map_err(|e| e.to_string())?;
        bytes.push(b'\n');
        platform::publish_private(&state.join(VESSEL_CONFIG), &bytes, replace)
            .map_err(|e| format!("写不了舰艇配置：{e}"))
    }
}

fn checked_bind(bind: SocketAddr) -> Result<SocketAddr> {
    if bind.port() == 0
        || join::is_forbidden_ip(bind.ip())
        || matches!(
            bind,
            SocketAddr::V6(addr) if addr.scope_id() != 0 || addr.ip().to_ipv4_mapped().is_some()
        )
    {
        return Err("--bind 须指定单个可用的 IP 地址及非零端口".into());
    }
    Ok(bind)
}

fn listen_url(bind: SocketAddr) -> Result<String> {
    if !join::is_cleartext_allowed_ip(bind.ip()) {
        return Err("公网或非私网监听地址须显式提供 --vessel-url https://... 地址".into());
    }
    join::origin(&format!("http://{bind}"))
}

fn stdin_line() -> io::Result<String> {
    let mut value = String::new();
    io::stdin().lock().take(4097).read_line(&mut value)?;
    value.truncate(value.trim_end_matches(['\r', '\n']).len());
    Ok(value)
}

fn owner_password(non_interactive: bool) -> Result<String> {
    let read = |prompt| prompt_password(prompt).map_err(|_| "读不了管理员口令");
    let password = match optional_env("BRIDGE_VESSEL_OWNER_PASSWORD")? {
        Some(password) => password,
        None if !io::stdin().is_terminal() => stdin_line().map_err(|_| "读不了管理员口令")?,
        None if non_interactive => return Err("请通过环境变量或标准输入提供管理员口令".into()),
        None => {
            let password = read("管理员口令（至少 10 个字符）：")?;
            if read("再输一次管理员口令：")? != password {
                return Err("两次口令不一致".into());
            }
            password
        }
    };
    if password.is_empty() || password.len() > 4096 || password.chars().any(char::is_control) {
        return Err("管理员口令为空、过长或包含控制字符".into());
    }
    Ok(password)
}

fn private_directory(path: &Path, label: &str, create: bool) -> Result<()> {
    let bad = || format!("{label} 须使用安全的绝对目录路径");
    if !path.is_absolute()
        || path == Path::new("/")
        || path
            .to_str()
            .is_none_or(|s| s.chars().any(char::is_control))
        || path.components().any(|p| p == Component::ParentDir)
    {
        return Err(bad());
    }
    #[cfg(unix)]
    let uid = unsafe { libc::geteuid() };
    let normalized: PathBuf = path.components().collect();
    for dir in normalized.ancestors().collect::<Vec<_>>().into_iter().rev() {
        let meta = match fs::symlink_metadata(dir) {
            Ok(meta) => meta,
            Err(e) if e.kind() == io::ErrorKind::NotFound && !create => return Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                match platform::create_dir_0700(dir, false) {
                    Ok(()) => {
                        #[cfg(unix)]
                        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
                            .map_err(|e| format!("设置 {label} 的权限失败：{e}"))?;
                    }
                    Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                    Err(e) => return Err(format!("创建 {label} 目录失败：{e}")),
                }
                fs::symlink_metadata(dir).map_err(|e| format!("核对 {label} 目录失败：{e}"))?
            }
            Err(e) => return Err(format!("检查 {label} 目录失败：{e}")),
        };
        if !meta.is_dir() {
            return Err(bad());
        }
        #[cfg(unix)]
        if dir == path {
            if meta.uid() != uid || meta.mode() & 0o7777 != 0o700 {
                return Err(format!("{label} 须由当前账号持有且权限为 0700"));
            }
        } else if (dir != Path::new("/") && meta.uid() != 0 && meta.uid() != uid)
            || (meta.mode() & 0o022 != 0 && meta.mode() & 0o1000 == 0)
        {
            return Err(format!("{label} 的上级目录可被其他账号替换"));
        }
    }
    Ok(())
}

fn overlaps(paths: &[&Path]) -> bool {
    paths.iter().enumerate().any(|(i, path)| {
        paths[..i]
            .iter()
            .any(|other| path.starts_with(other) || other.starts_with(path))
    })
}

pub(crate) fn run(args: &[String]) -> Result<()> {
    if matches!(args, [arg] if matches!(arg.as_str(), "-h" | "--help")) {
        println!("{USAGE}");
        return Ok(());
    }
    let options = Options::parse(args)?;
    let owner = match options.value("--owner", "BRIDGE_VESSEL_OWNER")? {
        Some(owner) => owner,
        None if io::stdin().is_terminal() && !options.non_interactive => {
            eprint!("管理员成员 ID：");
            io::stderr().flush().map_err(|e| e.to_string())?;
            stdin_line().map_err(|_| "读不了管理员成员 ID")?
        }
        None => return Err("请指定 --owner ID 或 BRIDGE_VESSEL_OWNER".into()),
    };
    if !valid_id(&owner) {
        return Err("管理员 ID 须为 2–32 个小写字母、数字、- 或 _，以字母开头".into());
    }
    let project = options.value("--project", "BRIDGE_VESSEL_PROJECT")?;
    let state = config::vessel_state(options.flags.get("--state").map(Path::new));
    private_directory(&state, "state", true)?;
    let _lock = platform::open_lock_file(&state.join(".init-vessel.lock"))
        .map_err(|e| format!("初始化无法加锁：{e}"))?;
    let existing = config::read_vessel_config(&state).map_err(|e| e.to_string())?;
    let replace = existing.is_some();
    let raw = existing.unwrap_or_default();
    let previous = Settings::read(&raw)?;
    let settings = previous.clone().apply(&options)?;
    if replace && !options.force && previous != settings {
        return Err("保留已有舰艇配置。修改配置并轮换密钥须明确指定 --force".into());
    }
    let cfg = Config {
        raw,
        app: state.clone(),
    };
    let privacy =
        Privacy::new(intel_bridge::fingerprints(&cfg).map_err(|_| "舰艇隐私指纹配置无效")?);
    if let Some(name) = &project
        && !join::public_project_name(name, &privacy)
    {
        return Err("初始项目名须为可公开的项目 ID".into());
    }
    if overlaps(&[&state, &settings.git_root, &settings.shared_root]) {
        return Err("state、git-root 和 shared-root 须是互不重叠的目录".into());
    }
    let members = state.join("members");
    let dirs = [
        (&settings.git_root, "git-root"),
        (&settings.shared_root, "shared-root"),
        (&members, "members"),
    ];
    for (dir, label) in dirs {
        private_directory(dir, label, false)?;
    }
    for (dir, label) in dirs {
        private_directory(dir, label, true)?;
    }
    let registry = Registry::new(&state, 12.0, 30.0);
    let data = registry
        .bootstrap_owner(&owner, project.as_deref(), || {
            owner_password(options.non_interactive).map_err(invalid)
        })
        .map_err(|e| e.to_string())?;
    let signer = ManifestSigner::install(&state, options.force)
        .map_err(|e| format!("舰艇清理签名密钥不可用：{e}"))?;
    if !replace || options.force {
        settings.write(&state, cfg.raw, replace)?;
    }
    let metadata = join::Metadata {
        vessel_url: Some(settings.vessel_url),
        explicit_vessel_url: true,
        bound_origins: Vec::new(),
        local_llm_url: settings.local_llm_url,
        local_llm_model: settings.local_llm_model,
        privacy,
    };
    let info = metadata.for_member(&data, &owner, Some(signer.public_key()));
    println!(
        "{}",
        serde_json::to_string_pretty(&info).map_err(|e| e.to_string())?
    );
    eprintln!(
        "请用 bridge members --state DIR link-token MEMBER DEVICE 为每位同事的设备单独签发 bvl_ 令牌。"
    );
    Ok(())
}
