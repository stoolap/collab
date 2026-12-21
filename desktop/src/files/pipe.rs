//! The response leases for a page served by a project process.

use collab::platform::ipc::project::{Kind, Message, Parts, Queue, Record, SLOTS};

use super::{Canceled, Connected, Limits, Responder, Stamp, Transport, fail, respond};
use super::{FileOperation, ProjectFiles, WebviewWindow, io};

#[derive(Default)]
struct Slot {
    last: u64,
    pending: Option<(Stamp, Responder)>,
}

#[derive(Default)]
pub(super) struct Slots([Slot; SLOTS]);

impl Slots {
    pub(super) fn cancel_all(&mut self, out: Option<&Queue>, canceled: &mut Canceled) {
        for (index, slot) in self.0.iter_mut().enumerate() {
            if let Some((stamp, responder)) = slot.pending.take() {
                if let Some(out) = out {
                    cancel_on_pipe(out, index, stamp);
                }
                canceled.0.push(responder);
            }
        }
    }

    fn take(&mut self, index: usize, stamp: Stamp) -> Option<Responder> {
        self.0[index].pending.take_if(|(pending, _)| *pending == stamp).map(|(_, responder)| responder)
    }
}

pub(crate) fn connected_child(id: u64) -> Connected {
    Connected { id, files: Some(Limits { text: ProjectFiles::text_limit(), image: ProjectFiles::image_limit() }) }
}

pub(super) fn send(transport: &Transport, index: usize, stamp: Stamp, operation: FileOperation, body: Vec<u8>, responder: Responder) {
    let Ok(head) = serde_json::to_vec(&operation) else { return fail(responder, 500, "unavailable") };
    let rejected = {
        let mut current = transport.lock();
        let Some(out) = current.child.as_ref().filter(|_| current.running && current.live(stamp.page)).cloned() else {
            drop(current);
            return fail(responder, 403, "forbidden");
        };
        if body.is_empty() || body.len() > operation.request_limit() {
            drop(current);
            return fail(responder, 413, if operation == FileOperation::Upload { "size" } else { "request" });
        }
        let files = &mut current.files;
        let slot = &mut files.pipe.0[index];
        if stamp.request <= slot.last || (operation == FileOperation::Upload && slot.pending.is_some()) {
            let reason = if stamp.request <= slot.last { "canceled" } else { "busy" };
            drop(current);
            return fail(responder, 409, reason);
        }
        slot.last = stamp.request;
        if let Some((stamp, previous)) = slot.pending.take() {
            cancel_on_pipe(&out, index, stamp);
            files.canceled.0.push(previous);
        }
        let message = Message { page: stamp.page, request: stamp.request, head, body };
        if out.send_file(Kind::Request, index as u8, message).is_ok() {
            slot.pending = Some((stamp, responder));
            None
        } else {
            Some(responder)
        }
    };
    if let Some(rejected) = rejected {
        fail(rejected, 500, "unavailable");
    }
}

fn cancel_on_pipe(out: &Queue, index: usize, stamp: Stamp) {
    let _ = out.cancel_file(index as u8, stamp.page, stamp.request);
}

pub(super) fn cancel(transport: &Transport, index: usize, stamp: Stamp) {
    let mut current = transport.lock();
    let Some(out) = current.child.as_ref().filter(|_| current.live(stamp.page)).cloned() else { return };
    let files = &mut current.files;
    let slot = &mut files.pipe.0[index];
    if stamp.request >= slot.last {
        slot.last = stamp.request;
        if let Some((stamp, responder)) = slot.pending.take() {
            cancel_on_pipe(&out, index, stamp);
            files.canceled.0.push(responder);
        }
    }
}

pub(crate) fn child_reply(window: &WebviewWindow, parts: &mut Parts, record: Record) -> io::Result<()> {
    let index = usize::from(record.slot);
    let limit = (ProjectFiles::image_limit() as usize).max(8 << 20);
    if let Some(reply) = parts.push(record, limit)?
        && let Some(workspace) = crate::transport::workspace(window)
    {
        finish(&workspace.transport, index, reply)?;
    }
    Ok(())
}

fn finish(transport: &Transport, index: usize, reply: Message) -> io::Result<()> {
    let (status, mime, version): (&str, &str, Option<String>) = serde_json::from_slice(&reply.head)?;
    let status = status.get(..3).and_then(|code| code.parse().ok()).unwrap_or(500);
    let target = transport.lock().files.pipe.take(index, Stamp { page: reply.page, request: reply.request });
    if let Some(responder) = target {
        respond(responder, status, mime, version, reply.body);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, mpsc};
    use std::thread;
    use std::time::Duration;

    use super::*;

    #[test]
    fn a_stale_reply_leaves_the_new_lease_and_the_responder_can_reenter() {
        let transport = Arc::new(Transport::default());
        let target = transport.clone();
        let (sent, received) = mpsc::channel();
        let stamp = Stamp { page: 2, request: 1 };
        transport.lock().files.pipe.0[0].pending = Some((
            stamp,
            Box::new(move |reply| {
                assert_eq!(target.lock().id, 0);
                sent.send(reply.into_body()).unwrap();
            }),
        ));
        let reply = |page| Message { page, request: 1, head: br#"["200 OK","text/plain",null]"#.to_vec(), body: b"kept".to_vec() };
        finish(&transport, 0, reply(1)).unwrap();
        assert!(received.try_recv().is_err());
        let done = thread::spawn(move || finish(&transport, 0, reply(2)).unwrap());
        assert_eq!(received.recv_timeout(Duration::from_secs(1)).unwrap(), b"kept");
        done.join().unwrap();
    }

    #[test]
    fn retiring_a_child_lease_answers_after_unlocking() {
        let transport = Arc::new(Transport::default());
        let target = transport.clone();
        let (sent, received) = mpsc::channel();
        transport.lock().files.pipe.0[0].pending = Some((
            Stamp { page: 1, request: 1 },
            Box::new(move |reply| {
                drop(target.lock());
                sent.send(reply.status().as_u16()).unwrap();
            }),
        ));
        let done = thread::spawn(move || transport.lock().files.retire());
        assert_eq!(received.recv_timeout(Duration::from_secs(1)).unwrap(), 409);
        done.join().unwrap();
    }
}
