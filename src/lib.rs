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

pub mod agents;
pub mod app;
#[cfg(target_os = "linux")]
mod browser;
pub mod cli;
pub mod harness;
pub mod http;
pub mod mcp;
pub mod mcp_config;
pub mod mcp_tools;
mod model_names;
mod names;
pub mod nextest;
mod openai_accounting;
pub mod platform;
pub mod rules;
pub mod runtime;
mod settings_paths;
pub mod store;
pub mod text;
pub mod trust;
pub mod tui;
pub mod update;
pub mod web;

/// Allocations so far, in tests: a cost test counts them run alone.
#[cfg(test)]
static ALLOCS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Bytes those allocations asked for (a realloc's new size).
#[cfg(test)]
static ALLOC_BYTES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

#[cfg(test)]
struct Counting;

// SAFETY: forwards every call unchanged to the system allocator.
#[cfg(test)]
unsafe impl std::alloc::GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: std::alloc::Layout) -> *mut u8 {
        ALLOCS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        ALLOC_BYTES.fetch_add(l.size() as u64, std::sync::atomic::Ordering::Relaxed);
        unsafe { std::alloc::System.alloc(l) }
    }
    unsafe fn dealloc(&self, p: *mut u8, l: std::alloc::Layout) {
        unsafe { std::alloc::System.dealloc(p, l) }
    }
    unsafe fn realloc(&self, p: *mut u8, l: std::alloc::Layout, n: usize) -> *mut u8 {
        ALLOCS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        ALLOC_BYTES.fetch_add(n as u64, std::sync::atomic::Ordering::Relaxed);
        unsafe { std::alloc::System.realloc(p, l, n) }
    }
}

#[cfg(test)]
#[global_allocator]
static GLOBAL: Counting = Counting;
