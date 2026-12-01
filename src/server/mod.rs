pub mod admin_sock;
pub mod http;
pub mod listen;
pub mod socket;
pub mod tls;
pub mod ui;
pub mod web_admin;

/// The server log: every line goes to stdout and into a ring the web admin can read
/// (`logs` admin command). The ring keeps the last LOG_KEEP lines; each line has a
/// sequence number so a reader asks for "everything after N".
pub const LOG_KEEP: usize = 1000;
pub static LOG: std::sync::Mutex<(u64, std::collections::VecDeque<(u64, String)>)> =
    std::sync::Mutex::new((0, std::collections::VecDeque::new()));

enum LogMsg {
    Line(String),
    Flush(std::sync::mpsc::SyncSender<()>),
}

/// The log writer: a thread that writes the lines to standard output, as many as are waiting in one write,
/// and flushes whenever none is waiting. A request only hands its line over and does not wait for the
/// write. Lines still waiting when the process dies (a crash, kill -9) are lost; a normal stop flushes them.
fn log_writer() -> &'static std::sync::mpsc::Sender<LogMsg> {
    static TX: std::sync::OnceLock<std::sync::mpsc::Sender<LogMsg>> = std::sync::OnceLock::new();
    TX.get_or_init(|| {
        let (tx, rx) = std::sync::mpsc::channel::<LogMsg>();
        std::thread::Builder::new()
            .name("log".into())
            .spawn(move || {
                use std::io::Write;
                let mut out = std::io::BufWriter::with_capacity(64 * 1024, std::io::stdout());
                let handle = |m: LogMsg, out: &mut std::io::BufWriter<std::io::Stdout>| match m {
                    LogMsg::Line(l) => {
                        let _ = writeln!(out, "{l}");
                    }
                    LogMsg::Flush(done) => {
                        let _ = out.flush();
                        let _ = done.send(());
                    }
                };
                while let Ok(m) = rx.recv() {
                    handle(m, &mut out);
                    while let Ok(m) = rx.try_recv() {
                        handle(m, &mut out);
                    }
                    let _ = out.flush();
                }
            })
            .expect("log thread starts");
        tx
    })
}

/// Waits until every log line handed over so far is written (before printing directly, and at stop).
pub fn log_flush() {
    let (done, wait) = std::sync::mpsc::sync_channel(1);
    if log_writer().send(LogMsg::Flush(done)).is_ok() {
        let _ = wait.recv_timeout(std::time::Duration::from_secs(5));
    }
}

pub fn log(line: String) {
    let _ = log_writer().send(LogMsg::Line(line.clone()));
    let mut g = LOG.lock().unwrap();
    g.0 += 1;
    let seq = g.0;
    if g.1.len() >= LOG_KEEP {
        g.1.pop_front();
    }
    g.1.push_back((seq, line));
}

/// Log lines after `after` (0 = everything kept), oldest first.
pub fn log_since(after: u64) -> (u64, Vec<(u64, String)>) {
    let g = LOG.lock().unwrap();
    (g.0, g.1.iter().filter(|(s, _)| *s > after).cloned().collect())
}

/// HH:MM:SS in local time.
pub fn clock() -> String {
    // The text changes once a second; each thread keeps the last one, so a busy server works out the local time
    // (localtime_r, which reads the time zone) once a second per thread, not once per log line.
    thread_local!(static LAST: std::cell::RefCell<(libc::time_t, String)> = const { std::cell::RefCell::new((0, String::new())) });
    let t = unsafe { libc::time(std::ptr::null_mut()) };
    LAST.with(|last| {
        let mut last = last.borrow_mut();
        if last.0 != t || last.1.is_empty() {
            let mut tm: libc::tm = unsafe { std::mem::zeroed() };
            unsafe { libc::localtime_r(&t, &mut tm) };
            *last = (t, format!("{:02}:{:02}:{:02}", tm.tm_hour, tm.tm_min, tm.tm_sec));
        }
        last.1.clone()
    })
}
