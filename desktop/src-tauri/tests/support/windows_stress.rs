use std::{
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessHandleCount};

pub(super) fn process_handle_count() -> u32 {
    let mut count = 0;
    // SAFETY: The current process pseudo-handle is always valid and needs no close.
    // count points to a writable DWORD.
    let ok = unsafe { GetProcessHandleCount(GetCurrentProcess(), &mut count) };
    assert_ne!(ok, 0, "{}", std::io::Error::last_os_error());
    count
}

pub(super) fn assert_handle_count_returns_to(expected: u32) {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let current = process_handle_count();
        if current == expected {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "handle count never returned to {expected}, last sample {current}"
        );
        thread::sleep(Duration::from_millis(10));
    }
}

pub(super) fn in_isolated_test(name: &str, timeout: Duration) -> bool {
    const MARKER: &str = "BRIDGE_DESKTOP_ISOLATED_WIN_TEST";
    if std::env::var(MARKER).as_deref() == Ok(name) {
        return true;
    }
    let exe = std::env::current_exe().unwrap();
    let mut child = std::process::Command::new(exe)
        .args(["--exact", name, "--nocapture"])
        .env(MARKER, name)
        .spawn()
        .unwrap();
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            assert!(status.success(), "{name} child exited with {status}");
            return false;
        }
        if Instant::now() >= deadline {
            child.kill().unwrap();
            child.wait().unwrap();
            panic!("{name} exceeded {timeout:?}");
        }
        thread::sleep(Duration::from_millis(20));
    }
}
