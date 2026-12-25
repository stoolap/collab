use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread;

use super::*;

const LONG: Duration = Duration::from_secs(10);

/// An output that takes one write each time the test allows it.
struct Gate(Receiver<()>, Sender<Vec<u8>>);

impl Write for Gate {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.recv().map_err(|_| io::ErrorKind::BrokenPipe)?;
        self.1.send(bytes.to_vec()).unwrap();
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn written(queue: &Queue) -> Vec<u8> {
    queue.finish();
    let mut bytes = Vec::new();
    queue.write_to(&mut bytes).unwrap();
    bytes
}

fn records(bytes: &[u8]) -> Vec<Record> {
    let mut reader = Reader::open(bytes).unwrap();
    std::iter::from_fn(|| reader.record().unwrap()).collect()
}

fn file(request: u64, body: Vec<u8>) -> Message {
    Message { page: 1, request, head: b"head".to_vec(), body }
}

#[test]
fn every_kind_and_body_comes_back_and_each_cut_is_an_error() {
    let queue = Queue::default();
    let sent: Vec<_> = (0..=255).filter_map(Kind::read).filter(|kind| !matches!(kind, Kind::Request | Kind::Reply)).collect();
    assert_eq!(sent.len(), 16);
    for &kind in &sent {
        if matches!(kind, Kind::Frame | Kind::Input) {
            queue.send_screen(kind, 7, vec![0, 255, 10], Duration::ZERO).unwrap();
        } else {
            queue.send(Record::new(kind, 7, vec![0, 255, 10])).unwrap();
        }
    }
    let bytes = written(&queue);
    let got = records(&bytes);
    assert_eq!(got.len(), sent.len());
    for record in &got {
        assert_eq!(*record, Record::new(record.kind, 7, vec![0, 255, 10]));
    }

    let hello = MARK.len() + 1 + env!("CARGO_PKG_VERSION").len();
    for cut in 0..bytes.len() {
        let end = Reader::open(&bytes[..cut]).and_then(|mut reader| {
            while reader.record()?.is_some() {}
            Ok(())
        });
        let whole = cut >= hello && (cut - hello).is_multiple_of(HEADER + 3);
        match end {
            Ok(()) => assert!(whole, "a cut at {cut} looked like the end"),
            Err(e) => assert!(!whole && e.kind() == io::ErrorKind::UnexpectedEof, "{cut}: {e}"),
        }
    }
}

#[test]
fn a_full_control_queue_keeps_the_newest_page_closure() {
    let queue = Queue::default();
    for _ in 0..CONTROLS {
        queue.send(Record::new(Kind::FilesEnded, 0, vec![0])).unwrap();
    }
    for page in [1, 3, 2] {
        queue.send(Record::new(Kind::PageEnded, page, Vec::new())).unwrap();
    }
    let got = records(&written(&queue));
    assert_eq!(got[0], Record::new(Kind::PageEnded, 3, Vec::new()));
    assert_eq!(got.len(), CONTROLS + 1);
}

#[cfg(unix)]
#[test]
fn a_project_that_leaves_input_unread_still_gives_its_outcome_and_an_end() {
    let (mut ours, theirs) = std::os::unix::net::UnixStream::pair().unwrap();
    ours.write_all(b"unread").unwrap();
    let queue = Queue::default();
    queue.send(Record::new(Kind::Outcome, 0, Vec::new())).unwrap();
    queue.finish();
    queue.write_to(theirs).unwrap();
    let mut reader = Reader::open(ours).unwrap();
    assert_eq!(reader.record().unwrap().unwrap().kind, Kind::Outcome);
    assert_eq!(reader.record().unwrap(), None);
}

#[test]
fn another_version_asks_for_a_restart_before_its_records_are_read() {
    let newer = [&MARK[..], &[6], b"99.1.0", b"\xffa layout this version does not know"].concat();
    let error = Reader::open(&newer[..]).err().unwrap();
    assert_eq!(error.to_string(), "Collab was updated. Restart Collab.");
    let error = Reader::open(&b"an unrelated program's output"[..]).err().unwrap();
    assert_eq!(error.kind(), io::ErrorKind::InvalidData);
}

#[test]
fn an_unknown_or_too_large_record_is_refused_without_its_body() {
    let good = Record::new(Kind::Stop, 0, Vec::new()).header();
    let refuse = |at: usize, bytes: &[u8]| {
        let mut head = good;
        head[at..at + bytes.len()].copy_from_slice(bytes);
        Reader(&head[..]).record().unwrap_err().kind()
    };
    assert_eq!(Reader(&good[..]).record().unwrap().unwrap().kind, Kind::Stop);
    for (at, bytes) in [(0, &[0][..]), (0, &[200]), (1, &[SLOTS as u8]), (2, &[4]), (3, &[1]), (4, &(MESSAGE_BYTES as u32 + 1).to_le_bytes()), (4, &[255; 4])] {
        assert_eq!(refuse(at, bytes), io::ErrorKind::InvalidData, "{at} {bytes:?}");
    }
    let queue = Queue::default();
    for record in [Record::new(Kind::Status, 0, vec![0; MESSAGE_BYTES + 1]), Record::new(Kind::Frame, 1, Vec::new())] {
        assert_eq!(queue.send(record).unwrap_err().kind(), io::ErrorKind::InvalidInput);
    }
    assert_eq!(queue.send_screen(Kind::Frame, 1, vec![0; FRAME_BYTES + 1], LONG).unwrap_err().kind(), io::ErrorKind::InvalidInput);
}

#[test]
fn files_join_again_and_a_new_message_drops_the_unfinished_one() {
    let queue = Queue::default();
    let bodies = [vec![1; PART * 2 + 5], Vec::new(), vec![3; PART]];
    for (slot, body) in bodies.iter().enumerate() {
        queue.send_file(Kind::Reply, slot as u8, file(9, body.clone())).unwrap();
    }
    let got = records(&written(&queue));
    // The slots take turns: the short ones do not wait for the long one.
    assert_eq!(got.iter().map(|r| r.slot).collect::<Vec<_>>(), [0, 1, 2, 0, 2, 0, 0]);
    let mut parts = Parts::default();
    let done: Vec<_> = got.into_iter().filter_map(|r| Some((r.slot, parts.push(r, PART * 3).unwrap()?))).collect();
    assert_eq!(done, [(1, file(9, Vec::new())), (2, file(9, bodies[2].clone())), (0, file(9, bodies[0].clone()))]);

    let part = |request, first, last, body: &[u8]| Record { request, first, last, ..Record::new(Kind::Reply, 1, body.to_vec()) };
    assert_eq!(parts.push(part(1, true, false, b"head"), 4).unwrap(), None);
    assert_eq!(parts.push(part(2, true, false, b"head"), 4).unwrap(), None);
    assert_eq!(parts.push(part(1, false, true, b"old"), 4).unwrap(), None);
    assert_eq!(parts.push(part(2, false, true, b"new"), 4).unwrap(), Some(file(2, b"new".to_vec())));
    assert_eq!(parts.push(part(3, true, false, b"head"), 4).unwrap(), None);
    assert_eq!(parts.push(part(3, false, true, b"large"), 4).unwrap_err().kind(), io::ErrorKind::InvalidData);
    let cancel = |request| Record { request, ..Record::new(Kind::CancelRequest, 1, Vec::new()) };
    assert_eq!(parts.push(part(4, true, false, b"head"), 4).unwrap(), None);
    parts.cancel(&cancel(3));
    assert_eq!(parts.push(part(4, false, true, b"new"), 4).unwrap(), Some(file(4, b"new".to_vec())));
    assert_eq!(parts.push(part(3, true, false, b"head"), 4).unwrap(), None);
    parts.cancel(&cancel(3));
    assert_eq!(parts.push(part(3, false, true, b"late"), 4).unwrap(), None);
}

#[test]
fn a_stop_and_a_status_pass_a_file_and_a_full_screen() {
    let queue = Queue::default();
    let (allow, allowed) = channel();
    let (sent, output) = channel();
    let writer = {
        let queue = queue.clone();
        thread::spawn(move || queue.write_to(Gate(allowed, sent)))
    };
    let step = || {
        allow.send(()).unwrap();
        output.recv_timeout(LONG).unwrap()
    };
    let mut bytes = step();
    queue.send_file(Kind::Reply, 0, file(1, vec![0; PART * 20])).unwrap();
    bytes.extend(step());
    // The writer holds one more record: a part, or the first frame.
    let full = (0..FRAMES + 2).find_map(|_| queue.send_screen(Kind::Frame, 1, vec![0], Duration::ZERO).err());
    assert_eq!(full.unwrap().kind(), io::ErrorKind::TimedOut);
    for n in 0..CONTROLS as u8 + 5 {
        queue.send(Record::new(Kind::Status, 0, vec![n])).unwrap();
        queue.send(Record::new(Kind::Credit, 1, vec![n])).unwrap();
    }
    queue.send(Record::new(Kind::Stop, 0, Vec::new())).unwrap();
    for _ in 0..4 {
        bytes.extend(step());
    }
    let got = records(&bytes);
    let kinds: Vec<_> = got.iter().map(|r| r.kind).collect();
    let stop = kinds.iter().position(|kind| *kind == Kind::Stop).unwrap();
    assert!(stop <= 2, "{kinds:?}");
    assert_eq!(kinds[stop + 1], Kind::Status);
    assert_eq!(got[stop + 1].body, [CONTROLS as u8 + 4], "the last status is the one that counts");
    // The queue still has records, so the writer meets the closed output.
    drop(allow);
    assert_eq!(writer.join().unwrap().unwrap_err().kind(), io::ErrorKind::BrokenPipe);
}

#[test]
fn a_full_queue_wakes_its_sender_when_the_page_or_the_pipe_ends() {
    let queue = Queue::default();
    let fill = |page| (0..FRAMES).for_each(|_| queue.send_screen(Kind::Frame, page, vec![0], Duration::ZERO).unwrap());
    let blocked = |page| {
        let queue = queue.clone();
        let (began, waiting) = channel();
        let sender = thread::spawn(move || {
            began.send(()).unwrap();
            let start = std::time::Instant::now();
            let kind = queue.send_screen(Kind::Frame, page, vec![0], LONG).unwrap_err().kind();
            assert!(start.elapsed() < LONG / 2);
            kind
        });
        waiting.recv().unwrap();
        thread::sleep(Duration::from_millis(20));
        sender
    };
    fill(1);
    queue.send_file(Kind::Reply, 0, file(1, vec![0; 10])).unwrap();
    let old = blocked(1);
    queue.retire(1);
    assert_eq!(old.join().unwrap(), io::ErrorKind::ConnectionAborted);
    assert_eq!(queue.send_screen(Kind::Input, 1, vec![0], LONG).unwrap_err().kind(), io::ErrorKind::ConnectionAborted);
    // The next page has the whole window, and nothing of the old one is left.
    fill(2);
    assert!(queue.lock().screen.iter().all(|r| r.page == 2) && queue.lock().files[0].is_none());
    let last = blocked(2);
    queue.close();
    assert_eq!(last.join().unwrap(), io::ErrorKind::BrokenPipe);
    assert_eq!(queue.send(Record::new(Kind::Stop, 0, Vec::new())).unwrap_err().kind(), io::ErrorKind::BrokenPipe);
}

#[test]
fn an_old_cancel_or_message_leaves_the_slots_newer_one() {
    let queue = Queue::default();
    let new = || Message { page: 2, ..file(1, b"new".to_vec()) };
    queue.send_file(Kind::Request, 0, file(5, b"old".to_vec())).unwrap();
    queue.send_file(Kind::Request, 0, file(6, b"next".to_vec())).unwrap();
    let refused = |request| queue.send_file(Kind::Request, 0, file(request, Vec::new())).unwrap_err().kind();
    assert_eq!(refused(5), io::ErrorKind::ConnectionAborted);
    queue.retire(1);
    assert_eq!(refused(7), io::ErrorKind::ConnectionAborted, "the page ended, and the slot is empty");
    // The next page counts its requests from the start again.
    queue.send_file(Kind::Request, 0, new()).unwrap();
    assert_eq!(refused(7), io::ErrorKind::ConnectionAborted);
    queue.cancel_file(0, 1, 6).unwrap();
    queue.cancel_file(0, 1, 1).unwrap();
    let mut parts = Parts::default();
    let mut whole = Vec::new();
    for record in records(&written(&queue)) {
        match record.kind {
            Kind::CancelRequest => parts.cancel(&record),
            _ => whole.extend(parts.push(record, 10).unwrap()),
        }
    }
    assert_eq!(whole, [new()]);
}

#[test]
fn a_canceled_request_leaves_the_queue_and_controls_have_a_bound() {
    let queue = Queue::default();
    queue.send_file(Kind::Request, 2, file(5, vec![0; PART])).unwrap();
    queue.cancel_file(2, 1, 5).unwrap();
    let got = records(&written(&queue));
    assert_eq!(got, [Record { slot: 2, request: 5, ..Record::new(Kind::CancelRequest, 1, Vec::new()) }]);

    let queue = Queue::default();
    for _ in 0..NOTICES {
        queue.send(Record::new(Kind::TaskFinished, 0, Vec::new())).unwrap();
    }
    for kind in [Kind::TaskFinished, Kind::Idle] {
        assert_eq!(queue.send(Record::new(kind, 0, Vec::new())).unwrap_err().kind(), io::ErrorKind::WouldBlock);
    }
    for _ in NOTICES..CONTROLS {
        queue.send(Record::new(Kind::Outcome, 0, vec![0])).unwrap();
    }
    assert_eq!(queue.send(Record::new(Kind::Outcome, 0, vec![0])).unwrap_err().kind(), io::ErrorKind::BrokenPipe);
    assert!(queue.lock().closed);
}
