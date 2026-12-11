// Copyright 2026 Stoolap Contributors
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

use std::ffi::c_void;
use std::fs;
use std::io;
use std::os::windows::ffi::OsStrExt as _;
use std::os::windows::fs::OpenOptionsExt as _;
use std::path::Path;
use std::ptr::{copy_nonoverlapping, null_mut};

use windows_sys::Win32::Foundation::LocalFree;
use windows_sys::Win32::Security::Authorization::{
    DENY_ACCESS, EXPLICIT_ACCESS_W, GetNamedSecurityInfoW, SE_FILE_OBJECT, SetEntriesInAclW, SetNamedSecurityInfoW, TRUSTEE_IS_SID,
    TRUSTEE_IS_WELL_KNOWN_GROUP, TRUSTEE_W,
};
use windows_sys::Win32::Security::{ACL, CreateWellKnownSid, DACL_SECURITY_INFORMATION, SECURITY_MAX_SID_SIZE, WinWorldSid};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_APPEND_DATA, FILE_FLAG_BACKUP_SEMANTICS, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_WRITE_ATTRIBUTES, FILE_WRITE_DATA, FILE_WRITE_EA,
};

// Restore the original permissions before TempDir removes the files.
#[derive(Default)]
pub(super) struct Protection {
    handles: Vec<fs::File>,
    saved: Vec<SavedAcl>,
}

impl Protection {
    pub(super) fn lock(&mut self, workspace: &Path, agents: &Path, config: &Path) -> io::Result<()> {
        let writes = FILE_WRITE_DATA | FILE_APPEND_DATA | FILE_WRITE_EA | FILE_WRITE_ATTRIBUTES;
        for path in [config, agents, workspace] {
            // A delete may use rights on the parent instead of on the object.
            // Do not share delete access while the agent can use these paths.
            self.handles
                .push(fs::OpenOptions::new().read(true).share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE).custom_flags(FILE_FLAG_BACKUP_SEMANTICS).open(path)?);
            self.saved.push(SavedAcl::deny(path, writes)?);
        }
        denied(fs::OpenOptions::new().write(true).open(config))?;
        for dir in [workspace, agents] {
            denied(fs::OpenOptions::new().write(true).create_new(true).open(dir.join("collab-write-check")))?;
        }
        Ok(())
    }
}

fn denied(result: io::Result<fs::File>) -> io::Result<()> {
    match result {
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => Ok(()),
        Err(error) => Err(error),
        Ok(_) => Err(io::Error::other("Windows still allows writing after setting the hook permissions")),
    }
}

struct Local(*mut c_void);

impl Drop for Local {
    fn drop(&mut self) {
        // SAFETY: Windows allocated this descriptor or ACL with LocalAlloc.
        unsafe { LocalFree(self.0) };
    }
}

struct SavedAcl {
    path: Vec<u16>,
    // The Windows buffer belongs to its descriptor. Keep an aligned copy.
    acl: Vec<u32>,
}

impl SavedAcl {
    fn deny(path: &Path, mask: u32) -> io::Result<Self> {
        let path: Vec<_> = path.as_os_str().encode_wide().chain(Some(0)).collect();
        let mut original = null_mut();
        let mut descriptor = null_mut();
        // SAFETY: The filename is NUL-terminated. All requested outputs are in scope.
        status(unsafe {
            GetNamedSecurityInfoW(path.as_ptr(), SE_FILE_OBJECT, DACL_SECURITY_INFORMATION, null_mut(), null_mut(), &mut original, null_mut(), &mut descriptor)
        })?;
        let _descriptor = Local(descriptor);
        if original.is_null() {
            return Err(io::Error::other("Windows returned no access list for an Antigravity hook path"));
        }
        // SAFETY: The descriptor owns a valid ACL with AclSize readable bytes.
        let len = unsafe { (*original).AclSize as usize };
        let mut acl = vec![0u32; len.div_ceil(size_of::<u32>())];
        // SAFETY: This aligned allocation has space for all len bytes.
        unsafe { copy_nonoverlapping(original.cast::<u8>(), acl.as_mut_ptr().cast(), len) };

        let mut sid = [0u32; SECURITY_MAX_SID_SIZE as usize / size_of::<u32>()];
        let mut size = SECURITY_MAX_SID_SIZE;
        // SAFETY: sid is aligned and has SECURITY_MAX_SID_SIZE bytes.
        if unsafe { CreateWellKnownSid(WinWorldSid, null_mut(), sid.as_mut_ptr().cast(), &mut size) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let entry = EXPLICIT_ACCESS_W {
            grfAccessPermissions: mask,
            grfAccessMode: DENY_ACCESS,
            Trustee: TRUSTEE_W {
                TrusteeForm: TRUSTEE_IS_SID,
                TrusteeType: TRUSTEE_IS_WELL_KNOWN_GROUP,
                ptstrName: sid.as_mut_ptr().cast(),
                ..Default::default()
            },
            ..Default::default()
        };
        let mut new_acl = null_mut();
        // SAFETY: The descriptor and SID live through the call.
        status(unsafe { SetEntriesInAclW(1, &entry, original, &mut new_acl) })?;
        let _new_acl = Local(new_acl.cast());
        set_acl(&path, new_acl)?;
        Ok(Self { path, acl })
    }
}

impl Drop for SavedAcl {
    fn drop(&mut self) {
        let _ = set_acl(&self.path, self.acl.as_ptr().cast());
    }
}

fn set_acl(path: &[u16], acl: *const ACL) -> io::Result<()> {
    // SAFETY: Path is NUL-terminated and acl points to a live Windows ACL.
    status(unsafe { SetNamedSecurityInfoW(path.as_ptr(), SE_FILE_OBJECT, DACL_SECURITY_INFORMATION, null_mut(), null_mut(), acl, null_mut()) })
}

fn status(code: u32) -> io::Result<()> {
    if code == 0 { Ok(()) } else { Err(io::Error::from_raw_os_error(code as i32)) }
}
