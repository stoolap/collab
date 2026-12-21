use std::io;
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;

use collab::app::Control;
use collab::platform::ipc::project::{Kind, Message, Queue, SLOTS};
use collab::web::{FileOperation, FileReply, ProjectFiles};

type Id = (u64, u64);

#[derive(Default)]
struct Slot {
    last: Option<Id>,
    live: Option<Id>,
    running: bool,
    next: Option<(Arc<ProjectFiles>, FileOperation, Message)>,
}

#[derive(Clone, Default)]
pub(super) struct Files(Arc<Mutex<[Slot; SLOTS]>>);

impl Files {
    pub(super) fn retire(&self) {
        for slot in &mut *self.0.lock().unwrap_or_else(PoisonError::into_inner) {
            slot.live = None;
            slot.next = None;
        }
    }

    pub(super) fn cancel(&self, index: u8, id: Id) {
        let mut slots = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let slot = &mut slots[usize::from(index)];
        if slot.live == Some(id) {
            slot.live = None;
            slot.next = None;
        }
    }

    pub(super) fn limit(index: u8) -> usize {
        use FileOperation::*;
        [Read, List, Save, Upload][usize::from(index)].request_limit()
    }

    pub(super) fn request(&self, index: u8, message: Message, control: &Control, out: &Queue) -> io::Result<()> {
        use FileOperation::*;
        let operation = serde_json::from_slice(&message.head)?;
        if !matches!((index, operation), (0, Read | ProjectImage | ExternalImage) | (1, List) | (2, Save) | (3, Upload)) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let Some(service) = control.project_files() else {
            return reply(out, index, message, failure("409 Conflict", "canceled"));
        };
        let id = (message.page, message.request);
        let mut slots = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let slot = &mut slots[usize::from(index)];
        if slot.last.is_some_and(|last| last >= id) {
            return Ok(());
        }
        slot.last = Some(id);
        slot.live = Some(id);
        slot.next = Some((service, operation, message));
        if slot.running {
            return Ok(());
        }
        slot.running = true;
        let (files, output) = (self.clone(), out.clone());
        thread::Builder::new().name("project-file".into()).spawn(move || files.work(index, &output))?;
        Ok(())
    }

    fn work(&self, index: u8, out: &Queue) {
        let slot_index = usize::from(index);
        loop {
            let (service, operation, mut message) = {
                let mut slots = self.0.lock().unwrap_or_else(PoisonError::into_inner);
                let slot = &mut slots[slot_index];
                let Some(job) = slot.next.take() else {
                    slot.running = false;
                    return;
                };
                job
            };
            let id = (message.page, message.request);
            let live = |slot: &Slot| slot.live == Some(id);
            let active = || live(&self.0.lock().unwrap_or_else(PoisonError::into_inner)[slot_index]);
            let result = service.request(
                operation,
                std::mem::take(&mut message.body),
                active,
                |from, to| {
                    let slots = self.0.lock().unwrap_or_else(PoisonError::into_inner);
                    if !live(&slots[slot_index]) {
                        return Err(io::ErrorKind::Interrupted.into());
                    }
                    std::fs::rename(from, to)
                },
                active,
            );
            let mut slots = self.0.lock().unwrap_or_else(PoisonError::into_inner);
            if live(&slots[slot_index]) {
                slots[slot_index].live = None;
                let response = match result {
                    Ok(Some(reply)) => reply,
                    _ => failure("500 Internal Server Error", "unavailable"),
                };
                let _ = reply(out, index, message, response);
            }
        }
    }
}

fn reply(out: &Queue, index: u8, request: Message, file: FileReply) -> io::Result<()> {
    let head = serde_json::to_vec(&(file.status, file.mime, file.version))?;
    out.send_file(Kind::Reply, index, Message { head, body: file.body, ..request })
}

fn failure(status: &'static str, reason: &'static str) -> FileReply {
    FileReply { status, mime: "application/json", version: None, body: format!(r#"{{"error":"{reason}"}}"#).into_bytes() }
}
