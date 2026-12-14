#![cfg(windows)]

#[path = "support/windows_stress.rs"]
mod stress;

use bridge_v4_desktop::{osc::AgentState, terminal::Terminals};
use portable_pty::CommandBuilder;
use std::{fs, sync::mpsc, thread, time::Duration};
use stress::{assert_handle_count_returns_to, in_isolated_test, process_handle_count};

// A separate Cargo test binary keeps OS work triggered by the parallel unit suite
// out of this process-wide handle count.
#[test]
fn file_and_process_handles_return_to_baseline_after_500_cycles() {
    if !in_isolated_test(
        "file_and_process_handles_return_to_baseline_after_500_cycles",
        Duration::from_secs(180),
    ) {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let fixture = dir.path().join("invalid-image.exe");
    fs::write(&fixture, b"fixture bytes").unwrap();
    let (tx, rx) = mpsc::channel();
    let terminals = Terminals::new(move |state| {
        if state.state == AgentState::Exited {
            let _ = tx.send(state);
        }
    });
    let cycle = |round: usize| {
        let file = fs::File::open(&fixture).unwrap();
        let copy = file.try_clone().unwrap();
        assert_eq!(copy.metadata().unwrap().len(), 13);

        let mut invalid = CommandBuilder::new(&fixture);
        invalid.cwd(dir.path());
        assert!(terminals.open(invalid).is_err());

        let stop = round % 2 == 1;
        let mut command = CommandBuilder::new("cmd.exe");
        command.cwd(dir.path());
        command.args(["/d", "/c", if stop { "pause" } else { "exit" }]);
        let id = terminals.open(command).unwrap();
        if stop {
            terminals.stop(Some(id)).unwrap();
        }
        let state = rx.recv_timeout(Duration::from_secs(10)).unwrap();
        assert_eq!(state.id, id);
        assert!(
            state.exit_code.is_some(),
            "cycle {round} lost the process result"
        );
    };
    for round in 0..8 {
        cycle(round);
    }
    thread::sleep(Duration::from_millis(100));
    let before = process_handle_count();
    for round in 0..500 {
        cycle(round);
        if round % 25 == 24 {
            assert_handle_count_returns_to(before);
        }
    }
    // Observe the same settled count across multiple samples, with no further work.
    for _ in 0..5 {
        thread::sleep(Duration::from_millis(20));
        assert_eq!(process_handle_count(), before);
    }
    eprintln!(
        "win32-handle-stress cycles=500 handles_before={before} handles_after={before} delta=0"
    );
}
