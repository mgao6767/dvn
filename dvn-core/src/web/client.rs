use super::{MOST, PATIENCE, TRIES, WORKERS, address};
use crate::{Error, Result, bad};
use std::{
    fs::File,
    io::{Read, Seek, Write},
    path::Path,
    process::{Command, Stdio},
    sync::{Arc, Mutex},
    time::Duration,
};

/// Why a request did not bring what it asked for, and whether asking again may.
struct Fault {
    again: bool,
    error: Error,
}

impl Fault {
    fn last(error: Error) -> Self {
        Self {
            again: false,
            error,
        }
    }
}

/// An answer as it came, and what a request ends with before its status is looked at.
type Response = ureq::http::Response<ureq::Body>;
type Called = std::result::Result<Response, ureq::Error>;

/// What the server said to one request.
enum Answer {
    Here(Response),
    Missing,
    /// It gives this to nobody, or not to this login. Some servers say this of what is
    /// not there.
    Refused,
}

/// While locating a repository, a refused probe at one location
/// still permits looking for its FORMAT at the other.
pub(super) enum Found {
    Body(Vec<u8>),
    Missing,
    Refused,
}

/// What a dvn at the server said of itself, if one answered.
pub(crate) enum Advert {
    Here(Vec<u8>),
    /// The server answered, and not as a dvn does.
    None,
    /// The server lets nobody in there, or not this login.
    Forbidden,
    /// A dvn answered that there is no repository at this path.
    Absent,
}

/// The body of a request.
#[derive(Clone, Copy)]
pub(crate) enum Sent<'a> {
    Bytes(&'a [u8]),
    File(&'a File),
}

/// The login that the server asked for.
enum Login {
    None,
    Given {
        /// The header that carries it.
        header: String,
        /// What Git said, which it gets back when the server has decided.
        fields: String,
        approved: bool,
    },
    Refused,
}

/// Ask Git what its credential helpers know or should keep. Returns what Git said.
fn credential(action: &str, input: &str) -> std::io::Result<Option<String>> {
    let mut child = Command::new("git")
        .args(["credential", action])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()?;
    if let Some(mut stdin) = child.stdin.take() {
        // Git may end before it has read, when it has nothing to say.
        let _ = stdin.write_all(input.as_bytes());
    }
    let out = child.wait_with_output()?;
    Ok(match out.status.success() {
        true => String::from_utf8(out.stdout).ok(),
        false => None,
    })
}

/// The connection to the server: what is asked for, and what failed.
pub(crate) struct Client {
    agent: ureq::Agent,
    /// The folder of the repository, without a slash at its end.
    pub(super) base: String,
    host: String,
    /// Whether a login may go there: over https, and over http to this machine alone.
    pub(super) safe: bool,
    scheme: &'static str,
    login: Mutex<Login>,
}

impl Client {
    pub(crate) fn new(address: &str) -> Result<Self> {
        let (host, _) = self::address(address)?;
        let scheme = match address.starts_with("https://") {
            true => "https",
            false => "http",
        };
        let name = match host.rfind(':') {
            Some(at) if !host.ends_with(']') => &host[..at],
            _ => host,
        };
        let safe = scheme == "https" || matches!(name, "localhost" | "127.0.0.1" | "[::1]");
        // The certificates that this system trusts, among them those that an institution
        // has put there to read what passes through its network.
        // rustls marks ring as deprecated because it has no post-quantum key exchange.
        // The other provider needs more than a C compiler to build, on some of the
        // systems that dvn is built for.
        #[allow(deprecated)]
        let provider = rustls::crypto::ring::default_provider();
        let tls = ureq::tls::TlsConfig::builder()
            .provider(ureq::tls::TlsProvider::Rustls)
            .root_certs(ureq::tls::RootCerts::PlatformVerifier)
            .unversioned_rustls_crypto_provider(Arc::new(provider))
            .build();
        // A proxy comes from the environment, as curl reads it. No time limit is set on a
        // whole answer, which may be long, but one on each wait for the next bytes.
        let agent = ureq::Agent::config_builder()
            .tls_config(tls)
            .http_status_as_error(false)
            .user_agent(concat!("dvn/", env!("CARGO_PKG_VERSION")))
            .max_redirects(5)
            .max_idle_connections_per_host(WORKERS)
            .timeout_connect(Some(Duration::from_secs(30)))
            .timeout_recv_response(Some(Duration::from_secs(60)))
            .timeout_per_read(Some(Duration::from_secs(60)))
            .build()
            .new_agent();
        Ok(Self {
            agent,
            base: address.trim_end_matches('/').to_string(),
            host: host.to_string(),
            safe,
            scheme,
            login: Mutex::new(Login::None),
        })
    }
    pub(crate) fn host(&self) -> &str {
        &self.host
    }
    /// Make a request, with the login if the server asked for one before. When it asks
    /// now, with 401, Git is asked for the login and the request is made again.
    fn call(&self, make: &dyn Fn(Option<&str>) -> Called) -> std::result::Result<Response, Fault> {
        let mut sent = match &*self.login.lock().unwrap() {
            Login::Given { header, .. } => Some(header.clone()),
            _ => None,
        };
        loop {
            let answer = make(sent.as_deref()).map_err(|e| self.fault(e))?;
            let status = answer.status().as_u16();
            if status != 401 {
                if sent.is_some() && status < 400 {
                    self.approve()
                }
                return Ok(answer);
            }
            sent = Some(self.asked(sent.as_deref()).map_err(Fault::last)?)
        }
    }
    /// The server answered 401 to a request that went with `sent`. Returns the header
    /// to try next.
    pub(super) fn asked(&self, sent: Option<&str>) -> Result<String> {
        let host = &self.host;
        let required = |what: String| {
            Error::unsupported(what)
                .named("login-required")
                .about(&self.base)
        };
        let refused = || {
            Error::unsupported(format!(
                "{host} answered 401 to the login that Git gave for it. The login was not accepted"
            ))
            .named("login-refused")
            .about(&self.base)
        };
        let mut login = self.login.lock().unwrap();
        match &*login {
            // Another request got the login in the meantime.
            Login::Given { header, .. } if sent != Some(&header[..]) => Ok(header.clone()),
            Login::Given { fields, .. } => {
                let _ = credential("reject", fields);
                *login = Login::Refused;
                Err(refused())
            }
            Login::Refused => Err(refused()),
            Login::None => {
                if !self.safe {
                    return Err(required(format!(
                        "{host} asks for a login (it answered 401), and over http everyone on the way could read it. dvn sends a login over https alone"
                    )));
                }
                let ask = format!("protocol={}\nhost={host}\n\n", self.scheme);
                let said = match credential("fill", &ask) {
                    Ok(said) => said,
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                        return Err(required(format!(
                            "{host} asks for a login (it answered 401). dvn gets the login from Git, with git credential, and the program git was not found"
                        )));
                    }
                    Err(e) => return Err(e.into()),
                };
                let field = |name: &str| {
                    let lines = said.as_deref().unwrap_or_default().lines();
                    let mut values = lines.filter_map(|line| line.strip_prefix(name));
                    values.next().map(str::to_string)
                };
                let (Some(user), Some(password)) = (field("username="), field("password=")) else {
                    return Err(required(format!(
                        "{host} asks for a login (it answered 401), and Git gave none for it. git credential fill asks for one, and a credential helper of Git keeps it"
                    )));
                };
                let both = format!("{user}:{password}");
                let coded =
                    base64::Engine::encode(&base64::engine::general_purpose::STANDARD, both);
                let header = format!("Basic {coded}");
                *login = Login::Given {
                    header: header.clone(),
                    fields: said.unwrap_or_default(),
                    approved: false,
                };
                Ok(header)
            }
        }
    }
    /// The server took the login: Git may keep it.
    fn approve(&self) {
        if let Login::Given {
            fields, approved, ..
        } = &mut *self.login.lock().unwrap()
            && !std::mem::replace(approved, true)
        {
            let _ = credential("approve", fields);
        }
    }
    /// Ask whether a dvn answers at this address, and what its repository says of itself.
    pub(crate) fn advertised(&self, service: &str, repair: bool) -> Result<Advert> {
        let suffix = if repair { "&repair=1" } else { "" };
        let url = format!("{}/info/refs?service={service}{suffix}", self.base);
        let kind = format!("application/x-{service}-advertisement");
        self.tried(|| {
            let mut answer = self.call(&|login| {
                let request = self.agent.get(&url);
                match login {
                    Some(login) => request.header("Authorization", login).call(),
                    None => request.call(),
                }
            })?;
            let status = answer.status().as_u16();
            match status {
                200 if answer.body().mime_type() == Some(&kind[..]) => {}
                403 => return Ok(Advert::Forbidden),
                404 if answer.headers().contains_key("dvn-backend") => {
                    return Ok(Advert::Absent);
                }
                // A proxy challenge says nothing about which transport the server offers.
                407 | 429 | 500..=599 => {
                    return Err(Fault {
                        again: status != 407,
                        error: self.failed(format!("{} answered {status} for {url}", self.host)),
                    });
                }
                _ => return Ok(Advert::None),
            }
            let body = answer.body_mut().with_config().limit(MOST).read_to_vec();
            match body {
                Ok(body) => Ok(Advert::Here(body)),
                Err(ureq::Error::BodyExceedsLimit(_)) => Ok(Advert::None),
                Err(e) => Err(self.cut("info/refs", e)),
            }
        })
    }
    /// Send one request to the dvn that the server starts, and read its answer from
    /// what is returned.
    pub(crate) fn post(&self, service: &str, body: Sent) -> Result<Box<dyn Read + Send>> {
        let url = self.url(service);
        let (asks, answers) = (
            format!("application/x-{service}-request"),
            format!("application/x-{service}-result"),
        );
        self.tried(|| {
            let answer = self.call(&|login| {
                let mut request = self.agent.post(&url).header("Content-Type", &asks);
                if let Some(login) = login {
                    request = request.header("Authorization", login)
                }
                let request = request
                    .config()
                    .timeout_recv_response(Some(PATIENCE))
                    .timeout_per_read(Some(PATIENCE))
                    .build();
                match body {
                    Sent::Bytes(bytes) => request.send(bytes),
                    Sent::File(mut file) => {
                        // Each attempt, including a login retry, sends the full request.
                        file.rewind()?;
                        request.send(file)
                    }
                }
            })?;
            let status = answer.status().as_u16();
            let host = &self.host;
            let said = |what: String| Fault::last(self.failed(what));
            match status {
                200 if answer.body().mime_type() == Some(&answers[..]) => {
                    Ok(Box::new(answer.into_body().into_reader()) as Box<dyn Read + Send>)
                }
                200 => Err(said(format!(
                    "{host} did not answer as dvn does for {url}"
                ))),
                403 => Err(Fault::last(
                    Error::unsupported(format!(
                        "{host} does not let this login do that: it answered 403 for {url}"
                    ))
                    .named("read-only"),
                )),
                413 => Err(said(format!(
                    "{host} takes no request as long as this one: it answered 413 for {url}. Whoever runs the web server can raise that limit, which is client_max_body_size in nginx and LimitRequestBody in Apache"
                ))),
                429 | 500..=599 => Err(Fault {
                    again: true,
                    error: self.failed(format!("{host} answered {status} for {url}")),
                }),
                _ => Err(said(format!("{host} answered {status} for {url}"))),
            }
        })
    }
    fn failed(&self, what: String) -> Error {
        Error::unsupported(what).named("remote-failed")
    }
    pub(super) fn url(&self, path: &str) -> String {
        format!("{}/{path}", self.base)
    }
    fn fault(&self, e: ureq::Error) -> Fault {
        let host = &self.host;
        let (again, what) = match &e {
            ureq::Error::HostNotFound => {
                (false, format!("no machine of the name {host} was found"))
            }
            ureq::Error::ConnectionFailed => (true, format!("no connection to {host} was made")),
            ureq::Error::Io(e) => (true, format!("the connection to {host} failed: {e}")),
            ureq::Error::Timeout(_) => (true, format!("{host} did not answer in time")),
            ureq::Error::Rustls(rustls::Error::InvalidCertificate(why)) => (
                false,
                format!("the certificate of {host} was not accepted: {why:?}"),
            ),
            ureq::Error::Rustls(_) | ureq::Error::Tls(_) => (
                false,
                format!("no secure connection to {host} was made: {e}"),
            ),
            e => (false, format!("{host} could not be asked: {e}")),
        };
        Fault {
            again,
            error: self.failed(what),
        }
    }
    /// Ask once for a file, or for the bytes `from..=to` of it.
    fn ask(&self, path: &str, range: Option<(u64, u64)>) -> std::result::Result<Answer, Fault> {
        let url = self.url(path);
        let answer = self.call(&|login| {
            let mut request = self.agent.get(&url);
            if let Some((from, to)) = range {
                request = request.header("Range", format!("bytes={from}-{to}"))
            }
            if let Some(login) = login {
                request = request.header("Authorization", login)
            }
            request.call()
        })?;
        let status = answer.status().as_u16();
        let said = || self.failed(format!("{} answered {status} for {url}", self.host));
        match status {
            200 => Ok(Answer::Here(answer)),
            206 if range.is_some() => Ok(Answer::Here(answer)),
            404 | 410 => Ok(Answer::Missing),
            403 => Ok(Answer::Refused),
            429 | 500..=599 => Err(Fault {
                again: true,
                error: said(),
            }),
            _ => Err(Fault::last(said())),
        }
    }
    /// Do what may fail on its way, up to three times with a short wait between.
    fn tried<T>(&self, mut work: impl FnMut() -> std::result::Result<T, Fault>) -> Result<T> {
        let mut turn = 1;
        loop {
            match work() {
                Ok(done) => return Ok(done),
                Err(fault) if !fault.again || turn == TRIES => return Err(fault.error),
                Err(_) => std::thread::sleep(Duration::from_millis(200 * u64::from(turn))),
            }
            turn += 1
        }
    }
    /// What cut an answer short.
    fn cut(&self, path: &str, e: impl std::fmt::Display) -> Fault {
        Fault {
            again: true,
            error: self.failed(format!(
                "the answer of {} for {} ended early: {e}",
                self.host,
                self.url(path)
            )),
        }
    }
    /// The server keeps it to itself.
    pub(super) fn refused(&self, what: &str) -> Error {
        self.failed(format!(
            "{} does not give out {what}: it answered 403, which says that this is not for whoever asks",
            self.host
        ))
    }
    /// What is missing of a repository that said it has it.
    pub(super) fn gone(&self, path: &str) -> Error {
        self.failed(format!(
            "{} is not there. The repository changed while it was read, or not all of it was put on the server",
            self.url(path)
        ))
    }
    /// A file that has to be there, as one request answers for it.
    fn here(
        &self,
        path: &str,
        answer: Answer,
    ) -> std::result::Result<ureq::http::Response<ureq::Body>, Fault> {
        match answer {
            Answer::Here(answer) => Ok(answer),
            Answer::Missing => Err(Fault::last(self.gone(path))),
            Answer::Refused => Err(Fault::last(self.refused(&self.url(path)))),
        }
    }
    /// Probe a possible location before the repository has been found.
    pub(super) fn probe(&self, path: &str, most: u64) -> Result<Found> {
        self.tried(|| {
            let mut answer = match self.ask(path, None)? {
                Answer::Here(answer) => answer,
                Answer::Missing => return Ok(Found::Missing),
                Answer::Refused => return Ok(Found::Refused),
            };
            let body = answer.body_mut().with_config().limit(most).read_to_vec();
            match body {
                Ok(body) => Ok(Found::Body(body)),
                Err(ureq::Error::BodyExceedsLimit(_)) => Err(Fault::last(bad(format!(
                    "{} is longer than a record of dvn can be",
                    self.url(path)
                )))),
                Err(e) => Err(self.cut(path, e)),
            }
        })
    }
    /// Only a missing file permits a default. A denied request cannot
    /// establish that the repository has no tags or forgotten files.
    pub(super) fn optional(&self, path: &str, most: u64) -> Result<Option<Vec<u8>>> {
        match self.probe(path, most)? {
            Found::Body(body) => Ok(Some(body)),
            Found::Missing => Ok(None),
            Found::Refused => Err(self.refused(&self.url(path))),
        }
    }
    /// A whole file of at most `most` bytes that has to be there.
    pub(super) fn needed(&self, path: &str, most: u64) -> Result<Vec<u8>> {
        self.optional(path, most)?.ok_or_else(|| self.gone(path))
    }
    /// The bytes `from..from + out.len()` of a file. False if the server gave the whole
    /// file instead, of which nothing is taken here.
    pub(super) fn part(&self, path: &str, length: u64, from: u64, out: &mut [u8]) -> Result<bool> {
        let to = from + out.len() as u64 - 1;
        self.tried(|| {
            let answer = self.ask(path, Some((from, to)))?;
            let mut answer = self.here(path, answer)?;
            if answer.status().as_u16() != 206 {
                return Ok(false);
            }
            // A server can leave the total length unknown. If given, it
            // must agree with the verified pack index.
            let said = answer.headers().get("content-range");
            let said = said
                .and_then(|v| v.to_str().ok())
                .unwrap_or_default()
                .trim();
            let wanted = format!("bytes {from}-{to}/{length}");
            if !said.eq_ignore_ascii_case(&wanted)
                && !said.eq_ignore_ascii_case(&format!("bytes {from}-{to}/*"))
            {
                return Err(Fault::last(self.failed(format!(
                    "{} gave another part of {} than it was asked for: {said:?} and not {wanted}",
                    self.host,
                    self.url(path)
                ))));
            }
            let mut reader = answer.body_mut().as_reader();
            reader.read_exact(out).map_err(|e| self.cut(path, e))?;
            if reader.read(&mut [0]).map_err(|e| self.cut(path, e))? != 0 {
                return Err(Fault::last(self.failed(format!(
                    "{} returned more bytes than requested for {}",
                    self.host,
                    self.url(path)
                ))));
            }
            Ok(true)
        })
    }
    /// A whole file into a new file. `most` is the length that the repository gives for
    /// it, and nothing beyond that is taken: a server cannot fill the disk.
    pub(super) fn whole(&self, path: &str, tmp: &Path, most: u64) -> Result<File> {
        self.tried(|| {
            let answer = self.ask(path, None)?;
            let mut answer = self.here(path, answer)?;
            let local = |e: std::io::Error| Fault::last(e.into());
            let longer = || {
                Fault::last(bad(format!(
                    "{} is longer than the {most} bytes that its index gives for it",
                    self.url(path)
                )))
            };
            let expected = answer.body().content_length();
            if expected.is_some_and(|expected| expected > most) {
                return Err(longer());
            }
            let mut file = tempfile::tempfile_in(tmp).map_err(local)?;
            let mut reader = answer.body_mut().as_reader();
            let mut buffer = vec![0; 1 << 20];
            let mut length = 0u64;
            loop {
                let n = reader.read(&mut buffer).map_err(|e| self.cut(path, e))?;
                if n == 0 {
                    break;
                }
                length += n as u64;
                if length > most {
                    return Err(longer());
                }
                file.write_all(&buffer[..n]).map_err(local)?
            }
            if expected.is_some_and(|expected| expected != length) {
                return Err(self.cut(path, "it is shorter than the server said"));
            }
            crate::format::stop("http-whole-pack");
            Ok(file)
        })
    }
}
