use super::*;
use crate::vessel::property_rng::Random;
use std::{fs, path::PathBuf};

const BASE: &str = "/fixture/projects/媒体";
const FILES: usize = 6;

fn path(file: usize) -> String { format!("{BASE}/file-{file}.txt") }
fn hash(revision: u8) -> String { format!("{revision:0128x}") }

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum State { Pending, Inflight, Applied, Declined, Revoked }

struct Card {
    doc: Value,
    file: usize,
    revision: u8,
    expires: i64,
    state: State,
}

impl Card {
    fn id(&self) -> &str { self.doc["id"].as_str().unwrap() }
    fn signed(&self, signer: &ManifestSigner, action: &str, decision: Option<&str>) -> Value {
        let id = self.id();
        let generation = self.doc["manifest"]["generation"].as_str().unwrap();
        let digest = self.doc["blake2b"].as_str().unwrap();
        let suffix = decision.map_or(String::new(), |d| format!("{d}\n"));
        let message = format!("vessel-clean-{action}-v1\nalice\ndesk-a\n{id}\n{generation}\n{digest}\n{suffix}");
        let mut value = json!({"id":id,"generation":generation,"blake2b":digest,
            "signature":sign::hex(&signer.key.sign(message.as_bytes()).unwrap())});
        if let Some(decision) = decision { value["decision"] = json!(decision); }
        value
    }
    fn visible_state(&self, now: i64) -> &str {
        match self.state {
            State::Pending if self.expires < now => "expired",
            State::Pending => PENDING,
            State::Inflight => INFLIGHT,
            State::Applied => "applied",
            State::Declined => "declined",
            State::Revoked => "revoked",
        }
    }
}

#[test]
fn cleanup_state_machine_seeded_10000() {
    const SEED: u64 = 0x6c65616e_76342d32;
    let mut rng = Random(SEED);
    let directory = crate::platform::preferred_tmp_dir().join(format!("clean-model-{}", sign::hex(&sign::random(8))));
    fs::create_dir(&directory).unwrap();
    struct Fixture(PathBuf);
    impl Drop for Fixture { fn drop(&mut self) { let _ = fs::remove_dir_all(&self.0); } }
    let _fixture = Fixture(directory.clone());
    let nonce = sign::hex(&sign::random(8));
    let mut database = PathBuf::from(format!("file:clean-{nonce}?mode=memory&cache=shared"));
    let mut keeper = Some(Connection::open(&database).unwrap());
    initialize(&database).unwrap();
    let device = Device { member: "alice", id: "desk-a" };
    let other = Device { member: "alice", id: "desk-b" };
    let signer = ManifestSigner::from_seed(&[17; 32]).unwrap();
    let bridge = ManifestSigner::from_seed(&[18; 32]).unwrap();
    let grant_body = |device: Device<'_>, version: i64| {
        let signed = format!("vessel-clean-grant-v1\n{}", encode(&(device.member, device.id, version, [BASE])).unwrap());
        json!({"public_key":signer.public_key(),"version":version,"roots":[BASE],
            "signature":sign::hex(&signer.key.sign(signed.as_bytes()).unwrap())})
    };
    grant(&database, other, &grant_body(other, 0)).unwrap();
    let mut now = 1_000;
    let mut version = 0;
    let mut generation: Option<String> = None;
    let mut indexed = [None; FILES];
    let mut model: Vec<Card> = Vec::new();
    let mut exercised = BTreeMap::new();
    for step in 0..10_000 {
        if step == 9_936 {
            // Continue the same model against a real file after all memory connections close.
            let checkpoint = directory.join("vessel.db");
            let memory = keeper.take().unwrap();
            memory.execute("VACUUM INTO ?1", [checkpoint.to_str().unwrap()]).unwrap();
            drop(memory);
            database = checkpoint;
            initialize(&database).unwrap();
            *exercised.entry("persisted_restart").or_insert(0) += 1;
        }
        let file = rng.below(FILES);
        let action = rng.below(12);
        let label = format!("seed={SEED:x} step={step} action={action}");
        let inflight = model.iter().any(|c| c.state == State::Inflight);
        let card = if model.is_empty() { None } else if rng.below(4) != 0 {
            model.iter().rposition(|c| matches!(c.state, State::Pending | State::Inflight))
                .or_else(|| Some(rng.below(model.len())))
        } else { Some(rng.below(model.len())) };
        match action {
            0 | 1 => {
                let sent_version = if action == 1 && rng.below(3) == 0 { version + 1 } else { version };
                let result = grant(&database, device, &grant_body(device, sent_version));
                if inflight || sent_version != version {
                    assert_eq!(result, Err(Error::Conflict), "{label}");
                } else {
                    *exercised.entry(if generation.is_some() { "regrant" } else { "grant" }).or_insert(0) += 1;
                    let result = result.unwrap_or_else(|e| panic!("{label}: {e:?}"));
                    version += 1;
                    assert_eq!(result["version"], version, "{label}");
                    let next = result["generation"].as_str().unwrap().to_owned();
                    assert_ne!(generation.as_deref(), Some(next.as_str()), "{label}");
                    generation = Some(next);
                    indexed.fill(None);
                    for card in &mut model { if card.state == State::Pending { card.state = State::Revoked; } }
                }
            }
            2 | 3 => {
                let files = std::array::from_fn(|_| (rng.below(4) != 0).then(|| rng.below(4) as u8));
                let rows: Vec<_> = files.iter().enumerate().filter_map(|(n, rev)| rev.map(|rev|
                    json!({"path":path(n),"size":n+1,"mtime":now,"blake2b":hash(rev)}))).collect();
                let bound = action == 2 || rng.below(4) != 0;
                let sent = if bound { generation.as_deref().unwrap_or("missing") } else { "wrong-generation" };
                let result = index(&database, device, &json!({"generation":sent,"rows":rows}));
                if generation.is_some() && bound {
                    assert_eq!(result.unwrap()["rows"], rows.len(), "{label}");
                    indexed = files;
                    *exercised.entry("index").or_insert(0) += 1;
                } else { assert_eq!(result, Err(Error::Denied), "{label}"); }
            }
            4 => {
                let result = request(&database, device, &json!({"action":"trash","items":[{"path":path(file)}]}), now);
                let conflict = model.iter().any(|c| c.file == file
                    && (c.state == State::Inflight || c.state == State::Pending && c.expires >= now));
                match indexed[file] {
                    Some(revision) if generation.is_some() && !conflict => {
                        let doc = result.unwrap_or_else(|e| panic!("{label}: {e:?}"));
                        let expires = now + CARD_SECS;
                        assert_eq!(doc["manifest"]["expires_at"], expires, "{label}");
                        assert_eq!(doc["manifest"]["files"][0]["blake2b"], hash(revision), "{label}");
                        model.push(Card { doc, file, revision, expires, state: State::Pending });
                        *exercised.entry("request").or_insert(0) += 1;
                    }
                    Some(_) if generation.is_some() => assert_eq!(result, Err(Error::Conflict), "{label}"),
                    _ => assert_eq!(result, Err(Error::Denied), "{label}"),
                }
            }
            5 if let Some(id) = card => {
                let card = &mut model[id];
                let result = claim(&database, device, &card.signed(&signer, "claim", None), now);
                if generation.as_deref() != card.doc["manifest"]["generation"].as_str() {
                    assert_eq!(result, Err(Error::Denied), "{label}");
                } else if card.state != State::Pending || card.expires < now {
                    assert_eq!(result, Err(Error::Conflict), "{label}");
                    if card.state == State::Pending { *exercised.entry("expired").or_insert(0) += 1; }
                } else {
                    assert_eq!(result.unwrap()["state"], INFLIGHT, "{label}");
                    card.state = State::Inflight;
                    *exercised.entry("claim").or_insert(0) += 1;
                }
            }
            6 | 7 | 11 if let Some(id) = card => {
                let card = &mut model[id];
                let applied = if action == 11 { card.state == State::Applied } else { action == 6 };
                let (decision, state) = if applied { ("applied", State::Applied) } else { ("declined", State::Declined) };
                let result = receipt(&database, device, &card.signed(&signer, "receipt", Some(decision)), now);
                if card.state == state {
                    assert_eq!(result.unwrap()["state"], decision, "{label}");
                    *exercised.entry("receipt_replay").or_insert(0) += 1;
                } else if card.state == State::Revoked {
                    assert_eq!(result, Err(Error::Denied), "{label}");
                } else if card.state == State::Inflight || (!applied && generation.is_some() && card.state == State::Pending && card.expires >= now) {
                    assert_eq!(result.unwrap()["state"], decision, "{label}");
                    if applied && generation.is_some() && indexed[card.file] == Some(card.revision) {
                        indexed[card.file] = None;
                    }
                    card.state = state;
                    *exercised.entry(decision).or_insert(0) += 1;
                } else { assert_eq!(result, Err(Error::Conflict), "{label}"); }
            }
            8 => {
                let result = revoke(&database, device);
                if generation.take().is_some() {
                    let state = if inflight { REVOKING } else { "revoked" };
                    assert_eq!(result.unwrap()["state"], state, "{label}");
                    version += 1;
                    indexed.fill(None);
                    for card in &mut model { if card.state == State::Pending { card.state = State::Revoked; } }
                    *exercised.entry(state).or_insert(0) += 1;
                } else { assert_eq!(result, Err(Error::Denied), "{label}"); }
            }
            9 => {
                now += if rng.below(4) == 0 { CARD_SECS + 1 } else { 1 };
                initialize(&database).unwrap();
                *exercised.entry("reopen").or_insert(0) += 1;
            }
            10 if let Some(id) = card => {
                let card = &model[id];
                let signed = card.signed(&signer, "claim", None);
                assert_eq!(claim(&database, other, &signed, now), Err(Error::Denied), "{label}");
                let mut wrong = signed;
                wrong["generation"] = json!("wrong-generation");
                assert_eq!(claim(&database, device, &wrong, now), Err(Error::Denied), "{label}");
                *exercised.entry("cross_device").or_insert(0) += 1;
            }
            _ => {}
        }

        let summary = grant_status(&database, device).unwrap();
        assert_eq!(summary["version"], version, "{label}");
        assert_eq!(summary["generation"], json!(generation), "{label}");
        let inflight = model.iter().any(|c| c.state == State::Inflight);
        let visible = cards(&database, device, now, &bridge);
        let files = browse(&database, device, "files", |_| String::new(), now as u64);
        if generation.is_some() {
            assert_eq!(summary["state"], "enabled", "{label}");
            let files = files.unwrap();
            let paths: Vec<_> = indexed.iter().enumerate().filter_map(|(i, rev)| rev.map(|_| json!(path(i)))).collect();
            assert_eq!(files["rows"].as_array().unwrap().iter().map(|r| r["path"].clone()).collect::<Vec<_>>(), paths, "{label}");
            let pending: Vec<_> = model.iter().filter(|c| c.state == State::Pending && c.expires >= now).map(Card::id).collect();
            let visible = visible.unwrap();
            let actual: Vec<_> = visible["cards"].as_array().unwrap().iter().map(|c| c["id"].as_str().unwrap()).collect();
            assert_eq!(actual, pending, "{label}");
        } else {
            assert_eq!(summary["state"], if inflight { REVOKING } else { "revoked" }, "{label}");
            assert_eq!(visible, Err(Error::Denied), "{label}");
            assert_eq!(files, Err(Error::Denied), "{label}");
        }
        if let Some(id) = card {
            let card = &model[id];
            assert_eq!(status(&database, device, card.id(), now).unwrap()["state"], card.visible_state(now), "{label}");
        }
    }
    assert_eq!(exercised.len(), 14, "seed={SEED:x}: {exercised:?}");
    eprintln!("clean_auth seed={SEED:x} steps=10000 {exercised:?}");
}
