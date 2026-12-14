use super::{ProcessTree, SpawnedPty};
use portable_pty::{CommandBuilder, PtySize};
use std::{
    env,
    ffi::{OsStr, OsString},
    io::{self, pipe},
    os::windows::{
        ffi::{OsStrExt, OsStringExt},
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::{Path, PathBuf},
    ptr::{NonNull, null, null_mut},
};
use windows_sys::Win32::{
    Foundation::{HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0},
    System::{
        SystemInformation::GetSystemDirectoryW,
        Threading::{
            CREATE_UNICODE_ENVIRONMENT, CreateProcessW, DeleteProcThreadAttributeList,
            EXTENDED_STARTUPINFO_PRESENT, GetExitCodeProcess, INFINITE,
            InitializeProcThreadAttributeList, LPPROC_THREAD_ATTRIBUTE_LIST,
            PROC_THREAD_ATTRIBUTE_JOB_LIST, PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE,
            PROCESS_INFORMATION, STARTF_USESTDHANDLES, STARTUPINFOEXW, UpdateProcThreadAttribute,
            WaitForSingleObject,
        },
    },
};

#[repr(C)]
struct Coord {
    x: i16,
    y: i16,
}

impl From<PtySize> for Coord {
    fn from(size: PtySize) -> Self {
        Self {
            x: size.cols as i16,
            y: size.rows as i16,
        }
    }
}

// Win32_System_Console is outside the existing windows-sys feature set.
// SAFETY: The kernel32 functions use the system ABI, repr(C) COORD and an opaque HPCON.
#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreatePseudoConsole(
        size: Coord,
        input: HANDLE,
        output: HANDLE,
        flags: u32,
        con: *mut HANDLE,
    ) -> i32;
    fn ResizePseudoConsole(con: HANDLE, size: Coord) -> i32;
    fn ClosePseudoConsole(con: HANDLE);
}

pub(super) struct ConPty {
    handle: NonNull<std::ffi::c_void>,
    size: PtySize,
}

// SAFETY: A pseudoconsole has no thread affinity. Its sole owner requires exclusive
// access to resize or close it, and the session mutex serializes those operations.
unsafe impl Send for ConPty {}

impl ConPty {
    pub(super) fn resize(&mut self, size: PtySize) -> io::Result<()> {
        if self.size != size {
            // SAFETY: This unique pseudoconsole handle remains open during the call.
            check_hresult(unsafe { ResizePseudoConsole(self.handle.as_ptr(), size.into()) })?;
            self.size = size;
        }
        Ok(())
    }
}

impl Drop for ConPty {
    fn drop(&mut self) {
        // SAFETY: The handle came from CreatePseudoConsole and has exactly one owner.
        unsafe { ClosePseudoConsole(self.handle.as_ptr()) };
    }
}

fn check_hresult(result: i32) -> io::Result<()> {
    if result >= 0 {
        Ok(())
    } else if result as u32 >> 16 == 0x8007 {
        Err(io::Error::from_raw_os_error(result & 0xffff))
    } else {
        Err(io::Error::other(format!("ConPTY HRESULT {result:#010x}")))
    }
}

pub(super) fn spawn(command: CommandBuilder, size: PtySize) -> io::Result<SpawnedPty> {
    let launch = Launch::new(&command)?;
    let tree = ProcessTree::new()?;
    let (input, writer) = pipe()?;
    let (reader, output) = pipe()?;
    let mut handle = null_mut();
    // SAFETY: Both synchronous pipe ends stay open through the call. The stack slot
    // receives the owned pseudoconsole handle on success.
    check_hresult(unsafe {
        CreatePseudoConsole(
            size.into(),
            input.as_raw_handle(),
            output.as_raw_handle(),
            0,
            &mut handle,
        )
    })?;
    let handle =
        NonNull::new(handle).ok_or_else(|| io::Error::other("ConPTY returned no handle"))?;
    let master = ConPty { handle, size };
    drop((input, output));

    let process = match launch.spawn(&master, &tree) {
        Ok(process) => process,
        Err(error) => {
            // Older ConHost builds can block closing a pseudoconsole with an
            // undrained pipe. Disconnect both pipes before dropping the owner.
            drop((reader, writer));
            return Err(error);
        }
    };
    Ok(SpawnedPty {
        master,
        reader: Box::new(reader),
        writer: Box::new(writer),
        tree,
        wait: Box::new(move || {
            let handle = process.as_raw_handle();
            // SAFETY: The closure owns the process handle for the entire wait.
            if unsafe { WaitForSingleObject(handle, INFINITE) } != WAIT_OBJECT_0 {
                return None;
            }
            let mut code = 0;
            // SAFETY: The process handle is still open and code is a writable DWORD.
            (unsafe { GetExitCodeProcess(handle, &mut code) } != 0).then_some(code)
        }),
    })
}

struct Launch {
    application: Vec<u16>,
    command_line: Vec<u16>,
    cwd: Option<Vec<u16>>,
    environment: Vec<u16>,
}

impl Launch {
    fn new(command: &CommandBuilder) -> io::Result<Self> {
        let (program, args) = match command.get_argv().split_first() {
            Some((program, args)) => (find_program(command, program)?, args),
            None => (
                find_program(command, OsStr::new(&command.get_shell()))?,
                &[][..],
            ),
        };

        let batch = program
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("bat") || ext.eq_ignore_ascii_case("cmd"));
        let (application, mut command_line) = if batch {
            let script = user_path(&program);
            if script
                .encode_wide()
                .any(|unit| matches!(unit, 0 | 10 | 13 | 34 | 37))
            {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "Invalid batch file path",
                ));
            }
            let mut line = r#"cmd.exe /d /e:on /v:off /c ""#.encode_utf16().collect();
            quote_arg(&script, &mut line, true)?;
            (wide_z(system_cmd()?.as_os_str())?, line)
        } else {
            let application = wide_z(program.as_os_str())?;
            let mut line = Vec::new();
            quote_arg(program.as_os_str(), &mut line, false)?;
            (application, line)
        };
        for arg in args {
            command_line.push(b' ' as u16);
            quote_arg(arg, &mut command_line, batch)?;
        }
        if batch {
            command_line.push(b'"' as u16);
        }
        command_line.push(0);

        let cwd = command
            .get_cwd()
            .map(OsString::as_os_str)
            .or_else(|| {
                command
                    .get_env("USERPROFILE")
                    .filter(|p| Path::new(p).is_dir())
            })
            .map(|p| std::path::absolute(p).and_then(|p| wide_z(p.as_os_str())))
            .transpose()?;

        let mut pairs: Vec<_> = command
            .iter_full_env_as_str()
            .map(|(key, value)| (key.into(), value.into()))
            .collect::<Vec<(OsString, OsString)>>();
        for (key, _) in env::vars_os() {
            if let Some(value) = command.get_env(&key)
                && (key.to_str().is_none() || value.to_str().is_none())
            {
                pairs.push((key, value.to_owned()));
            }
        }
        pairs.sort_by_cached_key(|(key, _)| key.to_string_lossy().to_uppercase());
        let mut environment = Vec::new();
        for (key, value) in pairs {
            let units: Vec<_> = key.encode_wide().collect();
            // Windows carries per-drive working directories in hidden =X: variables.
            let drive_var = units.len() == 3
                && units[0] == b'=' as u16
                && units[1] <= 127
                && (units[1] as u8).is_ascii_alphabetic()
                && units[2] == b':' as u16;
            // cmd.exe can leave shell-local entries such as =ExitCode in the environment.
            if !drive_var && units.first() == Some(&(b'=' as u16)) {
                continue;
            }
            if units.is_empty()
                || units.contains(&0)
                || (!drive_var && units.contains(&(b'=' as u16)))
            {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "Invalid environment name",
                ));
            }
            environment.extend(key.encode_wide());
            environment.push(b'=' as u16);
            environment.extend(wide_z(&value)?);
        }
        if environment.is_empty() {
            environment.push(0);
        }
        environment.push(0);
        Ok(Self {
            application,
            command_line,
            cwd,
            environment,
        })
    }

    fn spawn(mut self, con: &ConPty, tree: &ProcessTree) -> io::Result<OwnedHandle> {
        let job = [tree.handle()];
        let mut attrs = Attributes::new()?;
        // SAFETY: The pseudoconsole attribute takes the open HPCON value itself. The
        // job-list attribute takes a pointer to the array, whose elements remain
        // open until the list drops. The kernel assigns the job before child code runs.
        unsafe {
            attrs.set(
                PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE,
                con.handle.as_ptr().cast_const(),
                size_of::<HANDLE>(),
            )?;
            attrs.set(
                PROC_THREAD_ATTRIBUTE_JOB_LIST,
                job.as_ptr().cast(),
                size_of_val(&job),
            )?;
        }
        let mut startup = STARTUPINFOEXW {
            lpAttributeList: attrs.list,
            ..Default::default()
        };
        startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
        startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
        startup.StartupInfo.hStdInput = INVALID_HANDLE_VALUE;
        startup.StartupInfo.hStdOutput = INVALID_HANDLE_VALUE;
        startup.StartupInfo.hStdError = INVALID_HANDLE_VALUE;
        let mut process = PROCESS_INFORMATION::default();
        // SAFETY: All strings are NUL-terminated, the command line is writable and
        // the environment is double-NUL-terminated. The attribute list, its values
        // and the referenced console and job outlive CreateProcessW.
        if unsafe {
            CreateProcessW(
                self.application.as_ptr(),
                self.command_line.as_mut_ptr(),
                null(),
                null(),
                0,
                EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT,
                self.environment.as_ptr().cast(),
                self.cwd.as_ref().map_or(null(), |path| path.as_ptr()),
                &startup.StartupInfo,
                &mut process,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: On success CreateProcessW transfers independent owned handles for
        // the main thread and the process. Both are converted before returning.
        let (_thread, process) = unsafe {
            (
                OwnedHandle::from_raw_handle(process.hThread),
                OwnedHandle::from_raw_handle(process.hProcess),
            )
        };
        Ok(process)
    }
}

struct Attributes {
    list: LPPROC_THREAD_ATTRIBUTE_LIST,
    _storage: Vec<usize>,
}

impl Attributes {
    fn new() -> io::Result<Self> {
        let mut bytes = 0;
        // SAFETY: A null list queries the required size through the writable slot.
        unsafe { InitializeProcThreadAttributeList(null_mut(), 2, 0, &mut bytes) };
        if bytes == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut storage = vec![0usize; bytes.div_ceil(size_of::<usize>())];
        let list = storage.as_mut_ptr().cast();
        // SAFETY: The word-aligned storage covers the complete requested allocation.
        if unsafe { InitializeProcThreadAttributeList(list, 2, 0, &mut bytes) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self {
            list,
            _storage: storage,
        })
    }

    // The attribute list borrows its values until the list is no longer used.
    unsafe fn set(
        &mut self,
        attribute: u32,
        data: *const std::ffi::c_void,
        bytes: usize,
    ) -> io::Result<()> {
        // SAFETY: The list was initialized and the caller provides the attribute-specific value.
        if unsafe {
            UpdateProcThreadAttribute(
                self.list,
                0,
                attribute as usize,
                data,
                bytes,
                null_mut(),
                null(),
            )
        } != 0
        {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }
}

impl Drop for Attributes {
    fn drop(&mut self) {
        // SAFETY: Initialization succeeded and the backing allocation is still live.
        unsafe { DeleteProcThreadAttributeList(self.list) };
    }
}

fn find_program(command: &CommandBuilder, program: &OsStr) -> io::Result<PathBuf> {
    let path = Path::new(program);
    let extensions = command
        .get_env("PATHEXT")
        .and_then(OsStr::to_str)
        .unwrap_or(".EXE;.CMD;.BAT");
    let candidates = |base: PathBuf| {
        let add_extensions = base.extension().is_none();
        std::iter::once(base.clone()).chain(
            extensions
                .split(';')
                .filter_map(|ext| ext.strip_prefix('.'))
                .filter(move |_| add_extensions)
                .filter(|ext| !ext.is_empty() && ext.bytes().all(|b| b.is_ascii_alphanumeric()))
                .map(move |ext| base.with_extension(ext)),
        )
    };
    let mut paths = command
        .get_env("PATH")
        .into_iter()
        .flat_map(env::split_paths);
    let found = if path.components().count() > 1 || path.has_root() {
        candidates(path.to_owned()).find(|candidate| candidate.is_file())
    } else {
        paths.find_map(|dir| candidates(dir.join(path)).find(|candidate| candidate.is_file()))
    };
    let path = found
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "Terminal program not found"))?;
    std::fs::canonicalize(path)
}

fn system_cmd() -> io::Result<PathBuf> {
    let mut path = [0; 260];
    // SAFETY: The UTF-16 buffer is writable for the advertised number of elements.
    let len = unsafe { GetSystemDirectoryW(path.as_mut_ptr(), path.len() as u32) } as usize;
    if len == 0 || len >= path.len() {
        return Err(io::Error::last_os_error());
    }
    Ok(PathBuf::from(OsString::from_wide(&path[..len])).join("cmd.exe"))
}

fn user_path(path: &Path) -> OsString {
    let units: Vec<u16> = path.as_os_str().encode_wide().collect();
    const PREFIX: &[u16] = &[92, 92, 63, 92];
    let plain = units.strip_prefix(PREFIX).unwrap_or(&units);
    if plain.starts_with(&[85, 78, 67, 92]) {
        return OsString::from_wide(&[&[92, 92], &plain[4..]].concat());
    }
    OsString::from_wide(plain)
}

fn wide_z(value: &OsStr) -> io::Result<Vec<u16>> {
    let mut wide: Vec<_> = value.encode_wide().collect();
    if wide.contains(&0) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "Embedded NUL"));
    }
    wide.push(0);
    Ok(wide)
}

fn quote_arg(arg: &OsStr, line: &mut Vec<u16>, batch: bool) -> io::Result<()> {
    const BACKSLASH: u16 = b'\\' as u16;
    const QUOTE: u16 = b'"' as u16;
    const PERCENT: u16 = b'%' as u16;
    let units: Vec<_> = arg.encode_wide().collect();
    if units.contains(&0) || (batch && units.iter().any(|unit| matches!(unit, 10 | 13))) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Invalid Windows argument",
        ));
    }
    let quoted = batch
        || units.is_empty()
        || units
            .iter()
            .any(|unit| matches!(*unit, 9..=13 | 32 | QUOTE));
    if !quoted {
        line.extend(units);
        return Ok(());
    }
    line.push(QUOTE);
    let mut slashes = 0;
    for unit in units {
        if unit == BACKSLASH {
            slashes += 1;
        } else {
            let escaping_quote = unit == QUOTE;
            line.extend(std::iter::repeat_n(
                BACKSLASH,
                slashes * (1 + usize::from(escaping_quote)),
            ));
            if escaping_quote {
                line.push(if batch { QUOTE } else { BACKSLASH });
            } else if batch && unit == PERCENT {
                // As in std::process, an empty cmd.exe substring prevents %VAR% expansion.
                line.extend("%%cd:~,".encode_utf16());
            }
            line.push(unit);
            slashes = 0;
        }
    }
    line.extend(std::iter::repeat_n(BACKSLASH, slashes * 2));
    line.push(QUOTE);
    Ok(())
}
