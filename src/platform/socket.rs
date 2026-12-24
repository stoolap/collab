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

//! A send that can wait long for a slow peer and still be stopped.

use std::io;
use std::net::TcpStream;
#[cfg(windows)]
use std::time::Duration;

/// Sends the first part of `bytes` and says how many went. It waits for room
/// while `go_on`, asked again each time the socket's write timeout passes.
#[cfg(unix)]
pub(crate) fn send(mut stream: &TcpStream, bytes: &[u8], mut go_on: impl FnMut() -> bool) -> io::Result<usize> {
    use std::io::Write;
    while go_on() {
        match stream.write(bytes) {
            Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => {}
            sent => return sent,
        }
    }
    Err(io::ErrorKind::TimedOut.into())
}

/// As on Unix. But a blocking send that times out on Windows may have sent a
/// part of its bytes and does not say how many, so it cannot be tried again.
/// This is one overlapped send, and each timeout only looks at it again.
#[cfg(windows)]
pub(crate) fn send(stream: &TcpStream, bytes: &[u8], mut go_on: impl FnMut() -> bool) -> io::Result<usize> {
    use std::cell::UnsafeCell;
    use std::os::windows::io::{AsRawSocket, FromRawHandle, OwnedHandle};
    use std::ptr::null_mut;

    use windows_sys::Win32::Foundation::{HANDLE, WAIT_TIMEOUT};
    use windows_sys::Win32::Networking::WinSock::{SOCKET, WSA_IO_PENDING, WSABUF, WSAGetOverlappedResult, WSASend};
    use windows_sys::Win32::System::IO::{CancelIoEx, OVERLAPPED};
    use windows_sys::Win32::System::Threading::{CreateEventW, WaitForSingleObject};

    // It ends only when all its bytes are taken: a small one shows that a slow peer still reads.
    const PART: usize = 16 << 10;

    /// A send that started. The system writes to `over` until the send ends, so
    /// only pointers to it are made, never a reference to what is in the cell.
    struct Sending<'a> {
        socket: SOCKET,
        over: &'a UnsafeCell<OVERLAPPED>,
        ended: bool,
    }

    impl Sending<'_> {
        /// Waits until the system no longer uses the bytes and `over`.
        fn end(&mut self) -> io::Result<usize> {
            let (mut sent, mut flags) = (0, 0);
            // SAFETY: The socket and `over` are live, and `over` belongs to this send.
            let result = match unsafe { WSAGetOverlappedResult(self.socket, self.over.get(), &mut sent, 1, &mut flags) } {
                0 => Err(io::Error::last_os_error()),
                _ => Ok(sent as usize),
            };
            self.ended = true;
            result
        }
    }

    impl Drop for Sending<'_> {
        fn drop(&mut self) {
            if !self.ended {
                // SAFETY: As in `end`. The cancel only asks: `end` waits for the send.
                unsafe { CancelIoEx(self.socket as HANDLE, self.over.get()) };
                let _ = self.end();
            }
        }
    }

    if !go_on() {
        return Err(io::ErrorKind::TimedOut.into());
    }
    let tick = stream.write_timeout()?.unwrap_or(Duration::from_millis(250)).as_millis() as u32;
    // SAFETY: An event with no name and the default security.
    let event = unsafe { CreateEventW(null_mut(), 1, 0, null_mut()) };
    if event.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: The event is new and has no other owner.
    let _close = unsafe { OwnedHandle::from_raw_handle(event) };
    let part = &bytes[..bytes.len().min(PART)];
    let buffer = WSABUF { len: part.len() as u32, buf: part.as_ptr().cast_mut() };
    let socket = stream.as_raw_socket() as SOCKET;
    // Made before `sending`, so it and the event outlive the wait in its drop.
    let over = UnsafeCell::new(OVERLAPPED { hEvent: event, ..Default::default() });
    // SAFETY: The system only reads the bytes. They and `over` stay in place until `sending` drops, which waits for the send's end.
    let result = unsafe { WSASend(socket, &buffer, 1, null_mut(), 0, over.get(), None) };
    if result != 0 {
        let error = io::Error::last_os_error();
        if error.raw_os_error() != Some(WSA_IO_PENDING) {
            return Err(error);
        }
    }
    let mut sending = Sending { socket, over: &over, ended: false };
    // SAFETY: The event is live.
    while unsafe { WaitForSingleObject(event, tick) } == WAIT_TIMEOUT {
        if !go_on() {
            return Err(io::ErrorKind::TimedOut.into());
        }
    }
    sending.end()
}
