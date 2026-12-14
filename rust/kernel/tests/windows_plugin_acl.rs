#![cfg(windows)]

#[path = "../src/platform/plugin_acl.rs"]
mod plugin_acl;

use std::{fs::{self, File, OpenOptions}, os::windows::{fs::OpenOptionsExt, io::AsRawHandle}, ptr::null_mut};
use windows_sys::Win32::{
    Foundation::LocalFree,
    Security::{Authorization::{GetSecurityInfo, SE_FILE_OBJECT}, *},
    Storage::FileSystem::{FILE_ALL_ACCESS, FILE_FLAG_BACKUP_SEMANTICS, READ_CONTROL},
    System::SystemServices::ACCESS_ALLOWED_ACE_TYPE,
};

fn owner_only(file: &File) {
    // SAFETY: owner, acl 和 ace 只在 GetSecurityInfo 返回的描述符释放前访问。
    unsafe {
        let (mut owner, mut acl, mut security) = (null_mut(), null_mut(), null_mut());
        assert_eq!(GetSecurityInfo(file.as_raw_handle(), SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION | OWNER_SECURITY_INFORMATION, &mut owner, null_mut(),
            &mut acl, null_mut(), &mut security), 0);
        assert!(!acl.is_null() && !owner.is_null());
        let (mut control, mut revision) = (0, 0);
        assert_ne!(GetSecurityDescriptorControl(security, &mut control, &mut revision),0);
        assert_ne!(control & SE_DACL_PROTECTED, 0);
        assert_eq!((*acl).AceCount, 1);
        let mut ace = null_mut();
        assert_ne!(GetAce(acl,0,&mut ace),0);
        let allowed = ace.cast::<ACCESS_ALLOWED_ACE>();
        assert_eq!(u32::from((*allowed).Header.AceType), ACCESS_ALLOWED_ACE_TYPE);
        assert_eq!((*allowed).Mask, FILE_ALL_ACCESS);
        assert_ne!(EqualSid(owner, std::ptr::addr_of_mut!((*allowed).SidStart).cast()),0);
        LocalFree(security);
    }
}

#[test]
fn private_plugin_staging_uses_a_protected_owner_acl_and_refuses_hard_links() {
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    let root = std::env::temp_dir().join(format!("bridge-plugin-acl-{}-{stamp}", std::process::id()));
    fs::create_dir(&root).unwrap();
    plugin_acl::set_mode(&root,0o700).unwrap();
    let dir = OpenOptions::new().access_mode(READ_CONTROL).custom_flags(FILE_FLAG_BACKUP_SEMANTICS).open(&root).unwrap();
    owner_only(&dir);
    drop(dir);
    let path = root.join("stage.bin");
    let link = root.join("second.bin");
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    plugin_acl::private_options(&mut options);
    let file = options.open(&path).unwrap();
    plugin_acl::private_handle(&file).unwrap();
    owner_only(&file);
    drop(file);
    fs::hard_link(&path,&link).unwrap();
    assert!(plugin_acl::set_mode(&link,0o700).is_err());
    fs::remove_file(link).unwrap();
    fs::remove_file(path).unwrap();
    fs::remove_dir(root).unwrap();
}
