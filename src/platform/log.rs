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

//! Diagnostics: to stderr, or to a file once the TUI owns the terminal.

use std::cell::RefCell;
use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::marker::PhantomData;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::path::Path;
use std::rc::Rc;
use std::sync::{Arc, Mutex, Weak};
use std::thread;

#[derive(Clone)]
pub struct Target(Arc<Project>);

pub(crate) type WorkerPanic = Box<dyn Fn(String) + Send + Sync>;

struct Project {
    file: Mutex<File>,
    worker_panic: Option<WorkerPanic>,
}

/// Identifies a project scope without keeping its log or runtime alive.
#[derive(Clone)]
pub(crate) struct ScopeId(Weak<Project>);

impl PartialEq for ScopeId {
    fn eq(&self, other: &Self) -> bool {
        Weak::ptr_eq(&self.0, &other.0)
    }
}

pub(crate) fn scope_id() -> Option<ScopeId> {
    TARGET.with(|slot| slot.borrow().as_ref().cloned().map(ScopeId))
}

thread_local! {
    // A thread borrows a project's destination only during project work.
    static TARGET: RefCell<Option<Weak<Project>>> = const { RefCell::new(None) };
}

impl Target {
    pub fn open(path: &Path) -> io::Result<Self> {
        Self::open_project(path, None)
    }

    pub(crate) fn open_project(path: &Path, worker_panic: Option<WorkerPanic>) -> io::Result<Self> {
        let file = OpenOptions::new().create(true).append(true).open(path)?;
        Ok(Self(Arc::new(Project { file: Mutex::new(file), worker_panic })))
    }

    pub fn enter(&self) -> Scope {
        Scope::enter(Some(Arc::downgrade(&self.0)))
    }
}

#[must_use = "keep the scope alive while writing project diagnostics"]
pub struct Scope(Option<Weak<Project>>, PhantomData<Rc<()>>);

impl Scope {
    fn enter(target: Option<Weak<Project>>) -> Self {
        Self(TARGET.replace(target), PhantomData)
    }
}

impl Drop for Scope {
    fn drop(&mut self) {
        TARGET.replace(self.0.take());
    }
}

/// Start a project worker with the caller's log destination.
pub(crate) fn spawn<T: Send + 'static>(builder: thread::Builder, work: impl FnOnce() -> T + Send + 'static) -> io::Result<thread::JoinHandle<T>> {
    builder.spawn(inherit(work))
}

pub(crate) fn inherit<T>(work: impl FnOnce() -> T + Send) -> impl FnOnce() -> T + Send {
    let target = TARGET.with(|slot| slot.borrow().clone());
    move || {
        let _scope = Scope::enter(target.clone());
        let owned = target.as_ref().and_then(Weak::upgrade).is_some_and(|project| project.worker_panic.is_some());
        if !owned {
            return work();
        }
        match catch_unwind(AssertUnwindSafe(work)) {
            Ok(value) => value,
            Err(panic) => {
                if let Some(project) = target.as_ref().and_then(Weak::upgrade)
                    && let Some(report) = &project.worker_panic
                {
                    let name = thread::current();
                    report(format!("Worker '{}' panicked: {}", name.name().unwrap_or("unnamed"), panic_text(&*panic)));
                }
                resume_unwind(panic)
            }
        }
    }
}

pub(crate) fn panic_text(panic: &(dyn std::any::Any + Send)) -> &str {
    panic.downcast_ref::<String>().map(String::as_str).or_else(|| panic.downcast_ref::<&str>().copied()).unwrap_or("unknown panic")
}

/// Logs an offline command's detail without changing the process log destination.
pub fn in_group(data: &Path, args: std::fmt::Arguments) {
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(data.join("collab.log")) {
        let _ = writeln!(file, "{args}");
    }
}

pub fn line(args: std::fmt::Arguments) {
    TARGET.with(|slot| match slot.borrow().as_ref() {
        Some(target) => {
            // A late worker must not keep the file open or write to stderr.
            if let Some(f) = target.upgrade() {
                let _ = writeln!(f.file.lock().unwrap_or_else(|e| e.into_inner()), "{args}");
            }
        }
        None => eprintln!("{args}"),
    });
}

#[test]
fn a_panicking_scope_restores_the_callers_log() {
    let a = tempfile::tempdir().unwrap();
    let b = tempfile::tempdir().unwrap();
    let outer = Target::open(&a.path().join("collab.log")).unwrap();
    let inner = Target::open(&b.path().join("collab.log")).unwrap();
    let _scope = outer.enter();
    assert!(
        catch_unwind(AssertUnwindSafe(|| {
            let _scope = inner.enter();
            line(format_args!("inner"));
            panic!("test unwind");
        }))
        .is_err()
    );
    line(format_args!("outer"));
    assert_eq!(std::fs::read_to_string(a.path().join("collab.log")).unwrap(), "outer\n");
    assert_eq!(std::fs::read_to_string(b.path().join("collab.log")).unwrap(), "inner\n");
}

#[macro_export]
macro_rules! log {
    ($($t:tt)*) => { $crate::platform::log::line(format_args!($($t)*)) };
}
