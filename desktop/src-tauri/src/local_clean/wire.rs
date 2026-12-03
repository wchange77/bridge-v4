use super::{
    Cleaner, Offer, Preview, Receipt, ResultState, Settings, Stage, Target, paths, read_file,
    save_file,
};
use crate::{
    random_token,
    vessel_client::{Identity, ReplyError, VesselClient, private_marker, receive, receive_once},
};
use blake2::{Blake2b512, Digest};
use reqwest::Method;
use ring::{
    digest, hmac,
    signature::{ED25519, Ed25519KeyPair, KeyPair, UnparsedPublicKey},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

const CLEAN: &str = "/api/vessel/clean/";
const ALIAS_KEY_DOMAIN: &[u8] = b"vessel-clean-alias-v1\0";
const ALIAS_VERSION_V1: u8 = 1;
const MAX_ROWS: usize = 4096;
const MAX_VISITS: usize = 32768;

#[derive(Deserialize)]
struct Grant {
    ok: bool,
    version: u64,
    enabled: bool,
    generation: Option<String>,
    roots: Option<Vec<String>>,
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct ReceiptWire {
    id: String,
    blake2b: String,
    decision: String,
    signature: String,
    #[serde(default)]
    decline_signature: Option<String>,
}

impl ReceiptWire {
    pub(super) fn declined(&self) -> Option<Self> {
        Some(Self {
            decision: "declined".into(),
            signature: self.decline_signature.clone()?,
            decline_signature: None,
            ..self.clone()
        })
    }

    fn body(&self) -> Value {
        json!({"id":self.id, "blake2b":self.blake2b, "decision":self.decision, "signature":self.signature})
    }

    fn after_undo(&self) -> bool {
        self.decision == "declined" || self.decline_signature.is_some()
    }
}

#[derive(Clone, Deserialize)]
struct Card {
    id: String,
    card_type: String,
    state: String,
    blake2b: String,
    manifest: Value,
    manifest_json: String,
    manifest_signature: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    version: u32,
    member: String,
    device: String,
    id: String,
    generation: String,
    action: String,
    created_at: i64,
    expires_at: i64,
    files: Vec<CardFile>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CardFile {
    host: String,
    path: String,
    to: String,
    size: u64,
    blake2b: String,
}

#[derive(Serialize, Deserialize)]
struct IndexRow {
    path: String,
    size: u64,
    mtime: u64,
    blake2b: String,
}

#[derive(Serialize, Deserialize)]
struct Indexed {
    row: IndexRow,
    root: String,
    local: PathBuf,
}

#[derive(Serialize, Deserialize)]
struct Index {
    #[serde(default)]
    alias_version: u8,
    generation: String,
    roots: Vec<String>,
    files: BTreeMap<String, Indexed>,
}

#[derive(Clone)]
pub struct CleanCard {
    pub offer: Offer,
    generation: String,
    expires_at: i64,
    claim_signature: String,
    receipt: ReceiptWire,
}

#[derive(Clone)]
pub struct CleanLink {
    client: VesselClient,
    who: Identity,
    binding: String,
    trusted_signer: Option<[u8; 32]>,
}

pub(super) struct ClaimFailure {
    pub(super) message: String,
    pub(super) may_have_claimed: bool,
}

enum PublishMode<'a> {
    Explicit,
    MigrateLegacy {
        expected_version: u64,
        expected_generation: &'a str,
        expected_legacy_roots: &'a [String],
        expected_v1_roots: &'a [String],
    },
    ResumeIndexOnly {
        expected_version: u64,
        expected_generation: &'a str,
        expected_v1_roots: &'a [String],
    },
}

impl CleanLink {
    pub fn new(
        client: VesselClient,
        who: Identity,
        signing_key: Option<&str>,
    ) -> Result<Self, String> {
        let trusted_signer = signing_key
            .map(|encoded| {
                let mut key = [0; 32];
                hex::decode_to_slice(encoded, &mut key)
                    .map_err(|_| "舰艇清理公钥须为 64 位十六进制 Ed25519 公钥")?;
                Ok::<_, String>(key)
            })
            .transpose()?;
        let binding = client.device_binding(&who);
        Ok(Self {
            client,
            who,
            binding,
            trusted_signer,
        })
    }

    fn get(&self, route: &str) -> reqwest::RequestBuilder {
        self.client.device(Method::GET, &format!("{CLEAN}{route}"))
    }

    async fn post(&self, route: &str, value: &impl Serialize) -> Result<Value, String> {
        let reply: Value = receive(
            self.client
                .device(Method::POST, &format!("{CLEAN}{route}"))
                .json(value),
        )
        .await?;
        if reply["ok"] != true {
            return Err("舰艇未确认清理操作".into());
        }
        Ok(reply)
    }

    async fn grant(&self) -> Result<Grant, String> {
        let grant: Grant = receive(self.get("grant")).await?;
        if !grant.ok
            || (grant.enabled
                && !grant
                    .generation
                    .as_deref()
                    .is_some_and(|id| hex_value(id, 32)))
        {
            return Err("清理授权格式无效".into());
        }
        Ok(grant)
    }

    fn key_path(&self, cleaner: &Cleaner) -> PathBuf {
        cleaner.dir.join(format!("device-{}.json", self.binding))
    }

    fn index_path(&self, cleaner: &Cleaner) -> PathBuf {
        cleaner.dir.join(format!("index-{}.json", self.binding))
    }

    fn key_seed(&self, cleaner: &Cleaner, create: bool) -> Result<Vec<u8>, String> {
        let path = self.key_path(cleaner);
        let _lock = cleaner.operations.lock();
        let secret = match path.symlink_metadata() {
            Ok(metadata) => {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    if metadata.permissions().mode() & 0o777 != 0o600 {
                        return Err("本机清理签名密钥权限无效".into());
                    }
                }
                if !metadata.is_file() {
                    return Err("本机清理签名密钥不可安全打开".into());
                }
                let secret: Option<String> = read_file(&path, 128)?;
                secret.ok_or("本机清理签名密钥缺失")?
            }
            Err(error) if create && error.kind() == std::io::ErrorKind::NotFound => {
                let secret = random_token::<32>().map_err(|_| "无法生成设备清理签名密钥")?;
                save_file(&path, &secret)?;
                secret
            }
            Err(_) => return Err("本机清理签名密钥文件不可用".into()),
        };
        hex::decode(secret).map_err(|_| "本机清理签名密钥无效".into())
    }

    fn key(&self, cleaner: &Cleaner, create: bool) -> Result<(Ed25519KeyPair, hmac::Key), String> {
        let seed = self.key_seed(cleaner, create)?;
        let key = Ed25519KeyPair::from_seed_unchecked(&seed).map_err(|_| "本机清理签名密钥无效")?;
        let alias_key = derive_alias_key(&seed);
        Ok((key, alias_key))
    }

    pub async fn publish(&self, cleaner: &Cleaner) -> Result<usize, String> {
        self.publish_with(cleaner, PublishMode::Explicit).await
    }

    async fn publish_with(
        &self,
        cleaner: &Cleaner,
        mode: PublishMode<'_>,
    ) -> Result<usize, String> {
        if self.trusted_signer.is_none() {
            return Err("请从机主处核对并设置舰艇清理公钥".into());
        }
        let (policy, revision) = cleaner.policy()?;
        let (signing, aliases) = self.key(cleaner, matches!(mode, PublishMode::Explicit))?;
        let roots: Vec<_> = policy
            .roots
            .iter()
            .map(|root| root_alias(&aliases, root))
            .collect();
        match mode {
            PublishMode::Explicit => {}
            PublishMode::MigrateLegacy {
                expected_v1_roots, ..
            }
            | PublishMode::ResumeIndexOnly {
                expected_v1_roots, ..
            } => {
                if roots != expected_v1_roots {
                    return Ok(0);
                }
            }
        }
        let files = tokio::task::spawn_blocking(move || scan(&policy, &aliases))
            .await
            .map_err(|_| "文件索引未能完成")??;
        cleaner.require_version(revision)?;
        let state = self.grant().await?;
        let generation = match mode {
            PublishMode::Explicit => match (state.generation, state.roots) {
                (Some(id), Some(old)) if state.enabled && old == roots => id,
                _ => {
                    let message = serde_json::to_string(&(
                        &self.who.member,
                        &self.who.device,
                        state.version,
                        &roots,
                    ))
                    .map_err(|_| "清理授权无法编码")?;
                    let message = format!("vessel-clean-grant-v1\n{message}");
                    let result = self
                        .post(
                            "grant",
                            &json!({
                                "roots": roots,
                                "version": state.version,
                                "public_key": hex::encode(signing.public_key()),
                                "signature": hex::encode(signing.sign(message.as_bytes()))
                            }),
                        )
                        .await?;
                    result["generation"]
                        .as_str()
                        .filter(|id| hex_value(id, 32))
                        .ok_or("清理授权代次无效")?
                        .to_owned()
                }
            },
            PublishMode::ResumeIndexOnly {
                expected_version,
                expected_generation,
                ..
            } => {
                if !state.enabled
                    || state.version != expected_version
                    || state.generation.as_deref() != Some(expected_generation)
                    || state.roots.as_deref() != Some(roots.as_slice())
                {
                    return Ok(0);
                }
                expected_generation.to_owned()
            }
            PublishMode::MigrateLegacy {
                expected_version,
                expected_generation,
                expected_legacy_roots,
                ..
            } => {
                if !state.enabled
                    || state.version != expected_version
                    || state.generation.as_deref() != Some(expected_generation)
                    || state.roots.as_deref() != Some(expected_legacy_roots)
                {
                    return Ok(0);
                }
                let message = serde_json::to_string(&(
                    &self.who.member,
                    &self.who.device,
                    state.version,
                    &roots,
                ))
                .map_err(|_| "清理授权无法编码")?;
                let message = format!("vessel-clean-grant-v1\n{message}");
                let result = self
                    .post(
                        "grant",
                        &json!({
                            "roots": roots,
                            "version": state.version,
                            "public_key": hex::encode(signing.public_key()),
                            "signature": hex::encode(signing.sign(message.as_bytes()))
                        }),
                    )
                    .await?;
                result["generation"]
                    .as_str()
                    .filter(|id| hex_value(id, 32))
                    .ok_or("清理授权代次无效")?
                    .to_owned()
            }
        };
        cleaner.require_version(revision)?;
        let rows: Vec<_> = files.values().map(|entry| &entry.row).collect();
        let result = self
            .post("index", &json!({"generation":generation,"rows":rows}))
            .await?;
        if result["rows"].as_u64() != Some(rows.len() as u64) {
            return Err("舰艇文件索引数不匹配".into());
        }
        cleaner.require_version(revision)?;
        let count = files.len();
        save_file(
            &self.index_path(cleaner),
            &Index {
                alias_version: ALIAS_VERSION_V1,
                generation,
                roots,
                files,
            },
        )?;
        Ok(count)
    }

    pub async fn revoke(&self, _cleaner: &Cleaner) -> Result<(), String> {
        if self.grant().await?.enabled {
            self.post("revoke", &json!({})).await?;
        }
        Ok(())
    }

    pub async fn cards(&self, cleaner: &Cleaner) -> Result<Vec<CleanCard>, String> {
        self.fetch_cards(cleaner, true).await
    }

    async fn fetch_cards(
        &self,
        cleaner: &Cleaner,
        allow_migration: bool,
    ) -> Result<Vec<CleanCard>, String> {
        if !cleaner.settings().enabled {
            if self.index_path(cleaner).is_file() {
                self.revoke(cleaner).await?;
            }
            return Ok(vec![]);
        }
        if self.trusted_signer.is_none() {
            return Ok(vec![]);
        }
        let index: Option<Index> = read_file(&self.index_path(cleaner), 8 * 1024 * 1024)?;
        let Some(index) = index else {
            return Ok(vec![]);
        };
        let grant = self.grant().await?;
        if !grant.enabled {
            return Ok(vec![]);
        }
        let seed = self.key_seed(cleaner, false)?;
        let key = Ed25519KeyPair::from_seed_unchecked(&seed).map_err(|_| "本机清理签名密钥无效")?;
        let aliases = derive_alias_key(&seed);
        let settings_roots = cleaner.settings().roots;
        let roots: Vec<_> = settings_roots
            .iter()
            .map(|root| root_alias(&aliases, root))
            .collect();
        let legacy_matches_settings = index.alias_version < ALIAS_VERSION_V1 && {
            let legacy_key = hmac::Key::new(hmac::HMAC_SHA256, &seed);
            let legacy_roots: Vec<_> = settings_roots
                .iter()
                .map(|root| root_alias(&legacy_key, root))
                .collect();
            index.roots == legacy_roots
        };
        if grant.generation.as_deref() != Some(&index.generation)
            || grant.roots.as_deref() != Some(&index.roots)
        {
            // Recover from a partial v0->v1 migration where POST /grant succeeded with v1
            // roots on the server before the local v1 index was persisted. Never re-send
            // POST /grant on this path; only resume /index if the exact v1 grant is still enabled.
            if allow_migration
                && legacy_matches_settings
                && grant.roots.as_deref() == Some(&roots)
                && let Some(generation) = grant.generation.as_deref()
            {
                self.publish_with(
                    cleaner,
                    PublishMode::ResumeIndexOnly {
                        expected_version: grant.version,
                        expected_generation: generation,
                        expected_v1_roots: &roots,
                    },
                )
                .await?;
            }
            return Ok(vec![]);
        }
        if index.roots != roots {
            // Smooth migration from legacy raw-seed HMAC aliases (alias_version == 0):
            // only republish when the server still holds the exact active legacy grant
            // matching the legacy on-disk index AND current local settings.roots, so
            // unpublished offline root edits or concurrent revocations never re-open a grant.
            // Already-quarantined files in `_dup_待删除/` store real local paths and
            // Ed25519 receipts signed by the unchanged device key, so undo/flush remain intact.
            if allow_migration
                && legacy_matches_settings
                && let Some(generation) = grant.generation.as_deref()
            {
                self.publish_with(
                    cleaner,
                    PublishMode::MigrateLegacy {
                        expected_version: grant.version,
                        expected_generation: generation,
                        expected_legacy_roots: &index.roots,
                        expected_v1_roots: &roots,
                    },
                )
                .await?;
            }
            return Ok(vec![]);
        }
        #[derive(Deserialize)]
        struct Replies {
            ok: bool,
            cards: Vec<Card>,
        }
        let reply: Replies = receive(self.get("cards")).await?;
        if !reply.ok || reply.cards.len() > 16 {
            return Err("清理金卡批次无效".into());
        }
        Ok(reply
            .cards
            .into_iter()
            .filter_map(|card| self.verify(card, &index, &key))
            .collect())
    }

    fn verify(&self, card: Card, index: &Index, key: &Ed25519KeyPair) -> Option<CleanCard> {
        if card.card_type != "vessel-clean"
            || card.state != "pending_host_confirm"
            || !hex_value(&card.id, 32)
            || hex::encode(Blake2b512::digest(card.manifest_json.as_bytes())) != card.blake2b
            || serde_json::from_str::<Value>(&card.manifest_json)
                .ok()
                .as_ref()
                != Some(&card.manifest)
        {
            return None;
        }
        let signature = card
            .manifest_signature
            .as_deref()
            .filter(|sig| hex_value(sig, 128))?;
        let signature = hex::decode(signature).ok()?;
        UnparsedPublicKey::new(&ED25519, self.trusted_signer?)
            .verify(
                format!("vessel-clean-manifest-v1\n{}\n", card.blake2b).as_bytes(),
                &signature,
            )
            .ok()?;
        let manifest: Manifest = serde_json::from_str(&card.manifest_json).ok()?;
        let now = time::OffsetDateTime::now_utc().unix_timestamp();
        if manifest.version != 1
            || manifest.id != card.id
            || manifest.member != self.who.member
            || manifest.device != self.who.device
            || manifest.generation != index.generation
            || manifest.action != "trash"
            || manifest.created_at > now + 60
            || manifest.expires_at <= now
            || manifest.expires_at.saturating_sub(manifest.created_at) != 86400
            || !(1..=super::MAX_TARGETS).contains(&manifest.files.len())
        {
            return None;
        }
        let mut targets = Vec::new();
        let mut seen = BTreeSet::new();
        for (i, file) in manifest.files.into_iter().enumerate() {
            let indexed = index.files.get(&file.path)?;
            let name = file.path.strip_prefix(&indexed.root)?.strip_prefix('/')?;
            let expected = format!("{}/{}/{}/{i}/{name}", indexed.root, paths::TRASH, card.id);
            if file.host != self.who.device
                || file.to != expected
                || indexed.row.size != file.size
                || indexed.row.blake2b != file.blake2b
                || !hex_value(&file.blake2b, 128)
                || !seen.insert(indexed.local.clone())
            {
                return None;
            }
            targets.push(Target {
                path: indexed.local.clone(),
                blake2b: file.blake2b,
            });
        }
        let scoped = format!(
            "{}\n{}\n{}\n{}\n{}\n",
            self.who.member, self.who.device, card.id, manifest.generation, card.blake2b
        );
        let sign = |domain, suffix| {
            hex::encode(key.sign(format!("vessel-clean-{domain}-v1\n{scoped}{suffix}").as_bytes()))
        };
        Some(CleanCard {
            offer: Offer {
                id: card.id.clone(),
                targets,
            },
            generation: manifest.generation,
            expires_at: manifest.expires_at,
            claim_signature: sign("claim", ""),
            receipt: ReceiptWire {
                id: card.id,
                blake2b: card.blake2b,
                decision: "applied".into(),
                signature: sign("receipt", "applied\n"),
                decline_signature: Some(sign("receipt", "declined\n")),
            },
        })
    }

    pub fn preview(&self, cleaner: &Cleaner, card: CleanCard) -> Result<Preview, String> {
        cleaner.prepare(&self.binding, card.offer, Some(card.receipt))
    }

    pub async fn execute(&self, cleaner: &Cleaner, ticket: &str) -> Result<Receipt, String> {
        self.execute_confirmed(cleaner, ticket, false).await
    }

    pub async fn execute_confirmed(
        &self,
        cleaner: &Cleaner,
        ticket: &str,
        confirm_guard: bool,
    ) -> Result<Receipt, String> {
        let expected = cleaner
            .state
            .lock()
            .tickets
            .get(ticket)
            .and_then(|ticket| ticket.remote.clone())
            .ok_or("缺少已确认的舰艇清理金卡")?;
        let current = self
            .fetch_cards(cleaner, false)
            .await?
            .into_iter()
            .find(|card| card.offer.id == expected.id && card.receipt.blake2b == expected.blake2b)
            .ok_or("清理金卡已变化、过期或撤回")?;
        tokio::task::block_in_place(|| {
            cleaner.execute_claimed_confirmed(ticket, &self.binding, confirm_guard, || {
                tokio::runtime::Handle::current().block_on(self.claim(&current))
            })
        })
    }

    async fn claim(&self, card: &CleanCard) -> Result<(), ClaimFailure> {
        let check_deadline = |may_have_claimed| {
            if card.expires_at <= time::OffsetDateTime::now_utc().unix_timestamp() {
                Err(ClaimFailure {
                    message: "舰艇清理确认已过期".into(),
                    may_have_claimed,
                })
            } else {
                Ok(())
            }
        };
        check_deadline(false)?;
        let reply: Value = receive_once(
            self.client.device(Method::POST, &format!("{CLEAN}claim"))
                .timeout(std::time::Duration::from_secs(8))
                .json(&json!({
                    "id":card.offer.id, "generation":card.generation,
                    "blake2b":card.receipt.blake2b, "signature":card.claim_signature,
                }))
        ).await.map_err(|error| ClaimFailure {
            may_have_claimed: !matches!(error, ReplyError::Status(status) if status.is_client_error()),
            message: error.message(),
        })?;
        if reply["ok"] != true || reply["id"] != card.offer.id || reply["state"] != "inflight" {
            return Err(ClaimFailure {
                message: "舰艇未确认这张清理卡的执行权".into(),
                may_have_claimed: true,
            });
        }
        check_deadline(true)
    }

    pub async fn flush(&self, cleaner: &Cleaner) -> Result<usize, String> {
        let mut count = 0;
        let mut error = None;
        for (journal_key, record) in cleaner
            .journals()?
            .into_iter()
            .filter(|(_, record)| {
                record.origin == self.binding
                    && !record.delivered
                    && record.remote.as_ref().is_some_and(|receipt| {
                        record.stage == Stage::Moved
                            || (record.stage == Stage::Undone && receipt.after_undo())
                    })
            })
            .take(8)
        {
            let Some(receipt) = record.remote else {
                continue;
            };
            match self.send_receipt(&receipt).await {
                Ok(()) => {
                    let state = if record.stage == Stage::Moved {
                        ResultState::Moved
                    } else {
                        ResultState::Undone
                    };
                    cleaner.mark_delivered(&journal_key, state)?;
                    count += 1;
                }
                Err(issue) => {
                    error = Some(issue);
                }
            }
        }
        error.map_or(Ok(count), Err)
    }

    async fn send_receipt(&self, receipt: &ReceiptWire) -> Result<(), String> {
        let result = match self.post("receipt", &receipt.body()).await {
            Ok(result) => result,
            Err(error) if error.contains("HTTP 409") => {
                let request = self
                    .client
                    .member(Method::GET, &format!("{CLEAN}card"))
                    .map_err(|_| error.clone())?;
                receive(request.query(&[("id", &receipt.id), ("device", &self.who.device)])).await?
            }
            Err(error) => return Err(error),
        };
        if result["id"] != receipt.id || result["state"] != receipt.decision {
            return Err("舰艇清理回执与本机记录不符".into());
        }
        Ok(())
    }
}

fn derive_alias_key(seed: &[u8]) -> hmac::Key {
    let mut ctx = digest::Context::new(&digest::SHA256);
    ctx.update(ALIAS_KEY_DOMAIN);
    ctx.update(seed);
    let derived = ctx.finish();
    hmac::Key::new(hmac::HMAC_SHA256, derived.as_ref())
}

fn alias(key: &hmac::Key, path: &Path) -> String {
    hex::encode(hmac::sign(key, path.as_os_str().as_encoded_bytes()))
}
fn root_alias(key: &hmac::Key, root: &Path) -> String {
    format!("/bridge-clean/{}", alias(key, root))
}
fn hex_value(value: &str, len: usize) -> bool {
    value.len() == len
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn scan(policy: &Settings, key: &hmac::Key) -> Result<BTreeMap<String, Indexed>, String> {
    let mut files = BTreeMap::new();
    let mut pending: Vec<_> = policy.roots.clone();
    let mut visited = 0;
    while let Some(directory) = pending.pop() {
        let OneDirectory { root, entries } = enumerate(&directory, &policy.roots)?;
        for entry in entries {
            visited += 1;
            if visited > MAX_VISITS {
                return Err("清理索引超过 4096 个文件或目录扫描上限，请缩小白名单".into());
            }
            let entry = entry.map_err(|_| "本机清理目录条目不可读")?;
            let local = directory.join(entry.file_name());
            if !paths::safe_absolute(&local) || private_marker(&entry.file_name().to_string_lossy())
            {
                continue;
            }
            let kind = entry.file_type().map_err(|_| "本机清理条目属性不可读")?;
            if kind.is_dir()
                && !policy.roots.contains(&local)
                && paths::open_absolute(&local).is_ok()
            {
                pending.push(local);
            } else if kind.is_file()
                && let Ok((size, mtime, blake2b)) =
                    paths::source(&local).and_then(|entry| entry.fingerprint())
            {
                let root = root_alias(key, root);
                let path = format!("{root}/{}", alias(key, &local));
                let row = IndexRow {
                    path: path.clone(),
                    size,
                    mtime,
                    blake2b,
                };
                files.insert(path, Indexed { row, root, local });
                if files.len() > MAX_ROWS {
                    return Err("清理索引超过 4096 个文件，请缩小白名单".into());
                }
            }
        }
    }
    Ok(files)
}

struct OneDirectory<'a> {
    root: &'a Path,
    entries: cap_std::fs::ReadDir,
}

fn enumerate<'a>(directory: &Path, roots: &'a [PathBuf]) -> Result<OneDirectory<'a>, String> {
    let root = roots
        .iter()
        .filter(|root| directory.starts_with(root))
        .max_by_key(|root| root.components().count())
        .ok_or("清理索引目录离开白名单")?;
    let entries = paths::open_absolute(directory)
        .and_then(|dir| dir.entries())
        .map_err(|_| "本机清理目录不可读")?;
    Ok(OneDirectory { root, entries })
}

#[cfg(test)]
mod tests;
