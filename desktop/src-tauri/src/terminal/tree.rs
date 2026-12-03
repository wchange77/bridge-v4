#[cfg(unix)]
use {portable_pty::Child, std::io};

#[cfg(unix)]
pub(super) struct ProcessTree(i32);

#[cfg(unix)]
impl ProcessTree {
    pub(super) fn new(child: &dyn Child) -> io::Result<Self> {
        let pid = child
            .process_id()
            .and_then(|pid| i32::try_from(pid).ok())
            .filter(|&pid| pid > 1);
        pid.map(Self)
            .ok_or_else(|| io::Error::other("PTY child has no process ID"))
    }

    pub(super) fn terminate(self) {
        #[cfg(target_os = "linux")]
        if let Ok(entries) = std::fs::read_dir("/proc") {
            for entry in entries.flatten() {
                if let Ok(pid) = entry.file_name().to_string_lossy().parse::<i32>()
                    && pid > 1
                    // SAFETY: getsid reads the kernel's session ID for a positive PID.
                    && unsafe { libc::getsid(pid) } == self.0
                {
                    // SAFETY: kill takes scalar values and pid passed the positive-ID check.
                    unsafe { libc::kill(pid, libc::SIGKILL) };
                }
            }
        }
        #[cfg(target_os = "macos")]
        if let Ok(table) = std::process::Command::new("/bin/ps")
            .args(["-axo", "pid=,ppid="])
            .output()
        {
            let rows: Vec<(i32, i32)> = String::from_utf8_lossy(&table.stdout)
                .lines()
                .filter_map(|line| {
                    let mut fields = line.split_whitespace();
                    Some((fields.next()?.parse().ok()?, fields.next()?.parse().ok()?))
                })
                .collect();
            let mut seen = std::collections::BTreeSet::from([self.0]);
            let mut descendants = vec![self.0];
            let mut index = 0;
            while index < descendants.len() {
                let parent = descendants[index];
                for &(pid, ppid) in &rows {
                    if ppid == parent && pid > 1 && seen.insert(pid) {
                        descendants.push(pid);
                    }
                }
                index += 1;
            }
            for &pid in descendants[1..].iter().rev() {
                // SAFETY: Descendant PIDs are positive and kill takes no pointers.
                unsafe { libc::kill(pid, libc::SIGKILL) };
            }
        }
        // SAFETY: The validated leader is >1, so its negation selects only its group.
        unsafe { libc::kill(-self.0, libc::SIGKILL) };
    }
}

#[cfg(windows)]
pub(super) use crate::process::WindowsJob as ProcessTree;
