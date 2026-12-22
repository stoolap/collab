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

use std::io;
use std::mem::{MaybeUninit, size_of};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::Path;
use std::ptr::{addr_of_mut, null_mut};

use windows_sys::Win32::Foundation::LocalFree;
use windows_sys::Win32::Security::Authorization::{
    EXPLICIT_ACCESS_W, GRANT_ACCESS, GetSecurityInfo, SE_FILE_OBJECT, SetEntriesInAclW, SetNamedSecurityInfoW, TRUSTEE_IS_SID, TRUSTEE_IS_USER, TRUSTEE_W,
};
use windows_sys::Win32::Security::{
    ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, ACL_SIZE_INFORMATION, AclSizeInformation, CONTAINER_INHERIT_ACE, DACL_SECURITY_INFORMATION, EqualSid, GetAce,
    GetAclInformation, GetTokenInformation, OBJECT_INHERIT_ACE, OWNER_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION, PSID, SECURITY_MAX_SID_SIZE,
    TOKEN_QUERY, TOKEN_USER, TokenUser,
};
use windows_sys::Win32::Storage::FileSystem::FILE_ALL_ACCESS;
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

pub(in crate::platform) fn with_user<T>(f: impl FnOnce(PSID) -> io::Result<T>) -> io::Result<T> {
    with_token_user(f)?
}

pub(in crate::platform) fn process_token() -> io::Result<OwnedHandle> {
    let mut token = null_mut();
    // SAFETY: `token` is the writable handle output; the current process is live.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: OpenProcessToken returned an owned handle and no other owner exists.
    Ok(unsafe { OwnedHandle::from_raw_handle(token) })
}

fn with_token_user<T>(f: impl FnOnce(PSID) -> T) -> io::Result<T> {
    #[repr(C)]
    struct UserInfo {
        user: TOKEN_USER,
        sid: [u8; SECURITY_MAX_SID_SIZE as usize],
    }

    let token = process_token()?;
    let mut info = MaybeUninit::<UserInfo>::uninit();
    let mut used = 0;
    // SAFETY: `info` has TOKEN_USER alignment and space for the largest SID.
    if unsafe { GetTokenInformation(token.as_raw_handle(), TokenUser, info.as_mut_ptr().cast(), size_of::<UserInfo>() as u32, &mut used) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: TokenUser initialized `user`; its SID points into the live info buffer for the call.
    Ok(f(unsafe { (*info.as_ptr()).user.User.Sid }))
}

fn mcp_token_error(_: io::Error) -> io::Error {
    io::Error::other("Cannot make MCP settings private to the current Windows user.")
}

/// Replace the inherited DACL with access for the current user only. Call this
/// before writing credentials. The directory grants the same access to its children.
pub(super) fn protect(path: &Path, directory: bool) -> io::Result<()> {
    let path = path.as_os_str().encode_wide().chain([0]).collect::<Vec<_>>();
    let inheritance = if directory { OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE } else { 0 };
    with_token_user(|sid| set_private_dacl(&path, inheritance, sid)).map_err(mcp_token_error)?
}

fn set_private_dacl(path: &[u16], inheritance: u32, sid: PSID) -> io::Result<()> {
    with_acl(sid, inheritance, |acl| {
        // SAFETY: The path is NUL-terminated and `acl` is valid through the call.
        let status = unsafe {
            SetNamedSecurityInfoW(
                path.as_ptr(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                null_mut(),
                null_mut(),
                acl,
                null_mut(),
            )
        };
        if status == 0 { Ok(()) } else { Err(io::Error::from_raw_os_error(status as i32)) }
    })
    .map_err(|_| io::Error::other("Cannot make settings private to the current Windows user."))
}

pub(in crate::platform) fn with_user_acl<T>(inheritance: u32, f: impl FnOnce(PSID, *mut ACL) -> io::Result<T>) -> io::Result<T> {
    with_user(|sid| with_acl(sid, inheritance, |acl| f(sid, acl)))
}

fn with_acl<T>(sid: PSID, inheritance: u32, f: impl FnOnce(*mut ACL) -> io::Result<T>) -> io::Result<T> {
    let entry = EXPLICIT_ACCESS_W {
        grfAccessPermissions: FILE_ALL_ACCESS,
        grfAccessMode: GRANT_ACCESS,
        grfInheritance: inheritance,
        Trustee: TRUSTEE_W { TrusteeForm: TRUSTEE_IS_SID, TrusteeType: TRUSTEE_IS_USER, ptstrName: sid.cast(), ..Default::default() },
    };
    let mut acl = null_mut();
    // SAFETY: The entry and SID stay live. Windows allocates the returned ACL.
    let status = unsafe { SetEntriesInAclW(1, &entry, null_mut(), &mut acl) };
    if status != 0 {
        return Err(io::Error::from_raw_os_error(status as i32));
    }
    let result = f(acl);
    // SAFETY: SetEntriesInAclW allocated this ACL with LocalAlloc.
    unsafe { LocalFree(acl.cast()) };
    result
}

/// Verify the one-user DACL that `protect` writes, through the file's own handle.
pub(crate) fn protected_file(file: &std::fs::File) -> io::Result<()> {
    with_token_user(|sid| {
        let (mut owner, mut acl, mut descriptor) = (null_mut(), null_mut(), null_mut());
        // SAFETY: file is open and the result pointers point to writable local slots.
        let status = unsafe {
            GetSecurityInfo(
                file.as_raw_handle(),
                SE_FILE_OBJECT,
                OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
                &mut owner,
                null_mut(),
                &mut acl,
                null_mut(),
                &mut descriptor,
            )
        };
        if status != 0 {
            return Err(io::Error::from_raw_os_error(status as i32));
        }
        let denied = || io::Error::new(io::ErrorKind::PermissionDenied, "The credential file is not private to the current Windows user.");
        // SAFETY: the SID and ACL pointers below are owned by the live descriptor;
        // Windows verifies these structures before returning them.
        let result = unsafe {
            let mut info = ACL_SIZE_INFORMATION::default();
            let mut ace = null_mut();
            if owner.is_null()
                || acl.is_null()
                || EqualSid(owner, sid) == 0
                || GetAclInformation(acl, (&mut info as *mut ACL_SIZE_INFORMATION).cast(), size_of::<ACL_SIZE_INFORMATION>() as u32, AclSizeInformation) == 0
                || info.AceCount != 1
                || GetAce(acl, 0, &mut ace) == 0
                || ace.is_null()
            {
                Err(denied())
            } else {
                let header = &*ace.cast::<ACE_HEADER>();
                // ACE type 0 is an ordinary access-allowed entry, with its SID at SidStart.
                if header.AceType == 0
                    && usize::from(header.AceSize) >= size_of::<ACCESS_ALLOWED_ACE>()
                    && EqualSid(addr_of_mut!((*ace.cast::<ACCESS_ALLOWED_ACE>()).SidStart).cast(), sid) != 0
                {
                    Ok(())
                } else {
                    Err(denied())
                }
            }
        };
        // SAFETY: GetSecurityInfo allocated the descriptor with LocalAlloc.
        unsafe { LocalFree(descriptor.cast()) };
        result
    })
    .map_err(mcp_token_error)?
}

#[cfg(test)]
pub(super) fn set_fixture_owner(path: &Path) -> io::Result<()> {
    let path = path.as_os_str().encode_wide().chain([0]).collect::<Vec<_>>();
    with_user(|sid| {
        // SAFETY: The path and SID stay live. Only the owner is set.
        let status = unsafe { SetNamedSecurityInfoW(path.as_ptr(), SE_FILE_OBJECT, OWNER_SECURITY_INFORMATION, sid, null_mut(), null_mut(), null_mut()) };
        if status == 0 { Ok(()) } else { Err(io::Error::from_raw_os_error(status as i32)) }
    })
}
