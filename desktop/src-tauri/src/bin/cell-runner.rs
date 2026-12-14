use bridge_v4_desktop::{
    brain::{local_client, read_json},
    egress::{self, Egress},
    git,
    osc::AgentState,
    prisoner::{Enrollment, Grant, Lease, Provider, Tick},
    terminal::Terminals,
};
use portable_pty::CommandBuilder;
use reqwest::{Client, Url, redirect::Policy};
use std::{
    io::{BufRead, Read, Write},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

#[tokio::main]
async fn main() {
    #[cfg(test)]
    let result = match Runtime::from_fixture_env() {
        Ok(runtime) => run(runtime).await,
        Err(error) => Err(error),
    };
    #[cfg(not(test))]
    let result = run(Runtime::Native).await;
    if let Err(error) = result {
        let _ = writeln!(std::io::stderr().lock(), "{error}");
        std::process::exit(1);
    }
}

async fn run(runtime: Runtime) -> Result<(), String> {
    let args: Vec<_> = std::env::args_os()
        .skip(1)
        .map(|arg| arg.into_string().map_err(|_| "看守参数不是有效 UTF-8"))
        .collect::<Result<_, _>>()?;
    run_with_args(&args, runtime).await
}

async fn run_with_args(args: &[String], runtime: Runtime) -> Result<(), String> {
    #[cfg(target_os = "linux")]
    if let [mode, pid] = args
        && mode == "--lease-child"
    {
        return start_lease_child(pid);
    }
    let [bridge, id, binding, proxy, cwd] = args else {
        return Err("cell-runner http://127.0.0.1:PORT RUNNER_ID personal|anthropic_api|bedrock|vertex PROXY_URL PROJECT_DIR".into());
    };
    let bridge = Url::parse(bridge).map_err(|_| "舰桥地址无效")?;
    if bridge.scheme() != "http"
        || bridge.host_str() != Some("127.0.0.1")
        || bridge.port().is_none()
        || bridge.path() != "/"
        || bridge.query().is_some()
        || bridge.fragment().is_some()
        || !bridge.username().is_empty()
        || bridge.password().is_some()
        || !git::safe_id(id, 48)
    {
        return Err("看守只接受本机 127.0.0.1 隧道及有效标识".into());
    }
    let proxy_url = Url::parse(proxy).map_err(|_| "代理地址无效")?;
    if !matches!(proxy_url.scheme(), "http" | "https")
        || !proxy_url.username().is_empty()
        || proxy_url.password().is_some()
        || proxy_url.host().is_none()
        || proxy_url.query().is_some()
        || proxy_url.fragment().is_some()
        || proxy_url.path() != "/"
    {
        return Err("请输入隔离网络内不带凭证的 HTTP(S) 代理地址".into());
    }
    let provider: Provider = serde_json::from_value(serde_json::Value::String(binding.clone()))
        .map_err(|_| "需显式绑定个人订阅或商业提供方")?;
    let project = git::project_root(Path::new(cwd)).await?;
    runtime.command(provider, proxy, &project)?;
    let proxy_client = Client::builder()
        .no_proxy()
        .proxy(reqwest::Proxy::all(proxy).map_err(|_| "代理不可用")?)
        .redirect(Policy::none())
        .timeout(Duration::from_secs(4))
        .build()
        .map_err(|_| "代理不可用")?;
    let api = local_client(Duration::from_secs(3)).map_err(|_| "舰桥本地连接不可用")?;
    let _ = writeln!(
        std::io::stderr().lock(),
        "已就绪。在舰桥生成入监码后，粘贴到此处并按回车"
    );
    let mut code = String::new();
    std::io::stdin()
        .lock()
        .take(128)
        .read_line(&mut code)
        .map_err(|_| "无法输入入监码")?;
    let code = code.trim().to_owned();
    if code.len() != 16 || !code.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("入监码无效".into());
    }
    let request = Enrollment {
        runner_id: id.clone(),
        code,
        provider,
    };
    let url = bridge.join("api/cell/enroll").map_err(|_| "入监地址无效")?;
    let response = api
        .post(url)
        .json(&request)
        .send()
        .await
        .map_err(|_| "无法提交入监码")?;
    let grant = read_json::<Grant>(response, 8192)
        .await
        .ok_or("舰桥拒绝入监或入监码已过期")?;
    let _ = writeln!(
        std::io::stderr().lock(),
        "已接入。在舰桥点启动，Ctrl+] 退出看守。"
    );
    let io = Console::open(runtime.uses_console())?;
    let runner = Runner {
        bridge,
        id: id.clone(),
        provider,
        project,
        proxy: proxy.to_owned(),
        api,
        proxy_client,
        grant,
        runtime,
    };
    runner.watch(&io.input).await
}

// The fixture is compiled only for tests. A distributed runner always uses the
// fixed egress check and its configured official vendor command.
enum Runtime {
    Native,
    #[cfg(test)]
    Fixture {
        probe: Url,
        script: PathBuf,
    },
}

impl Runtime {
    #[cfg(test)]
    fn from_fixture_env() -> Result<Self, String> {
        let Some(port) = std::env::var_os("BRIDGE_CELL_FIXTURE_PORT") else {
            return Ok(Self::Native);
        };
        let port = port
            .to_str()
            .and_then(|p| p.parse::<u16>().ok())
            .filter(|&port| port != 0)
            .ok_or("本机测试端口无效")?;
        let script = std::env::var_os("BRIDGE_CELL_FIXTURE_SCRIPT")
            .map(PathBuf::from)
            .filter(|file| file.is_absolute() && file.is_file())
            .ok_or("本机测试进程文件不可用")?;
        let probe = Url::parse(&format!("http://127.0.0.1:{port}/fixture/egress"))
            .map_err(|_| "本机测试地址无效")?;
        Ok(Self::Fixture { probe, script })
    }

    fn uses_console(&self) -> bool {
        match self {
            Self::Native => true,
            #[cfg(test)]
            Self::Fixture { .. } => false,
        }
    }

    fn command(
        &self,
        provider: Provider,
        proxy: &str,
        project: &Path,
    ) -> Result<CommandBuilder, String> {
        match self {
            Self::Native => vendor_command(provider, proxy, project),
            #[cfg(test)]
            Self::Fixture { script, .. } => {
                let mut command = CommandBuilder::new("node");
                command.arg(script);
                command.cwd(project);
                Ok(command)
            }
        }
    }

    async fn observe(&self, runner: &Runner, verify_isolation: bool) -> Option<Egress> {
        #[cfg(test)]
        if let Self::Fixture { probe, .. } = self {
            let response = runner.api.get(probe.clone()).send().await.ok()?;
            return read_json(response, 8192).await;
        }
        let sample = egress::from_proxy(&runner.proxy_client);
        let (observed, direct) = tokio::join!(sample, async {
            if !verify_isolation {
                return false;
            }
            let Ok(client) = local_client(Duration::from_secs(3)) else {
                return true;
            };
            client.get(egress::PROBE_URL).send().await.is_ok()
        });
        if direct { None } else { observed }
    }
}

struct Runner {
    bridge: Url,
    id: String,
    provider: Provider,
    project: PathBuf,
    proxy: String,
    api: Client,
    proxy_client: Client,
    grant: Grant,
    runtime: Runtime,
}

impl Runner {
    async fn watch(self, keyboard: &std::sync::mpsc::Receiver<Vec<u8>>) -> Result<(), String> {
        let terminals = std::sync::Arc::new(Terminals::new(|_| {}));
        let watchdog = watchdog(&terminals)?;
        let result = self.pump(keyboard, &terminals, &watchdog).await;
        terminals.stop(None)?;
        let stop_by = Instant::now() + Duration::from_secs(3);
        while terminals
            .states()
            .iter()
            .any(|state| state.state != AgentState::Exited)
        {
            if Instant::now() >= stop_by {
                return Err("看守未能确认子进程已退出".into());
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        result
    }

    async fn pump(
        &self,
        keyboard: &std::sync::mpsc::Receiver<Vec<u8>>,
        terminals: &Terminals,
        watchdog: &Watchdog,
    ) -> Result<(), String> {
        let url = self
            .bridge
            .join("api/cell/tick")
            .map_err(|_| "租约地址无效")?;
        let mut generation = 0;
        let mut active = None;
        let mut exit_code = None;
        let mut deadline = Instant::now();
        let mut next_tick = Instant::now();
        let mut offset = 0;
        loop {
            loop {
                match keyboard.try_recv() {
                    Ok(bytes) => {
                        if bytes.contains(&29) {
                            return Ok(());
                        }
                        if let Some(id) = active {
                            let _ = terminals.input(id, &bytes);
                        }
                    }
                    Err(std::sync::mpsc::TryRecvError::Empty) => break,
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => return Ok(()),
                }
            }
            if let Some(id) = active {
                let out = terminals.output(id, offset)?;
                std::io::stdout()
                    .write_all(&out.bytes)
                    .and_then(|_| std::io::stdout().flush())
                    .map_err(|_| "原生终端输出结束")?;
                offset = out.end;
                if let Some(status) = terminals
                    .states()
                    .into_iter()
                    .find(|s| s.id == id && s.state == AgentState::Exited)
                {
                    active = None;
                    exit_code = Some(status.exit_code.unwrap_or(1));
                    *watchdog.lock() = None;
                } else if Instant::now() >= deadline {
                    terminals.stop(Some(id))?;
                }
            }
            if Instant::now() >= next_tick {
                let response = match tokio::time::timeout(
                    Duration::from_secs(7),
                    self.exchange(
                        &url,
                        generation,
                        active.is_some(),
                        exit_code,
                        active.is_none(),
                    ),
                )
                .await
                {
                    Ok(response) => response,
                    Err(_) => Err("舰桥租约连接已超时".into()),
                };
                let (lease, valid, requested) = match response {
                    Ok(response) => response,
                    Err(error) => {
                        if let Some(id) = active {
                            terminals.stop(Some(id))?;
                        }
                        return Err(error);
                    }
                };
                let previous = generation;
                if lease.generation < previous || (active.is_some() && lease.generation != previous)
                {
                    return Err("看守收到不一致的租约代次".into());
                }
                generation = lease.generation;
                let local_end = requested
                    + Duration::from_millis(
                        lease
                            .millis
                            .min(egress::LEASE.as_millis() as u64)
                            .saturating_sub(1000),
                    );
                if !lease.run
                    || !valid
                    || lease.millis == 0
                    || lease.millis > egress::LEASE.as_millis() as u64
                    || Instant::now() >= local_end
                {
                    if let Some(id) = active {
                        terminals.stop(Some(id))?;
                    }
                } else {
                    deadline = local_end;
                    if active.is_none() && generation > previous {
                        active = Some(terminals.open(self.runtime.command(
                            self.provider,
                            &self.proxy,
                            &self.project,
                        )?)?);
                        exit_code = None;
                        offset = 0;
                    }
                    if let Some(id) = active {
                        *watchdog.lock() = Some((id, deadline));
                    }
                }
                next_tick = Instant::now() + Duration::from_secs(2);
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
    }

    async fn exchange(
        &self,
        url: &Url,
        generation: u64,
        active: bool,
        exit_code: Option<u32>,
        verify_isolation: bool,
    ) -> Result<(Lease, bool, Instant), String> {
        let observed = self.runtime.observe(self, verify_isolation).await;
        let head = if active {
            None
        } else {
            git::resolve(&self.project, "HEAD").await.ok()
        };
        // RTT spends lease time too. Start the local clock before sending the request.
        let requested = Instant::now();
        let response = self
            .api
            .post(url.clone())
            .bearer_auth(&self.grant.token)
            .json(&Tick {
                runner_id: self.id.clone(),
                generation,
                active,
                observed,
                exit_code,
                head,
            })
            .send()
            .await
            .map_err(|_| "看守已失联并停止 Claude")?;
        let lease = read_json::<Lease>(response, 8192)
            .await
            .ok_or("舰桥撤回看守租约")?;
        Ok((
            lease,
            egress::verify(self.grant.baseline, observed).is_ok(),
            requested,
        ))
    }
}

type Watchdog = std::sync::Arc<parking_lot::Mutex<Option<(u32, Instant)>>>;

fn watchdog(terminals: &std::sync::Arc<Terminals>) -> Result<Watchdog, String> {
    let terminals = std::sync::Arc::downgrade(terminals);
    let lease = std::sync::Arc::new(parking_lot::Mutex::new(None::<(u32, Instant)>));
    let watched = lease.clone();
    std::thread::Builder::new()
        .spawn(move || {
            loop {
                let Some(active) = terminals.upgrade() else {
                    break;
                };
                {
                    let mut watch = watched.lock();
                    if let Some((id, deadline)) = *watch
                        && Instant::now() >= deadline
                    {
                        let _ = active.stop(Some(id));
                        *watch = None;
                    }
                }
                drop(active);
                std::thread::sleep(Duration::from_millis(60));
            }
        })
        .map_err(|_| "无法启动租约看守")?;
    Ok(lease)
}

fn vendor_command(
    provider: Provider,
    proxy: &str,
    project: &Path,
) -> Result<CommandBuilder, String> {
    #[cfg(target_os = "linux")]
    let mut command = {
        let mut command =
            CommandBuilder::new(std::env::current_exe().map_err(|_| "看守路径不可用")?);
        command.args(["--lease-child", &std::process::id().to_string()]);
        command
    };
    #[cfg(not(target_os = "linux"))]
    let mut command = CommandBuilder::new("claude");
    for key in [
        "CLAUDE_CODE_USE_BEDROCK",
        "CLAUDE_CODE_USE_VERTEX",
        "ANTHROPIC_AUTH_TOKEN",
        "CLAUDE_CODE_OAUTH_TOKEN",
        "ANTHROPIC_BASE_URL",
        "ANTHROPIC_BEDROCK_BASE_URL",
        "ANTHROPIC_VERTEX_BASE_URL",
        "SSH_AUTH_SOCK",
    ] {
        command.env_remove(key);
    }
    if provider != Provider::AnthropicApi {
        command.env_remove("ANTHROPIC_API_KEY");
    }
    match provider {
        Provider::Personal => {}
        Provider::AnthropicApi
            if std::env::var_os("ANTHROPIC_API_KEY").is_some_and(|value| !value.is_empty()) => {}
        Provider::Bedrock
            if std::env::var_os("AWS_REGION").is_some_and(|value| !value.is_empty()) =>
        {
            command.env("CLAUDE_CODE_USE_BEDROCK", "1")
        }
        Provider::Vertex
            if std::env::var_os("ANTHROPIC_VERTEX_PROJECT_ID")
                .is_some_and(|value| !value.is_empty()) =>
        {
            command.env("CLAUDE_CODE_USE_VERTEX", "1")
        }
        _ => return Err("商业提供方缺少必需的本机绑定，拒绝启动".into()),
    }
    for key in [
        "HTTP_PROXY",
        "HTTPS_PROXY",
        "ALL_PROXY",
        "http_proxy",
        "https_proxy",
        "all_proxy",
    ] {
        command.env(key, proxy);
    }
    for key in ["NO_PROXY", "no_proxy"] {
        command.env_remove(key);
    }
    command.env("GIT_CONFIG_COUNT", "1");
    command.env("GIT_CONFIG_KEY_0", "protocol.allow");
    command.env("GIT_CONFIG_VALUE_0", "never");
    command.cwd(project);
    Ok(command)
}

#[cfg(target_os = "linux")]
fn start_lease_child(parent: &str) -> Result<(), String> {
    use std::os::unix::process::CommandExt;
    let parent = parent
        .parse::<libc::pid_t>()
        .ok()
        .filter(|pid| *pid > 1)
        .ok_or("看守父进程无效")?;
    // SAFETY: PR_SET_PDEATHSIG receives the signal as a scalar. No pointers are used.
    let armed = unsafe { libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL, 0, 0, 0) } == 0;
    // SAFETY: getppid reads the kernel's parent ID. Reading it after arming closes the race.
    if !armed || unsafe { libc::getppid() } != parent {
        return Err("看守父进程已退出".into());
    }
    let _ = std::process::Command::new("claude").exec();
    Err("隔离环境内的官方 Claude CLI 无法启动".into())
}

struct Console {
    input: std::sync::mpsc::Receiver<Vec<u8>>,
    raw: bool,
}

impl Console {
    fn open(raw: bool) -> Result<Self, String> {
        if raw {
            crossterm::terminal::enable_raw_mode().map_err(|_| "看守需要交互终端")?;
        }
        let (tx, input) = std::sync::mpsc::sync_channel(32);
        let console = Self { input, raw };
        std::thread::Builder::new()
            .spawn(move || {
                let mut data = [0; 1024];
                let mut stdin = std::io::stdin().lock();
                while let Ok(count) = stdin.read(&mut data) {
                    if count == 0 || tx.send(data[..count].to_vec()).is_err() {
                        break;
                    }
                }
            })
            .map_err(|_| "无法启动看守输入线程")?;
        Ok(console)
    }
}

impl Drop for Console {
    fn drop(&mut self) {
        if self.raw {
            let _ = crossterm::terminal::disable_raw_mode();
        }
    }
}

#[cfg(all(test, windows))]
#[tokio::test]
async fn cell_runner_process_waits_resumes_and_reaps_the_tree_after_lease_loss() {
    use axum::{
        Json, Router,
        extract::Request,
        middleware::{self, Next},
        response::Response,
        routing::get,
    };
    use bridge_v4_desktop::{cell_link, loopback::Loopback, orca::Orca, prisoner::Prison};
    use std::{
        fs,
        os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
        process::Stdio,
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        },
    };
    use tokio::{io::AsyncWriteExt, process::Command};
    use windows_sys::Win32::{
        Foundation::WAIT_OBJECT_0,
        System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject},
    };

    fn open_process(pid: u32) -> OwnedHandle {
        // SAFETY: This fixture's live process ID is a scalar, and a successful call gives
        // the test sole ownership of a synchronization handle.
        let raw = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) };
        assert!(!raw.is_null(), "fixture PID {pid} did not exist");
        // SAFETY: OpenProcess above returned an independently owned non-null handle.
        unsafe { OwnedHandle::from_raw_handle(raw) }
    }

    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("public-fixture");
    fs::create_dir(&project).unwrap();
    let git = Command::new("git")
        .args(["init", "--quiet"])
        .current_dir(&project)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "NUL")
        .status()
        .await
        .unwrap();
    assert!(git.success());
    let project = project.canonicalize().unwrap();
    let script = dir.path().join("cell-fixture.cjs");
    fs::write(
        &script,
        r#"
const fs = require('node:fs');
const {spawn} = require('node:child_process');
const leaf = spawn(process.execPath, ['-e', 'setInterval(() => {}, 1000)'],
    {stdio: 'ignore', windowsHide: true});
leaf.once('spawn', () => {
    if (!process.stdin.isTTY) process.exit(9);
    process.stdin.setRawMode(true);
    process.stdin.resume();
    fs.writeFileSync('fixture-paused', process.pid + ',' + leaf.pid);
    process.stdout.write('\x1b]7501;state=blocked:kind=permission\x07');
    process.stdin.once('data', bytes => {
        if (bytes[0] !== 121) process.exit(10);
        fs.writeFileSync('fixture-resumed', String(process.pid));
        process.stdout.write('\x1b]7501;state=working\x07');
    });
});
"#,
    )
    .unwrap();

    let service = Loopback::bind().unwrap();
    let base = format!("http://{}", service.info.address);
    let port = service.info.address.rsplit_once(':').unwrap().1.to_owned();
    let prison = Arc::new(Prison::open(&dir.path().join("prison")).unwrap());
    let baseline = Egress {
        ip: "8.8.4.4".parse().unwrap(),
        asn: 15169,
    };
    let loss = Arc::new(AtomicBool::new(false));
    let sever = loss.clone();
    let cell = cell_link::router(
        service.info.address.clone(),
        prison.clone(),
        Arc::new(Orca::new(dir.path())),
    )
    .layer(middleware::from_fn(move |request: Request, next: Next| {
        let sever = sever.clone();
        async move {
            if request.uri().path() == "/api/cell/tick" && sever.load(Ordering::Acquire) {
                return std::future::pending::<Response>().await;
            }
            next.run(request).await
        }
    }));
    let probe = Router::new().route(
        "/fixture/egress",
        get(move || async move { Json(baseline) }),
    );
    let server = tokio::spawn(service.serve_with(
        Arc::new(Terminals::new(|_| {})),
        cell.merge(probe),
        |_| {},
    ));
    let http = local_client(Duration::from_secs(4)).unwrap();
    let enroll_url = format!("{base}/api/cell/enroll");
    let enroll = |id: &str, code: &str| {
        http.post(&enroll_url).json(&Enrollment {
            runner_id: id.to_owned(),
            code: code.to_owned(),
            provider: Provider::Bedrock,
        })
    };

    let self_exe = std::env::current_exe().unwrap();
    let native_exe = self_exe
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("cell-runner.exe");
    let (read_end, write_end) = std::io::pipe().unwrap();
    drop(read_end);
    let invalid = tokio::time::timeout(
        Duration::from_secs(4),
        Command::new(&native_exe)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::from(write_end))
            .kill_on_drop(true)
            .status(),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(invalid.code(), Some(1), "closed stderr must not panic");

    let settings = |child: &mut Command| {
        child
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "NUL")
            .env("AWS_REGION", "us-east-1")
            .stdin(Stdio::piped())
            .stderr(Stdio::piped())
            .stdout(Stdio::null())
            .kill_on_drop(true);
    };
    let expired = prison
        .issue(
            Provider::Bedrock,
            baseline,
            Instant::now() - Duration::from_secs(10),
        )
        .unwrap();
    let argv = |runner: &str| {
        vec![
            base.clone(),
            runner.to_owned(),
            "bedrock".into(),
            base.clone(),
            project.to_str().unwrap().into(),
        ]
    };
    let mut expired_runner = Command::new(&native_exe);
    settings(&mut expired_runner);
    let mut expired_runner = expired_runner
        .args(argv("expired-fixture"))
        .spawn()
        .unwrap();
    let mut input = expired_runner.stdin.take().unwrap();
    input
        .write_all(format!("{expired}\n").as_bytes())
        .await
        .unwrap();
    drop(input);
    let outcome = tokio::time::timeout(Duration::from_secs(12), expired_runner.wait_with_output())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(outcome.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&outcome.stderr).contains("入监码已过期"));
    assert!(prison.views().is_empty());

    let token_code = prison
        .issue(Provider::Bedrock, baseline, Instant::now())
        .unwrap();
    let paired = enroll("token-fixture", &token_code).send().await.unwrap();
    assert_eq!(paired.status(), 200);
    let grant: Grant = paired.json().await.unwrap();
    for id in ["token-fixture", "different-fixture"] {
        assert_eq!(enroll(id, &token_code).send().await.unwrap().status(), 403);
    }
    let tick = Tick {
        runner_id: "token-fixture".into(),
        generation: 0,
        active: false,
        observed: None,
        exit_code: None,
        head: None,
    };
    let tick_url = format!("{base}/api/cell/tick");
    for index in [0, grant.token.len() - 1] {
        let mut token = grant.token.as_bytes().to_vec();
        token[index] = if token[index] == b'0' { b'1' } else { b'0' };
        let wrong = String::from_utf8(token).unwrap();
        assert_eq!(
            http.post(&tick_url)
                .bearer_auth(wrong)
                .json(&tick)
                .send()
                .await
                .unwrap()
                .status(),
            403
        );
    }
    assert_eq!(
        http.post(&tick_url)
            .bearer_auth(&grant.token)
            .json(&tick)
            .send()
            .await
            .unwrap()
            .status(),
        200
    );

    let fixture_id = "tree-fixture";
    let code = prison
        .issue(Provider::Bedrock, baseline, Instant::now())
        .unwrap();
    let args = argv(fixture_id);
    let fixture_exe = std::env::var_os("BRIDGE_CELL_FIXTURE_EXE");
    let mut child = if let Some(exe) = fixture_exe.as_ref() {
        let mut child = Command::new(exe);
        child.args(&args);
        child
    } else {
        let mut child = Command::new(self_exe);
        child.args(["--exact", "cell_runner_fixture_child", "--nocapture"]);
        child.env(
            "BRIDGE_CELL_FIXTURE_ARGS",
            serde_json::to_string(&args).unwrap(),
        );
        child
    };
    settings(&mut child);
    let mut child = child
        .env("BRIDGE_CELL_FIXTURE_PORT", &port)
        .env("BRIDGE_CELL_FIXTURE_SCRIPT", &script)
        .spawn()
        .unwrap();
    let mut keyboard = child.stdin.take().unwrap();
    keyboard
        .write_all(format!("{code}\n").as_bytes())
        .await
        .unwrap();

    tokio::time::timeout(Duration::from_secs(12), async {
        while !prison.views().iter().any(|slot| slot.id == fixture_id) {
            assert!(
                child.try_wait().unwrap().is_none(),
                "isolated runner exited before pairing"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    prison.start_runner(fixture_id, Instant::now()).unwrap();
    let pause = project.join("fixture-paused");
    let resume = project.join("fixture-resumed");
    let pids = tokio::time::timeout(Duration::from_secs(12), async {
        loop {
            if let Ok(text) = fs::read_to_string(&pause)
                && let Some((main, leaf)) = text.split_once(',')
                && let (Ok(main), Ok(leaf)) = (main.parse::<u32>(), leaf.parse::<u32>())
            {
                break [main, leaf];
            }
            assert!(
                child.try_wait().unwrap().is_none(),
                "isolated runner exited before starting PTY"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    let handles = pids.map(open_process);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!resume.exists(), "process resumed before confirmation");
    keyboard.write_all(b"y").await.unwrap();
    let expected_pid = pids[0].to_string();
    tokio::time::timeout(Duration::from_secs(4), async {
        while fs::read_to_string(&resume).ok().as_deref() != Some(expected_pid.as_str()) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();

    let lost_at = Instant::now();
    loss.store(true, Ordering::Release);
    let outcome = tokio::time::timeout(egress::LEASE, child.wait_with_output())
        .await
        .unwrap()
        .unwrap();
    assert!(
        !outcome.status.success(),
        "HTTP lease blackhole did not stop the runner"
    );
    assert!(String::from_utf8_lossy(&outcome.stderr).contains("看守已失联并停止 Claude"));
    // Windows may signal a descendant's exit just after the runner exits.
    let reap_by = (lost_at + egress::LEASE).min(Instant::now() + Duration::from_millis(250));
    for (pid, handle) in pids.into_iter().zip(handles) {
        let remaining = reap_by.saturating_duration_since(Instant::now());
        // SAFETY: Each fixture synchronization handle remains open while checking its signal.
        let status =
            unsafe { WaitForSingleObject(handle.as_raw_handle(), remaining.as_millis() as u32) };
        assert_eq!(
            status, WAIT_OBJECT_0,
            "leased PID {pid} did not terminate before the deadline"
        );
    }
    drop(keyboard);
    server.abort();
    assert!(server.await.unwrap_err().is_cancelled());
    eprintln!(
        "cell-runner closed_stderr_exit=1 expired_code=403 reuses_rejected=2 wrong_token_equal_length_rejected=2 native_fixture_exe={} paused=1 resumed=1 observed_child_pids=2 surviving=0 lease_limit_ms={} loss_to_exit_ms={}",
        fixture_exe.is_some(),
        egress::LEASE.as_millis(),
        lost_at.elapsed().as_millis(),
    );
}

#[cfg(all(test, windows))]
#[tokio::test]
async fn cell_runner_fixture_child() {
    let Some(args) = std::env::var_os("BRIDGE_CELL_FIXTURE_ARGS") else {
        return;
    };
    let args: Vec<String> = serde_json::from_str(&args.into_string().unwrap()).unwrap();
    let error = run_with_args(&args, Runtime::from_fixture_env().unwrap())
        .await
        .unwrap_err();
    eprintln!("{error}");
    std::process::exit(1);
}
