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

//! Allocations and round-trip time per request, through the real socket.
//!
//!     cargo run --release --features examples --example bench
//!
//! Allocations are counted for the whole process (server and client); the
//! client sends prebuilt lines and reads into a reused buffer, so what is
//! counted is the server's work.

use std::alloc::{GlobalAlloc, Layout};
use std::io::{BufRead, BufReader, Write};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::Instant;

use collab::platform::ipc::{self, Stream};
use collab::platform::paths::Paths;
use collab::runtime::server;
use stoolap_jemalloc::Jemalloc;

struct Counting(Jemalloc);

static ALLOCS: AtomicU64 = AtomicU64::new(0);
static BYTES: AtomicU64 = AtomicU64::new(0);

// SAFETY: forwards every call unchanged to Jemalloc.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        ALLOCS.fetch_add(1, Relaxed);
        BYTES.fetch_add(l.size() as u64, Relaxed);
        unsafe { self.0.alloc(l) }
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        unsafe { self.0.dealloc(p, l) }
    }
    unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
        ALLOCS.fetch_add(1, Relaxed);
        BYTES.fetch_add(l.size() as u64, Relaxed);
        unsafe { self.0.alloc_zeroed(l) }
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, n: usize) -> *mut u8 {
        ALLOCS.fetch_add(1, Relaxed);
        BYTES.fetch_add(n as u64, Relaxed);
        unsafe { self.0.realloc(p, l, n) }
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting(Jemalloc::new());

struct Client {
    r: BufReader<Stream>,
    w: Stream,
    line: Vec<u8>,
}

impl Client {
    fn join(paths: &Paths, name: &str) -> Client {
        let w = ipc::connect(&paths.sock).unwrap();
        let mut c = Client { r: BufReader::new(ipc::clone(&w).unwrap()), w, line: Vec::with_capacity(1 << 20) };
        writeln!(c.w, "collab-hello {name}").unwrap();
        c.rt(br#"{"jsonrpc":"2.0","id":0,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}
"#);
        c
    }

    /// One round trip.
    fn rt(&mut self, req: &[u8]) {
        self.w.write_all(req).unwrap();
        self.line.clear();
        self.r.read_until(b'\n', &mut self.line).unwrap();
        assert!(!self.line.windows(9).any(|w| w == br#""isError""#), "{}", String::from_utf8_lossy(&self.line));
    }
}

fn call(id: usize, tool: &str, args: &str) -> Vec<u8> {
    format!("{{\"jsonrpc\":\"2.0\",\"id\":{id},\"method\":\"tools/call\",\"params\":{{\"name\":\"{tool}\",\"arguments\":{args}}}}}\n").into_bytes()
}

/// Runs `reqs` through `c` and prints allocations and time per request.
fn measure(name: &str, c: &mut Client, reqs: &[Vec<u8>]) {
    let (a0, b0) = (ALLOCS.load(Relaxed), BYTES.load(Relaxed));
    let mut times: Vec<u64> = Vec::with_capacity(reqs.len());
    let (a1, b1);
    {
        for r in reqs {
            let t = Instant::now();
            c.rt(r);
            times.push(t.elapsed().as_nanos() as u64);
        }
        // the Vec above was sized beforehand: the client allocated nothing
        a1 = ALLOCS.load(Relaxed);
        b1 = BYTES.load(Relaxed);
    }
    times.sort_unstable();
    let n = reqs.len() as f64;
    let pct = |p: f64| times[((times.len() - 1) as f64 * p) as usize] as f64 / 1000.0;
    println!(
        "{name:<26} {:>7.1} allocs  {:>8.0} B   p50 {:>6.1} us  p90 {:>6.1} us  p99 {:>6.1} us",
        (a1 - a0) as f64 / n,
        (b1 - b0) as f64 / n,
        pct(0.5),
        pct(0.9),
        pct(0.99),
    );
}

fn main() {
    const N: usize = 2000;
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::new(dir.path().to_owned(), dir.path().join("s.sock"));
    server::start(&paths).unwrap();
    let mut a = Client::join(&paths, "alice");
    let mut b = Client::join(&paths, "bob");

    let ping: Vec<Vec<u8>> = (0..N).map(|i| format!("{{\"jsonrpc\":\"2.0\",\"id\":{i},\"method\":\"ping\"}}\n").into_bytes()).collect();
    let post_short: Vec<_> = (0..N).map(|i| call(i, "post", r#"{"kind":"finding","body":"the parser leaks"}"#)).collect();
    let body = "x".repeat(2000);
    let post_long: Vec<_> = (0..N).map(|i| call(i, "post", &format!(r#"{{"kind":"finding","body":"{body}"}}"#))).collect();
    let read: Vec<_> = (0..N).map(|i| call(i, "read", "{}")).collect();
    let tasks: Vec<_> = (0..N).map(|i| call(i, "task", r#"{"title":"fix the parser"}"#)).collect();
    let claims: Vec<_> = (0..N).map(|i| call(i, "claim", &format!(r#"{{"id":{}}}"#, i + 1))).collect();
    let dones: Vec<_> = (0..N).map(|i| call(i, "done", &format!(r#"{{"id":{},"note":"parser.rs"}}"#, i + 1))).collect();
    let warm = |c: &mut Client, reqs: &[Vec<u8>]| reqs[..50].iter().for_each(|r| c.rt(r));

    // BENCH_PROF=post|read|claim: write a pprof of every allocation that
    // request makes to /tmp/.../<name>.pb instead of measuring
    if let Ok(what) = std::env::var("BENCH_PROF") {
        let (c, reqs) = match what.as_str() {
            "post" => (&mut b, &post_short),
            "read" => (&mut a, &read),
            _ => (&mut a, &tasks),
        };
        reqs.iter().for_each(|r| c.rt(r)); // warm, and let every thread see activation
        stoolap_jemalloc::prof::set_sample_interval(1);
        stoolap_jemalloc::prof::activate();
        reqs.iter().for_each(|r| c.rt(r));
        reqs.iter().for_each(|r| c.rt(r));
        stoolap_jemalloc::prof::deactivate();
        let path = std::env::var("BENCH_PROF_OUT").unwrap();
        stoolap_jemalloc::prof::write_pprof(&path).unwrap();
        return;
    }
    println!("collab {} · {N} requests each · per request:", env!("CARGO_PKG_VERSION"));
    warm(&mut a, &ping);
    measure("ping (transport only)", &mut a, &ping);
    warm(&mut b, &post_short);
    measure("post, 16 B body", &mut b, &post_short);
    measure("post, 2 KB body", &mut b, &post_long);
    a.rt(&read[0]); // catch up
    warm(&mut a, &read);
    measure("read, nothing new", &mut a, &read);
    // one new message before every read
    let (a0, b0) = (ALLOCS.load(Relaxed), BYTES.load(Relaxed));
    let mut t = 0u128;
    for i in 0..N {
        b.rt(&post_short[i]);
        let s = Instant::now();
        a.rt(&read[i]);
        t += s.elapsed().as_nanos();
    }
    println!(
        "{:<26} {:>7.1} allocs  {:>8.0} B   mean {:>5.1} us (allocs include the post)",
        "post + read 1 new",
        (ALLOCS.load(Relaxed) - a0) as f64 / N as f64,
        (BYTES.load(Relaxed) - b0) as f64 / N as f64,
        t as f64 / N as f64 / 1000.0
    );
    measure("task (add + notice)", &mut a, &tasks);
    measure("claim (+ notice)", &mut a, &claims);
    measure("done (+ notice)", &mut a, &dones);
}
