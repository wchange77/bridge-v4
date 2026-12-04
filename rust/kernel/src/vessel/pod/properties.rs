use super::*;
use crate::{pow::MergePlan, vessel::property_rng::Random};

const PROJECT: &str = "alpha";
const WORKER: &str = "worker";
const TESTER: &str = "runner";
const REVIEWERS: [&str; 2] = ["review-a", "review-b"];
const ACTORS: [&str; 4] = [WORKER, TESTER, REVIEWERS[0], REVIEWERS[1]];

#[test]
fn pod_proof_state_machine_seeded_5000() {
    const SEED: u64 = 0x706f645f_76342d32;
    let mut rng = Random(SEED);
    let oids = ["a".repeat(40), "b".repeat(40), "c".repeat(40), "d".repeat(40)];
    let digest = "c".repeat(64);
    let mut covered = [0; 10];
    let mut merges = 0;
    let mut retries = 0;
    let mut transitions = 0;
    for sequence in 0..5_000 {
        // 单数序列走标准档：接卡人自己跑验收，只认第一位审查人，第二位交的审查算越权。
        let standard = sequence % 2 == 1;
        let label = format!("seed={SEED:x} sequence={sequence} standard={standard}");
        let tester = if standard { WORKER } else { TESTER };
        // 任务要这几位还在项目里：标准档不看另一位测试人和第二位审查人。
        let members: &[usize] = if standard { &[0, 2] } else { &[0, 1, 2, 3] };
        let mut roster = json!({"projects":{"alpha":{}}, "members":{}, "grants":{}});
        let mut allowed = [true; 4];
        for actor in ACTORS {
            roster["members"][actor] = json!({"status":"active","role":"member"});
            roster["grants"][actor] = json!({"alpha": if actor == WORKER { "handback" } else { "ro" }});
        }
        let payload = json!({"title":"Evidence for fixture", "worker":WORKER,"tester":TESTER,
            "command":["check"],"paths":["guide"],"max_files":1,
            "reviewers":[{"member":REVIEWERS[0],"provider":"openai"},{"member":REVIEWERS[1],"provider":"google"}]});
        let mut invalid = payload.clone();
        match sequence % 4 {
            0 => invalid["max_files"] = json!(0),
            1 => invalid["paths"] = json!(["../outside"]),
            2 => invalid["reviewers"][1]["provider"] = json!("openai"),
            _ => invalid["title"] = json!("片".repeat(161)),
        }
        assert!(matches!(serde_json::from_value::<Draft>(invalid).unwrap().validate(), Err(Error::Invalid)), "{label}");
        let draft: Draft = serde_json::from_value(payload).unwrap();
        draft.validate().unwrap();
        let work = format!("wk-20261203-0810-{sequence:04x}");
        let (paths, reviewers, tier) = if standard {
            (Vec::new(), vec![Reviewer { member: REVIEWERS[0].into(), provider: String::new() }], Tier::Standard)
        } else {
            (draft.paths, draft.reviewers.to_vec(), Tier::Strict)
        };
        let mut task = Task { work_id: work.clone(), title: draft.title, worker: draft.worker,
            command: draft.command, evidence: Evidence::default(), verification: Verification::default(),
            policy: Policy { base_sha: oids[0].clone(), source_ref: format!("refs/heads/handback/{WORKER}/{work}"),
                target_ref: "refs/heads/main".into(), command_sha256: digest.clone(), paths,
                max_files: draft.max_files, tester: tester.into(), reviewers, tier } };
        let mut source = 1;
        let mut target = 0;
        let mut marker = None;
        let mut known = None;
        let mut passed = [None; 3];
        let warmup = rng.below(4) == 0;
        for step in 0..12 + rng.below(15) {
            let forced = warmup && step < 7;
            let action = if forced { [0, 1, 2, 3, 8, 8, 0][step] } else { rng.below(10) };
            let label = format!("{label} step={step} action={action}");
            transitions += 1;
            covered[action] += 1;
            let valid = forced || rng.below(4) != 0;
            let choose_head = known.unwrap_or(source);
            let active = members.iter().all(|&member| allowed[member]);
            assert_eq!(task.has_members(&roster, PROJECT), active, "{label}");
            match action {
                0 | 4 => {
                    let previous = if action == 4 { known.unwrap_or(source) } else { source };
                    let head = if valid { previous } else { (source + 1) % oids.len() };
                    let submission = Submission::Handback { head_sha: oids[head].clone() };
                    let actual = if task.has_members(&roster, PROJECT) && marker.is_none() {
                        task.submit(WORKER, submission, |name| {
                            assert_eq!(name, format!("refs/heads/handback/{WORKER}/{work}"));
                            Some(oids[source].clone())
                        }).is_ok()
                    } else { false };
                    let expected = marker.is_none() && active && head == source;
                    assert_eq!(actual, expected, "{label}");
                    if expected && known != Some(head) { known = Some(head); passed.fill(None); }
                }
                1..=3 => {
                    let success = forced || rng.below(4) != 0;
                    let actor = if action == 1 { tester } else { ACTORS[action] };
                    let listed = !(standard && action == 3);
                    let proof = if valid { digest.clone() } else { "malformed".into() };
                    let head = oids[choose_head].clone();
                    let submission = match action {
                        1 => Submission::Test { head_sha: head, command_sha256: digest.clone(), exit_code: i32::from(!success), output_sha256: proof },
                        _ => Submission::Review { head_sha: head, verdict: if success { "pass" } else { "fail" }.into(), report_sha256: proof },
                    };
                    let actual = if task.has_members(&roster, PROJECT) && marker.is_none() {
                        task.submit(actor, submission, |_| panic!("test/review must not open the source ref")).is_ok()
                    } else { false };
                    let expected = marker.is_none() && active && valid && known.is_some() && listed;
                    assert_eq!(actual, expected, "{label}");
                    if expected { passed[action - 1] = Some(success); }
                }
                5 => source = rng.below(oids.len()),
                6 => {
                    let actor = rng.below(ACTORS.len());
                    allowed[actor] = !allowed[actor];
                    roster["members"][ACTORS[actor]]["status"] = json!(if allowed[actor] { "active" } else { "disabled" });
                }
                7 => target = rng.below(oids.len()),
                8 => {
                    let head = task.evidence.head_sha.as_str();
                    let plan = pow::merge_plan(&oids[target], head, &oids[0], marker.is_some(), || head == oids[source]);
                    let expected = match (marker, known) {
                        (None, Some(head)) if target == head => MergePlan::Record,
                        (None, Some(head)) if target == 0 && source == head => MergePlan::Advance,
                        _ => MergePlan::Retry,
                    };
                    assert_eq!(plan, expected, "{label}");
                    if plan != MergePlan::Retry && task.verification.pass() && active {
                        target = known.unwrap();
                        marker = known;
                        merges += 1;
                    } else if active && known.is_some() && marker == known && known == Some(target) {
                        retries += 1;
                    }
                }
                _ => {
                    let invalid = json!({"type":"test", "head_sha":oids[choose_head],"command_sha256":digest,
                        "exit_code":u64::MAX, "output_sha256":digest});
                    assert!(serde_json::from_value::<Submission>(invalid).is_err(), "{label}");
                    let wrong_actor = Submission::Handback { head_sha: oids[source].clone() };
                    assert!(matches!(task.submit(TESTER, wrong_actor, |_| panic!("unauthorized source lookup")), Err(Error::Denied)), "{label}");
                }
            }

            let head = known.map_or("", |head| oids[head].as_str());
            assert_eq!(task.evidence.head_sha, head, "{label}");
            assert_eq!(task.evidence.test.as_ref().map(|r| r.exit_code == 0), passed[0], "{label}");
            for (i, reviewer) in REVIEWERS.iter().enumerate() {
                assert_eq!(task.evidence.reviews.get(*reviewer).map(|r| r.verdict == "pass"), passed[i + 1], "{label}");
            }
            // The fixture's final commit changes a forbidden path.
            let ancestry = known.is_some_and(|head| head != 0);
            let confined = matches!(known, Some(1 | 2));
            task.verification = pow::verify_records(&task.policy, &task.evidence, ancestry, (confined, String::new()));
            let required = if standard { &passed[..2] } else { &passed[..] };
            assert_eq!(task.verification.pass(), confined && required.iter().all(|&p| p == Some(true)), "{label}");
            assert_eq!(task.has_members(&roster, PROJECT), members.iter().all(|&member| allowed[member]), "{label}");
        }
    }
    assert!(covered.iter().all(|&count| count > 0) && merges > 0 && retries > 0);
    eprintln!("pod seed={SEED:x} sequences=5000 transitions={transitions} merges={merges} retries={retries} actions={covered:?}");
}
