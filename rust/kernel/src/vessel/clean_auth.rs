//! Consent and signed receipts for desktop cleanup. Paths here are data, never opened.
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::io;
use std::path::Path;

use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{members::registry::valid_id, sign};
use super::{db, paths::sensitive_component};

mod blake2b;
#[cfg(test)]
mod properties;
use self::blake2b::digest as blake2b;

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Error { Denied, Invalid, Missing, Conflict, Unavailable }

impl From<rusqlite::Error> for Error {
    fn from(_: rusqlite::Error) -> Self { Self::Unavailable }
}

pub(crate) fn initialize(path: &Path) -> Result<(), rusqlite::Error> {
    db::open(path)?.execute_batch("
        CREATE TABLE IF NOT EXISTS vessel_clean_devices (
            member TEXT NOT NULL, device TEXT NOT NULL, key TEXT NOT NULL, version INTEGER NOT NULL, grant_doc TEXT,
            index_doc TEXT NOT NULL DEFAULT '[]', PRIMARY KEY(member,device)
        );
        CREATE TABLE IF NOT EXISTS vessel_clean_cards (
            id TEXT PRIMARY KEY, member TEXT NOT NULL, device TEXT NOT NULL, generation TEXT NOT NULL,
            digest TEXT NOT NULL, manifest TEXT NOT NULL, state TEXT NOT NULL, expires INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS vessel_clean_open ON vessel_clean_cards(member,device,state,expires);
    ")
}

#[derive(Clone, Copy)]
pub(crate) struct Device<'a> {
    pub member: &'a str,
    pub id: &'a str,
}

#[derive(Serialize, Deserialize)]
struct Grant {
    generation: String,
    roots: Vec<String>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct IndexedFile {
    path: String,
    size: u64,
    mtime: u64,
    blake2b: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Move {
    path: String,
    #[serde(default)]
    to: Option<String>,
}

const PENDING: &str = "pending_host_confirm";
const INFLIGHT: &str = "inflight";
const REVOKING: &str = "revoking_after_inflight";
const CARD_SECS: i64 = 24 * 60 * 60;

#[cfg(unix)]
const MANIFEST_KEY: &str = "clean-manifest.ed25519";

pub(crate) struct ManifestSigner {
    public: String,
    key: Box<dyn rustls::sign::Signer>,
}

impl ManifestSigner {
    #[cfg(any(unix, test))]
    fn from_seed(seed: &[u8; 32]) -> io::Result<Self> {
        use rustls::{SignatureScheme, crypto::ring::sign::any_eddsa_type, pki_types::PrivatePkcs8KeyDer};
        let bad_key = || io::Error::other("无效的 Ed25519 签名密钥");
        let mut pkcs8 = sign::unhex("302e020100300506032b657004220420").ok_or_else(bad_key)?;
        pkcs8.extend_from_slice(seed);
        let private = PrivatePkcs8KeyDer::from(pkcs8);
        let key = any_eddsa_type(&private).map_err(|_| bad_key())?;
        let der = key.public_key().ok_or_else(bad_key)?;
        let prefix = sign::unhex("302a300506032b6570032100").ok_or_else(bad_key)?;
        let public = der.as_ref().strip_prefix(prefix.as_slice())
            .filter(|raw| raw.len() == 32).ok_or_else(bad_key)?;
        Ok(Self { public: sign::hex(public), key: key.choose_scheme(&[SignatureScheme::ED25519]).ok_or_else(bad_key)? })
    }

    #[cfg(unix)]
    fn read(state: &Path) -> io::Result<Self> {
        use std::io::Read;
        let file = crate::platform::open_readonly_nofollow(&state.join(MANIFEST_KEY))?;
        let meta = file.metadata()?;
        if !meta.is_file() || crate::platform::mode_bits(&meta) & 0o7777 != 0o600 || meta.len() != 32 {
            return Err(io::Error::other("清理签名密钥须是权限 0600 的 32 字节普通文件"));
        }
        let mut bytes = Vec::with_capacity(33);
        file.take(33).read_to_end(&mut bytes)?;
        let seed = bytes.as_slice().try_into().map_err(|_| io::Error::other("清理签名密钥长度无效"))?;
        Self::from_seed(seed)
    }

    #[cfg(unix)]
    pub(crate) fn initialize(state: &Path) -> io::Result<Option<Self>> {
        Self::install(state, false).map(Some)
    }

    #[cfg(unix)]
    pub(super) fn install(state: &Path, replace: bool) -> io::Result<Self> {
        let exists = match Self::read(state) {
            Ok(key) if !replace => {
                std::fs::File::open(state)?.sync_all()?;
                return Ok(key);
            }
            Ok(_) => true,
            Err(e) if e.kind() == io::ErrorKind::NotFound => false,
            Err(e) => return Err(e),
        };
        let replace = exists && replace;
        match crate::platform::publish_private(&state.join(MANIFEST_KEY), &sign::random(32), replace) {
            // A concurrent server start can publish the first key before us.
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists && !replace => {
                std::fs::File::open(state)?.sync_all()?;
            }
            result => result?,
        }
        Self::read(state)
    }

    // The B-tier service runs on Unix, where the key's 0600 mode can be enforced.
    #[cfg(not(unix))]
    pub(crate) fn initialize(_state: &Path) -> io::Result<Option<Self>> { Ok(None) }

    pub(crate) fn public_key(&self) -> &str { &self.public }

    pub(crate) fn read_public_key(state: &Path) -> io::Result<String> {
        #[cfg(unix)]
        { Ok(Self::read(state)?.public) }
        #[cfg(not(unix))]
        {
            let _ = state;
            Err(io::Error::new(io::ErrorKind::Unsupported, "此平台未启用舰艇清理签名"))
        }
    }

    fn sign(&self, manifest: &str, digest: &str) -> Result<String, Error> {
        if !sign::same(&blake2b(manifest.as_bytes()), digest) { return Err(Error::Unavailable); }
        let message = format!("vessel-clean-manifest-v1\n{digest}\n");
        self.key.sign(message.as_bytes()).map(|signature| sign::hex(&signature)).map_err(|_| Error::Unavailable)
    }
}

fn canonical(path: &str) -> Option<String> {
    if path.len() > 4096 || path.chars().any(char::is_control) { return None; }
    let windows = path.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
        && matches!(path.as_bytes().get(1..3), Some(b":/" | b":\\"));
    let normalized = if windows { path.replace('\\', "/") } else { path.to_string() };
    let (volume, rest) = if windows { (&normalized[..2], &normalized[3..]) }
        else { ("", normalized.strip_prefix('/')?) };
    if (!windows && rest.contains('\\')) || rest.split('/').any(|part|
        part.is_empty() || part.len() > 255 || matches!(part, "." | ".." | "_dup_待删除")
        || sensitive_component(part) || (windows && (part.ends_with(['.', ' ']) || part.contains([':', '<', '>', '|', '?', '*', '"'])))
    ) { return None; }
    Some(format!("{}/{rest}", volume.to_ascii_uppercase()))
}

fn within(root: &str, path: &str) -> bool {
    path == root || path.strip_prefix(root).is_some_and(|tail| tail.starts_with('/'))
}

impl IndexedFile {
    fn dir(&self) -> Result<(&str, &str), Error> {
        self.path.rsplit_once('/').filter(|(dir, name)| !dir.is_empty() && !name.is_empty()).ok_or(Error::Unavailable)
    }

    fn view(&self, host: &str) -> Result<Value, Error> {
        let (dir, name) = self.dir()?;
        Ok(json!({"host":host,"dir":dir,"name":name,"path":self.path,"size":self.size,"mtime":self.mtime}))
    }
}

impl Grant {
    fn root(&self, path: &str) -> Option<&str> {
        self.roots.iter().map(String::as_str).filter(|root| within(root, path)).max_by_key(|root| root.len())
    }

    fn file(&self, path: &str) -> Result<String, Error> {
        let path = canonical(path).ok_or(Error::Denied)?;
        self.root(&path).filter(|root| *root != path).ok_or(Error::Denied)?;
        Ok(path)
    }
}

fn hex(s: &str, len: usize) -> bool { s.len() == len && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) }

fn verify_signature(key: &str, message: &[u8], signature: &str) -> bool {
    use rustls::SignatureScheme;
    if !hex(key, 64) || !hex(signature, 128) { return false; }
    let (Some(key), Some(signature)) = (sign::unhex(key), sign::unhex(signature)) else { return false; };
    rustls::crypto::ring::default_provider().signature_verification_algorithms.mapping.iter()
        .any(|(scheme, algorithms)| *scheme == SignatureScheme::ED25519
            && algorithms.iter().any(|algorithm| algorithm.verify_signature(&key, message, &signature).is_ok()))
}

fn encode<T: Serialize>(value: &T) -> Result<String, Error> {
    serde_json::to_string(value).map_err(|_| Error::Unavailable)
}

fn decoded<T: serde::de::DeserializeOwned>(value: &str) -> Result<T, Error> {
    serde_json::from_str(value).map_err(|_| Error::Unavailable)
}

fn active(conn: &Connection, device: Device<'_>) -> Result<(String, Grant, Vec<IndexedFile>), Error> {
    if !valid_id(device.id) { return Err(Error::Denied); }
    let row: Option<(String, String, String)> = conn.query_row(
        "SELECT key, grant_doc, index_doc FROM vessel_clean_devices WHERE member=?1 AND device=?2 AND grant_doc IS NOT NULL",
        params![device.member, device.id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).optional()?;
    let (key, grant, index) = row.ok_or(Error::Denied)?;
    Ok((key, decoded(&grant)?, decoded(&index)?))
}

fn active_generation(conn: &Connection, device: Device<'_>) -> Result<String, Error> {
    let generation = conn.query_row("SELECT json_extract(grant_doc, '$.generation') FROM vessel_clean_devices
        WHERE member=?1 AND device=?2 AND grant_doc IS NOT NULL",
        params![device.member, device.id], |r| r.get(0)).optional()?;
    generation.ok_or(Error::Denied)
}

fn revoke_pending(conn: &Connection, device: Device<'_>) -> Result<(), Error> {
    conn.execute("UPDATE vessel_clean_cards SET state='revoked' WHERE member=?1 AND device=?2 AND state=?3",
        params![device.member, device.id, PENDING])?;
    Ok(())
}

fn has_inflight(conn: &Connection, device: Device<'_>) -> Result<bool, Error> {
    Ok(conn.query_row("SELECT EXISTS (SELECT 1 FROM vessel_clean_cards WHERE member=?1 AND device=?2 AND state=?3)",
        params![device.member, device.id, INFLIGHT], |row| row.get(0))?)
}

pub(crate) fn grant_status(path: &Path, device: Device<'_>) -> Result<Value, Error> {
    let db = db::open(path)?;
    let row: Option<(i64, Option<String>, bool)> = db.query_row(
        "SELECT version,grant_doc,EXISTS (SELECT 1 FROM vessel_clean_cards WHERE member=?1 AND device=?2 AND state=?3)
         FROM vessel_clean_devices WHERE member=?1 AND device=?2",
        params![device.member, device.id, INFLIGHT], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).optional()?;
    let (version, doc, inflight) = row.unwrap_or((0, None, false));
    let grant: Option<Grant> = doc.as_deref().map(decoded).transpose()?;
    let state = if grant.is_some() { "enabled" } else if inflight { REVOKING } else { "revoked" };
    Ok(json!({"ok":true,"version":version,"enabled":grant.is_some(),
        "state":state,"generation":grant.as_ref().map(|v| &v.generation),"roots":grant.as_ref().map(|v| &v.roots)}))
}

pub(crate) fn grant(path: &Path, device: Device<'_>, body: &Value) -> Result<Value, Error> {
    let roots = body["roots"].as_array().filter(|v| (1..=32).contains(&v.len())).ok_or(Error::Invalid)?;
    let roots = roots.iter().map(|v| v.as_str().and_then(canonical).ok_or(Error::Denied)).collect::<Result<Vec<_>, _>>()?;
    if roots.iter().collect::<BTreeSet<_>>().len() != roots.len() { return Err(Error::Invalid); }
    let key = body["public_key"].as_str().ok_or(Error::Invalid)?;
    let signature = body["signature"].as_str().ok_or(Error::Invalid)?;
    let version = body["version"].as_i64().filter(|v| (0..i64::MAX).contains(v)).ok_or(Error::Invalid)?;
    let signed = format!("vessel-clean-grant-v1\n{}", encode(&(device.member, device.id, version, &roots))?);
    if !verify_signature(key, signed.as_bytes(), signature) { return Err(Error::Denied); }
    let mut db = db::open(path)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let existing: Option<(String, i64)> = tx.query_row(
        "SELECT key, version FROM vessel_clean_devices WHERE member=?1 AND device=?2",
        params![device.member, device.id], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
    if existing.as_ref().is_some_and(|(old_key, _)| old_key != key) { return Err(Error::Denied); }
    if version != existing.map_or(0, |(_, v)| v) || has_inflight(&tx, device)? {
        return Err(Error::Conflict);
    }
    let grant = Grant { generation:sign::hex(&sign::random(16)), roots };
    tx.execute("INSERT INTO vessel_clean_devices(member,device,key,version,grant_doc) VALUES (?1,?2,?3,?4,?5)
        ON CONFLICT(member,device) DO UPDATE SET grant_doc=excluded.grant_doc,version=excluded.version,index_doc='[]'",
        params![device.member, device.id, key, version + 1, encode(&grant)?])?;
    revoke_pending(&tx, device)?;
    tx.commit()?;
    Ok(json!({"ok":true,"version":version+1,"generation":grant.generation}))
}

pub(crate) fn revoke(path: &Path, device: Device<'_>) -> Result<Value, Error> {
    let mut db = db::open(path)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let version = tx.query_row("SELECT version FROM vessel_clean_devices WHERE member=?1 AND device=?2 AND grant_doc IS NOT NULL",
        params![device.member, device.id], |r| r.get::<_, i64>(0)).optional()?.ok_or(Error::Denied)?;
    if version < 0 { return Err(Error::Unavailable); }
    // Revocation must still work at MAX, which is already ineligible for a new grant.
    tx.execute("UPDATE vessel_clean_devices SET grant_doc=NULL,index_doc='[]',version=?3
        WHERE member=?1 AND device=?2", params![device.member, device.id, version.saturating_add(1)])?;
    revoke_pending(&tx, device)?;
    let state = if has_inflight(&tx, device)? { REVOKING } else { "revoked" };
    tx.commit()?;
    Ok(json!({"ok":true,"state":state}))
}

pub(crate) fn index(path: &Path, device: Device<'_>, body: &Value) -> Result<Value, Error> {
    let mut db = db::open(path)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let (_, grant, _) = active(&tx, device)?;
    if body["generation"] != grant.generation { return Err(Error::Denied); }
    let mut rows: Vec<IndexedFile> = serde_json::from_value(body["rows"].clone()).map_err(|_| Error::Invalid)?;
    if rows.len() > 4096 { return Err(Error::Invalid); }
    let mut unique = BTreeSet::new();
    for row in &mut rows {
        row.path = grant.file(&row.path)?;
        if !hex(&row.blake2b, 128) || !unique.insert(row.path.clone()) { return Err(Error::Invalid); }
    }
    rows.sort_by(|a, b| a.path.cmp(&b.path));
    tx.execute("UPDATE vessel_clean_devices SET index_doc=?1 WHERE member=?2 AND device=?3",
        params![encode(&rows)?, device.member, device.id])?;
    tx.commit()?;
    Ok(json!({"ok":true,"rows":rows.len()}))
}

pub(crate) fn request(path: &Path, device: Device<'_>, body: &Value, now: i64) -> Result<Value, Error> {
    let expires = now.checked_add(CARD_SECS).ok_or(Error::Invalid)?;
    let mut db = db::open(path)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let (_, grant, index) = active(&tx, device)?;
    let action = body["action"].as_str().filter(|a| matches!(*a, "move" | "trash")).ok_or(Error::Invalid)?;
    let moves: Vec<Move> = serde_json::from_value(body["items"].clone()).map_err(|_| Error::Invalid)?;
    if !(1..=64).contains(&moves.len()) { return Err(Error::Invalid); }
    let mut used = pending_paths(&tx, device, now)?;
    let id = sign::hex(&sign::random(16));
    let mut files = Vec::new();
    for (i, entry) in moves.into_iter().enumerate() {
        let source = grant.file(&entry.path)?;
        let row = index.iter().find(|r| r.path == source).ok_or(Error::Denied)?;
        let target = match (action, entry.to) {
            ("move", Some(target)) => grant.file(&target)?,
            ("trash", None) => {
                let root = grant.root(&source).ok_or(Error::Denied)?;
                let name = source.rsplit('/').next().ok_or(Error::Denied)?;
                format!("{root}/_dup_待删除/{id}/{i}/{name}")
            }
            _ => return Err(Error::Invalid),
        };
        if !used.insert(source.clone()) || !used.insert(target.clone()) || index.iter().any(|r| r.path == target) {
            return Err(Error::Conflict);
        }
        files.push(json!({"host":device.id,"path":source,"to":target,"size":row.size,"blake2b":row.blake2b}));
    }
    let manifest = json!({"version":1,"id":id,"member":device.member,"device":device.id,"generation":grant.generation,
        "action":action,"created_at":now,"expires_at":expires,"files":files});
    let document = encode(&manifest)?;
    let digest = blake2b(document.as_bytes());
    tx.execute("INSERT INTO vessel_clean_cards(id,member,device,generation,digest,manifest,state,expires)
        VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
        params![id, device.member, device.id, grant.generation, digest, document, PENDING, expires])?;
    tx.commit()?;
    Ok(json!({"ok":true,"id":id,"card_type":"vessel-clean","state":PENDING,"blake2b":digest,"manifest":manifest}))
}

fn pending_paths(conn: &Connection, device: Device<'_>, now: i64) -> Result<BTreeSet<String>, Error> {
    let mut q = conn.prepare("SELECT manifest FROM vessel_clean_cards WHERE member=?1 AND device=?2
        AND ((state=?3 AND expires>=?4) OR state=?5) LIMIT 16")?;
    let rows = q.query_map(params![device.member, device.id, PENDING, now, INFLIGHT], |r| r.get::<_, String>(0))?;
    let mut used = BTreeSet::new();
    for (i, doc) in rows.enumerate() {
        if i == 15 { return Err(Error::Conflict); }
        let v: Value = decoded(&doc?)?;
        for row in v["files"].as_array().ok_or(Error::Unavailable)? {
            for column in ["path", "to"] {
                used.insert(row[column].as_str().ok_or(Error::Unavailable)?.to_string());
            }
        }
    }
    Ok(used)
}

pub(crate) fn cards(path: &Path, device: Device<'_>, now: i64, signer: &ManifestSigner) -> Result<Value, Error> {
    let db = db::open(path)?;
    let generation = active_generation(&db, device)?;
    let mut query = db.prepare("SELECT manifest,digest FROM vessel_clean_cards
        WHERE member=?1 AND device=?2 AND generation=?3 AND state=?4 AND expires>=?5 ORDER BY rowid LIMIT 16")?;
    let rows = query.query_map(params![device.member, device.id, generation, PENDING, now],
        |r| Ok((r.get::<_, String>(0)?,r.get::<_, String>(1)?)))?;
    let mut cards = Vec::new();
    for row in rows {
        let (manifest, digest) = row?;
        let value: Value = decoded(&manifest)?;
        let signature = signer.sign(&manifest, &digest)?;
        cards.push(json!({"id":value["id"],"card_type":"vessel-clean","state":PENDING,"blake2b":digest,"manifest":value,
            "manifest_json":manifest,"manifest_signature":signature}));
    }
    if active_generation(&db, device)? != generation { return Err(Error::Denied); }
    Ok(json!({"ok":true,"cards":cards}))
}

struct SignedCard<'a> {
    id: &'a str,
    generation: String,
    state: String,
    expires: i64,
    manifest: String,
    grant_doc: Option<String>,
}

impl SignedCard<'_> {
    fn active(&self) -> Result<bool, Error> {
        let grant: Option<Grant> = self.grant_doc.as_deref().map(decoded).transpose()?;
        Ok(grant.is_some_and(|g| g.generation == self.generation))
    }
}

fn signed_card<'a>(
    conn: &Connection, device: Device<'_>, body: &'a Value, purpose: &str, suffix: &str,
) -> Result<SignedCard<'a>, Error> {
    let id = body["id"].as_str().filter(|id| hex(id, 32)).ok_or(Error::Invalid)?;
    let sent = body["blake2b"].as_str().filter(|h| hex(h, 128)).ok_or(Error::Invalid)?;
    let sig = body["signature"].as_str().ok_or(Error::Invalid)?;
    let (card, digest, key): (SignedCard<'a>, String, String) = conn.query_row(
        "SELECT c.generation,c.state,c.expires,c.manifest,d.grant_doc,c.digest,d.key FROM vessel_clean_cards c
         JOIN vessel_clean_devices d ON d.member=c.member AND d.device=c.device
         WHERE c.id=?1 AND c.member=?2 AND c.device=?3",
        params![id, device.member, device.id], |r| {
            Ok((SignedCard { id, generation:r.get(0)?, state:r.get(1)?, expires:r.get(2)?,
                manifest:r.get(3)?, grant_doc:r.get(4)? }, r.get(5)?, r.get(6)?))
        }).optional()?.ok_or(Error::Denied)?;
    if body.get("generation").is_some_and(|g| g.as_str() != Some(card.generation.as_str())) { return Err(Error::Denied); }
    let message = format!("vessel-clean-{purpose}-v1\n{}\n{}\n{id}\n{}\n{digest}\n{suffix}",
        device.member, device.id, card.generation);
    if !sign::same(sent, &digest) || !verify_signature(&key, message.as_bytes(), sig) { return Err(Error::Denied); }
    Ok(card)
}

pub(crate) fn claim(path: &Path, device: Device<'_>, body: &Value, now: i64) -> Result<Value, Error> {
    let mut db = db::open(path)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let card = signed_card(&tx, device, body, "claim", "")?;
    if !card.active()? { return Err(Error::Denied); }
    if card.state != PENDING || card.expires < now { return Err(Error::Conflict); }
    tx.execute("UPDATE vessel_clean_cards SET state=?1 WHERE id=?2", params![INFLIGHT, card.id])?;
    tx.commit()?;
    Ok(json!({"ok":true,"id":card.id,"state":INFLIGHT}))
}

pub(crate) fn receipt(path: &Path, device: Device<'_>, body: &Value, now: i64) -> Result<Value, Error> {
    let decision = body["decision"].as_str().filter(|d| matches!(*d, "applied" | "declined")).ok_or(Error::Invalid)?;
    let mut db = db::open(path)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let card = signed_card(&tx, device, body, "receipt", &format!("{decision}\n"))?;
    let result = json!({"ok":true,"id":card.id,"state":decision});
    if card.state == decision { return Ok(result); }
    if card.state == "revoked" { return Err(Error::Denied); }
    let enabled = card.active()?;
    let decline_pending = enabled && card.state == PENDING && card.expires >= now && decision == "declined";
    if card.state != INFLIGHT && !decline_pending { return Err(Error::Conflict); }
    if decision == "applied" && enabled {
        let (_, _, mut index) = active(&tx, device)?;
        let manifest: Value = decoded(&card.manifest)?;
        let moved: HashSet<_> = manifest["files"].as_array().ok_or(Error::Unavailable)?
            .iter().filter_map(|v| Some((v["path"].as_str()?, v["blake2b"].as_str()?, v["size"].as_u64()?))).collect();
        index.retain(|f| !moved.contains(&(f.path.as_str(), f.blake2b.as_str(), f.size)));
        tx.execute("UPDATE vessel_clean_devices SET index_doc=?1 WHERE member=?2 AND device=?3",
            params![encode(&index)?, device.member, device.id])?;
    }
    tx.execute("UPDATE vessel_clean_cards SET state=?1 WHERE id=?2", params![decision, card.id])?;
    tx.commit()?;
    Ok(result)
}

pub(crate) fn status(path: &Path, device: Device<'_>, id: &str, now: i64) -> Result<Value, Error> {
    if !hex(id, 32) { return Err(Error::Invalid); }
    let db = db::open(path)?;
    let row: Option<(String, i64)> = db.query_row("SELECT state,expires FROM vessel_clean_cards WHERE id=?1 AND member=?2 AND device=?3",
        params![id,device.member,device.id], |r| Ok((r.get(0)?,r.get(1)?))).optional()?;
    let (state, expires) = row.ok_or(Error::Denied)?;
    let state = if state == PENDING && expires < now { "expired" } else { &state };
    Ok(json!({"ok":true,"id":id,"state":state}))
}

pub(crate) fn browse(
    path: &Path, device: Device<'_>, view: &str, arg: impl Fn(&str) -> String, now: u64,
) -> Result<Value, Error> {
    let db = db::open(path)?;
    let (_, grant, rows) = active(&db, device)?;
    let result = browse_index(device.id, &grant, rows, view, arg, now)?;
    if active_generation(&db, device)? != grant.generation { return Err(Error::Denied); }
    Ok(result)
}

fn browse_index(
    host: &str, grant: &Grant, mut rows: Vec<IndexedFile>, view: &str, arg: impl Fn(&str) -> String, now: u64,
) -> Result<Value, Error> {
    let file_view = |r: &IndexedFile| r.view(host);
    match view {
        "files" | "search" => {
            let text = arg("q").to_lowercase();
            let ext = arg("ext").trim_start_matches('.').to_ascii_lowercase();
            let minimum = arg("min_mb").parse::<u64>().unwrap_or(0).saturating_mul(1 << 20);
            let since = now.saturating_sub(arg("days").parse::<u64>().unwrap_or(u64::MAX).saturating_mul(86_400));
            let cap = arg("limit").parse::<usize>().unwrap_or(300).clamp(1, 300);
            rows.retain(|row| row.size >= minimum && row.mtime >= since
                && (ext.is_empty() || row.path.rsplit_once('.').is_some_and(|(_, s)| s.eq_ignore_ascii_case(&ext)))
                && text.split_whitespace().all(|word| row.path.to_lowercase().contains(word)));
            match arg("sort").as_str() {
                "size" => rows.sort_by_key(|r| std::cmp::Reverse(r.size)),
                "mtime" | "time" => rows.sort_by_key(|r| std::cmp::Reverse(r.mtime)),
                _ => {}
            }
            let total = rows.len();
            let views = rows.iter().take(cap).map(file_view).collect::<Result<Vec<_>, _>>()?;
            Ok(json!({"ok":true,"rows":views,"total":total,"exact":true,"more":total>cap,
                "cap":(total>cap).then_some(cap),"partial":false,"specials":[],"scans":{}}))
        }
        "copies" => {
            let size = arg("size").parse::<u64>().map_err(|_| Error::Invalid)?;
            let name = arg("name");
            let mut same = Vec::new();
            let mut renamed = Vec::new();
            for row in rows.iter().filter(|r| r.size == size) {
                let target = if row.dir()?.1 == name { &mut same } else { &mut renamed };
                if target.len() < 300 { target.push(file_view(row)?); }
            }
            Ok(json!({"ok":true,"same":same,"renamed":renamed}))
        }
        "space" => {
            let root = canonical(&arg("path")).filter(|p| grant.root(p).is_some()).ok_or(Error::Denied)?;
            rows.retain(|r| within(&root, &r.path));
            let mut children = BTreeMap::<&str,(u64,u64)>::new();
            let mut size = 0_u64;
            for r in &rows {
                size = size.saturating_add(r.size);
                if let Some(child) = r.path.strip_prefix(&root).and_then(|p| p.strip_prefix('/')).and_then(|p| p.split('/').next()) {
                    let (bytes, count) = children.entry(child).or_default();
                    *bytes = bytes.saturating_add(r.size);
                    *count += 1;
                }
            }
            let children = children.into_iter().take(300).map(|(name,(size,n))|
                json!({"host":host,"name":name,"path":format!("{root}/{name}"),"size":size,"bytes":size,"files":n})).collect::<Vec<_>>();
            Ok(json!({"ok":true,"host":host,"path":root,"self":{"host":host,"path":root,"size":size,"bytes":size,"files":rows.len()},
                "children":children,"specials":[],"big":largest(&rows, host)?}))
        }
        "space/summary" => {
            let roots: Vec<_> = grant.roots.iter().map(|root| json!({"host":host,"path":root})).collect();
            Ok(json!({"ok":true,"cats":[],"top":{},"roots":roots,"scans":{},"big":largest(&rows, host)?}))
        }
        "dups" | "dups/pair" => {
            let mut seen = BTreeMap::<(&str,u64),&IndexedFile>::new();
            let mut picks = Vec::new();
            for row in &rows {
                let keep = *seen.entry((&row.blake2b,row.size)).or_insert(row);
                if keep.path == row.path { continue; }
                let pair = duplicate_row(host, row, keep)?;
                if view == "dups/pair" && pair["id"] == arg("id") {
                    return Ok(json!({"ok":true,"pair":pair,"rows":[{"host":host,"path":row.path,"keep_host":host,
                        "keep_path":keep.path,"size":row.size,"blake2b":row.blake2b}]}));
                }
                picks.push(pair);
            }
            if view == "dups/pair" { return Err(Error::Missing); }
            let n = picks.len();
            let bytes = picks.iter().filter_map(|r| r["bytes"].as_u64()).fold(0, u64::saturating_add);
            picks.truncate(600);
            Ok(json!({"ok":true,"pairs":picks,"n_pairs":n,"by_drive":{},"groups":[],"cross":[],"total":bytes,"generated":null}))
        }
        _ => Err(Error::Missing),
    }
}

fn largest(rows: &[IndexedFile], host: &str) -> Result<Vec<Value>, Error> {
    let mut sorted: Vec<_> = rows.iter().collect();
    sorted.sort_by_key(|r| std::cmp::Reverse(r.size));
    sorted.into_iter().take(32).map(|r| r.view(host)).collect()
}

fn duplicate_row(host: &str, row: &IndexedFile, keep: &IndexedFile) -> Result<Value, Error> {
    use sha2::{Digest, Sha256};
    let id = sign::hex(&Sha256::digest(format!("{}\0{}\0{}", row.path, keep.path, row.blake2b))[..16]);
    let drive = row.path.get(..2).filter(|s| s.ends_with(':')).map_or(host.to_string(), |s| format!("{host}:{s}"));
    let keep_drive = keep.path.get(..2).filter(|s| s.ends_with(':')).map_or(host.to_string(), |s| format!("{host}:{s}"));
    Ok(json!({"id":id,"host":host,"dir":row.dir()?.0,"path":row.path,"keep_host":host,"keep_dir":keep.dir()?.0,
        "keep_path":keep.path,"drive":drive,"keep_drive":keep_drive,"kind":"exact","bytes":row.size,"files":1,"n_roots":1}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn corrupted_cleanup_index_and_boundary_versions() {
        let path = crate::platform::preferred_tmp_dir().join(format!("clean-boundaries-{}", sign::hex(&sign::random(8))));
        fs::create_dir(&path).unwrap();
        struct Fixture(std::path::PathBuf);
        impl Drop for Fixture { fn drop(&mut self) { let _ = fs::remove_dir_all(&self.0); } }
        let _fixture = Fixture(path.clone());
        let db = path.join("vessel.db");
        initialize(&db).unwrap();
        let device = Device { member: "alice", id: "desk" };
        let conn = Connection::open(&db).unwrap();
        conn.execute("INSERT INTO vessel_clean_devices VALUES ('alice','desk','fixture',?1,?2,'[]')",
            params![i64::MAX, json!({"generation":"fixture", "roots":["/fixture/media"]}).to_string()]).unwrap();
        let browse_files = || browse(&db, device, "files", |_| String::new(), 0);
        for index in ["[".into(), json!([{"path":"not-an-absolute-path", "size":1,"mtime":0,"blake2b":"0".repeat(128)}]).to_string()] {
            conn.execute("UPDATE vessel_clean_devices SET index_doc=?1", [&index]).unwrap();
            assert_eq!(browse_files(), Err(Error::Unavailable));
        }
        conn.execute("UPDATE vessel_clean_devices SET index_doc=CAST(X'80' AS TEXT)", []).unwrap();
        assert_eq!(browse_files(), Err(Error::Unavailable));
        conn.execute("UPDATE vessel_clean_devices SET index_doc=?1",
            [json!([{"path":"/fixture/media/one", "size":1,"mtime":0,"blake2b":"0".repeat(128)}]).to_string()]).unwrap();
        let plan = json!({"action":"trash", "items":[{"path":"/fixture/media/one"}]});
        assert_eq!(request(&db, device, &plan, i64::MAX), Err(Error::Invalid));
        assert_eq!(browse_files().unwrap()["total"], 1);
        assert_eq!(revoke(&db, device).unwrap()["state"], "revoked");
        let status = grant_status(&db, device).unwrap();
        assert_eq!(status["version"], i64::MAX);
        assert_eq!(status["enabled"], false);
    }

    #[test]
    fn browse_rejects_a_grant_revoked_during_projection() {
        let path = crate::platform::preferred_tmp_dir().join(format!("clean-grant-race-{}", sign::hex(&sign::random(8))));
        fs::create_dir(&path).unwrap();
        struct Fixture(std::path::PathBuf);
        impl Drop for Fixture { fn drop(&mut self) { let _ = fs::remove_dir_all(&self.0); } }
        let _fixture = Fixture(path.clone());
        let db = path.join("vessel.db");
        initialize(&db).unwrap();
        let device = Device { member: "alice", id: "desk" };
        Connection::open(&db).unwrap().execute(
            "INSERT INTO vessel_clean_devices(member,device,key,version,grant_doc) VALUES ('alice','desk','fixture',1,?1)",
            [json!({"generation":"fixture", "roots":["/fixture/media"]}).to_string()],
        ).unwrap();
        let result = browse(&db, device, "files", |arg| {
            if arg == "q" {
                assert_eq!(revoke(&db, device).unwrap()["state"], "revoked");
            }
            String::new()
        }, 0);
        assert_eq!(result, Err(Error::Denied));
    }

    #[cfg(unix)]
    #[test]
    fn manifest_key_is_atomic_private_and_never_follows_symlinks() {
        let base = crate::platform::preferred_tmp_dir();
        let root = base.join(format!("bridge-manifest-test-{}", sign::hex(&sign::random(8))));
        crate::platform::create_dir_0700(&root, false).unwrap();
        struct Fixture(std::path::PathBuf);
        impl Drop for Fixture { fn drop(&mut self) { let _ = fs::remove_dir_all(&self.0); } }
        let _fixture = Fixture(root.clone());
        let path = root.join(MANIFEST_KEY);
        assert_eq!(ManifestSigner::read_public_key(&root).unwrap_err().kind(), io::ErrorKind::NotFound);
        assert!(!path.exists());
        let publics: Vec<_> = std::thread::scope(|scope| {
            let workers: Vec<_> = (0..4).map(|_| scope.spawn(|| ManifestSigner::initialize(&root).unwrap().unwrap().public)).collect();
            workers.into_iter().map(|w| w.join().unwrap()).collect()
        });
        assert!(publics.iter().all(|key| key == &publics[0] && hex(key, 64)));
        assert_eq!(ManifestSigner::read_public_key(&root).unwrap(), publics[0]);
        assert_eq!(fs::read_dir(&root).unwrap().count(), 1);
        assert_eq!(path.metadata().unwrap().len(), 32);
        assert_eq!(crate::platform::mode_bits(&path.metadata().unwrap()) & 0o7777, 0o600);
        crate::platform::set_mode(&path, 0o640).unwrap();
        assert!(ManifestSigner::initialize(&root).is_err());
        crate::platform::set_mode(&path, 0o600).unwrap();
        let other = root.join("original");
        fs::rename(&path, &other).unwrap();
        std::os::unix::fs::symlink(&other, &path).unwrap();
        assert!(ManifestSigner::read_public_key(&root).is_err());
        assert!(ManifestSigner::initialize(&root).is_err());
        assert!(path.is_symlink());
    }

    #[test]
    fn canonical_paths_and_blake2b_vector() {
        for denied in ["/", "../outside", "/a/../b", "//a", "/a//b", "~/.ssh", "/home/u/.ssh/work",
            "/home/u/.aws/work", "/home/u/.gemini", "/srv/git-priv/repo", "C:\\Users\\u\\.AWS\\work",
            "C:\\Users\\u\\.aws. \\work", "/project/■■private", "D:\\allowed\\x:stream", "\\\\unc\\share", "D:/"] {
            assert_eq!(canonical(denied), None, "{denied}");
        }
        assert_eq!(canonical("d:\\Study\\Project\\one"), Some("D:/Study/Project/one".into()));
        assert!(!within("/home/u/work", "/home/u/work-other/a"));
        assert_eq!(blake2b(b""), concat!(
            "786a02f742015903c6c6fd852552d272912f4740e15847618a86e217f71f5419d25e",
            "1031afee585313896444934eb04b903a685b1448b755d56f701afe9be2ce"));
    }

    #[test]
    fn default_deny_revocation_and_signed_card_lifecycle() {
        let base = crate::platform::preferred_tmp_dir();
        let temp = base.join(format!("bridge-vessel-clean-{}", crate::sign::hex(&crate::sign::random(8))));
        crate::platform::create_dir_0700(&temp, false).unwrap();
        struct Guard(std::path::PathBuf);
        impl Drop for Guard { fn drop(&mut self) { let _ = fs::remove_dir_all(&self.0); } }
        let _guard = Guard(temp.clone());
        let db = temp.join("vessel.db");
        initialize(&db).unwrap();
        let device = Device { member:"alice", id:"desk-a" };
        let other = Device { member:"alice", id:"desk-b" };
        let root = temp.join("desk-data");
        fs::create_dir(&root).unwrap();
        let source = root.join("a.txt");
        fs::write(&source, b"fixture").unwrap();
        let file_hash = blake2b(b"fixture");
        let path = source.to_str().unwrap();
        let signed_root = canonical(root.to_str().unwrap()).unwrap();
        let roots = vec![signed_root.as_str()];
        let plan = json!({"action":"trash","items":[{"path":path}]});
        assert_eq!(request(&db, device, &plan, 100), Err(Error::Denied));
        assert_eq!(grant_status(&db, device).unwrap()["enabled"], false);
        let ManifestSigner { public: key, key: signer } = ManifestSigner::from_seed(&[1; 32]).unwrap();
        let grant_body = |version: u64, roots: &[&str]| {
            let msg = format!("vessel-clean-grant-v1\n{}", encode(&(device.member,device.id,version,roots)).unwrap());
            json!({"public_key":key,"version":version,"roots":roots,"signature":crate::sign::hex(&signer.sign(msg.as_bytes()).unwrap())})
        };
        assert_eq!(grant(&db, device, &grant_body(0, &["/root/.ssh"])), Err(Error::Denied));
        let generation = grant(&db, device, &grant_body(0, &roots)).unwrap()["generation"].as_str().unwrap().to_string();
        assert_eq!(request(&db, other, &plan, 100), Err(Error::Denied));
        assert_eq!(index(&db, device, &json!({"generation":generation,"rows":[{"path":"/ungranted/a","size":7,"mtime":89,"blake2b":file_hash}]})), Err(Error::Denied));
        index(&db, device, &json!({"generation":generation,"rows":[
            {"path":path,"size":7,"mtime":90,"blake2b":file_hash},
            {"path":root.join("b.txt"),"size":7,"mtime":90,"blake2b":file_hash}
        ]})).unwrap();
        let get = |v| browse(&db, device, v, |_| String::new(), 100);
        assert_eq!(get("files").unwrap()["total"], 2);
        assert_eq!(get("dups").unwrap()["n_pairs"], 1);
        assert_eq!(request(&db, device, &json!({"action":"move","items":[{"path":path,"to":"/outside/a"}]}), 100), Err(Error::Denied));
        let card = request(&db, device, &plan, 100).unwrap();
        let cid = card["id"].as_str().unwrap();
        let digest = card["blake2b"].as_str().unwrap();
        assert_eq!(card["state"], PENDING);
        assert_eq!(request(&db, device, &plan, 100), Err(Error::Conflict));
        assert_eq!(card["manifest"]["files"][0]["blake2b"], file_hash);
        assert_eq!(status(&db, device, cid, 100).unwrap()["state"], PENDING);
        let manifest_key = ManifestSigner::from_seed(&[2; 32]).unwrap();
        let pending = cards(&db, device, 100, &manifest_key).unwrap();
        assert_eq!(pending["cards"].as_array().unwrap().len(), 1);
        assert_eq!(blake2b(pending["cards"][0]["manifest_json"].as_str().unwrap().as_bytes()), digest);
        let signed_bytes = format!("vessel-clean-manifest-v1\n{digest}\n");
        let signature = pending["cards"][0]["manifest_signature"].as_str().unwrap();
        assert!(verify_signature(manifest_key.public_key(), signed_bytes.as_bytes(), signature));
        assert!(!verify_signature(&key, signed_bytes.as_bytes(), signature));
        assert_eq!(manifest_key.sign("tampered", digest), Err(Error::Unavailable));
        let signed = |card: &Value, purpose: &str, decision: Option<&str>| {
            let id = card["id"].as_str().unwrap();
            let hash = card["blake2b"].as_str().unwrap();
            let generation = card["manifest"]["generation"].as_str().unwrap();
            let tail = decision.map_or(String::new(), |value| format!("{value}\n"));
            let message = format!("vessel-clean-{purpose}-v1\nalice\ndesk-a\n{id}\n{generation}\n{hash}\n{tail}");
            let mut input = json!({"id":id,"blake2b":hash,"generation":generation,
                "signature":crate::sign::hex(&signer.sign(message.as_bytes()).unwrap())});
            if let Some(decision) = decision { input["decision"] = json!(decision); }
            input
        };
        let confirmation = signed(&card, "receipt", Some("applied"));
        let mut wrong = confirmation.clone();
        wrong["decision"] = json!("declined");
        assert_eq!(receipt(&db, device, &wrong, 101), Err(Error::Denied));
        assert_eq!(receipt(&db, device, &confirmation, 100 + CARD_SECS + 1), Err(Error::Conflict));
        assert_eq!(status(&db, device, cid, 100+CARD_SECS+1).unwrap()["state"], "expired");
        assert_eq!(receipt(&db, device, &confirmation, 101), Err(Error::Conflict));
        let permit = signed(&card, "claim", None);
        assert_eq!(claim(&db, other, &permit, 101), Err(Error::Denied));
        assert_eq!(claim(&db, device, &permit, 101).unwrap()["state"], INFLIGHT);
        assert_eq!(claim(&db, device, &permit, 101), Err(Error::Conflict));
        let applied = receipt(&db, device, &confirmation, 101).unwrap();
        assert_eq!(applied["state"], "applied");
        assert_eq!(status(&db, device, cid, 101).unwrap()["state"], "applied");
        assert_eq!(get("files").unwrap()["total"], 1);
        let third = root.join("c.txt");
        index(&db, device, &json!({"generation":generation,"rows":[
            {"path":path,"size":7,"mtime":90,"blake2b":file_hash},
            {"path":root.join("b.txt"),"size":7,"mtime":90,"blake2b":file_hash},
            {"path":third,"size":7,"mtime":90,"blake2b":file_hash}
        ]})).unwrap();
        assert_eq!(receipt(&db, device, &confirmation, 100 + CARD_SECS + 1).unwrap(), applied);
        assert_eq!(get("files").unwrap()["total"], 3);
        assert_eq!(receipt(&db, device, &signed(&card, "receipt", Some("declined")), 102), Err(Error::Conflict));
        let mut wrong_generation = confirmation.clone();
        wrong_generation["generation"] = json!("stale");
        assert_eq!(receipt(&db, device, &wrong_generation, 102), Err(Error::Denied));
        assert_eq!(fs::read(&source).unwrap(), b"fixture");

        let next = |path: &Path| request(&db, device, &json!({"action":"trash","items":[{"path":path}]}), 102).unwrap();
        let replaced = next(&third);
        claim(&db, device, &signed(&replaced, "claim", None), 102).unwrap();
        let replacement_hash = blake2b(b"differs");
        index(&db, device, &json!({"generation":generation,"rows":[
            {"path":path,"size":7,"mtime":90,"blake2b":file_hash},
            {"path":root.join("b.txt"),"size":7,"mtime":90,"blake2b":file_hash},
            {"path":third,"size":7,"mtime":91,"blake2b":replacement_hash}
        ]})).unwrap();
        receipt(&db, device, &signed(&replaced, "receipt", Some("applied")), 102).unwrap();
        assert_eq!(get("files").unwrap()["total"], 3);
        let first = next(&source);
        let second = next(&root.join("b.txt"));
        let pending = next(&third);
        for card in [&first, &second] {
            assert_eq!(claim(&db, device, &signed(card, "claim", None), 102).unwrap()["state"], INFLIGHT);
        }
        assert_eq!(revoke(&db, device).unwrap()["state"], REVOKING);
        assert_eq!(grant_status(&db, device).unwrap()["state"], REVOKING);
        assert_eq!(claim(&db, device, &signed(&pending, "claim", None), 103), Err(Error::Denied));
        assert_eq!(receipt(&db, device, &signed(&pending, "receipt", Some("applied")), 103), Err(Error::Denied));
        assert_eq!(request(&db, device, &plan, 102), Err(Error::Denied));
        assert_eq!(get("files"), Err(Error::Denied));
        assert_eq!(grant(&db, device, &grant_body(2, &roots)), Err(Error::Conflict));
        let late = 102 + CARD_SECS + 1;
        assert_eq!(receipt(&db, device, &signed(&first, "receipt", Some("applied")), late).unwrap()["state"], "applied");
        assert_eq!(grant_status(&db, device).unwrap()["state"], REVOKING);
        let declined = signed(&second, "receipt", Some("declined"));
        let finished = receipt(&db, device, &declined, late).unwrap();
        assert_eq!(finished["state"], "declined");
        assert_eq!(grant_status(&db, device).unwrap()["state"], "revoked");
        assert_eq!(receipt(&db, device, &declined, late + 1).unwrap(), finished);
        let mut forged = declined;
        forged["signature"] = json!("0".repeat(128));
        assert_eq!(receipt(&db, device, &forged, late + 1), Err(Error::Denied));
        assert_eq!(grant_status(&db, device).unwrap()["version"], 2);

        let renewed = grant(&db, device, &grant_body(2, &roots)).unwrap();
        index(&db, device, &json!({"generation":renewed["generation"],
            "rows":[{"path":path,"size":7,"mtime":90,"blake2b":file_hash}]})).unwrap();
        let racing = next(&source);
        let body = signed(&racing, "claim", None);
        let barrier = std::sync::Barrier::new(2);
        let (claimed, revoked) = std::thread::scope(|scope| {
            let start = scope.spawn(|| { barrier.wait(); claim(&db, device, &body, 103) });
            let stop = scope.spawn(|| { barrier.wait(); revoke(&db, device) });
            (start.join().unwrap(), stop.join().unwrap().unwrap())
        });
        let applied = signed(&racing, "receipt", Some("applied"));
        match claimed {
            Ok(card) => {
                assert_eq!(card["state"], INFLIGHT);
                assert_eq!(revoked["state"], REVOKING);
                assert_eq!(receipt(&db, device, &applied, 104).unwrap()["state"], "applied");
            }
            Err(Error::Denied) => {
                assert_eq!(revoked["state"], "revoked");
                assert_eq!(receipt(&db, device, &applied, 104), Err(Error::Denied));
            }
            Err(unexpected) => panic!("unexpected claim result {unexpected:?}"),
        }
        assert_eq!(grant_status(&db, device).unwrap()["state"], "revoked");
    }
}
