use super::*;
use std::sync::{Arc, Barrier};

fn machine(root: &Path) -> PathBuf {
    let machine = root.join("personal.lock");
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        std::fs::set_permissions(root, std::fs::Permissions::from_mode(0o700)).unwrap();
        options.mode(0o600);
    }
    options.open(&machine).unwrap();
    machine
}

fn isolated(dir: &Path) -> Prison {
    Prison::open_with(dir, Ok(machine(dir))).unwrap()
}

fn after_crash<T>(mut read: impl FnMut() -> Option<T>) -> T {
    // A concurrent fork may inherit a close-on-exec lock until its exec.
    (0..50)
        .find_map(|_| {
            read().or_else(|| {
                std::thread::sleep(Duration::from_millis(10));
                None
            })
        })
        .expect("crashed session did not yield its OS lock")
}

fn pair(prison: &Prison, id: &str, provider: Provider, now: Instant) -> (Enrollment, Grant) {
    let code = prison.issue(provider, baseline(), now).unwrap();
    let input = Enrollment {
        runner_id: id.into(),
        code,
        provider,
    };
    let grant = prison.enroll(input.clone(), now).unwrap();
    (input, grant)
}

fn baseline() -> Egress {
    Egress {
        ip: "8.8.4.4".parse().unwrap(),
        asn: 15169,
    }
}

#[test]
fn only_one_personal_reservation_survives_a_concurrent_start() {
    let tmp = tempfile::tempdir().unwrap();
    let machine = machine(tmp.path());
    let prison = Arc::new(Prison::open_with(tmp.path(), Ok(machine.clone())).unwrap());
    assert!(Prison::open_with(tmp.path(), Ok(machine.clone())).is_err());
    let now = Instant::now();
    pair(&prison, "a", Provider::Personal, now);
    pair(&prison, "b", Provider::Personal, now);
    let gate = Barrier::new(2);
    let results = std::thread::scope(|scope| {
        let left = scope.spawn(|| {
            gate.wait();
            prison.start_runner("a", now)
        });
        let right = scope.spawn(|| {
            gate.wait();
            prison.start_runner("b", now)
        });
        [left.join().unwrap(), right.join().unwrap()]
    });
    assert_eq!(results.iter().filter(|result| result.is_ok()).count(), 1);
    assert!(prison.reserve_cage(baseline()).is_err());
    drop(prison);
    let reopened = after_crash(|| Prison::open_with(tmp.path(), Ok(machine.clone())).ok());
    assert!(reopened.has_recovery() && reopened.reserve_cage(baseline()).is_err());
}

#[tokio::test]
async fn separate_sessions_are_fenced_even_after_the_owner_crashes() {
    let tmp = tempfile::tempdir().unwrap();
    let gate = machine(tmp.path());
    let a = Prison::open_with(&tmp.path().join("login-a"), Ok(gate.clone())).unwrap();
    let b = Prison::open_with(&tmp.path().join("login-b"), Ok(gate.clone())).unwrap();
    let now = Instant::now();
    pair(&a, "original-vm", Provider::Personal, now);
    a.start_runner("original-vm", now).unwrap();
    assert!(b.reserve_cage(baseline()).is_err());
    assert!(b.recovery_slot().is_none());
    drop(a);
    let original = after_crash(|| b.recovery_slot());
    assert_eq!(original.runner, "original-vm");
    assert!(b.reserve_cage(baseline()).is_err());
    assert!(
        b.recover_orphan(None, async { unreachable!() })
            .await
            .is_err()
    );
    b.recover_orphan(Some(&original), async { unreachable!() })
        .await
        .unwrap();
    let c = Prison::open_with(&tmp.path().join("login-c"), Ok(gate)).unwrap();
    pair(&c, "original-vm", Provider::Personal, now);
    c.start_runner("original-vm", now).unwrap();
    drop(c);
    assert!(
        b.recover_orphan(Some(&original), async { unreachable!() })
            .await
            .is_err()
    );
    let current = after_crash(|| b.recovery_slot());
    b.recover_orphan(Some(&current), async { unreachable!() })
        .await
        .unwrap();
    b.reserve_cage(baseline()).unwrap();
}

#[tokio::test]
async fn cage_crash_recovery_keeps_the_gate_during_stop_and_on_unconfirmed_status() {
    let tmp = tempfile::tempdir().unwrap();
    let gate = machine(tmp.path());
    let a = Prison::open_with(&tmp.path().join("login-a"), Ok(gate.clone())).unwrap();
    a.reserve_cage(baseline()).unwrap();
    drop(a);
    let b = Prison::open_with(&tmp.path().join("login-b"), Ok(gate)).unwrap();
    let recovery = after_crash(|| b.recovery_slot());
    assert_eq!(recovery.runner, CAGE);
    assert!(
        b.recover_orphan(Some(&recovery), async {
            assert!(b.reserve_cage(baseline()).is_err());
            Err("no stop confirmation".into())
        })
        .await
        .is_err()
    );
    assert!(b.reserve_cage(baseline()).is_err());
    b.recover_orphan(Some(&recovery), async { Ok(()) })
        .await
        .unwrap();
    b.reserve_cage(baseline()).unwrap();
}

#[test]
fn only_explicit_commercial_bindings_can_share_active_slots() {
    let tmp = tempfile::tempdir().unwrap();
    let prison = isolated(tmp.path());
    let now = Instant::now();
    pair(&prison, "api", Provider::AnthropicApi, now);
    pair(&prison, "aws", Provider::Bedrock, now);
    prison.start_runner("api", now).unwrap();
    prison.start_runner("aws", now).unwrap();
    assert!(prison.reserve_cage(baseline()).is_err());
}

#[test]
fn code_expires_at_ten_seconds_and_only_same_runner_can_retry_for_thirty() {
    let tmp = tempfile::tempdir().unwrap();
    let prison = isolated(tmp.path());
    let now = Instant::now();
    let used = now + CODE_LIFE - Duration::from_millis(1);
    let input = Enrollment {
        runner_id: "vm".into(),
        code: prison.issue(Provider::Personal, baseline(), now).unwrap(),
        provider: Provider::Personal,
    };
    let grant = prison.enroll(input.clone(), used).unwrap();
    prison
        .issue(Provider::Vertex, baseline(), used + Duration::from_secs(1))
        .unwrap();
    assert_eq!(
        prison
            .enroll(input.clone(), used + REPLAY_WINDOW)
            .unwrap()
            .token,
        grant.token
    );
    assert!(
        prison
            .enroll(
                Enrollment {
                    runner_id: "other".into(),
                    ..input.clone()
                },
                used + Duration::from_secs(1)
            )
            .is_err()
    );
    assert!(
        prison
            .enroll(input, used + REPLAY_WINDOW + Duration::from_millis(1))
            .is_err()
    );
    let code = prison.issue(Provider::Personal, baseline(), now).unwrap();
    let late = Enrollment {
        runner_id: "late".into(),
        code,
        provider: Provider::Personal,
    };
    assert!(prison.enroll(late, now + CODE_LIFE).is_err());
}

#[test]
fn proxy_loss_and_each_kind_of_drift_revoke_lease_and_keep_the_slot_until_confirmed_stop() {
    let fixed = baseline();
    lease_must_stop(None, egress::Breaker::LinkLost);
    lease_must_stop(
        Some(Egress {
            ip: "8.8.8.8".parse().unwrap(),
            ..fixed
        }),
        egress::Breaker::Changed,
    );
    lease_must_stop(Some(Egress { asn: 7, ..fixed }), egress::Breaker::Changed);
}

fn lease_must_stop(sample: Option<Egress>, reason: egress::Breaker) {
    let tmp = tempfile::tempdir().unwrap();
    let prison = isolated(tmp.path());
    let now = Instant::now();
    let (_, grant) = pair(&prison, "vm", Provider::Personal, now);
    prison.start_runner("vm", now).unwrap();
    let tick = |generation, active, observed| Tick {
        runner_id: "vm".into(),
        generation,
        active,
        observed,
        exit_code: None,
        head: None,
    };
    assert!(
        prison
            .tick(tick(0, false, Some(baseline())), &grant.token, now)
            .unwrap()
            .run
    );
    assert!(
        !prison
            .tick(tick(1, true, sample), &grant.token, now)
            .unwrap()
            .run
    );
    assert!(prison.reserve_cage(baseline()).is_err());
    prison
        .tick(tick(0, false, None), &grant.token, now)
        .unwrap();
    assert!(prison.reserve_cage(baseline()).is_err());
    prison
        .tick(tick(1, false, None), &grant.token, now)
        .unwrap();
    assert_eq!(prison.views()[0].phase, Phase::Frozen);
    assert_eq!(prison.views()[0].reason.as_deref(), Some(reason.message()));
    prison.reserve_cage(baseline()).unwrap();
}

#[test]
fn external_runner_needs_the_approved_shared_commit_before_getting_a_lease() {
    let tmp = tempfile::tempdir().unwrap();
    let prison = isolated(tmp.path());
    let now = Instant::now();
    let (_, grant) = pair(&prison, "vm", Provider::Personal, now);
    prison
        .start_runner_at("vm", Some("a".repeat(40)), now)
        .unwrap();
    let lease = prison
        .tick(
            Tick {
                runner_id: "vm".into(),
                generation: 0,
                active: false,
                observed: Some(baseline()),
                exit_code: None,
                head: Some("b".repeat(40)),
            },
            &grant.token,
            now,
        )
        .unwrap();
    assert!(!lease.run && prison.has_active());
    assert_eq!(prison.views()[0].phase, Phase::Frozen);
}

#[tokio::test]
async fn personal_lock_missing_permission_contention_and_stale_residue_report_friendly_chinese() {
    let tmp = tempfile::tempdir().unwrap();

    // 1) Missing parent directory
    let missing_dir_gate = tmp.path().join("nonexistent-dir").join("personal.lock");
    let p_missing_dir = Prison::open_with(&tmp.path().join("s1"), Ok(missing_dir_gate)).unwrap();
    let err = p_missing_dir.reserve_cage(baseline()).unwrap_err();
    assert!(
        err.contains("缺少") && err.contains("personal.lock"),
        "unexpected missing-dir error: {err}"
    );

    // 2) Existing dir with missing personal.lock file
    let dir_no_file = tmp.path().join("no-file");
    std::fs::create_dir(&dir_no_file).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&dir_no_file, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let p_missing_file =
        Prison::open_with(&tmp.path().join("s2"), Ok(dir_no_file.join("personal.lock"))).unwrap();
    let err = p_missing_file.reserve_cage(baseline()).unwrap_err();
    assert!(
        err.contains("缺少") && err.contains("personal.lock") && err.contains("0600"),
        "unexpected missing-file error: {err}"
    );

    // 3) Overly permissive mode (0644) and symlink rejection on Unix
    #[cfg(unix)]
    {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let wide_file = dir_no_file.join("personal.lock");
        std::fs::write(&wide_file, b"").unwrap();
        std::fs::set_permissions(&wide_file, std::fs::Permissions::from_mode(0o644)).unwrap();
        let err = p_missing_file.reserve_cage(baseline()).unwrap_err();
        assert!(
            err.contains("权限过宽") && err.contains("0600"),
            "unexpected wide-mode error: {err}"
        );
        std::fs::remove_file(&wide_file).unwrap();
        let target = dir_no_file.join("real.lock");
        std::fs::write(&target, b"").unwrap();
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o600)).unwrap();
        symlink(&target, &wide_file).unwrap();
        let err = p_missing_file.reserve_cage(baseline()).unwrap_err();
        assert!(
            err.contains("链接") || err.contains("权限过宽"),
            "unexpected symlink error: {err}"
        );
    }

    // 4) Active lock contention, corrupted residue, and stale occupant recovery messages
    let gate_dir = tmp.path().join("gate");
    std::fs::create_dir(&gate_dir).unwrap();
    let gate = machine(&gate_dir);
    let p_a = Prison::open_with(&tmp.path().join("login-a"), Ok(gate.clone())).unwrap();
    let p_b = Prison::open_with(&tmp.path().join("login-b"), Ok(gate.clone())).unwrap();
    let now = Instant::now();
    pair(&p_a, "runner-alpha", Provider::Personal, now);
    p_a.start_runner("runner-alpha", now).unwrap();

    // Active contention from second session
    let contention_err = p_b.reserve_cage(baseline()).unwrap_err();
    assert!(
        contention_err.contains("另一登录会话") && contention_err.contains("personal.lock"),
        "unexpected contention error: {contention_err}"
    );

    // Crash owner -> stale occupant residue names runner cleanly without leaking reservation hex
    drop(p_a);
    let recovered = after_crash(|| p_b.recovery_slot());
    assert_eq!(recovered.runner, "runner-alpha");
    let stale_err = p_b.reserve_cage(baseline()).unwrap_err();
    assert!(
        stale_err.contains("runner-alpha") && stale_err.contains("异常残留"),
        "unexpected stale error: {stale_err}"
    );
    let unconfirmed_err = p_b
        .recover_orphan(None, async { Ok(()) })
        .await
        .unwrap_err();
    assert!(
        unconfirmed_err.contains("runner-alpha") && unconfirmed_err.contains("personal.lock"),
        "unexpected unconfirmed recovery error: {unconfirmed_err}"
    );
    p_b.recover_orphan(Some(&recovered), async { Ok(()) })
        .await
        .unwrap();

    // Corrupted personal.lock contents produce clear Chinese diagnostic
    std::fs::write(&gate, b"not-a-valid-reservation-record").unwrap();
    let corrupt_err = p_b.reserve_cage(baseline()).unwrap_err();
    assert!(
        corrupt_err.contains("personal.lock") && corrupt_err.contains("损坏"),
        "unexpected corrupt error: {corrupt_err}"
    );
}

#[test]
fn egress_jitter_and_recovery_flap_keep_slot_frozen_until_confirmed_stop() {
    let tmp = tempfile::tempdir().unwrap();
    let prison = isolated(tmp.path());
    let now = Instant::now();
    let (_, grant) = pair(&prison, "vm-flap", Provider::Personal, now);
    prison.start_runner("vm-flap", now).unwrap();
    let tick = |generation, active, observed| Tick {
        runner_id: "vm-flap".into(),
        generation,
        active,
        observed,
        exit_code: None,
        head: None,
    };

    // Establish running lease
    assert!(
        prison
            .tick(tick(0, false, Some(baseline())), &grant.token, now)
            .unwrap()
            .run
    );
    // Single-tick jitter (None) trips breaker immediately
    assert!(
        !prison
            .tick(tick(1, true, None), &grant.token, now + Duration::from_secs(1))
            .unwrap()
            .run
    );
    assert_eq!(prison.views()[0].phase, Phase::Frozen);
    // Subsequent tick recovers to exact baseline while still active: MUST stay frozen!
    let flap_back = prison
        .tick(
            tick(1, true, Some(baseline())),
            &grant.token,
            now + Duration::from_secs(2),
        )
        .unwrap();
    assert!(!flap_back.run && flap_back.millis == 0);
    assert_eq!(prison.views()[0].phase, Phase::Frozen);
    assert!(prison.has_active());

    // Confirmed stop releases the frozen slot
    let stopped = prison
        .tick(
            tick(1, false, Some(baseline())),
            &grant.token,
            now + Duration::from_secs(3),
        )
        .unwrap();
    assert!(!stopped.run);
    assert!(!prison.has_active());

    // Cage check_cage also latches Frozen on ASN drift and stays blocked even if IP returns
    prison.reserve_cage(baseline()).unwrap();
    assert!(prison.check_cage(Some(baseline())).is_ok());
    let drift_err = prison
        .check_cage(Some(Egress {
            asn: 13335,
            ..baseline()
        }))
        .unwrap_err();
    assert_eq!(drift_err, egress::Breaker::Changed.message());
    assert!(prison.check_cage(Some(baseline())).is_err());
    assert_eq!(prison.cage_phase(), Some(Phase::Frozen));
}
