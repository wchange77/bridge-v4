use super::wait_for;
use bridge_v4_desktop::{egress::Egress, prisoner::Prison};
use std::{
    env, fs,
    os::unix::fs::PermissionsExt,
    path::Path,
    process::{Command, Stdio},
    sync::Barrier,
};

const ROOT: &str = "BRIDGE_SOAK_SLOT_FIXTURE";
const TEST: &str = "slots::twenty_personal_gate_boundary_groups";

fn fixed() -> Egress {
    Egress {
        ip: "8.8.4.4".parse().unwrap(),
        asn: 15169,
    }
}

#[tokio::test]
async fn twenty_personal_gate_boundary_groups() {
    if let Some(root) = env::var_os(ROOT) {
        let root = Path::new(&root);
        let owner =
            Prison::open_isolated(&root.join("crashed"), &root.join("personal.lock")).unwrap();
        owner.reserve_cage(fixed()).unwrap();
        fs::write(root.join("armed"), b"ok").unwrap();
        loop {
            std::thread::park();
        }
    }
    for run in 0..20 {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path();
        fs::set_permissions(root, fs::Permissions::from_mode(0o700)).unwrap();
        let gate = root.join("personal.lock");
        let verify = Prison::open_isolated(&root.join("recovery"), &gate).unwrap();
        assert!(
            verify.reserve_cage(fixed()).is_err(),
            "missing gate round {run}"
        );
        fs::write(&gate, b"").unwrap();
        fs::set_permissions(&gate, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(
            verify.reserve_cage(fixed()).is_err(),
            "wide gate permissions round {run}"
        );
        fs::set_permissions(&gate, fs::Permissions::from_mode(0o600)).unwrap();
        fs::write(&gate, b"corrupted reservation").unwrap();
        assert!(
            verify.reserve_cage(fixed()).is_err(),
            "corruption round {run}"
        );
        fs::write(&gate, b"").unwrap();

        // Use a real SIGKILL before the owner's destructors can unlock or clear state.
        let mut child = Command::new(env::current_exe().unwrap())
            .args(["--exact", TEST, "--nocapture"])
            .env(ROOT, root)
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let ready = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            wait_for("crash fixture reservation", || {
                (fs::read(root.join("armed")).ok()?.as_slice() == b"ok").then_some(())
            });
            assert!(verify.reserve_cage(fixed()).is_err());
        }));
        child.kill().unwrap();
        assert!(!child.wait().unwrap().success());
        ready.unwrap();
        let old = wait_for("previous reservation on disk", || verify.recovery_slot());
        assert!(verify.has_recovery() && verify.reserve_cage(fixed()).is_err());
        assert!(
            verify
                .recover_orphan(None, async {
                    panic!("Cage cannot stop without confirmation")
                })
                .await
                .is_err()
        );
        assert!(
            verify
                .recover_orphan(Some(&old), async {
                    Err("fixture Cage stop did not confirm".into())
                })
                .await
                .is_err()
        );
        assert!(verify.reserve_cage(fixed()).is_err());
        verify
            .recover_orphan(Some(&old), async { Ok(()) })
            .await
            .unwrap();

        let racers: Vec<_> = (0..4)
            .map(|index| {
                Prison::open_isolated(&root.join(format!("login-{index}")), &gate).unwrap()
            })
            .collect();
        let barrier = Barrier::new(racers.len());
        let winners = std::thread::scope(|scope| {
            let starts: Vec<_> = racers
                .iter()
                .map(|candidate| {
                    scope.spawn(|| {
                        barrier.wait();
                        candidate.reserve_cage(fixed())
                    })
                })
                .collect();
            starts
                .into_iter()
                .map(|handle| handle.join().unwrap())
                .filter(Result::is_ok)
                .count()
        });
        assert_eq!(winners, 1, "one machine-wide slot in group {run}");
        assert_eq!(
            racers
                .iter()
                .filter(|candidate| candidate.has_active())
                .count(),
            1
        );
        drop(racers);
        let current = wait_for("new reservation", || verify.recovery_slot());
        assert_ne!(old, current);
        assert!(
            verify
                .recover_orphan(Some(&old), async {
                    panic!("stale confirmation reached Cage")
                })
                .await
                .is_err()
        );
        assert!(verify.reserve_cage(fixed()).is_err());
        verify
            .recover_orphan(Some(&current), async { Ok(()) })
            .await
            .unwrap();
        verify.reserve_cage(fixed()).unwrap();
    }
    println!(
        "Slots 20/20: missing, wide, corrupt, SIGKILL, 4-way contention, stale proof and unconfirmed Cage stop"
    );
}
