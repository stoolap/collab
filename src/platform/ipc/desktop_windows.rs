use std::io;
use std::os::windows::io::{AsHandle, AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use std::ptr::null_mut;
use std::time::Duration;

use interprocess::ConnectWaitMode;
use interprocess::local_socket::traits::Stream as _;
use interprocess::os::windows::security_descriptor::AsSecurityDescriptorExt;
use windows_sys::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError, LocalFree, SetLastError};
use windows_sys::Win32::Security::{Authorization::ConvertSidToStringSidW, SECURITY_ATTRIBUTES};
use windows_sys::Win32::System::Pipes::PeekNamedPipe;
use windows_sys::Win32::System::RemoteDesktop::ProcessIdToSessionId;
use windows_sys::Win32::System::Threading::{CreateMutexW, GetCurrentProcessId};
use windows_sys::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow;

use super::super::{Listener, Stream, windows};
use crate::platform::files::with_user;

pub type Lock = OwnedHandle;

pub fn endpoint() -> io::Result<PathBuf> {
    let mut session = 0;
    // SAFETY: The current process ID is live and the session output is writable.
    if unsafe { ProcessIdToSessionId(GetCurrentProcessId(), &mut session) } == 0 {
        return Err(io::Error::last_os_error());
    }
    with_user(|sid| {
        let mut text = null_mut();
        // SAFETY: sid and the writable pointer slot live through the call.
        if unsafe { ConvertSidToStringSidW(sid, &mut text) } == 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: Windows returned a NUL-terminated SID string allocated with LocalAlloc.
        let sid = unsafe {
            let mut len = 0;
            while *text.add(len) != 0 {
                len += 1;
            }
            let sid = String::from_utf16_lossy(std::slice::from_raw_parts(text, len));
            LocalFree(text.cast());
            sid
        };
        Ok(PathBuf::from(format!("desktop-{sid}-{session}")))
    })
}

pub(super) fn lock(path: &Path) -> io::Result<Option<Lock>> {
    let name = format!(r"Local\{}", windows::pipe(path)).encode_utf16().chain([0]).collect::<Vec<_>>();
    let descriptor = windows::private_descriptor()?;
    let mut attributes = SECURITY_ATTRIBUTES { nLength: size_of::<SECURITY_ATTRIBUTES>() as u32, ..Default::default() };
    descriptor.write_to_security_attributes(&mut attributes);
    // SAFETY: The descriptor and NUL-terminated name live through CreateMutexW.
    let (handle, status) = unsafe {
        SetLastError(0);
        let handle = CreateMutexW(&attributes, 0, name.as_ptr());
        (handle, GetLastError())
    };
    if handle.is_null() {
        return Err(io::Error::from_raw_os_error(status as i32));
    }
    // SAFETY: CreateMutexW returned an owned handle. The object exists as long as this handle lives.
    let lock = unsafe { OwnedHandle::from_raw_handle(handle) };
    Ok((status != ERROR_ALREADY_EXISTS).then_some(lock))
}

pub(super) fn listen(path: &Path) -> io::Result<Listener> {
    windows::bind(path)
}

pub fn connect(path: &Path) -> io::Result<Stream> {
    let stream = windows::connect(path, ConnectWaitMode::Timeout(Duration::ZERO))?;
    nonblocking(&stream)?;
    Ok(stream)
}

pub(super) fn nonblocking(stream: &Stream) -> io::Result<()> {
    stream.set_nonblocking(true)
}

pub(super) fn check_readable(stream: &Stream) -> io::Result<()> {
    let Stream::NamedPipe(pipe) = stream;
    let mut available = 0;
    // SAFETY: The pipe is live and `available` is the only output requested.
    if unsafe { PeekNamedPipe(pipe.as_handle().as_raw_handle(), null_mut(), 0, null_mut(), &mut available, null_mut()) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // interprocess treats ReadFile's ERROR_NO_DATA as EOF. Peek distinguishes
    // an empty live pipe from a closed one. This stream has only one reader.
    if available == 0 { Err(io::ErrorKind::WouldBlock.into()) } else { Ok(()) }
}

pub(super) fn allow_focus(stream: &Stream) {
    let Stream::NamedPipe(pipe) = stream;
    if let Ok(pid) = pipe.inner().server_process_id() {
        // SAFETY: This stream has already passed the owner check. The call grants focus, not process access.
        unsafe { AllowSetForegroundWindow(pid) };
    }
}
