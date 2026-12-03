use super::*;

struct Fixture {
    cleaner: Cleaner,
    root: PathBuf,
    file: PathBuf,
    _dir: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        Self::in_dir(tempfile::tempdir().unwrap(), "asset.bin")
    }

    fn in_dir(dir: tempfile::TempDir, name: &str) -> Self {
        let place = dir.path().canonicalize().unwrap();
        let root = place.join("public-data");
        fs::create_dir(&root).unwrap();
        let file = root.join(name);
        fs::write(&file, b"duplicate fixture").unwrap();
        let cleaner = Cleaner::open(place.join("state")).unwrap();
        Self {
            _dir: dir,
            root,
            file,
            cleaner,
        }
    }

    fn enable(&self) {
        self.cleaner
            .configure(Settings {
                enabled: true,
                roots: vec![self.root.clone()],
            })
            .unwrap();
    }

    fn offer(&self, path: PathBuf) -> Offer {
        Offer {
            id: "card-01".into(),
            targets: vec![Target {
                path,
                blake2b: hex::encode(Blake2b512::digest(b"duplicate fixture")),
            }],
        }
    }
}

#[test]
fn defaults_closed_and_never_moves_before_local_confirmation() {
    let f = Fixture::new();
    assert!(
        f.cleaner
            .preview("vessel", f.offer(f.file.clone()))
            .is_err()
    );
    f.enable();
    let preview = f
        .cleaner
        .preview("vessel", f.offer(f.file.clone()))
        .unwrap();
    assert!(f.file.is_file());
    assert!(f.cleaner.execute("remote-cannot-create-ticket").is_err());
    f.cleaner.cancel(&preview.ticket);
    assert!(f.cleaner.execute(&preview.ticket).is_err());
    assert!(!f.root.join(paths::TRASH).exists());
}

#[test]
fn revocation_invalidates_a_prepared_local_ticket() {
    let f = Fixture::new();
    f.enable();
    let preview = f
        .cleaner
        .preview("vessel", f.offer(f.file.clone()))
        .unwrap();
    f.cleaner.configure(Settings::default()).unwrap();
    f.enable();
    assert!(f.cleaner.execute(&preview.ticket).is_err());
    assert!(f.file.is_file());
    assert!(!f.root.join(paths::TRASH).exists());
}

#[test]
fn same_bytes_in_a_replacement_file_do_not_authorize_a_move() {
    let f = Fixture::new();
    f.enable();
    let preview = f
        .cleaner
        .preview("vessel", f.offer(f.file.clone()))
        .unwrap();
    let original = f.root.join("original.bin");
    fs::rename(&f.file, &original).unwrap();
    fs::copy(&original, &f.file).unwrap();
    let error = f.cleaner.execute(&preview.ticket).err().unwrap();
    assert!(error.contains("文件身份"));
    assert!(original.is_file() && f.file.is_file());
    assert!(!f.root.join(paths::TRASH).exists());
}

#[test]
fn partially_moved_prepared_batch_survives_restart_without_a_moved_receipt() {
    verify_prepared_recovery(Fixture::new(), "asset-2.bin", true);
}

fn verify_prepared_recovery(f: Fixture, sibling_name: &str, verify_revocation: bool) {
    f.enable();
    let sibling = f.root.join(sibling_name);
    fs::copy(&f.file, &sibling).unwrap();
    let mut offer = f.offer(f.file.clone());
    offer
        .targets
        .push(f.offer(sibling.clone()).targets.pop().unwrap());
    let (policy, revision) = f.cleaner.policy().unwrap();
    let journal = Journal {
        origin: "vessel".into(),
        id: offer.id.clone(),
        batch: "ab".repeat(16),
        entries: f
            .cleaner
            .entries(&policy, &offer, revision)
            .unwrap()
            .into_iter()
            .map(|(entry, _)| entry)
            .collect(),
        stage: Stage::Prepared,
        delivered: false,
        remote: None,
        authorization: Some(revision),
    };
    let key = f.cleaner.key(&journal);
    f.cleaner.write_manifests(&journal).unwrap();
    f.cleaner.save(&key, &journal).unwrap();
    f.cleaner.move_entry(&journal, &journal.entries[0]).unwrap();
    assert!(!f.file.exists() && sibling.is_file());
    let state_dir = f.cleaner.dir.clone();
    drop(f.cleaner);
    let recovered = Cleaner::open(state_dir).unwrap();
    assert_eq!(recovered.policy().unwrap().1, revision);
    assert!(recovered.pending_receipts("vessel").unwrap().is_empty());
    assert_eq!(recovered.undoable().unwrap()[0].key, key);
    if verify_revocation {
        recovered.configure(Settings::default()).unwrap();
        recovered.configure(policy).unwrap();
        assert!(recovered.move_batch(&journal).is_err());
    }
    assert!(!f.file.exists() && sibling.is_file());
    assert!(recovered.undo(&key).unwrap().state == ResultState::Undone);
    assert_eq!(fs::read(&f.file).unwrap(), b"duplicate fixture");
    assert_eq!(fs::read(&sibling).unwrap(), b"duplicate fixture");
}

#[cfg(windows)]
#[test]
fn windows_junction_cannot_redirect_a_source_or_quarantine_directory() {
    let f = Fixture::new();
    f.enable();
    let outside = f.root.parent().unwrap().join("junction-target");
    fs::create_dir(&outside).unwrap();
    fs::copy(&f.file, outside.join("asset.bin")).unwrap();
    for (name, source_link) in [("junction", true), (paths::TRASH, false)] {
        let junction = f.root.join(name);
        assert!(
            std::process::Command::new("cmd")
                .args(["/D", "/C", "mklink", "/J"])
                .arg(&junction)
                .arg(&outside)
                .output()
                .unwrap()
                .status
                .success()
        );
        if source_link {
            assert!(
                f.cleaner
                    .preview("vessel", f.offer(junction.join("asset.bin")))
                    .is_err()
            );
        } else {
            let preview = f
                .cleaner
                .preview("vessel", f.offer(f.file.clone()))
                .unwrap();
            assert!(f.cleaner.execute(&preview.ticket).is_err());
        }
        assert!(f.file.is_file() && outside.join("asset.bin").is_file());
        assert_eq!(fs::read_dir(&outside).unwrap().count(), 1);
    }
}

#[test]
fn rejects_credentials_private_repos_and_outside_paths() {
    let f = Fixture::new();
    f.enable();
    for name in [
        ".env",
        "auth.key",
        "oauth_creds.json",
        ".ssh/config",
        ".gemini/project",
        "台下私仓/published.bin",
    ] {
        let file = f.root.join(name);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, "fixture data").unwrap();
        assert!(
            f.cleaner.preview("vessel", f.offer(file)).is_err(),
            "{name}"
        );
    }
    let neutral = f.root.join("neutral-name");
    fs::create_dir_all(neutral.join(".git")).unwrap();
    let file = neutral.join("fixture.bin");
    fs::write(&file, b"duplicate fixture").unwrap();
    assert!(f.cleaner.preview("vessel", f.offer(file)).is_err());
    let outside = f.root.parent().unwrap().join("outside.bin");
    fs::write(&outside, b"duplicate fixture").unwrap();
    assert!(f.cleaner.preview("vessel", f.offer(outside)).is_err());
}

#[cfg(unix)]
#[test]
fn refuses_symlinks_and_hardlinks_even_inside_a_public_root() {
    let f = Fixture::new();
    f.enable();
    let symlink = f.root.join("shortcut");
    std::os::unix::fs::symlink(&f.file, &symlink).unwrap();
    assert!(f.cleaner.preview("vessel", f.offer(symlink)).is_err());
    let alias = f.root.join("alias");
    fs::hard_link(&f.file, &alias).unwrap();
    assert!(f.cleaner.preview("vessel", f.offer(alias)).is_err());
}

#[test]
fn verifies_blake2b_again_after_user_confirmation() {
    let f = Fixture::new();
    f.enable();
    let mut incorrect = f.offer(f.file.clone());
    incorrect.targets[0].blake2b = "0".repeat(128);
    assert!(
        f.cleaner
            .preview("vessel", incorrect)
            .err()
            .unwrap()
            .contains("BLAKE2b")
    );
    let preview = f
        .cleaner
        .preview("vessel", f.offer(f.file.clone()))
        .unwrap();
    fs::write(&f.file, b"changed").unwrap();
    assert!(f.cleaner.execute(&preview.ticket).is_err());
    assert_eq!(fs::read(&f.file).unwrap(), b"changed");
    assert!(f.cleaner.undoable().unwrap().is_empty());
    fs::write(&f.file, b"duplicate fixture").unwrap();
    let retry = f
        .cleaner
        .preview("vessel", f.offer(f.file.clone()))
        .unwrap();
    assert!(f.cleaner.execute(&retry.ticket).unwrap().state == ResultState::Moved);
}

#[test]
fn same_volume_rename_persists_manifest_and_undo_never_overwrites() {
    let f = Fixture::new();
    f.enable();
    let preview = f
        .cleaner
        .preview("vessel", f.offer(f.file.clone()))
        .unwrap();
    let receipt = f.cleaner.execute(&preview.ticket).unwrap();
    assert!(receipt.state == ResultState::Moved && !f.file.exists());
    let trash = fs::read_dir(f.root.join(paths::TRASH))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    assert_eq!(
        fs::read(trash.join("0000.file")).unwrap(),
        b"duplicate fixture"
    );
    assert!(trash.join("清单.txt").is_file());
    let state_dir = f.cleaner.dir.clone();
    assert!(Cleaner::open(state_dir.clone()).is_err());
    drop(f.cleaner);
    let other = Cleaner::open(state_dir).unwrap();
    let [item]: [UndoItem; 1] = other.undoable().unwrap().try_into().ok().unwrap();
    assert!(
        other
            .pending_receipts("different-vessel")
            .unwrap()
            .is_empty()
    );
    assert_eq!(other.pending_receipts("vessel").unwrap().len(), 1);
    fs::write(&f.file, b"new occupant").unwrap();
    assert!(other.undo(&item.key).is_err());
    assert_eq!(fs::read(&f.file).unwrap(), b"new occupant");
    fs::rename(&f.file, f.root.join("new-occupant")).unwrap();
    assert!(other.undo(&item.key).unwrap().state == ResultState::Undone);
    assert_eq!(fs::read(&f.file).unwrap(), b"duplicate fixture");
    assert!(other.undo(&item.key).is_err());
}

#[test]
fn multi_step_guard_blocks_after_sensitive_probes_and_requires_confirm_for_bulk_or_rapid_clean() {
    // 1. Two sensitive-path probes hard-block a subsequent clean execution even with confirm_guard=true.
    let f = Fixture::new();
    f.enable();
    let preview = f
        .cleaner
        .preview("vessel", f.offer(f.file.clone()))
        .unwrap();
    assert!(preview.guard_warnings.is_empty());
    assert!(!preview.requires_guard_confirm);

    for bad in [".env", ".ssh/config"] {
        let path = f.root.join(bad);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, "blocked").unwrap();
        let mut offer = f.offer(path);
        offer.id = format!("bad-{}", bad.replace(['/', '.'], "-"));
        assert!(f.cleaner.preview("vessel", offer).is_err());
    }
    let blocked = f
        .cleaner
        .execute_confirmed(&preview.ticket, true)
        .err()
        .unwrap();
    assert!(blocked.contains("硬阻断"));
    assert!(f.file.is_file());

    // 2. Bulk batch (>10 files) surfaces guard_warnings in Preview and requires confirm_guard=true.
    let bulk_fixture = Fixture::new();
    bulk_fixture.enable();
    let digest = hex::encode(Blake2b512::digest(b"bulk-item"));
    let mut targets = Vec::new();
    for i in 0..11 {
        let p = bulk_fixture.root.join(format!("item-{i:02}.bin"));
        fs::write(&p, b"bulk-item").unwrap();
        targets.push(Target {
            path: p,
            blake2b: digest.clone(),
        });
    }
    let bulk_preview = bulk_fixture
        .cleaner
        .preview(
            "vessel",
            Offer {
                id: "bulk-11".into(),
                targets,
            },
        )
        .unwrap();
    assert!(bulk_preview.requires_guard_confirm);
    assert!(!bulk_preview.guard_warnings.is_empty());
    assert!(
        bulk_fixture
            .cleaner
            .execute(&bulk_preview.ticket)
            .err()
            .unwrap()
            .contains("二次确认")
    );
    let moved = bulk_fixture
        .cleaner
        .execute_confirmed(&bulk_preview.ticket, true)
        .unwrap();
    assert_eq!(moved.files, 11);

    // 3. Rapid consecutive batches (>= 3rd batch in 15 min) require secondary confirmation.
    let rapid = Fixture::new();
    rapid.enable();
    let item_digest = hex::encode(Blake2b512::digest(b"rapid"));
    for idx in 1..=3 {
        let p = rapid.root.join(format!("r-{idx}.bin"));
        fs::write(&p, b"rapid").unwrap();
        let prev = rapid
            .cleaner
            .preview(
                "vessel",
                Offer {
                    id: format!("rapid-{idx}"),
                    targets: vec![Target {
                        path: p,
                        blake2b: item_digest.clone(),
                    }],
                },
            )
            .unwrap();
        if idx < 3 {
            assert!(!prev.requires_guard_confirm);
            assert!(rapid.cleaner.execute(&prev.ticket).is_ok());
        } else {
            assert!(prev.requires_guard_confirm);
            assert!(prev.guard_warnings.iter().any(|w| w.contains("第 3 批")));
            assert!(rapid.cleaner.execute(&prev.ticket).is_err());
            assert!(rapid.cleaner.execute_confirmed(&prev.ticket, true).is_ok());
        }
    }
}

#[cfg(windows)]
mod ntfs {
    use super::*;
    use std::{
        os::windows::{
            ffi::OsStrExt,
            fs::{MetadataExt, OpenOptionsExt, symlink_dir, symlink_file},
        },
        sync::Barrier,
    };
    use windows_sys::Win32::{
        Foundation::ERROR_SHARING_VIOLATION,
        Storage::FileSystem::{
            CreateHardLinkW, FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_READONLY, FILE_SHARE_READ,
            GetVolumeInformationW, SetFileAttributesW,
        },
    };

    #[test]
    fn verbatim_long_path_readonly_file_moves_and_undo_preserves_attributes() {
        let f = Fixture::new();
        f.enable();
        let deep = (0..4).fold(f.root.clone(), |path, i| {
            path.join(format!("{i}-{}", "a".repeat(136)))
        });
        fs::create_dir_all(&deep).unwrap();
        let original = deep.join("中文-source.bin");
        assert!(original.to_string_lossy().starts_with(r"\\?\"));
        assert!(original.as_os_str().len() > 512);
        fs::write(&original, b"duplicate fixture").unwrap();
        let mut readonly = fs::metadata(&original).unwrap().permissions();
        readonly.set_readonly(true);
        fs::set_permissions(&original, readonly).unwrap();

        let preview = f
            .cleaner
            .preview("vessel", f.offer(original.clone()))
            .unwrap();
        let receipt = f.cleaner.execute(&preview.ticket).unwrap();
        assert_eq!(receipt.files, 1);
        assert!(!original.exists());
        let key = &f.cleaner.undoable().unwrap()[0].key;
        let journal = f.cleaner.read_journal(key).unwrap().unwrap();
        let entry = &journal.entries[0];
        let quarantined_path = entry
            .root
            .join(paths::TRASH)
            .join(journal.batch)
            .join(&entry.stored_as);
        assert!(
            fs::metadata(&quarantined_path)
                .unwrap()
                .permissions()
                .readonly()
        );
        assert_eq!(fs::read(&quarantined_path).unwrap(), b"duplicate fixture");

        assert!(f.cleaner.undo(key).unwrap().state == ResultState::Undone);
        assert!(!quarantined_path.exists());
        let mut restored = fs::metadata(&original).unwrap().permissions();
        assert!(restored.readonly());
        assert_eq!(fs::read(&original).unwrap(), b"duplicate fixture");
        restored.set_readonly(false);
        fs::set_permissions(&original, restored).unwrap();
    }

    #[test]
    fn case_insensitive_collision_blocks_undo_without_overwriting_either_copy() {
        let f = Fixture::new();
        f.enable();
        let preview = f
            .cleaner
            .preview("vessel", f.offer(f.file.clone()))
            .unwrap();
        f.cleaner.execute(&preview.ticket).unwrap();
        let key = &f.cleaner.undoable().unwrap()[0].key;
        let occupant = f.root.join("ASSET.BIN");
        fs::write(&occupant, b"another owner").unwrap();
        assert!(f.cleaner.undo(key).is_err());
        assert_eq!(fs::read(&occupant).unwrap(), b"another owner");
        let journal = f.cleaner.read_journal(key).unwrap().unwrap();
        let stored = quarantined(&journal, &journal.entries[0]).unwrap();
        assert_eq!(
            stored.fingerprint().unwrap().2,
            f.offer(f.file.clone()).targets[0].blake2b
        );
    }

    #[test]
    fn nested_reparse_components_and_file_links_are_denied() {
        let f = Fixture::new();
        f.enable();
        let deep = f.root.join("plain/deep");
        fs::create_dir_all(&deep).unwrap();
        let other = f.root.parent().unwrap().join("outside-fixture");
        fs::create_dir_all(other.join("inside")).unwrap();
        fs::copy(&f.file, other.join("inside/asset.bin")).unwrap();
        let junction = deep.join("junction");
        let linked_dir = deep.join("linked-dir");
        let linked_file = deep.join("linked-file.bin");
        let command = std::process::Command::new("cmd.exe")
            .args(["/d", "/c", "mklink", "/j"])
            .arg(&junction)
            .arg(&other)
            .output()
            .unwrap();
        assert!(
            command.status.success(),
            "{:?}",
            String::from_utf8_lossy(&command.stderr)
        );
        symlink_dir(&other, &linked_dir).unwrap();
        symlink_file(other.join("inside/asset.bin"), &linked_file).unwrap();
        for path in [
            junction.join("inside/asset.bin"),
            linked_dir.join("inside/asset.bin"),
            linked_file,
        ] {
            assert!(f.cleaner.preview("vessel", f.offer(path)).is_err());
        }
        assert_eq!(
            fs::read(other.join("inside/asset.bin")).unwrap(),
            b"duplicate fixture"
        );
        assert!(!f.root.join(paths::TRASH).exists());
    }

    #[test]
    fn two_concurrent_moves_share_one_winner_and_the_same_file_identity() {
        let f = Fixture::new();
        let first = f.root.join("target-one.bin");
        let second = f.root.join("target-two.bin");
        let from = source(&f.file).unwrap();
        let to_one = source(&first).unwrap();
        let to_two = source(&second).unwrap();
        let digest = f.offer(f.file.clone()).targets[0].blake2b.clone();
        let id = paths::verify(&from.open(false).unwrap(), None, &digest).unwrap();
        let barrier = Barrier::new(3);
        let run = |target| {
            barrier.wait();
            move_verified(&from, target, Some(id), &digest)
        };
        let results = std::thread::scope(|scope| {
            let a = scope.spawn(|| run(&to_one));
            let b = scope.spawn(|| run(&to_two));
            barrier.wait();
            [a.join().unwrap().is_ok(), b.join().unwrap().is_ok()]
        });
        assert_ne!(results[0], results[1]);
        assert!(!f.file.exists());
        let elected = if results[0] { to_one } else { to_two };
        paths::verify(&elected.open(false).unwrap(), Some(id), &digest).unwrap();
        assert_ne!(first.exists(), second.exists());
    }

    #[test]
    fn second_file_sharing_conflict_rolls_back_the_first_move() {
        verify_sharing_rollback(Fixture::new(), "second.bin");
    }

    fn verify_sharing_rollback(f: Fixture, second_name: &str) {
        f.enable();
        let second = f.root.join(second_name);
        fs::copy(&f.file, &second).unwrap();
        let mut offer = f.offer(f.file.clone());
        offer
            .targets
            .push(f.offer(second.clone()).targets.pop().unwrap());
        let preview = f.cleaner.preview("vessel", offer).unwrap();
        let held = fs::OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .open(&second)
            .unwrap();
        let native = source(&second).unwrap().open(true).err().unwrap();
        assert_eq!(native.raw_os_error(), Some(ERROR_SHARING_VIOLATION as i32));
        let failure = f.cleaner.execute(&preview.ticket).err().unwrap();
        assert!(failure.contains("无法安全打开"), "{failure}");
        drop(held);
        assert_eq!(fs::read(&f.file).unwrap(), b"duplicate fixture");
        assert_eq!(fs::read(&second).unwrap(), b"duplicate fixture");
        assert!(f.cleaner.undoable().unwrap().is_empty());
        assert!(f.cleaner.pending_receipts("vessel").unwrap().is_empty());
        let journal = f
            .cleaner
            .read_journal(&key("vessel", "card-01"))
            .unwrap()
            .unwrap();
        assert!(journal.stage == Stage::Undone);
        for entry in &journal.entries {
            assert!(!quarantined(&journal, entry).unwrap().exists().unwrap());
        }
    }

    fn wide(path: &Path) -> Vec<u16> {
        path.as_os_str().encode_wide().chain([0]).collect()
    }

    fn ntfs_drive(path: &Path) -> char {
        let prefix = match path.components().next() {
            Some(std::path::Component::Prefix(prefix)) => prefix.kind(),
            _ => panic!("NTFS fixture needs a local volume"),
        };
        let drive = match prefix {
            std::path::Prefix::Disk(drive) | std::path::Prefix::VerbatimDisk(drive) => {
                drive as char
            }
            _ => panic!("NTFS fixture needs a local drive letter"),
        };
        let root = wide(Path::new(&format!("{drive}:\\")));
        let mut name = [0u16; 16];
        // SAFETY: root is NUL-terminated and name is writable for its indicated length.
        // Optional output parameters are null and their corresponding lengths are zero.
        let ok = unsafe {
            GetVolumeInformationW(
                root.as_ptr(),
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                name.as_mut_ptr(),
                name.len() as u32,
            )
        };
        assert_ne!(ok, 0, "{}", std::io::Error::last_os_error());
        let end = name.iter().position(|&unit| unit == 0).unwrap();
        assert_eq!(String::from_utf16(&name[..end]).unwrap(), "NTFS");
        drive
    }

    fn attributes(path: &Path, attributes: u32) {
        let path = wide(path);
        // SAFETY: The NUL-terminated path lives through the call; attributes is a DWORD mask.
        let ok = unsafe { SetFileAttributesW(path.as_ptr(), attributes) };
        assert_ne!(ok, 0, "{}", std::io::Error::last_os_error());
    }

    fn link_and_reject(f: &Fixture) {
        let alias = f.root.join("hard-link.bin");
        let new = wide(&alias);
        let existing = wide(&f.file);
        // SAFETY: Both paths are NUL-terminated and the null security parameter uses defaults.
        let ok = unsafe { CreateHardLinkW(new.as_ptr(), existing.as_ptr(), std::ptr::null()) };
        assert_ne!(ok, 0, "{}", std::io::Error::last_os_error());
        let digest = f.offer(f.file.clone()).targets[0].blake2b.clone();
        for path in [&f.file, &alias] {
            let file = source(path).unwrap().open(false).unwrap();
            let error = paths::verify(&file, None, &digest).err().unwrap();
            assert!(error.contains("文件身份"), "{error}");
            assert_eq!(fs::read(path).unwrap(), b"duplicate fixture");
        }
    }

    fn reject_nested_links(f: &Fixture, salt: u64) {
        fn junction(link: &Path, target: &Path) {
            let result = std::process::Command::new("cmd.exe")
                .args(["/d", "/c", "mklink", "/j"])
                .arg(link)
                .arg(target)
                .output()
                .unwrap();
            assert!(result.status.success(), "mklink failed: {}", result.status);
        }

        let parent = f.root.parent().unwrap();
        let first = parent.join(format!("pivot {salt:x}"));
        let second = parent.join("actual");
        let leaf = f.file.file_name().unwrap();
        fs::create_dir_all(first.join("layer")).unwrap();
        fs::create_dir_all(second.join("deep")).unwrap();
        fs::copy(&f.file, second.join("deep").join(leaf)).unwrap();
        junction(&f.root.join("hop"), &first);
        junction(&first.join("layer/junction"), &second);
        symlink_dir(&second, first.join("layer/symbolic")).unwrap();
        for linked in ["junction", "symbolic"] {
            let candidate = f
                .root
                .join("hop/layer")
                .join(linked)
                .join("deep")
                .join(leaf);
            assert!(
                candidate.is_file(),
                "fixture should resolve through the reparse chain"
            );
            assert!(
                source(&candidate).is_err(),
                "the reparse chain must be denied"
            );
        }
        assert_eq!(
            fs::read(second.join("deep").join(leaf)).unwrap(),
            b"duplicate fixture"
        );
    }

    fn verify_round_trip(f: &Fixture, flags: u32) {
        let original = fs::metadata(&f.file).unwrap().file_attributes();
        if flags != 0 {
            attributes(&f.file, original | flags);
        }
        let destination = f.root.join("同卷隔离 终点.bin");
        let from = source(&f.file).unwrap();
        let to = source(&destination).unwrap();
        let digest = f.offer(f.file.clone()).targets[0].blake2b.clone();
        let identity = paths::verify(&from.open(false).unwrap(), None, &digest).unwrap();
        move_verified(&from, &to, Some(identity), &digest).unwrap();
        assert!(!f.file.exists());
        assert_eq!(
            fs::metadata(&destination).unwrap().file_attributes() & flags,
            flags
        );
        assert_eq!(fs::read(&destination).unwrap(), b"duplicate fixture");
        move_verified(&to, &from, Some(identity), &digest).unwrap();
        assert!(!destination.exists());
        assert_eq!(
            fs::metadata(&f.file).unwrap().file_attributes() & flags,
            flags
        );
        if flags != 0 {
            attributes(&f.file, original);
        }
        assert_eq!(fs::read(&f.file).unwrap(), b"duplicate fixture");
    }

    fn ntfs_matrix_case(sandbox: &Path, kind: usize, rng: u64) {
        let case = tempfile::Builder::new()
            .prefix("ntfs-")
            .tempdir_in(sandbox)
            .unwrap();
        let file_name = format!("资料 🧪 {:08x} 空 格.bin", rng as u32);
        let f = Fixture::in_dir(case, &file_name);
        match kind {
            0 => verify_round_trip(&f, 0),
            1 => {
                let reserved = [
                    "CON", "PRN", "AUX", "NUL", "COM1", "LPT1", "COM²", "LPT³", "CONOUT$",
                ];
                for device in reserved {
                    let variant = match rng % 3 {
                        0 => device.to_owned(),
                        1 => format!("{}.dat", device.to_ascii_lowercase()),
                        _ => format!("{device} .txt"),
                    };
                    assert!(source(&f.root.join(variant)).is_err(), "accepted {device}");
                }
            }
            2 => {
                let mut stream = f.file.as_os_str().to_os_string();
                stream.push(format!(":stream-{:08x}", rng as u32));
                let stream = PathBuf::from(stream);
                fs::write(&stream, b"alternate data").unwrap();
                assert_eq!(fs::read(&stream).unwrap(), b"alternate data");
                assert!(source(&stream).is_err(), "the ADS path must be denied");
                assert_eq!(fs::read(&f.file).unwrap(), b"duplicate fixture");
            }
            3 => link_and_reject(&f),
            4 => reject_nested_links(&f, rng),
            5 => verify_round_trip(&f, FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_READONLY),
            6 => verify_sharing_rollback(f, &format!("阻塞 {rng:x}.bin")),
            7 => verify_prepared_recovery(f, &format!("未搬 {rng:x}.bin"), false),
            8 => {
                f.enable();
                let preview = f
                    .cleaner
                    .preview("vessel", f.offer(f.file.clone()))
                    .unwrap();
                f.cleaner.execute(&preview.ticket).unwrap();
                let key = f.cleaner.undoable().unwrap().pop().unwrap().key;
                let occupant = f.root.join(file_name.to_ascii_uppercase());
                fs::write(&occupant, b"collision").unwrap();
                assert!(f.cleaner.undo(&key).is_err());
                assert_eq!(fs::read(&occupant).unwrap(), b"collision");
                fs::rename(&occupant, f.root.join("occupant saved")).unwrap();
                assert!(f.cleaner.undo(&key).unwrap().state == ResultState::Undone);
                assert_eq!(fs::read(&f.file).unwrap(), b"duplicate fixture");
            }
            _ => unreachable!(),
        }
    }

    #[test]
    fn windows_ntfs_boundary_matrix_runs_1080_real_cases() {
        const SEED: u64 = 0x2cd9_efbc_f710_d571;
        const PER_KIND: usize = 120;
        let mut rng = SEED;
        let sandbox = std::env::var_os("BRIDGE_NTFS_TEST_ROOT")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        fs::create_dir_all(&sandbox).unwrap();
        let sandbox = sandbox.canonicalize().unwrap();
        let drive = ntfs_drive(&sandbox);
        let cases = [
            "unicode",
            "reserved",
            "ads",
            "hardlink",
            "reparse",
            "attributes",
            "sharing_rollback",
            "prepared_restart",
            "undo_collision",
        ];
        use std::sync::atomic::{AtomicUsize, Ordering};
        let started = Instant::now();
        let jobs: Vec<_> = (0..PER_KIND * cases.len())
            .map(|round| {
                rng ^= rng << 13;
                rng ^= rng >> 7;
                rng ^= rng << 17;
                ((round + SEED as usize % cases.len()) % cases.len(), rng)
            })
            .collect();
        let counts: [AtomicUsize; 9] = std::array::from_fn(|_| AtomicUsize::new(0));
        let next = AtomicUsize::new(0);
        let completed = AtomicUsize::new(0);
        // Cases operate in disjoint directories, so overlap the NTFS flush waits.
        let workers = std::thread::available_parallelism()
            .map_or(1, |count| count.get())
            .min(8);
        std::thread::scope(|scope| {
            for _ in 0..workers {
                scope.spawn(|| {
                    while let Some(&(kind, nonce)) = jobs.get(next.fetch_add(1, Ordering::Relaxed))
                    {
                        ntfs_matrix_case(&sandbox, kind, nonce);
                        counts[kind].fetch_add(1, Ordering::Relaxed);
                        let checked = completed.fetch_add(1, Ordering::Relaxed) + 1;
                        if checked % 180 == 0 {
                            eprintln!(
                                "ntfs-progress passed={checked}/{} workers={workers}",
                                jobs.len()
                            );
                        }
                    }
                });
            }
        });
        let counts = counts.map(AtomicUsize::into_inner);
        assert_eq!(counts, [PER_KIND; 9]);
        let checked = cases
            .into_iter()
            .zip(counts)
            .map(|(name, count)| format!("{name}={count}"))
            .collect::<Vec<_>>()
            .join(" ");
        eprintln!(
            "ntfs-matrix volume={drive}: fs=NTFS seed={SEED:#018x} total={} {checked} elapsed_ms={}",
            counts.iter().sum::<usize>(),
            started.elapsed().as_millis()
        );
    }
    #[test]
    fn cross_drive_move_is_rejected_before_creating_a_target() {
        let f = Fixture::new();
        let original = source(&f.file).unwrap();
        let digest = f.offer(f.file.clone()).targets[0].blake2b.clone();
        let Some(other) = std::env::var_os("BRIDGE_TEST_NTFS_SECOND_ROOT") else {
            // A one-volume developer or CI host still exercises the Win32 drive parser.
            assert!(paths::test_drive_difference());
            return;
        };
        let temp = tempfile::tempdir_in(other).unwrap();
        let target = temp
            .path()
            .canonicalize()
            .unwrap()
            .join("outside-volume.bin");
        let error = move_verified(&original, &source(&target).unwrap(), None, &digest).unwrap_err();
        assert!(error.contains("不在同一盘符或卷"), "{error}");
        assert!(!target.exists());
        assert_eq!(fs::read(&f.file).unwrap(), b"duplicate fixture");
    }
}
