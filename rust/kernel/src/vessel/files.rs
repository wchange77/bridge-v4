//! Shared project files stay under descriptor-anchored project directories.
#[cfg(target_os = "linux")]
use std::ffi::{CStr, CString};
#[cfg(target_os = "linux")]
use std::fs::{self, Metadata};
use std::fs::File;
#[cfg(target_os = "linux")]
use std::io::Write;
use std::io;
#[cfg(target_os = "linux")]
use std::os::fd::{AsRawFd, FromRawFd};
#[cfg(target_os = "linux")]
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::pin::Pin;
use std::task::{Context, Poll, ready};
use std::time::Duration;

use axum::body::Body;
use bytes::{Bytes, BytesMut};
use http_body::{Body as HttpBody, Frame, SizeHint};
use http_body_util::BodyExt;
#[cfg(target_os = "linux")]
use serde_json::json;
use serde_json::Value;
use tokio::io::{AsyncRead, AsyncWriteExt, BufWriter, ReadBuf};

use crate::members::registry::{Level, level, project_key, valid_project};
#[cfg(target_os = "linux")]
use crate::sign;
use super::paths::sensitive_component;

pub(crate) const MAX_BYTES: u64 = 2 * 1024 * 1024 * 1024;
pub(crate) const UPLOAD_DEADLINE: Duration = Duration::from_secs(15 * 60);
const CHUNK: usize = 256 * 1024;
#[cfg(target_os = "linux")]
const MAX_ENTRIES: usize = 1_000;
const TRASH: &str = "_dup_待删除";
const UPLOAD: &str = ".vessel-upload-";

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Error { Denied, Path, Missing, Limit, Conflict, BadBody, TimedOut, Unavailable }

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        #[cfg(unix)]
        match e.raw_os_error() {
            Some(libc::ENOENT | libc::ELOOP | libc::ENOTDIR) => return Self::Missing,
            Some(libc::EEXIST | libc::EXDEV) => return Self::Conflict,
            _ => {}
        }
        match e.kind() {
            io::ErrorKind::NotFound => Self::Missing,
            io::ErrorKind::AlreadyExists => Self::Conflict,
            _ => Self::Unavailable,
        }
    }
}

pub(crate) fn authorize<'a>(d: &'a Value, member: &str, project: &str, path: &str, write: bool) -> Result<&'a str, Error> {
    let key = project_key(d, project).filter(|k| valid_project(k) && safe_name(k)).ok_or(Error::Denied)?;
    let level = level(d, member, key).ok_or(Error::Denied)?;
    if write && !(matches!(level, Level::Merge | Level::Owner)
        || level == Level::Handback && Level::owns_handback(member, path))
    {
        return Err(Error::Denied);
    }
    parts(path)?;
    Ok(key)
}

fn safe_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 255 && !matches!(name, "." | "..")
        && !name.eq_ignore_ascii_case(TRASH) && !name.starts_with(UPLOAD)
        && !name.contains(['/', '\\']) && !name.chars().any(char::is_control)
        && !sensitive_component(name)
}

fn parts(path: &str) -> Result<Vec<&str>, Error> {
    let parts: Vec<_> = if path.is_empty() { Vec::new() } else { path.split('/').collect() };
    if path.len() > 4096 || parts.iter().any(|p| !safe_name(p)) { return Err(Error::Path); }
    Ok(parts)
}

#[cfg(target_os = "linux")]
fn open_at(dir: &File, name: &str, flags: libc::c_int, mode: libc::mode_t) -> io::Result<File> {
    let name = CString::new(name)?;
    let flags = flags | libc::O_CLOEXEC | libc::O_NOFOLLOW | libc::O_NONBLOCK;
    // SAFETY: `dir` holds a live descriptor and `name` is a live NUL-terminated string.
    let fd = unsafe { libc::openat(dir.as_raw_fd(), name.as_ptr(), flags, mode) };
    if fd < 0 { return Err(io::Error::last_os_error()); }
    // SAFETY: `openat` transferred ownership of this new descriptor to this `File`.
    Ok(unsafe { File::from_raw_fd(fd) })
}

#[cfg(target_os = "linux")]
fn at_fd(dir: &File) -> String { format!("/proc/self/fd/{}", dir.as_raw_fd()) }
#[cfg(target_os = "linux")]
fn regular(meta: &Metadata) -> bool { meta.is_file() && meta.nlink() == 1 }

#[cfg(target_os = "linux")]
fn directory(dir: &File, name: &str) -> io::Result<File> {
    open_at(dir, name, libc::O_RDONLY | libc::O_DIRECTORY, 0)
}

#[cfg(target_os = "linux")]
fn project_dir(root: &Path, project: &str) -> Result<File, Error> {
    use std::path::Component;
    if !safe_name(project) || !root.is_absolute() { return Err(Error::Path); }
    let mut dir = File::open("/")?;
    for part in root.components().skip(1) {
        let Component::Normal(name) = part else { return Err(Error::Path); };
        dir = directory(&dir, name.to_str().ok_or(Error::Path)?)?;
    }
    Ok(directory(&dir, project)?)
}

#[cfg(target_os = "linux")]
fn walk(mut dir: File, parents: &[&str]) -> Result<File, Error> {
    for name in parents { dir = directory(&dir, name)?; }
    Ok(dir)
}

#[cfg(target_os = "linux")]
fn entry(root: &Path, project: &str, path: &str) -> Result<File, Error> {
    let dir = project_dir(root, project)?;
    let parts = parts(path)?;
    match parts.split_last() {
        None => Ok(dir),
        Some((name, parents)) => Ok(open_at(&walk(dir, parents)?, name, libc::O_PATH, 0)?),
    }
}

#[cfg(target_os = "linux")]
pub(crate) fn metadata(root: &Path, project: &str, path: &str) -> Result<Value, Error> {
    let entry = entry(root, project, path)?;
    let meta = entry.metadata()?;
    if regular(&meta) {
        return Ok(json!({"ok":true, "project":project, "path":path, "kind":"file", "size":meta.len()}));
    }
    if !meta.is_dir() { return Err(Error::Missing); }
    let mut rows = Vec::new();
    for (idx, item) in fs::read_dir(at_fd(&entry))?.take(MAX_ENTRIES + 1).enumerate() {
        if idx == MAX_ENTRIES { return Err(Error::Limit); }
        let item = item?;
        let name = item.file_name();
        let Some(name) = name.to_str().filter(|s| safe_name(s)) else { continue; };
        let meta = item.metadata()?;
        if meta.is_dir() || regular(&meta) {
            rows.push((name.to_owned(), if meta.is_dir() { "directory" } else { "file" }, meta.is_file().then(|| meta.len())));
        }
    }
    rows.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    let entries: Vec<_> = rows.into_iter().map(|(name, kind, size)| json!({"name":name,"kind":kind,"size":size})).collect();
    Ok(json!({"ok":true, "project":project, "path":path, "kind":"directory", "entries":entries}))
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn metadata(_root: &Path, _project: &str, _path: &str) -> Result<Value, Error> {
    Err(Error::Unavailable)
}

#[cfg(target_os = "linux")]
pub(crate) fn download(root: &Path, project: &str, path: &str) -> Result<(File, u64), Error> {
    let entry = entry(root, project, path)?;
    let meta = entry.metadata()?;
    if !regular(&meta) { return Err(Error::Missing); }
    if meta.len() > MAX_BYTES { return Err(Error::Limit); }
    Ok((File::open(at_fd(&entry))?, meta.len()))
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn download(_root: &Path, _project: &str, _path: &str) -> Result<(File, u64), Error> {
    Err(Error::Unavailable)
}

pub(crate) fn download_body(file: File, size: u64, permit: tokio::sync::OwnedSemaphorePermit) -> Body {
    let cap = size.min(CHUNK as u64) as usize;
    let mut file = tokio::fs::File::from_std(file);
    file.set_max_buf_size(cap.max(1));
    Body::new(Download { file, buf: BytesMut::with_capacity(cap), left: size, _permit: permit })
}

struct Download {
    file: tokio::fs::File,
    buf: BytesMut,
    left: u64,
    _permit: tokio::sync::OwnedSemaphorePermit,
}

impl HttpBody for Download {
    type Data = Bytes;
    type Error = io::Error;

    fn poll_frame(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<io::Result<Frame<Bytes>>>> {
        let this = self.get_mut();
        let left = this.left;
        if left == 0 { return Poll::Ready(None); }
        let want = left.min(CHUNK as u64) as usize;
        if this.buf.capacity() < want {
            this.buf.reserve(want);
        }
        let spare = this.buf.spare_capacity_mut();
        let cap = spare.len().min(want);
        let mut read_buf = ReadBuf::uninit(&mut spare[..cap]);
        ready!(Pin::new(&mut this.file).poll_read(cx, &mut read_buf))?;
        let n = read_buf.filled().len();
        if n == 0 {
            this.left = 0;
            return Poll::Ready(Some(Err(io::ErrorKind::UnexpectedEof.into())));
        }
        // SAFETY: `poll_read` initialized the first `n` bytes of `spare[..cap]`, and `this.buf` starts empty.
        unsafe { this.buf.set_len(n); }
        let chunk = this.buf.split().freeze();
        this.left -= n as u64;
        Poll::Ready(Some(Ok(Frame::data(chunk))))
    }

    fn size_hint(&self) -> SizeHint { SizeHint::with_exact(self.left) }
}

#[cfg(target_os = "linux")]
pub(crate) struct Upload {
    dir: File,
    temp: CString,
    dest: CString,
}

#[cfg(target_os = "linux")]
impl Upload {
    pub(crate) fn begin(root: &Path, project: &str, path: &str) -> Result<(Self, File), Error> {
        let parts = parts(path)?;
        let (name, parents) = parts.split_last().ok_or(Error::Path)?;
        let dir = walk(project_dir(root, project)?, parents)?;
        let tmp = format!("{UPLOAD}{}", sign::hex(&sign::random(16)));
        let temp = CString::new(tmp.as_bytes()).map_err(|_| Error::Path)?;
        let dest = CString::new(*name).map_err(|_| Error::Path)?;
        let file = open_at(&dir, &tmp, libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL, 0o600)?;
        Ok((Self { dir, temp, dest }, file))
    }

    pub(crate) fn commit(&self) -> Result<(), Error> {
        rename_new(&self.dir, &self.temp, &self.dir, &self.dest)?;
        Ok(self.dir.sync_all()?)
    }
}

#[cfg(target_os = "linux")]
impl Drop for Upload {
    fn drop(&mut self) {
        // This name is reserved for this request's staging file.
        // SAFETY: `self.dir` and the NUL-terminated `self.temp` live through the call.
        unsafe { libc::unlinkat(self.dir.as_raw_fd(), self.temp.as_ptr(), 0) };
    }
}

#[cfg(not(target_os = "linux"))]
pub(crate) struct Upload;

#[cfg(not(target_os = "linux"))]
impl Upload {
    pub(crate) fn begin(_root: &Path, _project: &str, _path: &str) -> Result<(Self, File), Error> {
        Err(Error::Unavailable)
    }

    pub(crate) fn commit(&self) -> Result<(), Error> {
        Err(Error::Unavailable)
    }
}

pub(crate) async fn stream_upload(
    (staged, file): (Upload, File), body: Body, declared: Option<u64>, deadline: Duration,
) -> Result<(Upload, u64), Error> {
    let size = tokio::time::timeout(deadline, stream_limited(file, body, declared, MAX_BYTES))
        .await.map_err(|_| Error::TimedOut)??;
    Ok((staged, size))
}

async fn stream_limited(file: File, mut body: Body, declared: Option<u64>, limit: u64) -> Result<u64, Error> {
    if declared.is_some_and(|size| size > limit) { return Err(Error::Limit); }
    let mut file = tokio::fs::File::from_std(file);
    let buf_cap = declared.map_or(CHUNK, |size| size.min(CHUNK as u64) as usize);
    file.set_max_buf_size(buf_cap.max(1));
    let mut writer = BufWriter::with_capacity(buf_cap, file);
    let mut count = 0_u64;
    loop {
        let Some(frame) = tokio::time::timeout(Duration::from_secs(30), body.frame()).await.map_err(|_| Error::TimedOut)? else { break; };
        let frame = frame.map_err(|_| Error::BadBody)?;
        let Ok(bytes) = frame.into_data() else { continue; };
        count = count.checked_add(bytes.len() as u64).filter(|n| *n <= limit).ok_or(Error::Limit)?;
        if declared.is_some_and(|size| count > size) { return Err(Error::BadBody); }
        if !bytes.is_empty() {
            writer.write_all(&bytes).await?;
        }
    }
    if declared.is_some_and(|n| n != count) { return Err(Error::BadBody); }
    writer.flush().await?;
    writer.into_inner().sync_all().await?;
    Ok(count)
}

#[cfg(target_os = "linux")]
fn rename_new(from: &File, name: &CStr, to: &File, dest: &CStr) -> io::Result<()> {
    // SAFETY: both descriptors and both NUL-terminated names live through the call.
    let result = unsafe { libc::renameat2(from.as_raw_fd(), name.as_ptr(), to.as_raw_fd(), dest.as_ptr(), libc::RENAME_NOREPLACE as _) };
    if result == 0 { Ok(()) } else { Err(io::Error::last_os_error()) }
}

#[cfg(target_os = "linux")]
fn mkdir_at(parent: &File, name: &str) -> io::Result<()> {
    let name = CString::new(name)?;
    // SAFETY: `parent` and the NUL-terminated `name` live through the call.
    let result = unsafe { libc::mkdirat(parent.as_raw_fd(), name.as_ptr(), 0o700) };
    if result == 0 { Ok(()) } else { Err(io::Error::last_os_error()) }
}

#[cfg(target_os = "linux")]
pub(crate) fn trash(root: &Path, project: &str, path: &str, member: &str) -> Result<Value, Error> {
    let parts = parts(path)?;
    let (name, parents) = parts.split_last().ok_or(Error::Path)?;
    let project_dir = project_dir(root, project)?;
    let source = walk(project_dir.try_clone()?, parents)?;
    let meta = open_at(&source, name, libc::O_PATH, 0)?.metadata()?;
    if !regular(&meta) { return Err(Error::Missing); }
    let name = CString::new(*name).map_err(|_| Error::Path)?;
    match mkdir_at(&project_dir, TRASH) {
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
        result => result?,
    }
    let trash = directory(&project_dir, TRASH)?;
    if trash.metadata()?.dev() != meta.dev() { return Err(Error::Conflict); }
    let id = sign::hex(&sign::random(16));
    mkdir_at(&trash, &id)?;
    let item = directory(&trash, &id)?;
    let now = sign::now();
    let record = json!({"id":id,"project":project,"path":path,"size":null,"member":member,
        "created_at":now,"recover_until":now+30*86_400,"payload":format!("{TRASH}/{id}/payload")});
    // Keep the recovery path durable even if finalizing the moved payload is interrupted.
    write_manifest(&item, "manifest.json", &record)?;
    item.sync_all()?;
    trash.sync_all()?;
    project_dir.sync_all()?;
    move_to_trash(&source, &name, &item, record)
}

#[cfg(target_os = "linux")]
fn write_manifest(dir: &File, name: &str, record: &Value) -> io::Result<()> {
    let mut file = open_at(dir, name, libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL, 0o600)?;
    writeln!(&mut file, "{record}")?;
    file.sync_all()
}

#[cfg(target_os = "linux")]
fn move_to_trash(source: &File, name: &CStr, item: &File, record: Value) -> Result<Value, Error> {
    rename_new(source, name, item, c"payload")?;
    finish_trash_move(source, name, item, record)
}

#[cfg(target_os = "linux")]
fn finish_trash_move(source: &File, name: &CStr, item: &File, mut record: Value) -> Result<Value, Error> {
    let actual = open_at(item, "payload", libc::O_PATH, 0)?.metadata()?;
    let is_regular = regular(&actual);
    let restore = if is_regular { Ok(()) } else { rename_new(item, c"payload", source, name) };
    // Persist the quarantined payload even if a writer occupied the original name.
    let item_sync = item.sync_all();
    let source_sync = source.sync_all();
    item_sync?;
    source_sync?;
    restore?;
    if !is_regular { return Err(Error::Missing); }
    record["size"] = json!(actual.len());
    write_manifest(item, "manifest.next", &record)?;
    let dir = at_fd(item);
    fs::rename(format!("{dir}/manifest.next"), format!("{dir}/manifest.json"))?;
    item.sync_all()?;
    Ok(record)
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn trash(_root: &Path, _project: &str, _path: &str, _member: &str) -> Result<Value, Error> {
    Err(Error::Unavailable)
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    struct Temp(std::path::PathBuf);
    impl Temp {
        fn new() -> Self {
            let base = std::env::temp_dir();
            let root = base.join(format!("vessel-files-{}", sign::hex(&sign::random(8))));
            fs::create_dir_all(root.join("alpha/handback/alice")).unwrap();
            Self(root)
        }
    }
    impl Drop for Temp { fn drop(&mut self) { let _ = fs::remove_dir_all(&self.0); } }

    #[test]
    fn acl_unsafe_names_and_descriptor_boundary() {
        let tmp = Temp::new();
        let root = &tmp.0;
        let alpha = root.join("alpha");
        fs::write(root.join("outside"), b"outside fixture").unwrap();
        symlink(root, alpha.join("escape-dir")).unwrap();
        symlink(root.join("outside"), alpha.join("escape-file")).unwrap();
        fs::hard_link(root.join("outside"), alpha.join("hard")).unwrap();
        symlink(root, root.join("beta")).unwrap();
        fs::create_dir(alpha.join(".gemini")).unwrap();
        for path in ["../outside", "a/../outside", "/outside", "a//b", "a\\b", ".vessel-upload-hidden",
                    ".env", "safe/OAUTH_CREDS.JSON", "cert.pem", "secret.key", "id_rsa", ".gemini/x"] {
            assert_eq!(Upload::begin(root, "alpha", path).err(), Some(Error::Path), "{path}");
        }
        for path in ["escape-dir/outside", "escape-file", "hard"] {
            assert_eq!(download(root, "alpha", path).unwrap_err(), Error::Missing, "{path}");
        }
        assert_eq!(metadata(root, "beta", "").unwrap_err(), Error::Missing);
        assert_eq!(metadata(root, "alpha", "").unwrap()["entries"].as_array().unwrap().len(), 1);
        let d = json!({"members":{"alice":{"role":"member","status":"active"}}, "projects":{"alpha":{},"beta":{},"gamma":{}},
            "grants":{"alice":{"alpha":"handback","beta":"ro"}}});
        assert_eq!(authorize(&d, "alice", "gamma", "", false), Err(Error::Denied));
        assert_eq!(authorize(&d, "alice", "alpha", "handback/alice-other/work", true), Err(Error::Denied));
        assert_eq!(authorize(&d, "alice", "beta", "work", true), Err(Error::Denied));
        assert_eq!(authorize(&d, "alice", "ALPHA", "handback/alice/work", true), Ok("alpha"));
        assert_eq!(fs::read(root.join("outside")).unwrap(), b"outside fixture");
    }

    #[tokio::test]
    async fn bounded_streams_and_cancelled_uploads() {
        struct Chunks(std::collections::VecDeque<Result<Frame<Bytes>, io::Error>>);
        impl HttpBody for Chunks {
            type Data = Bytes;
            type Error = io::Error;
            fn poll_frame(mut self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Option<Result<Frame<Bytes>, io::Error>>> {
                Poll::Ready(self.0.pop_front())
            }
        }
        let fixture = |frames: &[&'static [u8]]| Body::new(Chunks(frames.iter().map(|b| Ok(Frame::data(Bytes::from_static(b)))).collect()));
        let tmp = Temp::new();
        let root = &tmp.0;
        let prepare = || Upload::begin(root, "alpha", "payload.bin").unwrap();
        let (upload, file) = prepare();
        assert_eq!(stream_limited(file, fixture(&[b"a", b"bc"]), None, 2).await, Err(Error::Limit));
        drop(upload);
        let (upload, file) = prepare();
        assert_eq!(stream_limited(file, fixture(&[b"ab"]), Some(3), 3).await, Err(Error::BadBody));
        drop(upload);
        assert_eq!(fs::read_dir(root.join("alpha")).unwrap().count(), 1);
        let (upload, file) = prepare();
        assert_eq!(stream_limited(file, fixture(&[b"a", b"bc"]), Some(3), 3).await, Ok(3));
        upload.commit().unwrap();
        let (another, file) = prepare();
        assert_eq!(stream_limited(file, Body::from("x"), Some(MAX_BYTES + 1), MAX_BYTES).await, Err(Error::Limit));
        assert_eq!(another.commit(), Err(Error::Conflict));
        let (file, size) = download(root, "alpha", "payload.bin").unwrap();
        let permit = std::sync::Arc::new(tokio::sync::Semaphore::new(1)).try_acquire_owned().unwrap();
        let got = download_body(file, size, permit).collect().await.unwrap().to_bytes();
        assert_eq!(got, b"abc".as_slice());
    }

    #[tokio::test]
    async fn slow_uploads_release_all_slots_and_unlink_staging() {
        use std::sync::Arc;
        use tokio::{sync::Semaphore, time::{Instant, Sleep, sleep}};

        struct Drip(Pin<Box<Sleep>>);
        impl HttpBody for Drip {
            type Data = Bytes;
            type Error = io::Error;
            fn poll_frame(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<io::Result<Frame<Bytes>>>> {
                ready!(self.0.as_mut().poll(cx));
                self.0.as_mut().reset(Instant::now() + Duration::from_millis(5));
                Poll::Ready(Some(Ok(Frame::data(Bytes::from_static(b"a")))))
            }
        }

        let tmp = Temp::new();
        let slots = Arc::new(Semaphore::new(8));
        let mut requests = tokio::task::JoinSet::new();
        for n in 0..8 {
            let stage = Upload::begin(&tmp.0, "alpha", &format!("payload-{n}")).unwrap();
            let slot = slots.clone().try_acquire_owned().unwrap();
            requests.spawn(async move {
                let _slot = slot;
                let body = Body::new(Drip(Box::pin(sleep(Duration::ZERO))));
                stream_upload(stage, body, None, Duration::from_millis(40)).await.err()
            });
        }
        assert!(slots.clone().try_acquire_owned().is_err());
        tokio::time::timeout(Duration::from_secs(2), async {
            while let Some(got) = requests.join_next().await {
                assert_eq!(got.unwrap(), Some(Error::TimedOut));
            }
        }).await.unwrap();
        assert_eq!(slots.available_permits(), 8);
        assert_eq!(fs::read_dir(tmp.0.join("alpha")).unwrap().count(), 1);
    }

    #[test]
    fn trash_keeps_payload_and_durable_original_path() {
        let tmp = Temp::new();
        let root = &tmp.0;
        let alpha = root.join("alpha");
        fs::write(alpha.join("handback/alice/work"), b"proof").unwrap();
        let moved = trash(root, "alpha", "handback/alice/work", "alice").unwrap();
        let payload = alpha.join(moved["payload"].as_str().unwrap());
        assert_eq!(fs::read(&payload).unwrap(), b"proof");
        assert!(!alpha.join("handback/alice/work").exists());
        let record: Value = serde_json::from_slice(&fs::read(payload.with_file_name("manifest.json")).unwrap()).unwrap();
        assert_eq!(record, moved);
        assert_eq!(record["recover_until"].as_u64().unwrap() - record["created_at"].as_u64().unwrap(), 30 * 86_400);
        assert_eq!(payload.metadata().unwrap().dev(), alpha.metadata().unwrap().dev());
        assert_eq!(download(root, "alpha", moved["payload"].as_str().unwrap()).unwrap_err(), Error::Path);
    }

    #[test]
    fn trash_manifest_describes_the_inode_that_was_moved() {
        let tmp = Temp::new();
        let alpha = tmp.0.join("alpha");
        let source = File::open(&alpha).unwrap();
        let item_dir = alpha.join("trash-fixture");
        fs::create_dir(&item_dir).unwrap();
        let item = File::open(&item_dir).unwrap();
        let path = alpha.join("work");
        fs::write(&path, b"old").unwrap();
        let inspected = open_at(&source, "work", libc::O_PATH, 0).unwrap();
        let intent = json!({"path":"work","size":null});
        write_manifest(&item, "manifest.json", &intent).unwrap();

        // A writer replaces the name after the original inode was inspected.
        std::thread::scope(|thread| thread.spawn(|| {
            fs::write(alpha.join("replacement"), b"new content").unwrap();
            fs::rename(alpha.join("replacement"), &path).unwrap();
        }).join().unwrap());

        let record = move_to_trash(&source, c"work", &item, intent).unwrap();
        assert_eq!(inspected.metadata().unwrap().len(), 3);
        assert_eq!(fs::read(item_dir.join("payload")).unwrap(), b"new content");
        assert_eq!(record["size"], 11);
        assert_eq!(serde_json::from_slice::<Value>(&fs::read(item_dir.join("manifest.json")).unwrap()).unwrap(), record);
    }

    #[test]
    fn trash_rollback_collision_keeps_both_items_and_syncs_directories() {
        let tmp = Temp::new();
        let alpha = tmp.0.join("alpha");
        let source = File::open(&alpha).unwrap();
        let item = File::open(alpha.join("handback")).unwrap();
        let intent = json!({"path":"work","size":null});
        write_manifest(&item, "manifest.json", &intent).unwrap();
        let payload = alpha.join("handback/payload");
        symlink("fixture", &payload).unwrap();
        fs::write(alpha.join("work"), b"replacement").unwrap();

        let finish = |source: &File, item: &File| finish_trash_move(source, c"work", item, intent.clone());
        assert_eq!(finish(&source, &item), Err(Error::Conflict));
        // O_PATH descriptors support rename but fail fsync.
        let unsyncable = |dir, name| open_at(dir, name, libc::O_PATH | libc::O_DIRECTORY, 0).unwrap();
        assert_eq!(finish(&source, &unsyncable(&source, "handback")), Err(Error::Unavailable));
        assert_eq!(finish(&unsyncable(&source, "."), &item), Err(Error::Unavailable));
        assert_eq!(fs::read_link(payload).unwrap(), Path::new("fixture"));
        assert_eq!(fs::read(alpha.join("work")).unwrap(), b"replacement");
        assert_eq!(serde_json::from_slice::<Value>(&fs::read(alpha.join("handback/manifest.json")).unwrap()).unwrap(), intent);
    }

    #[tokio::test]
    async fn multi_chunk_streaming_upload_and_download_preserves_bytes_and_eof() {
        struct Chunks(std::collections::VecDeque<Result<Frame<Bytes>, io::Error>>);
        impl HttpBody for Chunks {
            type Data = Bytes;
            type Error = io::Error;
            fn poll_frame(mut self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Option<Result<Frame<Bytes>, io::Error>>> {
                Poll::Ready(self.0.pop_front())
            }
        }
        let tmp = Temp::new();
        let root = &tmp.0;
        let total = CHUNK * 2 + 137;
        let expected: Vec<u8> = (0..total).map(|i| ((i.wrapping_mul(31) ^ (i >> 7)) & 0xff) as u8).collect();
        let frames: std::collections::VecDeque<_> = expected
            .chunks(1009)
            .map(|c| Ok(Frame::data(Bytes::copy_from_slice(c))))
            .collect();
        let (upload, file) = Upload::begin(root, "alpha", "stream-large.bin").unwrap();
        assert_eq!(stream_limited(file, Body::new(Chunks(frames)), Some(total as u64), MAX_BYTES).await, Ok(total as u64));
        upload.commit().unwrap();

        let (file, size) = download(root, "alpha", "stream-large.bin").unwrap();
        assert_eq!(size, total as u64);
        let permit = std::sync::Arc::new(tokio::sync::Semaphore::new(1)).try_acquire_owned().unwrap();
        let body = download_body(file, size, permit);
        assert_eq!(body.size_hint().exact(), Some(total as u64));
        let got = body.collect().await.unwrap().to_bytes();
        assert_eq!(got.as_ref(), expected.as_slice());

        // Unexpected truncation reports UnexpectedEof instead of silent short read.
        let (file, size) = download(root, "alpha", "stream-large.bin").unwrap();
        let permit = std::sync::Arc::new(tokio::sync::Semaphore::new(1)).try_acquire_owned().unwrap();
        let err = download_body(file, size + 1, permit).collect().await.unwrap_err();
        assert!(err.to_string().contains("unexpected end of file") || err.to_string().contains("UnexpectedEof"), "{err}");
    }
}
