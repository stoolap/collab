use std::io;
use std::os::windows::io::{AsHandle, AsRawHandle};
use std::path::Path;
use std::ptr::null_mut;

use interprocess::ConnectWaitMode;
use interprocess::local_socket::{ConnectOptions, GenericNamespaced, ListenerOptions, ToNsName};
use interprocess::os::windows::local_socket::ListenerOptionsExt;
use interprocess::os::windows::named_pipe::{DuplexPipeStream, pipe_mode::Bytes};
use interprocess::os::windows::security_descriptor::{AsSecurityDescriptorExt, BorrowedSecurityDescriptor, SecurityDescriptor};
use windows_sys::Win32::Foundation::LocalFree;
use windows_sys::Win32::Security::Authorization::{GetSecurityInfo, SE_FILE_OBJECT};
use windows_sys::Win32::Security::{
    EqualSid, InitializeSecurityDescriptor, OWNER_SECURITY_INFORMATION, SECURITY_DESCRIPTOR, SetSecurityDescriptorDacl, SetSecurityDescriptorOwner,
};

use super::{Listener, Stream};
use crate::platform::files::{with_user, with_user_acl};

/// A pipe name holds no path separators or drive colon.
pub(super) fn pipe(path: &Path) -> String {
    format!("collab-{}", path.to_string_lossy().replace(['\\', '/', ':'], "-"))
}

pub(super) fn private_descriptor() -> io::Result<SecurityDescriptor> {
    const SECURITY_DESCRIPTOR_REVISION: u32 = 1;
    with_user_acl(0, |sid, acl| {
        let mut descriptor = SECURITY_DESCRIPTOR::default();
        let pointer = (&raw mut descriptor).cast();
        // SAFETY: The descriptor is writable. The SID and ACL live until this callback returns.
        unsafe {
            if InitializeSecurityDescriptor(pointer, SECURITY_DESCRIPTOR_REVISION) == 0
                || SetSecurityDescriptorOwner(pointer, sid, 0) == 0
                || SetSecurityDescriptorDacl(pointer, 1, acl, 0) == 0
            {
                return Err(io::Error::last_os_error());
            }
            BorrowedSecurityDescriptor::from_ref(&descriptor).to_owned_sd()
        }
    })
}

pub(super) fn bind(path: &Path) -> io::Result<Listener> {
    // interprocess sets PIPE_REJECT_REMOTE_CLIENTS for local-socket listeners.
    ListenerOptions::new().name(pipe(path).to_ns_name::<GenericNamespaced>()?).security_descriptor(private_descriptor()?).create_sync()
}

pub(super) fn connect(path: &Path, wait: ConnectWaitMode) -> io::Result<Stream> {
    let stream = if matches!(wait, ConnectWaitMode::Unbounded) {
        ConnectOptions::new().name(pipe(path).to_ns_name::<GenericNamespaced>()?).connect_sync()?
    } else {
        // The local-socket adapter ignores wait_mode on Windows.
        let path = format!(r"\\.\pipe\{}", pipe(path));
        let stream = DuplexPipeStream::<Bytes>::connect_by_path_with_wait_mode(path.as_str(), wait)?;
        Stream::NamedPipe(stream.into())
    };
    let Stream::NamedPipe(pipe) = &stream;
    with_user(|sid| {
        let (mut owner, mut descriptor) = (null_mut(), null_mut());
        // SAFETY: The pipe is live and the two output slots are writable.
        let status = unsafe {
            GetSecurityInfo(
                pipe.as_handle().as_raw_handle(),
                SE_FILE_OBJECT,
                OWNER_SECURITY_INFORMATION,
                &mut owner,
                null_mut(),
                null_mut(),
                null_mut(),
                &mut descriptor,
            )
        };
        if status != 0 {
            return Err(io::Error::from_raw_os_error(status as i32));
        }
        // SAFETY: The owner SID belongs to the descriptor returned by GetSecurityInfo.
        let owned = unsafe {
            let owned = !owner.is_null() && EqualSid(owner, sid) != 0;
            LocalFree(descriptor.cast());
            owned
        };
        if owned { Ok(()) } else { Err(io::Error::new(io::ErrorKind::PermissionDenied, "The Collab pipe is not owned by the current Windows user.")) }
    })?;
    Ok(stream)
}

#[cfg(test)]
#[test]
fn new_pipe_has_only_the_current_user_in_its_acl() {
    use interprocess::local_socket::traits::Listener as _;
    use windows_sys::Win32::Security::{ACCESS_ALLOWED_ACE, DACL_SECURITY_INFORMATION, GetAce, GetKernelObjectSecurity};

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("socket");
    let listener = bind(&path).unwrap();
    let _client = connect(&path, ConnectWaitMode::Unbounded).unwrap();
    let Stream::NamedPipe(pipe) = listener.accept().unwrap();
    let mut descriptor = [0usize; 128];
    let mut needed = 0;
    // SAFETY: The handle lives and the output buffer has DWORD alignment.
    unsafe {
        let ok = GetKernelObjectSecurity(
            pipe.as_handle().as_raw_handle(),
            DACL_SECURITY_INFORMATION,
            descriptor.as_mut_ptr().cast(),
            size_of_val(&descriptor) as u32,
            &mut needed,
        );
        assert_ne!(ok, 0, "{}", io::Error::last_os_error());
        let descriptor = BorrowedSecurityDescriptor::from_ptr(descriptor.as_ptr().cast());
        let (acl, _) = descriptor.dacl().unwrap().unwrap();
        assert!(!acl.is_null());
        assert_eq!((*acl).AceCount, 1);
        let mut entry = null_mut();
        assert_ne!(GetAce(acl, 0, &mut entry), 0);
        let entry = &*entry.cast::<ACCESS_ALLOWED_ACE>();
        assert_eq!(entry.Header.AceType, 0);
        with_user(|sid| {
            assert_ne!(EqualSid((&raw const entry.SidStart).cast_mut().cast(), sid), 0);
            Ok(())
        })
        .unwrap();
    }
}
