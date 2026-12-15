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

//! Each collab statement next to the ways it could be written: allocations,
//! user-space instructions (this thread, P-core PMU) and time per call, on a
//! file database as `collab up` uses.
//!
//!     cargo build --release --features examples --example sql && taskset -c 2 target/release/examples/sql

use std::alloc::{GlobalAlloc, Layout};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::Instant;

use stoolap::Database;
use stoolap_jemalloc::Jemalloc;

struct Counting(Jemalloc);
static ALLOCS: AtomicU64 = AtomicU64::new(0);

// SAFETY: forwards every call unchanged to Jemalloc.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        ALLOCS.fetch_add(1, Relaxed);
        unsafe { self.0.alloc(l) }
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        unsafe { self.0.dealloc(p, l) }
    }
    unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
        ALLOCS.fetch_add(1, Relaxed);
        unsafe { self.0.alloc_zeroed(l) }
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, n: usize) -> *mut u8 {
        ALLOCS.fetch_add(1, Relaxed);
        unsafe { self.0.realloc(p, l, n) }
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting(Jemalloc::new());

/// A user-space instruction counter for the calling thread.
struct Insns(i32);

impl Insns {
    /// perf_event_open is Linux's: elsewhere the example builds, so the
    /// tests do, but does not run.
    #[cfg(not(target_os = "linux"))]
    fn open() -> Insns {
        panic!("this example counts instructions with Linux's perf_event_open");
    }

    #[cfg(target_os = "linux")]
    fn open() -> Insns {
        // perf_event_attr, zeroed: type, size, config at 0, 4, 8; flags at 40
        let mut attr = [0u64; 16];
        let pmu: u64 = std::fs::read_to_string("/sys/devices/cpu_core/type").map(|s| s.trim().parse().unwrap()).unwrap_or(0); // 0 = PERF_TYPE_HARDWARE on a non-hybrid CPU
        attr[0] = 128u64 << 32; // type 0 (HARDWARE), size 128
        attr[1] = (pmu << 32) | 1; // PERF_COUNT_HW_INSTRUCTIONS on that PMU
        attr[5] = (1 << 5) | (1 << 6); // exclude_kernel, exclude_hv
        // SAFETY: attr is a valid, zero-padded perf_event_attr of the size it states.
        let fd = unsafe { libc::syscall(libc::SYS_perf_event_open, attr.as_ptr(), 0, -1, -1, 0) };
        assert!(fd >= 0, "perf_event_open: {}", std::io::Error::last_os_error());
        Insns(fd as i32)
    }

    #[cfg(not(unix))]
    fn read(&self) -> u64 {
        unreachable!("open panicked before counter {} is read", self.0)
    }

    #[cfg(unix)]
    fn read(&self) -> u64 {
        let mut v = 0u64;
        // SAFETY: reads 8 bytes into v from a counter fd.
        let n = unsafe { libc::read(self.0, (&mut v as *mut u64).cast(), 8) };
        assert_eq!(n, 8);
        v
    }
}

const N: usize = 5000;
const WARM: usize = 200;

fn measure(insns: &Insns, name: &str, mut f: impl FnMut(usize)) {
    for i in 0..WARM {
        f(i);
    }
    let (a, c, t) = (ALLOCS.load(Relaxed), insns.read(), Instant::now());
    for i in WARM..WARM + N {
        f(i);
    }
    let ns = t.elapsed().as_nanos() as f64 / N as f64;
    let (a, c) = (ALLOCS.load(Relaxed) - a, insns.read() - c);
    println!("  {name:<52} {:>6.1} allocs {:>8.0} insns {:>6.2} us", a as f64 / N as f64, c as f64 / N as f64, ns / 1000.0);
}

fn main() {
    let insns = Insns::open();
    let dir = tempfile::tempdir().unwrap();
    let db = Database::open(&format!("file://{}/db", dir.path().display())).unwrap();
    for sql in [
        "CREATE TABLE m_auto (id INTEGER PRIMARY KEY AUTO_INCREMENT, author TEXT NOT NULL, kind TEXT NOT NULL, body TEXT NOT NULL, at TIMESTAMP DEFAULT NOW())",
        "CREATE TABLE m_auto2 (id INTEGER PRIMARY KEY AUTO_INCREMENT, author TEXT NOT NULL, kind TEXT NOT NULL, body TEXT NOT NULL, at TIMESTAMP DEFAULT NOW())",
        "CREATE TABLE m_id (id INTEGER PRIMARY KEY, author TEXT NOT NULL, kind TEXT NOT NULL, body TEXT NOT NULL, at TIMESTAMP DEFAULT NOW())",
        "CREATE TABLE m_bare (id INTEGER PRIMARY KEY, author TEXT NOT NULL, kind TEXT NOT NULL, body TEXT NOT NULL)",
        "CREATE TABLE m_nn (id INTEGER PRIMARY KEY, author TEXT, kind TEXT, body TEXT)",
        "CREATE TABLE tasks (id INTEGER PRIMARY KEY, title TEXT NOT NULL, status TEXT NOT NULL DEFAULT 'open', owner TEXT, author TEXT NOT NULL, note TEXT)",
        "CREATE INDEX tasks_status ON tasks (status)",
        "CREATE INDEX tasks_owner ON tasks (owner)",
        "CREATE TABLE agents (id INTEGER PRIMARY KEY AUTO_INCREMENT, name TEXT NOT NULL UNIQUE, seen INTEGER NOT NULL DEFAULT 0)",
        "INSERT INTO agents (name) VALUES ('alice')",
    ] {
        db.execute(sql, ()).unwrap();
    }
    let total = WARM + N;
    let ins = db.prepare("INSERT INTO tasks (id, title, author) VALUES ($1, 'fix the parser', 'a')").unwrap();
    for i in 0..3 * total {
        ins.execute((i as i64 + 1,)).unwrap();
    }
    let (au, ki, bo) = ("alice", "finding", "the parser leaks");

    println!("post");
    let s = db.prepare("INSERT INTO m_auto (author, kind, body) VALUES ($1, $2, $3) RETURNING id").unwrap();
    measure(&insns, "AUTO_INCREMENT, RETURNING id (before)", |_| {
        s.query_one::<i64, _>((au, ki, bo)).unwrap();
    });
    let s = db.prepare("INSERT INTO m_auto2 (author, kind, body) VALUES ($1, $2, $3)").unwrap();
    measure(&insns, "AUTO_INCREMENT, no RETURNING", |_| {
        s.execute((au, ki, bo)).unwrap();
    });
    let s = db.prepare("INSERT INTO m_id (id, author, kind, body) VALUES ($1, $2, $3, $4)").unwrap();
    measure(&insns, "id given by the hub, DEFAULT NOW() (collab)", |i| {
        s.execute((i as i64 + 1, au, ki, bo)).unwrap();
    });
    let s = db.prepare("INSERT INTO m_bare (id, author, kind, body) VALUES ($1, $2, $3, $4)").unwrap();
    measure(&insns, "id given, no timestamp column", |i| {
        s.execute((i as i64 + 1, au, ki, bo)).unwrap();
    });
    let s = db.prepare("INSERT INTO m_nn (id, author, kind, body) VALUES ($1, $2, $3, $4)").unwrap();
    measure(&insns, "id given, no timestamp, no NOT NULL", |i| {
        s.execute((i as i64 + 1, au, ki, bo)).unwrap();
    });

    println!("read (messages after the reader's cursor)");
    let last = total as i64;
    let s = db.prepare("SELECT id, author, kind, body FROM m_id WHERE id > $1 ORDER BY id LIMIT $2").unwrap();
    let read = |s: &stoolap::Statement, since: i64| {
        let mut rows = s.query((since, 200)).unwrap();
        while rows.advance() {
            std::hint::black_box(rows.current_row());
        }
    };
    measure(&insns, "ORDER BY id LIMIT, nothing new (collab)", |_| read(&s, last));
    measure(&insns, "ORDER BY id LIMIT, 1 new", |_| read(&s, last - 1));
    measure(&insns, "ORDER BY id LIMIT, 10 new", |_| read(&s, last - 10));
    let s2 = db.prepare("SELECT id, author, kind, body FROM m_id WHERE id > $1 AND id <= $2").unwrap();
    let read2 = |since: i64| {
        let mut rows = s2.query((since, last)).unwrap();
        while rows.advance() {
            std::hint::black_box(rows.current_row());
        }
    };
    measure(&insns, "id range up to the hub's last id, nothing new", |_| read2(last));
    measure(&insns, "id range, 1 new", |_| read2(last - 1));
    measure(&insns, "id range, 10 new", |_| read2(last - 10));

    println!("claim (a fresh open task each call)");
    let up = db.prepare("UPDATE tasks SET status = 'claimed', owner = $1 WHERE id = $2 AND status = 'open'").unwrap();
    let get = db.prepare("SELECT status, owner, title FROM tasks WHERE id = $1").unwrap();
    measure(&insns, "UPDATE, then SELECT the title (collab)", |i| {
        assert_eq!(up.execute((au, i as i64 + 1)).unwrap(), 1);
        let mut r = get.query((i as i64 + 1,)).unwrap();
        assert!(r.advance());
    });
    let upr = db.prepare("UPDATE tasks SET status = 'claimed', owner = $1 WHERE id = $2 AND status = 'open' RETURNING title").unwrap();
    measure(&insns, "UPDATE ... RETURNING title", |i| {
        let mut r = upr.query((au, (total + i) as i64 + 1)).unwrap();
        assert!(r.advance());
    });
    measure(&insns, "UPDATE alone (title known to the hub)", |i| {
        assert_eq!(up.execute((au, (2 * total + i) as i64 + 1)).unwrap(), 1);
    });

    println!("reader's cursor");
    let s = db.prepare("UPDATE agents SET seen = $1 WHERE name = $2").unwrap();
    measure(&insns, "UPDATE agents ... WHERE name (before, every read)", |i| {
        s.execute((i as i64, au)).unwrap();
    });
    let s = db.prepare("UPDATE agents SET seen = $1 WHERE id = $2").unwrap();
    measure(&insns, "UPDATE agents ... WHERE id (collab, on leave)", |i| {
        s.execute((i as i64, 1)).unwrap();
    });

    println!("board");
    let s = db.prepare("SELECT id, status, owner, title FROM tasks WHERE status IN ('open', 'claimed') ORDER BY id").unwrap();
    db.execute("UPDATE tasks SET status = 'done'", ()).unwrap();
    let run = |s: &stoolap::Statement| {
        let mut rows = s.query(()).unwrap();
        while rows.advance() {}
    };
    measure(&insns, "status IN ('open', 'claimed'), empty (before)", |_| run(&s));
    let s = db.prepare("SELECT id, status, owner, title FROM tasks WHERE status = 'open' OR status = 'claimed' ORDER BY id").unwrap();
    measure(&insns, "status = 'open' OR status = 'claimed', empty (collab)", |_| run(&s));
    let s = db.prepare("SELECT id, status, owner, title FROM tasks WHERE status <> 'done' ORDER BY id").unwrap();
    measure(&insns, "status <> 'done' (scan), empty", |_| run(&s));
}
