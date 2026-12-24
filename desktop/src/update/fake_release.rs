//! A local server with one signed release, for the update tests.

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

pub const PACKAGE: &[u8] = b"collab update test package";
/// The version that `SIGNATURE` names.
pub const VERSION: &str = "1.0.0";
// Generated for this fixture with minisign. The private key was discarded.
pub const KEY: &str =
    "dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXkgQzI3MkU2QjUwRDdFQzZBNQpSV1NseG40TnRlWnl3azAvRXluZll6MURCVkxCdFZGRlJodE91bTFTa2JyUERpajhacUxzTUhMSQo=";
const SIGNATURE: &str = concat!(
    "dW50cnVzdGVkIGNvbW1lbnQ6IHNpZ25hdHVyZSBmcm9tIG1pbmlzaWduIHNlY3JldCBrZXkKUlVTbHhuNE50ZVp5d25XOUxNWWNGUlNIbm9SYVZPdjdN",
    "c3RjSVJDa2o4c0RNRFlRQ2ZwSUFoL1FJaTZWaGVjYVhLTEltT3dhUkRkUEhJWWk4Mk5PR2FKK0RDc0VqSjNRdVFzPQp0cnVzdGVkIGNvbW1lbnQ6IGZp",
    "bGU6cGFja2FnZQl2ZXJzaW9uOjEuMC4wClVmYXdObjVLamNTK2Q5S2UxVzhybURMOHdQV3VRbHBCVTNsTFVlMHFhTGY1VXJzRkRWcndpck82QWltaDJE",
    "UUZKVG50VzU4Qlh3VWJXRHFlZGtLcUN3PT0K",
);

#[cfg_attr(not(target_os = "linux"), expect(dead_code, reason = "only the Linux window tests use every answer"))]
#[derive(Clone)]
pub enum Answer {
    Unavailable,
    /// Announce this version with these package bytes.
    Release(&'static str, &'static [u8]),
    /// As `Release`, but the package waits until the answer changes.
    HeldPackage(&'static str),
}

pub struct FakeRelease {
    origin: String,
    shared: Arc<Shared>,
}

struct Shared {
    state: Mutex<(Answer, Vec<String>)>,
    changed: Condvar,
}

impl FakeRelease {
    pub fn start(answer: Answer) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let shared = Arc::new(Shared { state: Mutex::new((answer, Vec::new())), changed: Condvar::new() });
        let (server, address) = (shared.clone(), origin.clone());
        // The thread ends with the test's process.
        std::thread::spawn(move || {
            for socket in listener.incoming() {
                // A cancelled check closes its connection early.
                let _ = server.answer(socket.unwrap(), &address);
            }
        });
        Self { origin, shared }
    }

    #[cfg_attr(not(target_os = "linux"), expect(dead_code, reason = "only the Linux window tests change the answer"))]
    pub fn set(&self, answer: Answer) {
        self.shared.state.lock().unwrap().0 = answer;
        self.shared.changed.notify_all();
    }

    /// The paths that the app asked for, in order.
    pub fn requests(&self) -> Vec<String> {
        self.shared.state.lock().unwrap().1.clone()
    }

    pub fn configure(&self, config: &mut tauri::Config) {
        config.plugins.0.insert(
            "updater".into(),
            serde_json::json!({
                "pubkey": KEY,
                "endpoints": [format!("{}/update", self.origin)],
                "requireSignedVersion": true,
                "dangerousInsecureTransportProtocol": true,
            }),
        );
    }
}

impl Shared {
    fn answer(&self, mut socket: TcpStream, origin: &str) -> std::io::Result<()> {
        socket.set_read_timeout(Some(Duration::from_secs(5)))?;
        let mut reader = BufReader::new(&mut socket);
        let mut line = String::new();
        reader.read_line(&mut line)?;
        let path = line.split(' ').nth(1).unwrap_or_default().to_owned();
        while line != "\r\n" {
            line.clear();
            if reader.read_line(&mut line)? == 0 {
                return Ok(());
            }
        }
        let mut state = self.state.lock().unwrap();
        state.1.push(path.clone());
        if path == "/package" {
            state = self.changed.wait_while(state, |(answer, _)| matches!(answer, Answer::HeldPackage(_))).unwrap();
        }
        let answer = state.0.clone();
        drop(state);
        let (status, body) = match (path.as_str(), answer) {
            ("/update", Answer::Release(version, _) | Answer::HeldPackage(version)) => ("200 OK", manifest(origin, version).into_bytes()),
            ("/package", Answer::Release(_, bytes)) => ("200 OK", bytes.to_vec()),
            _ => ("503 Service Unavailable", Vec::new()),
        };
        write!(socket, "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len())?;
        socket.write_all(&body)
    }
}

/// A release's latest.json names one package for each platform.
fn manifest(origin: &str, version: &str) -> String {
    let os = if cfg!(target_os = "macos") { "darwin" } else { std::env::consts::OS };
    serde_json::json!({ "version": version, "platforms": {
        format!("{os}-{}", std::env::consts::ARCH): { "url": format!("{origin}/package"), "signature": SIGNATURE },
        "other-platform": { "url": format!("{origin}/other"), "signature": "" },
    } })
    .to_string()
}
