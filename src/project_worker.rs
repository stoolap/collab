//! The packaged CLI's one-project mode. It has no terminal or listener.

use std::cell::Cell;
use std::ffi::OsString;
use std::fs::File;
use std::io::{self, Read, Write};
use std::sync::{Arc, Mutex, PoisonError, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use collab::agents::Options;
use collab::app::{Control, FileEvent, Instance, InstanceScreen, StatusEvent};
use collab::platform::ipc::project::{self, Kind, Parts, Queue, Reader, Record};
use collab::platform::paths::{Paths, person};
use collab::runtime::hub::valid_name;

mod files;
mod terminal;
use files::Files;
use terminal::{Page, PipeTerminal};

const HELLO_TIMEOUT: Duration = Duration::from_secs(5);

pub(super) fn command(args: &[OsString]) -> Option<io::Result<()>> {
    match args {
        [cmd] if cmd == project::SUPERVISOR_ARG => Some(project::supervise_worker()),
        [cmd, rest @ ..] if cmd == project::WORKER_ARG => Some(worker(rest)),
        _ => None,
    }
}

fn worker(args: &[OsString]) -> io::Result<()> {
    let (input, output) = project::claim_worker(args)?;
    fail_on_panic();
    let mut run = collab::platform::run::Run::from_env();
    run.update = false;
    run.display = true;
    run.remote = false;
    run.tern = false;
    run.tsp = false;
    run.sdk_connect = false;
    run.recording = false;
    run.mouse = false;
    run.state();
    serve(input, output)
}

fn fail_on_panic() {
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        default(info);
        // This worker owns one project. An unwinding background thread
        // must not leave the project alive but unable to answer requests.
        std::process::abort();
    }));
}

fn publish(out: &Queue, kind: Kind, value: &impl serde::Serialize) -> io::Result<()> {
    out.send(Record::new(kind, 0, serde_json::to_vec(value)?))
}

fn handshake<R: Read + Send + 'static>(input: R, output: impl Write + Send + 'static, queue: &Queue, timeout: Duration) -> io::Result<(Reader<R>, WriterEnd)> {
    let deadline = Instant::now() + timeout;
    let (sent, sending) = mpsc::sync_channel(1);
    let (written, writing) = mpsc::sync_channel(1);
    let out = queue.clone();
    thread::Builder::new().name("project-writer".into()).spawn(move || {
        let result = out.write_to_notifying(output, |result| {
            let sent_result = result.as_ref().map(|_| ()).map_err(|error| io::Error::new(error.kind(), error.to_string()));
            let _ = sent.send(sent_result);
        });
        let _ = written.send(result);
    })?;
    let (opened, opening) = mpsc::sync_channel(1);
    thread::Builder::new().name("project-hello".into()).spawn(move || {
        let _ = opened.send(Reader::open(input));
    })?;
    let left = || deadline.saturating_duration_since(Instant::now());
    let result = (|| {
        sending.recv_timeout(left()).map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "Could not identify the project process to Collab Desktop"))??;
        let input = opening.recv_timeout(left()).map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "Collab Desktop did not identify itself"))??;
        Ok((input, writing))
    })();
    if result.is_err() {
        queue.close();
    }
    result
}

type WriterEnd = mpsc::Receiver<io::Result<()>>;

fn serve(input: File, output: File) -> io::Result<()> {
    let queue = Queue::default();
    let (input, writing) = handshake(input, output, &queue, HELLO_TIMEOUT)?;
    collab::platform::proc::raise_file_limit();

    let paths = Paths::for_dir(&std::env::current_dir()?)?;
    let names = paths.members();
    if let Some(name) = names.iter().find(|name| !valid_name(name)) {
        return Err(io::Error::other(format!("Invalid member name: {name}")));
    }
    let human = person();
    if names.contains(&human) {
        return Err(io::Error::other(format!("A member cannot be named {human}: that is you")));
    }
    let setup = !paths.has_group();
    let opts = Options { model: None, permission_mode: None, human, resume: Vec::new(), name: None, hub: None };
    let files = Files::default();
    let file_events = files.clone();
    let file_out = queue.clone();
    let prepared = Instance::prepare(paths, names, opts, setup).with_local_files(move |event| {
        file_events.retire();
        let _ = file_out.send(Record::new(Kind::FilesEnded, 0, vec![u8::from(matches!(event, FileEvent::Close))]));
    });
    let control = prepared.control();
    let prepared = prepared.with_status({
        let (out, control) = (queue.clone(), control.clone());
        move |event| {
            let _ = match event {
                StatusEvent::Changed => publish(&out, Kind::Status, &control.status()),
                StatusEvent::TaskFinished { id, title } => publish(&out, Kind::TaskFinished, &(id, title)),
                StatusEvent::Idle { text } => publish(&out, Kind::Idle, &text),
            };
        }
    });

    let active = Arc::new(Mutex::new(None));
    let (stopped, stopping) = mpsc::sync_channel(1);
    thread::Builder::new().name("project-reader".into()).spawn({
        let (out, active, control) = (queue.clone(), active.clone(), control.clone());
        move || {
            let result = receive(input, &control, &out, &active, &files, &stopped);
            close_page(&active, false);
            files.retire();
            if let Err(error) = result {
                eprintln!("Collab project link: {error}");
                out.close();
            }
            control.stop();
        }
    })?;

    let pending = Cell::new(false);
    let startup = || {
        if !pending.replace(true) {
            queue.send(Record::new(Kind::StartupPending, 0, Vec::new()))?;
        }
        Ok(())
    };
    let restart = match prepared.start(InstanceScreen::LocalPage(&startup)) {
        Ok(instance) => run(instance, &control, &queue)?,
        Err(error) if error.kind() == io::ErrorKind::Interrupted && stopping.try_recv().is_ok() => false,
        Err(error) => return Err(error),
    };
    close_page(&active, false);
    queue.send(Record::new(Kind::Outcome, 0, vec![u8::from(restart)]))?;
    queue.finish();
    writing.recv_timeout(HELLO_TIMEOUT).map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "The project could not report its outcome"))?
}

/// Report the open project, then run it to its end. True: restart it.
fn run(instance: Instance<'_>, control: &Control, out: &Queue) -> io::Result<bool> {
    if control.project_files().is_some()
        && let Err(error) = out.send(Record::new(Kind::Running, 0, Vec::new())).and_then(|()| publish(out, Kind::Status, &control.status()))
    {
        instance.stop()?;
        return Err(error);
    }
    Ok(instance.wait()?.restart)
}

type ActivePage = Mutex<Option<Arc<Page>>>;

fn close_page(active: &ActivePage, notify_owner: bool) {
    if let Some(page) = active.lock().unwrap_or_else(PoisonError::into_inner).take() {
        page.close(notify_owner);
    }
}

fn receive(mut input: Reader<File>, control: &Control, out: &Queue, active: &ActivePage, files: &Files, stopped: &mpsc::SyncSender<()>) -> io::Result<()> {
    let mut latest = 0;
    let mut parts = Parts::default();
    while let Some(record) = input.record()? {
        match record.kind {
            Kind::Stop | Kind::ForceStop => {
                let _ = stopped.try_send(());
                close_page(active, false);
                files.retire();
                control.stop();
            }
            Kind::Attach if record.page > latest => {
                close_page(active, false);
                files.retire();
                parts = Parts::default();
                latest = record.page;
                let page = Page::new(latest, out.clone())?;
                let wake = page.clone();
                if control.attach(Box::new(PipeTerminal(page.clone())), Arc::new(move || wake.wake())) {
                    *active.lock().unwrap_or_else(PoisonError::into_inner) = Some(page);
                }
            }
            Kind::Detach | Kind::Input | Kind::Credit | Kind::Request | Kind::CancelRequest if record.page == latest => {
                let page = active.lock().unwrap_or_else(PoisonError::into_inner).clone();
                let Some(page) = page else { continue };
                let kind = record.kind;
                let keep = match kind {
                    Kind::Detach => false,
                    Kind::Input => page.input(record.body),
                    Kind::Credit => page.credit(u64::from_le_bytes(record.body.try_into().map_err(|_| io::ErrorKind::InvalidData)?)),
                    Kind::Request => {
                        let slot = record.slot;
                        if page.is_open()
                            && let Some(request) = parts.push(record, Files::limit(slot))?
                        {
                            files.request(slot, request, control, out)?;
                        }
                        true
                    }
                    Kind::CancelRequest => {
                        parts.cancel(&record);
                        files.cancel(record.slot, (record.page, record.request));
                        true
                    }
                    _ => unreachable!("matched a page record"),
                };
                if !keep {
                    close_page(active, kind != Kind::Detach);
                    files.retire();
                    parts = Parts::default();
                }
            }
            Kind::Attach | Kind::Detach | Kind::Input | Kind::Credit | Kind::Request | Kind::CancelRequest => {}
            _ => return Err(io::Error::new(io::ErrorKind::InvalidData, "Unexpected project command")),
        }
    }
    Ok(())
}

#[cfg(all(test, unix))]
mod tests {
    use std::io::{self, Cursor, Write};
    use std::os::unix::process::{CommandExt, ExitStatusExt};
    use std::process::Command;
    use std::sync::mpsc;
    use std::time::Duration;

    use super::{Instance, InstanceScreen, Options, Paths, Queue, handshake, run};

    fn hello() -> Cursor<Vec<u8>> {
        let queue = Queue::default();
        queue.finish();
        let mut bytes = Vec::new();
        queue.write_to(&mut bytes).unwrap();
        Cursor::new(bytes)
    }

    #[test]
    fn the_peer_version_is_not_enough_if_our_first_write_fails() {
        struct Broken;
        impl Write for Broken {
            fn write(&mut self, _: &[u8]) -> io::Result<usize> {
                Err(io::ErrorKind::BrokenPipe.into())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }

        let result = handshake(hello(), Broken, &Queue::default(), Duration::from_secs(2));
        assert!(matches!(result, Err(error) if error.kind() == io::ErrorKind::BrokenPipe));
    }

    #[test]
    fn an_unanswered_first_write_times_out_even_with_a_good_peer_version() {
        struct Held(mpsc::Receiver<()>);
        impl Write for Held {
            fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
                let _ = self.0.recv();
                Ok(bytes.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }

        let (release, held) = mpsc::channel();
        let result = handshake(hello(), Held(held), &Queue::default(), Duration::from_millis(20));
        drop(release);
        assert!(matches!(result, Err(error) if error.kind() == io::ErrorKind::TimedOut));
    }

    #[test]
    fn a_project_that_cannot_report_its_start_closes_the_group() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("project");
        std::fs::create_dir(&root).unwrap();
        for args in [
            &["init", "-q"][..],
            &["config", "user.name", "Fixture"],
            &["config", "user.email", "test@example.invalid"],
            &["-c", "commit.gpgSign=false", "commit", "--allow-empty", "-qm", "Start"],
        ] {
            assert!(Command::new("git").args(args).current_dir(&root).status().unwrap().success());
        }
        let paths = Paths { data: dir.path().join("data"), ..Paths::new(root, dir.path().join("sock")) };
        let start = || {
            let opts = Options { model: None, permission_mode: None, human: "person".into(), resume: Vec::new(), name: None, hub: None };
            let prepared = Instance::prepare(paths.clone(), vec!["alice".into()], opts, false).with_local_files(|_| ());
            let control = prepared.control();
            (prepared.start(InstanceScreen::Page).unwrap(), control)
        };
        let (instance, control) = start();
        assert!(control.project_files().is_some());
        // The desktop's end of the pipe went away while the project opened.
        let out = Queue::default();
        out.close();
        let Err(error) = run(instance, &control, &out) else { panic!("the project runs with nobody to report to") };
        assert_eq!(error.kind(), io::ErrorKind::BrokenPipe);
        // Only the close of the group writes the conversation. Dropping the instance releases the lock too.
        assert!(paths.data.join("stream").exists(), "the group did not close");
        start().0.stop().unwrap();
    }

    #[test]
    fn a_background_panic_ends_the_project_process() {
        const CHILD: &str = "COLLAB_TEST_PROJECT_PANIC";
        if std::env::var_os(CHILD).is_some() {
            super::fail_on_panic();
            let _ = std::thread::spawn(|| panic!("project panic fixture")).join();
            return;
        }
        let mut command = Command::new(std::env::current_exe().unwrap());
        command.args(["--exact", "project_worker::tests::a_background_panic_ends_the_project_process", "--nocapture"]).env(CHILD, "1");
        // SAFETY: the pre-exec hook only sets the child's core-file limit.
        unsafe {
            command.pre_exec(|| {
                let limit = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
                if libc::setrlimit(libc::RLIMIT_CORE, &limit) == 0 { Ok(()) } else { Err(std::io::Error::last_os_error()) }
            });
        }
        let result = command.output().unwrap();
        assert_eq!(result.status.signal(), Some(libc::SIGABRT));
        assert!(String::from_utf8_lossy(&result.stderr).contains("project panic fixture"));
    }
}
