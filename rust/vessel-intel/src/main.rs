use std::{
    env,
    fs::File,
    io::Read,
    net::SocketAddr,
    path::{Path, PathBuf},
    process::ExitCode,
    sync::Arc,
};

use serde::{Deserialize, de::DeserializeOwned};
use serde_json::Value;
use vessel_intel::{
    AccessConfig, App, Database, Error, EvidenceDirectory, Outbound, ProjectContext, Result, router,
};

fn read(path: &Path, limit: u64) -> Result<String> {
    let stat = path.symlink_metadata().map_err(|_| Error::Invalid)?;
    if !stat.is_file() || stat.file_type().is_symlink() || stat.len() > limit {
        return Err(Error::Invalid);
    }
    let mut data = String::new();
    File::open(path)
        .map_err(|_| Error::Invalid)?
        .take(limit.saturating_add(1))
        .read_to_string(&mut data)
        .map_err(|_| Error::Invalid)?;
    if data.len() as u64 > limit {
        return Err(Error::Invalid);
    }
    Ok(data)
}

fn read_json<T: DeserializeOwned>(path: &Path) -> Result<T> {
    serde_json::from_str(&read(path, 2_097_152)?).map_err(|_| Error::Invalid)
}

#[cfg(unix)]
fn read_deepseek_key(path: &Path) -> Result<String> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .map_err(|_| Error::Forbidden)?;
    let stat = file.metadata().map_err(|_| Error::Forbidden)?;
    if !stat.is_file() || stat.permissions().mode() & 0o777 != 0o600 || stat.len() > 16_384 {
        return Err(Error::Forbidden);
    }
    let mut data = String::new();
    file.take(16_385)
        .read_to_string(&mut data)
        .map_err(|_| Error::Forbidden)?;
    if data.len() > 16_384 {
        return Err(Error::Forbidden);
    }
    let mut matches = data
        .lines()
        .filter_map(|line| line.trim_start().strip_prefix("DEEPSEEK_API_KEY="));
    let value = matches.next().ok_or(Error::Forbidden)?.trim();
    if matches.next().is_some() {
        return Err(Error::Forbidden);
    }
    let value = value
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .or_else(|| value.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')))
        .unwrap_or(value);
    Ok(value.to_owned())
}

#[cfg(not(unix))]
fn read_deepseek_key(_: &Path) -> Result<String> {
    Err(Error::Forbidden)
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Import {
    Markdown {
        project_id: String,
        path: String,
        from: PathBuf,
    },
    Repository {
        project_id: String,
        repo: String,
        immutable_export: PathBuf,
    },
    Skill {
        id: String,
        version: String,
        license: String,
        from: PathBuf,
    },
    Radar {
        project_id: String,
        from: PathBuf,
    },
    Context {
        project_id: String,
        from: PathBuf,
    },
}

async fn import(app: &App, manifest: &Path) -> Result<()> {
    let plan: Vec<Import> = read_json(manifest)?;
    if plan.len() > 1024 {
        return Err(Error::Invalid);
    }
    for action in plan {
        match action {
            Import::Markdown {
                project_id,
                path,
                from,
            } => {
                app.index_with_embeddings(&project_id, &path, &read(&from, 262_144)?)
                    .await?;
                app.announce_knowledge(&project_id)?;
            }
            Import::Repository {
                project_id,
                repo,
                immutable_export,
            } => {
                app.index_repository(&project_id, &repo, &immutable_export)
                    .await?;
                app.announce_knowledge(&project_id)?;
            }
            Import::Skill {
                id,
                version,
                license,
                from,
            } => app.publish_skill(&id, &version, &license, &read(&from, 262_144)?)?,
            Import::Radar { project_id, from } => {
                app.import_radar_snapshot(&project_id, &read_json::<Value>(&from)?)?
            }
            Import::Context { project_id, from } => {
                app.import_project_context(&project_id, &read_json::<ProjectContext>(&from)?)?
            }
        }
    }
    Ok(())
}

fn configure_local_llm(
    outbound: Outbound,
    url: std::result::Result<String, env::VarError>,
    model: std::result::Result<String, env::VarError>,
) -> Result<Outbound> {
    match (url, model) {
        (Ok(url), Ok(model)) => outbound.with_local_llm(&url, &model),
        (Err(env::VarError::NotPresent), Err(env::VarError::NotPresent)) => Ok(outbound),
        _ => Err(Error::Invalid),
    }
}

async fn run() -> Result<()> {
    let args = env::args_os().skip(1)
        .map(|arg| arg.into_string().map_err(|_| Error::Invalid)).collect::<Result<Vec<_>>>()?;
    let [command, db, acl, options @ ..] = args.as_slice() else {
        return Err(Error::Invalid);
    };
    if !matches!(command.as_str(), "serve" | "import") || options.len() > 1 {
        return Err(Error::Invalid);
    }
    let acl: AccessConfig = read_json(Path::new(acl))?;
    let mut outbound = Outbound::default();
    if let Ok(endpoint) = env::var("VESSEL_BGE_ENDPOINT") {
        outbound = outbound.with_embeddings(
            &endpoint,
            &env::var("VESSEL_BGE_MODEL").unwrap_or_else(|_| "bge-m3".into()),
        )?;
    }
    if command == "serve" {
        outbound = configure_local_llm(
            outbound,
            env::var("VESSEL_LOCAL_LLM_URL"),
            env::var("VESSEL_LOCAL_LLM_MODEL"),
        )?;
        if let Ok(model) = env::var("VESSEL_DEEPSEEK_MODEL") {
            let secret = match env::var_os("VESSEL_DEEPSEEK_ENV_FILE") {
                Some(path) => read_deepseek_key(Path::new(&path))?,
                None => env::var("DEEPSEEK_API_KEY").map_err(|_| Error::Forbidden)?,
            };
            outbound = outbound.with_deepseek(model, secret)?;
        }
    }
    let mut app = App::new(Database::open(Path::new(db))?, acl, outbound)?;
    if command == "import" {
        return import(&app, Path::new(options.first().ok_or(Error::Invalid)?)).await;
    }
    if let Some(proofs) = env::var_os("VESSEL_PROOF_DIR") {
        app = app.with_proof_verifier(Arc::new(EvidenceDirectory::open(Path::new(&proofs))?))?;
    }
    let address: SocketAddr = options
        .first()
        .map_or("127.0.0.1:18092", String::as_str)
        .parse()
        .map_err(|_| Error::Invalid)?;
    if !address.ip().is_loopback() {
        return Err(Error::Invalid);
    }
    let listener = tokio::net::TcpListener::bind(address)
        .await
        .map_err(|_| Error::Unavailable)?;
    eprintln!(
        "vessel-intel listening on {}",
        listener.local_addr().map_err(|_| Error::Unavailable)?
    );
    // 公共助手的每日一帖：本机时间早上 9 点以后发。
    app.start_daily_posts();
    axum::serve(listener, router(app))
        .await
        .map_err(|_| Error::Unavailable)
}

#[cfg(test)]
mod tests {
    use super::*;
    use env::VarError::NotPresent;

    #[test]
    fn local_llm_environment_is_optional_but_requires_a_valid_pair() {
        let config = |url, model| configure_local_llm(Outbound::default(), url, model);
        let url = || Ok("http://127.0.0.1:18080/reply".into());
        let model = || Ok("example/model:v2".into());
        assert!(config(Err(NotPresent), Err(NotPresent)).is_ok());
        assert!(config(url(), model()).is_ok());
        assert!(config(url(), Err(NotPresent)).is_err());
        assert!(config(Err(NotPresent), model()).is_err());
        assert!(config(Ok(String::new()), model()).is_err());
        assert!(config(Err(env::VarError::NotUnicode("invalid".into())), Err(NotPresent)).is_err());
    }
}

#[tokio::main]
async fn main() -> ExitCode {
    if let Err(error) = run().await {
        eprintln!(
            "vessel-intel: {error:?}\nUsage: vessel-intel serve DB ACL [LOOPBACK:PORT] | vessel-intel import DB ACL MANIFEST"
        );
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}
