//! Explicit local attachment. Only a per-user discovery file contains the
//! random capability. Clients never connect to an address from the file.
use crate::Command;
use fs_err::{self as fs, OpenOptions};
use serde_json::Value;
use std::{
    io::{self, Read, Write},
    net::{Ipv4Addr, TcpListener, TcpStream},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    thread::{self, JoinHandle},
    time::Duration,
};
use uuid::Uuid;

const LIMIT: usize = 32 * 1024 * 1024;
const TIMEOUT: Duration = Duration::from_secs(5);
type Reply = Result<Value, String>;
fn dir() -> PathBuf {
    std::env::temp_dir().join("donder-editors")
}
fn path(dir: &Path, pid: u32) -> PathBuf {
    dir.join(format!("{pid}.json"))
}
fn local(port: u16) -> std::net::SocketAddr {
    (Ipv4Addr::LOCALHOST, port).into()
}
fn invalid(reason: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, reason)
}

fn receive<T: serde::de::DeserializeOwned>(s: &mut TcpStream) -> io::Result<T> {
    let mut buf = [0; 4];
    s.read_exact(&mut buf)?;
    let n = u32::from_le_bytes(buf) as usize;
    if n > LIMIT {
        return Err(invalid("Message too large"));
    }
    let mut data = vec![0; n];
    s.read_exact(&mut data)?;
    Ok(serde_json::from_slice(&data)?)
}
fn send(s: &mut TcpStream, data: &impl serde::Serialize) -> io::Result<()> {
    let data = serde_json::to_vec(data)?;
    if data.len() > LIMIT {
        return Err(invalid("Message too large"));
    }
    s.write_all(&(data.len() as u32).to_le_bytes())?;
    s.write_all(&data)
}
fn handle(mut s: TcpStream, key: Uuid, run: &impl Fn(Command) -> Reply) -> io::Result<()> {
    s.set_read_timeout(Some(TIMEOUT))?;
    s.set_write_timeout(Some(TIMEOUT))?;
    let mut capability = [0; 16];
    s.read_exact(&mut capability)?;
    if capability != *key.as_bytes() {
        return Err(invalid("Invalid editor capability"));
    }
    let request = receive(&mut s)?;
    send(&mut s, &run(request))
}

/// Dropping the registration stops accepting work and removes discovery.
pub struct Registration {
    path: PathBuf,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    port: u16,
}
impl Drop for Registration {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        let _ = fs::remove_file(&self.path);
        let _ = TcpStream::connect(local(self.port));
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}
pub fn listen(run: impl Fn(Command) -> Reply + Send + Sync + 'static) -> io::Result<Registration> {
    register(&dir(), run)
}
fn register(
    dir: &Path,
    run: impl Fn(Command) -> Reply + Send + Sync + 'static,
) -> io::Result<Registration> {
    let socket = TcpListener::bind(local(0))?;
    let port = socket.local_addr()?.port();
    let key = Uuid::new_v4();
    let mut directory = std::fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
        directory.mode(0o700);
        if dir.exists() && fs::symlink_metadata(dir)?.permissions().mode() & 0o077 != 0 {
            return Err(invalid("Session directory must be private"));
        }
    }
    directory.recursive(true).create(dir)?;
    let path = path(dir, std::process::id());
    let mut options = OpenOptions::new();
    #[cfg(unix)]
    {
        use fs_err::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    // A PID may be reused after a crash. Replace only an inactive registration.
    if path.try_exists()? {
        if call(dir, std::process::id(), Command::Info).is_ok() {
            return Err(invalid("Editor already attached"));
        }
        fs::remove_file(&path)?;
    }
    let mut file = options.write(true).create_new(true).open(&path)?;
    serde_json::to_writer(&mut file, &(port, key.simple().to_string()))?;
    file.sync_all()?;
    let stop = Arc::new(AtomicBool::new(false));
    let closed = stop.clone();
    let run = Arc::new(run);
    let active = Arc::new(AtomicUsize::new(0));
    let thread = thread::Builder::new()
        .name("editor attachment".into())
        .spawn(move || {
            for client in socket.incoming() {
                if closed.load(Ordering::Acquire) {
                    break;
                }
                let Ok(s) = client else { break };
                if active.load(Ordering::Acquire) >= 8 {
                    continue;
                }
                active.fetch_add(1, Ordering::Release);
                let count = active.clone();
                let run = run.clone();
                if thread::Builder::new()
                    .spawn(move || {
                        let _ = handle(s, key, &*run);
                        count.fetch_sub(1, Ordering::Release);
                    })
                    .is_err()
                {
                    active.fetch_sub(1, Ordering::Release);
                }
            }
        })?;
    Ok(Registration {
        path,
        stop,
        thread: Some(thread),
        port,
    })
}

fn call(dir: &Path, pid: u32, command: Command) -> io::Result<Reply> {
    let file = fs::File::open(path(dir, pid))?;
    let (port, key): (u16, String) = serde_json::from_reader(file.take(512))?;
    let key = Uuid::parse_str(&key).map_err(|_| invalid("Invalid editor registration"))?;
    let mut s = TcpStream::connect_timeout(&local(port), Duration::from_millis(500))?;
    s.set_write_timeout(Some(TIMEOUT))?;
    s.set_read_timeout(match command {
        Command::Info => Some(Duration::from_secs(1)),
        Command::Preview(_) => None,
        _ => Some(Duration::from_secs(60)),
    })?;
    s.write_all(key.as_bytes())?;
    send(&mut s, &command)?;
    receive(&mut s)
}
pub fn request(pid: u32, command: Command) -> Reply {
    call(&dir(), pid, command).map_err(|e| format!("Cannot reach editor {pid} ({e})"))?
}
pub fn sessions() -> io::Result<Vec<Value>> {
    let dir = dir();
    if !dir.try_exists()? {
        return Ok(vec![]);
    }
    let mut found = vec![];
    for entry in fs::read_dir(&dir)? {
        let path = entry?.path();
        if path.extension().is_none_or(|e| e != "json") {
            continue;
        }
        if let Some(pid) = path.file_stem().and_then(|s| s.to_str()?.parse().ok())
            && let Ok(Ok(v)) = call(&dir, pid, Command::Info)
            && v["pid"] == pid
        {
            found.push(v);
        }
    }
    found.sort_by_key(|v| v["pid"].as_u64());
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_unknown_capabilities_before_dispatch() {
        let root = tempfile::tempdir_in(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target"))
            .unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = calls.clone();
        let dir = root.path().join("editors");
        let reg = register(&dir, move |_| {
            counter.fetch_add(1, Ordering::Relaxed);
            Ok(Value::Bool(true))
        })
        .unwrap();
        let mut stream = TcpStream::connect(local(reg.port)).unwrap();
        stream.set_read_timeout(Some(TIMEOUT)).unwrap();
        stream.write_all(&[0; 16]).unwrap();
        assert!(receive::<Reply>(&mut stream).is_err());
        assert_eq!(calls.load(Ordering::Relaxed), 0);
        assert_eq!(
            call(&dir, std::process::id(), Command::Info)
                .unwrap()
                .unwrap(),
            true
        );
        assert_eq!(calls.load(Ordering::Relaxed), 1);
        let path = reg.path.clone();
        drop(reg);
        assert!(!path.exists());
    }
}
