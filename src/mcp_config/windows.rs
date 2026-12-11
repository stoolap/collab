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
use std::os::windows::io::{FromRawHandle, OwnedHandle};
use std::path::Path;
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::LocalFree;
use windows_sys::Win32::Security::Authorization::{
    EXPLICIT_ACCESS_W, GRANT_ACCESS, SE_FILE_OBJECT, SetEntriesInAclW, SetNamedSecurityInfoW, TRUSTEE_IS_SID, TRUSTEE_IS_USER, TRUSTEE_W,
};
use windows_sys::Win32::Security::{
    CONTAINER_INHERIT_ACE, DACL_SECURITY_INFORMATION, GetTokenInformation, OBJECT_INHERIT_ACE, PROTECTED_DACL_SECURITY_INFORMATION, SECURITY_MAX_SID_SIZE,
    TOKEN_QUERY, TOKEN_USER, TokenUser,
};
use windows_sys::Win32::Storage::FileSystem::FILE_ALL_ACCESS;
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

/// Replace the inherited DACL with access for the current user only. Call this
/// before writing credentials. The directory grants the same access to its children.
pub(super) fn protect(path: &Path, directory: bool) -> io::Result<()> {
    #[repr(C)]
    struct UserInfo {
        user: TOKEN_USER,
        sid: [u8; SECURITY_MAX_SID_SIZE as usize],
    }

    let error = || io::Error::other("Cannot make MCP settings private to the current Windows user.");
    let mut token = null_mut();
    // SAFETY: `token` is the writable handle output; the current process is live.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return Err(error());
    }
    // SAFETY: OpenProcessToken returned an owned handle and no other owner exists.
    let _token = unsafe { OwnedHandle::from_raw_handle(token) };
    let mut info = MaybeUninit::<UserInfo>::uninit();
    let mut used = 0;
    // SAFETY: `info` has TOKEN_USER alignment and space for the largest SID.
    if unsafe { GetTokenInformation(token, TokenUser, info.as_mut_ptr().cast(), size_of::<UserInfo>() as u32, &mut used) } == 0 {
        return Err(error());
    }
    let entry = EXPLICIT_ACCESS_W {
        grfAccessPermissions: FILE_ALL_ACCESS,
        grfAccessMode: GRANT_ACCESS,
        grfInheritance: if directory { OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE } else { 0 },
        Trustee: TRUSTEE_W {
            TrusteeForm: TRUSTEE_IS_SID,
            TrusteeType: TRUSTEE_IS_USER,
            // SAFETY: TokenUser initialized `user`; its SID points into live `info`.
            ptstrName: unsafe { (*info.as_ptr()).user.User.Sid.cast() },
            ..Default::default()
        },
    };
    let mut acl = null_mut();
    // SAFETY: The entry and SID stay live. Windows allocates the returned ACL.
    if unsafe { SetEntriesInAclW(1, &entry, null_mut(), &mut acl) } != 0 {
        return Err(error());
    }
    let path = path.as_os_str().encode_wide().chain([0]).collect::<Vec<_>>();
    // SAFETY: The path is NUL-terminated and `acl` is valid through the call.
    let result = unsafe {
        let result = SetNamedSecurityInfoW(
            path.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            acl,
            null_mut(),
        );
        LocalFree(acl.cast());
        result
    };
    if result == 0 { Ok(()) } else { Err(error()) }
}
