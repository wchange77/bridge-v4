#![cfg(target_os = "linux")]

mod live_support;

use bridge_v4_desktop::{
    git,
    health::HealthSummary,
    local_clean::{CleanLink, Cleaner, Settings},
    vessel_client::{
        Catalog, Help, HelpProof, LinkCursor, PodEvidence, PodMerge, PodReviewer, PodTask,
        ProofDiff, VesselClient,
    },
};
use live_support::{
    Accounts, DEVICE, INTEL_OWNER, MEMBER, PROJECT, Process, binary, command, kernel, run,
    standalone,
};
use reqwest::Method;
use ring::{
    digest::{SHA256, digest},
    signature::{Ed25519KeyPair, KeyPair},
};
use serde_json::json;
use std::{
    env, fs, os::unix::fs::PermissionsExt, path::Path, process::Stdio, sync::Arc, time::Duration,
};
use tempfile::TempDir;

fn client(
    kernel: &Process,
    intel: Option<&Process>,
    accounts: &Accounts,
    member: &str,
) -> VesselClient {
    VesselClient::with_intel(
        &kernel.url,
        intel.map(|node| node.url.as_str()),
        accounts.device.clone(),
        Some(member.into()),
    )
    .unwrap()
}

fn card(work: &str, repo: &str, branch: &str, criteria: Vec<String>) -> Help {
    Help {
        task: None,
        project_id: PROJECT.into(),
        work_id: work.into(),
        repo: repo.into(),
        branch: branch.into(),
        criteria,
        goal: "Public deployment review".into(),
        prompt: "Check the public deployment notes".into(),
        to_member: MEMBER.into(),
    }
}

fn proof(base: &str, head: &str) -> HelpProof {
    HelpProof {
        base_sha: base.into(),
        head_sha: head.into(),
        test_exit_code: 0,
        diff_stat: vec![ProofDiff {
            path: "check.txt".into(),
            insertions: 1,
            deletions: 0,
        }],
        review: "pass".into(),
        summary: "Verified public checklist".into(),
    }
}

async fn issue(node: &Process, owner: &str, help: &Help) -> String {
    let base = format!("/v1/projects/{PROJECT}/threads");
    let id = node
        .call(
            Method::POST,
            &base,
            owner,
            Some(json!({
                "title":"Desktop wire","request_id":"desktop-wire"
            })),
            201,
        )
        .await["id"]
        .as_i64()
        .unwrap();
    let thread = format!("{base}/{id}");
    let mut body = serde_json::to_value(help).unwrap();
    body.as_object_mut().unwrap().remove("project_id");
    node.call(
        Method::POST,
        &format!("{thread}/help"),
        owner,
        Some(body),
        201,
    )
    .await;
    thread
}

async fn next_card(client: &VesselClient, after: u64, kind: &str, id: &str) -> u64 {
    let mut result = 0;
    tokio::time::timeout(
        Duration::from_secs(6),
        client.stream(PROJECT, after, |batch| {
            if let Some(event) = batch
                .iter()
                .find(|event| event.kind == kind && event.reference == id)
            {
                result = event.seq;
                false
            } else {
                true
            }
        }),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(result > after);
    result
}

async fn check_replies(node: &Process, owner: &str, thread: &str) {
    let messages = node
        .call(Method::GET, &format!("{thread}/messages"), owner, None, 200)
        .await;
    assert_eq!(
        messages
            .as_array()
            .unwrap()
            .iter()
            .filter(|msg| msg["kind"] == "receipt")
            .count(),
        1
    );
}

async fn check_integrated(kernel: &Process, users: &Accounts, repo: &Path, bare: &Path) {
    let owner = client(kernel, None, users, &users.owner);
    let worker = client(kernel, None, users, &users.alice);
    let reviewer = |token| client(kernel, None, users, token);
    let draft = PodTask {
        title: "Public checklist".into(),
        worker: MEMBER.into(),
        tester: "tester".into(),
        command: vec!["check".into(), "check.txt".into()],
        paths: vec!["check.txt".into()],
        max_files: 1,
        reviewers: [
            PodReviewer {
                member: "review-a".into(),
                provider: "openai".into(),
            },
            PodReviewer {
                member: "review-b".into(),
                provider: "anthropic".into(),
            },
        ],
    };
    let task = owner.pod_task(PROJECT, &draft).await.unwrap();
    let work = task["work_id"].as_str().unwrap();
    let source = task["source_ref"].as_str().unwrap();
    assert!(source.starts_with("refs/heads/handback/alice/"));
    let mut help = card(
        work,
        PROJECT,
        source.strip_prefix("refs/heads/").unwrap(),
        draft.command.clone(),
    );
    let thread = issue(kernel, &users.owner, &help).await;
    let cursor = next_card(&worker, 0, "help-offered", work).await;
    // Only the integrated kernel can attest to an execution task. Never send this flag in the offer.
    help.task = Some(true);
    assert_eq!(worker.find_card(PROJECT, work).await.unwrap().card.help, help);
    assert_eq!(worker.help(PROJECT).await.unwrap()[0].help, help);
    worker.accept(&help).await.unwrap();
    worker.launch(&help, &"1".repeat(32)).await.unwrap();
    worker.launch(&help, &"1".repeat(32)).await.unwrap();
    assert!(
        worker
            .launch(&help, &"2".repeat(32))
            .await
            .unwrap_err()
            .contains("409")
    );
    assert!(
        worker
            .poll(PROJECT, cursor, 25)
            .await
            .unwrap()
            .iter()
            .any(|event| event.kind == "help-accepted")
    );

    let base = task["base_sha"].as_str().unwrap();
    fs::write(repo.join("check.txt"), "baseline\nchecked\n").unwrap();
    run(command("git", repo).args(["commit", "-qam", "verified public change"])).await;
    let head = git::resolve(repo, "HEAD").await.unwrap();
    run(command("git", repo)
        .args(["push", "--quiet", "--no-verify"])
        .arg(bare)
        .arg(format!("HEAD:{source}")))
    .await;
    let merge = PodMerge {
        work_id: work.into(),
        head_sha: head.clone(),
    };
    assert!(
        owner
            .pod_merge(PROJECT, &merge)
            .await
            .unwrap_err()
            .contains("409")
    );
    worker
        .pod_evidence(
            PROJECT,
            &PodEvidence::Handback {
                work_id: work.into(),
                head_sha: head.clone(),
            },
        )
        .await
        .unwrap();
    let returned = proof(base, &head);
    assert!(
        worker
            .submit_pow(&help, &returned)
            .await
            .unwrap_err()
            .contains("403")
    );
    let digest = hex::encode(digest(
        &SHA256,
        &serde_json::to_vec(&draft.command).unwrap(),
    ));
    reviewer(&users.tester)
        .pod_evidence(
            PROJECT,
            &PodEvidence::Test {
                work_id: work.into(),
                head_sha: head.clone(),
                command_sha256: digest,
                output_sha256: "a".repeat(64),
                exit_code: 0,
            },
        )
        .await
        .unwrap();
    for (token, hash) in [(&users.review_a, "b"), (&users.review_b, "c")] {
        reviewer(token)
            .pod_evidence(
                PROJECT,
                &PodEvidence::Review {
                    work_id: work.into(),
                    head_sha: head.clone(),
                    verdict: "pass".into(),
                    report_sha256: hash.repeat(64),
                },
            )
            .await
            .unwrap();
    }
    let view = worker.pod(Some(PROJECT)).await.unwrap();
    assert_eq!(view["tasks"][0]["pow"]["ready"], true);
    worker.submit_pow(&help, &returned).await.unwrap();
    assert!(
        worker
            .launch(&help, &"3".repeat(32))
            .await
            .unwrap_err()
            .contains("409")
    );
    check_replies(kernel, &users.owner, &thread).await;
    owner.pod_merge(PROJECT, &merge).await.unwrap();
    assert_eq!(git::resolve(bare, "HEAD").await.unwrap(), head);
    println!(
        "integrated kernel: separate device/member scopes, task, SSE, handback, independent test + two reviews, receipt, merge"
    );
}

async fn check_intel(kernel: &Process, intel: &Process, users: &Accounts, attest: &Path) {
    let link = client(kernel, Some(intel), users, &users.alice);
    let who = link.whoami().await.unwrap();
    assert_eq!((who.member.as_str(), who.device.as_str()), (MEMBER, DEVICE));
    assert!(
        VesselClient::new(
            &kernel.url,
            "bvl_ZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZ".into()
        )
        .unwrap()
        .whoami()
        .await
        .err()
        .expect("invalid device rejected")
        .contains("401")
    );
    let help = card(
        "wk-20261201-1900-abcd",
        "demo/wire",
        "review-work",
        vec!["Public test passes".into()],
    );
    let thread = issue(intel, INTEL_OWNER, &help).await;
    let cursor = next_card(&link, 0, "help-offered", &help.work_id).await;
    assert_eq!(link.help(PROJECT).await.unwrap()[0].help, help);
    link.accept(&help).await.unwrap();
    let (events, streamed) = tokio::join!(link.poll(PROJECT, cursor, 25), async {
        let mut streamed = Vec::new();
        link.stream(PROJECT, cursor, |batch| {
            streamed.extend_from_slice(batch);
            false
        })
        .await
        .unwrap();
        streamed
    });
    let events = events.unwrap();
    let mut overlap = LinkCursor::default();
    assert_eq!(
        overlap
            .consume(&streamed)
            .iter()
            .map(|entry| entry.kind.as_str())
            .collect::<Vec<_>>(),
        ["help-accepted"]
    );
    assert_eq!(events.last().unwrap().seq, streamed.last().unwrap().seq);
    assert!(
        overlap.consume(&events).is_empty(),
        "HTTP fallback redispatched an SSE event"
    );

    let pov = proof(&"a".repeat(40), &"b".repeat(40));
    assert!(
        link.submit_pow(&help, &pov)
            .await
            .unwrap_err()
            .contains("403")
    );
    use std::os::unix::fs::OpenOptionsExt;
    let file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(attest.join(format!("{PROJECT}.{}.json", help.work_id)))
        .unwrap();
    serde_json::to_writer(file, &json!({"project_id":PROJECT,"work_id":help.work_id,
        "repo":help.repo,"branch":help.branch,"to_member":help.to_member,"criteria":help.criteria,"proof":pov})).unwrap();
    let path = format!("/v1/projects/{PROJECT}/help/{}/return", help.work_id);
    let lost = live_support::transport::lose_first_return(&intel.url, path, &users.device).await;
    let replay =
        VesselClient::with_intel(&kernel.url, Some(&lost.url), users.device.clone(), None).unwrap();
    tokio::time::timeout(Duration::from_secs(8), replay.submit_pow(&help, &pov))
        .await
        .unwrap()
        .unwrap();
    next_card(
        &link,
        events.last().unwrap().seq,
        "help-returned",
        &help.work_id,
    )
    .await;
    check_replies(intel, INTEL_OWNER, &thread).await;
    let resources = link.catalog(Catalog::Resources, PROJECT, "").await.unwrap();
    assert!(
        resources["resources"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["uri"] == format!("vessel://kb/{PROJECT}"))
    );
    assert_eq!(
        link.search(PROJECT, "compass", false).await.unwrap()["hits"][0]["path"],
        "docs/guide.md"
    );
    assert_eq!(
        link.search(PROJECT, "Checklist", true).await.unwrap()["hits"][0]["path"],
        "docs/guide.md"
    );
    assert_eq!(
        link.catalog(Catalog::Skills, PROJECT, "").await.unwrap()["skills"][0]["id"],
        "wire-review"
    );
    let radar = link.catalog(Catalog::Radar, PROJECT, "").await.unwrap();
    assert_eq!(
        radar["upstream"]["ubuntu"]["feed_items"][0]["title"],
        "Public dependency release"
    );
    assert!(
        link.search("elsewhere", "compass", false)
            .await
            .unwrap_err()
            .contains("403")
    );
    intel
        .call(
            Method::POST,
            "/mcp",
            &users.device,
            Some(json!({
                "jsonrpc":"2.0","id":77,"method":"tools/call",
                "params":{"name":"write_kb","arguments":{"project_id":PROJECT,"query":"fixture"}}
            })),
            400,
        )
        .await;
    assert_eq!(
        link.search(PROJECT, "compass", false).await.unwrap()["hits"][0]["path"],
        "docs/guide.md"
    );
    println!(
        "standalone intel: overlapping SSE/long poll dispatched once, dropped PoW response replayed byte-for-byte, one reply, read-only MCP and ACL"
    );
}

async fn native_manifest_key(
    binary: &Path,
    kernel: &Process,
    users: &Accounts,
    root: &Path,
) -> String {
    let mut cli = command(binary, root);
    cli.args(["ops", "clean-public-key", "--state"])
        .arg(root.join("kernel-state"))
        .stdout(Stdio::piped());
    let output = tokio::time::timeout(Duration::from_secs(10), cli.output())
        .await
        .expect("native public key CLI timeout")
        .unwrap();
    assert!(
        output.status.success(),
        "native mode requires a vessel with ops clean-public-key"
    );
    let key = std::str::from_utf8(&output.stdout).unwrap().trim();
    assert!(key.len() == 64 && key.bytes().all(|byte| byte.is_ascii_hexdigit()));
    let response = kernel
        .call(
            Method::GET,
            "/api/vessel/clean/public-key",
            &users.device,
            None,
            200,
        )
        .await;
    assert_eq!(response["ok"], true);
    assert_eq!(response["public_key"], key);
    key.to_owned()
}

async fn check_clean(kernel: &Process, users: &Accounts, root: &Path, native_key: Option<String>) {
    let native = native_key.is_some();
    let (public_key, relay) = match native_key {
        Some(key) => (key, None),
        None => {
            let signer = Arc::new(Ed25519KeyPair::from_seed_unchecked(&[13; 32]).unwrap());
            let key = hex::encode(signer.public_key());
            (
                key,
                Some(live_support::transport::signed_clean_cards(&kernel.url, signer).await),
            )
        }
    };
    let endpoint = relay
        .as_ref()
        .map_or(kernel.url.as_str(), |relay| relay.url.as_str());
    let client = VesselClient::with_intel(
        endpoint,
        None,
        users.device.clone(),
        Some(users.alice.clone()),
    )
    .unwrap();
    let device = CleanLink::new(
        client.clone(),
        client.whoami().await.unwrap(),
        Some(&public_key),
    )
    .unwrap();
    let cleaner = Cleaner::open(root.join("clean-state")).unwrap();
    let public = root.join("public-files");
    fs::create_dir(&public).unwrap();
    for name in ["duplicate-a.bin", "duplicate-b.bin"] {
        fs::write(public.join(name), b"duplicate fixture bytes").unwrap();
    }
    fs::create_dir(public.join("credentials")).unwrap();
    fs::write(public.join("credentials/blocked.txt"), b"fixture only").unwrap();
    let settings = Settings {
        enabled: true,
        roots: vec![public.clone()],
    };
    cleaner.configure(settings.clone()).unwrap();
    assert_eq!(device.publish(&cleaner).await.unwrap(), 2);
    let remote_files = kernel
        .call(
            Method::GET,
            &format!("/api/vessel/clean/files?device={DEVICE}"),
            &users.alice,
            None,
            200,
        )
        .await;
    let row = &remote_files["rows"][0];
    let alias = row["path"].as_str().unwrap();
    assert!(alias.starts_with("/bridge-clean/") && !alias.contains("duplicate"));
    assert!(
        !remote_files
            .to_string()
            .contains(&*public.to_string_lossy())
    );
    let request = kernel
        .call(
            Method::POST,
            &format!("/api/vessel/clean/request?device={DEVICE}"),
            &users.alice,
            Some(json!({"action":"trash","items":[{"path":alias}]})),
            201,
        )
        .await;
    let id = request["id"].as_str().unwrap();
    let mut cards = device.cards(&cleaner).await.unwrap();
    assert_eq!(cards.len(), 1);
    let card = cards.pop().unwrap();
    let preview = device.preview(&cleaner, card.clone()).unwrap();
    let file = &preview.offer.targets[0].path;
    assert!(file.is_file());
    let status_path = format!("/api/vessel/clean/card?device={DEVICE}&id={id}");
    fs::write(file, b"tampered fixture bytes").unwrap();
    assert!(
        device
            .execute(&cleaner, &preview.ticket)
            .await
            .err()
            .expect("changed file rejected")
            .contains("BLAKE2b")
    );
    assert!(file.is_file());
    assert_eq!(
        kernel
            .call(Method::GET, &status_path, &users.alice, None, 200)
            .await["state"],
        "pending_host_confirm"
    );
    fs::write(file, b"duplicate fixture bytes").unwrap();
    let expected = device.preview(&cleaner, card).unwrap();
    assert_eq!(
        device
            .execute(&cleaner, &expected.ticket)
            .await
            .unwrap()
            .files,
        1
    );
    assert_eq!(
        kernel
            .call(Method::GET, &status_path, &users.alice, None, 200)
            .await["state"],
        "inflight"
    );
    assert_eq!(device.flush(&cleaner).await.unwrap(), 1);
    assert!(!file.exists());
    let batch = fs::read_dir(public.join("_dup_待删除"))
        .unwrap()
        .filter_map(Result::ok)
        .find(|entry| entry.path().join("0000.file").is_file())
        .unwrap()
        .path();
    assert_eq!(
        fs::read(batch.join("0000.file")).unwrap(),
        b"duplicate fixture bytes"
    );
    let reply = kernel
        .call(
            Method::GET,
            &format!("/api/vessel/clean/card?device={DEVICE}&id={id}"),
            &users.alice,
            None,
            200,
        )
        .await;
    assert_eq!(reply["state"], "applied");
    let key = &cleaner.undoable().unwrap()[0].key;
    cleaner.undo(key).unwrap();
    assert_eq!(fs::read(file).unwrap(), b"duplicate fixture bytes");
    cleaner
        .configure(Settings {
            enabled: false,
            ..settings
        })
        .unwrap();
    device.revoke(&cleaner).await.unwrap();
    assert!(device.cards(&cleaner).await.unwrap().is_empty());
    let manifest_source = if native {
        "native vessel signature and public key"
    } else {
        "fixture-signed manifest"
    };
    println!(
        "real cleanup: {manifest_source}, changed file never claimed, real claim before rename, signed receipt, undo and revoke"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires compiled Route 2 and Route 4 binaries"]
async fn real_vessel_processes_round_trip() {
    let fixture = TempDir::new().unwrap();
    fs::set_permissions(fixture.path(), fs::Permissions::from_mode(0o700)).unwrap();
    let root = fixture.path();
    let kernel_bin = binary("BRIDGE_LIVE_KERNEL_BIN");
    let (kernel, repo, bare, accounts) = kernel(&kernel_bin, root).await;
    let native_key = if env::var("BRIDGE_LIVE_NATIVE_MANIFEST_SIG").as_deref() == Ok("1") {
        Some(native_manifest_key(&kernel_bin, &kernel, &accounts, root).await)
    } else {
        None
    };
    let (intel, proof_dir) =
        standalone(&binary("BRIDGE_LIVE_INTEL_BIN"), root, &accounts.device).await;
    check_intel(&kernel, &intel, &accounts, &proof_dir).await;
    check_integrated(&kernel, &accounts, &repo, &bare).await;
    check_clean(&kernel, &accounts, root, native_key).await;
    let reporter = client(&kernel, None, &accounts, &accounts.alice);
    reporter
        .report_health(&HealthSummary::collect())
        .await
        .unwrap();
    let fleet = kernel
        .call(Method::GET, "/api/fleet", &accounts.alice, None, 200)
        .await;
    let devices = fleet["devices"].as_array().unwrap();
    assert_eq!(devices.len(), 2);
    let hub = devices.iter().find(|row| row["name"] == "_vessel:host").unwrap();
    assert_eq!(hub["hub"], true);
    let name = format!("{MEMBER}:{DEVICE}");
    let desk = devices.iter().find(|row| row["name"] == name).unwrap();
    assert_eq!(desk["hub"], false);
    assert_eq!(desk["disks"][0]["mount"], "disk-1");
    assert!(!fleet.to_string().contains("127.0.0.1"));
    println!("real fleet: bvl reporter accepted, anonymous disk projection read back");
}
