//! The loopback server used by repository transfers and Git-linked projects.
//! Each request runs the built CLI with the same CGI environment.
use std::{
    io::{Read, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    path::Path,
    process::{Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
};

pub struct Listener {
    address: SocketAddr,
    stopped: Arc<AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
}

impl Listener {
    pub fn start(serve: impl Fn(TcpStream) + Send + Sync + 'static) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let stopped = Arc::new(AtomicBool::new(false));
        let done = stopped.clone();
        let serve = Arc::new(serve);
        let thread = thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                if done.load(Ordering::Acquire) {
                    break;
                }
                let serve = serve.clone();
                thread::spawn(move || serve(stream));
            }
        });
        Self {
            address,
            stopped,
            thread: Some(thread),
        }
    }

    pub fn url(&self, path: &str) -> String {
        format!("http://{}/{path}", self.address)
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        // Wake the blocking accept so a finished test stops listening.
        self.stopped.store(true, Ordering::Release);
        if TcpStream::connect(self.address).is_ok()
            && let Some(thread) = self.thread.take()
        {
            let _ = thread.join();
        }
    }
}

/// One request as it came.
pub struct Request {
    pub method: String,
    /// The path, with what follows a `?`.
    pub path: String,
    pub kind: String,
    pub login: Option<String>,
    pub range: Option<String>,
    pub body: Vec<u8>,
}

impl Request {
    pub fn next(stream: &mut TcpStream, pending: &mut Vec<u8>) -> Option<Self> {
        let end = loop {
            if let Some(at) = pending.windows(4).position(|w| w == b"\r\n\r\n") {
                break at;
            }
            let mut buffer = [0; 4096];
            match stream.read(&mut buffer) {
                Ok(0) | Err(_) => return None,
                Ok(n) => pending.extend(&buffer[..n]),
            }
        };
        let head = String::from_utf8_lossy(&pending[..end]).to_string();
        pending.drain(..end + 4);
        let mut lines = head.lines();
        let mut first = lines.next().unwrap_or_default().split(' ');
        let method = first.next().unwrap_or_default().to_string();
        let path = first.next().unwrap_or("/").to_string();
        let field = |name: &str| {
            let mut values = head.lines().skip(1).filter_map(|line| {
                let (found, value) = line.split_once(':')?;
                found
                    .eq_ignore_ascii_case(name)
                    .then(|| value.trim().to_string())
            });
            values.next()
        };
        let length = field("content-length").and_then(|length| length.parse::<usize>().ok());
        let length = length.unwrap_or(0);
        while pending.len() < length {
            let mut buffer = [0; 1 << 16];
            match stream.read(&mut buffer) {
                Ok(0) | Err(_) => return None,
                Ok(n) => pending.extend(&buffer[..n]),
            }
        }
        let request = Request {
            method,
            path,
            kind: field("content-type").unwrap_or_default(),
            login: field("authorization"),
            range: field("range"),
            body: pending.drain(..length).collect(),
        };
        Some(request)
    }
}

/// What a web server gives a CGI program, and what it makes of the answer.
pub fn cgi(
    root: &Path,
    request: &Request,
    user: Option<&str>,
    more: &[(String, String)],
) -> Vec<u8> {
    let (path, query) = request.path.split_once('?').unwrap_or((&request.path, ""));
    let mut command = Command::new(env!("CARGO_BIN_EXE_dvn"));
    command
        .arg("http-backend")
        .env("DVN_PROJECT_ROOT", root)
        .env("PATH_INFO", path)
        .env("QUERY_STRING", query)
        .env("REQUEST_METHOD", &request.method)
        .env("CONTENT_TYPE", &request.kind)
        .env("CONTENT_LENGTH", request.body.len().to_string())
        .env_remove("REMOTE_USER")
        .envs(more.iter().cloned())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    if let Some(user) = user {
        command.env("REMOTE_USER", user);
    }
    let mut child = command.spawn().unwrap();
    let mut input = child.stdin.take().unwrap();
    let body = request.body.clone();
    let writer = std::thread::spawn(move || _ = input.write_all(&body));
    let out = child.wait_with_output().unwrap();
    let _ = writer.join();
    let failed = b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\n\r\n".to_vec();
    let head = out.stdout.windows(4).position(|w| w == b"\r\n\r\n");
    let (Some(head), true) = (head, out.status.success()) else {
        return failed;
    };
    let lines = String::from_utf8_lossy(&out.stdout[..head]).to_string();
    let field = |name: &str| {
        let mut values = lines.lines().filter_map(|line| line.strip_prefix(name));
        values.next().map(|value| value.trim().to_string())
    };
    let body = &out.stdout[head + 4..];
    let mut answer = format!(
        "HTTP/1.1 {}\r\nContent-Type: {}\r\nContent-Length: {}\r\n{}\r\n",
        field("Status:").unwrap_or_else(|| "200 OK".into()),
        field("Content-Type:").unwrap_or_default(),
        body.len(),
        match field("Dvn-Backend:") {
            Some(_) => "Dvn-Backend: 1\r\n",
            None => "",
        }
    )
    .into_bytes();
    answer.extend(body);
    answer
}
