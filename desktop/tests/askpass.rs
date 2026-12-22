//! The app under the helper's name: it asks on the socket and opens no window.
#![cfg(unix)]

use std::io::{Read, Write};
use std::os::unix::net::UnixListener;
use std::process::{Command, Output};

#[test]
fn the_app_is_its_own_password_helper() {
    let dir = tempfile::tempdir().unwrap();
    let helper = dir.path().join(collab::runtime::askpass::HELPER);
    std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_collab-desktop"), &helper).unwrap();
    let socket = dir.path().join("s");
    let listener = UnixListener::bind(&socket).unwrap();
    let requests = std::thread::spawn(move || {
        let answers = [("fake", "Password:"), ("yes", "Allow?")].map(|(answer, prompt)| {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = String::new();
            while !request.ends_with(prompt) {
                let mut buffer = [0; 256];
                let count = stream.read(&mut buffer).unwrap();
                assert!(count > 0, "{request}");
                request.push_str(std::str::from_utf8(&buffer[..count]).unwrap());
            }
            write!(stream, "answer\n{answer}").unwrap();
            request
        });
        drop(listener);
        answers
    });
    let ask = |prompt: &str, hint: &str| -> Output {
        Command::new(&helper).arg(prompt).env("COLLAB_ASKPASS_SOCKET", &socket).env("SSH_ASKPASS_PROMPT", hint).env_remove("DISPLAY").output().unwrap()
    };
    let password = ask("Password:", "");
    assert!(password.status.success() && password.stdout == b"fake\n", "{password:?}");
    let told = ask("Touch your key", "none");
    assert!(!told.status.success() && told.stdout.is_empty(), "{told:?}");
    let yes = ask("Allow?", "confirm");
    assert!(yes.status.success() && yes.stdout == b"yes\n", "{yes:?}");
    assert_eq!(requests.join().unwrap(), ["collab-askpass 9\nPassword:", "collab-askpass 6 confirm\nAllow?"]);

    let closed = ask("Password:", "");
    assert!(!closed.status.success() && String::from_utf8_lossy(&closed.stderr).contains("Collab does not answer"), "{closed:?}");
}
