//! A repository that a web server gives out.
//!
//! Nothing of dvn runs on the server: it gives out the files of the repository by their
//! names, as it gives out any file, and that is all it has to do. So this side can only
//! read. It asks for the records by the names that their IDs are, and for the parts of a
//! pack that hold the chunks it lacks, and it believes nothing that it has not compared
//! with an ID.
//!
//! The requests themselves are here too, for a server that starts a dvn for each
//! (`http.rs`): what goes wrong on the way, and the login that a server asks for.
//!
//! docs/protocol.md says what is asked for, and in which order.
use crate::{
    Error, Limits, Result, bad,
    buffer::Buffer,
    codec::{self, Form},
    format::*,
    model::{Commit, HEADS, State, load_tree},
    pack::Store,
    pages::Profile,
    remote::{Info, Source},
};
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    fs::{self, File},
    io::{Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{Arc, Mutex},
    time::Duration,
};

/// The longest record of metadata that is taken, as between two machines.
const MOST: u64 = (64 << 20) + 4096;
/// The longest index of a pack: its frame, the checksum of the pack, the count and
/// 65,536 entries.
const INDEX: u64 = 16 + 32 + 8 + 48 * 65536 + 32;
/// Records of one pack that lie this close are asked for in one request.
const GAP: u64 = 64 << 10;
/// The most that one request asks for, unless one record is longer.
const SPAN: u64 = 8 << 20;
/// The stored bytes that are taken over in one turn, before the next are asked for.
const TURN: u64 = 256 << 20;
/// How often a request is made before it has failed.
const TRIES: u32 = 3;
/// Requests that are on their way at a time.
const WORKERS: usize = 8;
/// The indices that are read at once at most, from the newest pack back.
const WINDOW: usize = 8;
/// How long the answer of a dvn that the server started may take to begin or to go on:
/// it may wait for the repository and then check all that it was sent.
const PATIENCE: Duration = Duration::from_secs(600);

/// An address that a web server answers: `https://HOST/PATH` or `http://HOST/PATH`.
/// Returns the machine and the path.
pub(crate) fn address(address: &str) -> Result<(&str, &str)> {
    let rest = address
        .strip_prefix("https://")
        .or_else(|| address.strip_prefix("http://"))
        .ok_or_else(|| Error::invalid(format!("{address} is no address of a web server")))?;
    let (host, path) = match rest.find('/') {
        Some(at) => rest.split_at(at),
        None => (rest, ""),
    };
    if host.is_empty() || host.starts_with(':') {
        return Err(Error::invalid(format!("{address} names no machine")));
    }
    if host.contains('@') {
        return Err(Error::invalid(format!(
            "{address} has a login in it. dvn sends none to a web server: it reads there only what anyone may read"
        )));
    }
    if address.contains(['?', '#']) || address.chars().any(char::is_whitespace) {
        return Err(Error::invalid(format!(
            "{address} is no address of a repository: https://HOST/PATH, without ? and # and spaces"
        )));
    }
    Ok((host, path))
}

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
/// A file that a repository need not have.
enum Found {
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
    File(&'a Path),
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
    base: String,
    host: String,
    /// Whether a login may go there: over https, and over http to this machine alone.
    safe: bool,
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
    fn asked(&self, sent: Option<&str>) -> Result<String> {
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
    pub(crate) fn advertised(&self, service: &str) -> Result<Advert> {
        let url = format!("{}/info/refs?service={service}", self.base);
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
                429 | 500..=599 => {
                    return Err(Fault {
                        again: true,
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
                    Sent::File(path) => request.send(File::open(path)?),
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
    fn url(&self, path: &str) -> String {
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
            200 | 206 => Ok(Answer::Here(answer)),
            404 | 410 => Ok(Answer::Missing),
            403 | 407 => Ok(Answer::Refused),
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
    fn refused(&self, what: &str) -> Error {
        self.failed(format!(
            "{} does not give out {what}: it answered 403, which says that this is not for whoever asks",
            self.host
        ))
    }
    /// What is missing of a repository that said it has it.
    fn gone(&self, path: &str) -> Error {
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
    /// A whole file of at most `most` bytes, if it is there.
    fn maybe(&self, path: &str, most: u64) -> Result<Found> {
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
    /// A whole file of at most `most` bytes that has to be there.
    fn needed(&self, path: &str, most: u64) -> Result<Vec<u8>> {
        match self.maybe(path, most)? {
            Found::Body(body) => Ok(body),
            Found::Missing => Err(self.gone(path)),
            Found::Refused => Err(self.refused(&self.url(path))),
        }
    }
    /// The bytes `from..from + out.len()` of a file. False if the server gave the whole
    /// file instead, of which nothing is taken here.
    fn part(&self, path: &str, from: u64, out: &mut [u8]) -> Result<bool> {
        let to = from + out.len() as u64 - 1;
        self.tried(|| {
            let answer = self.ask(path, Some((from, to)))?;
            let mut answer = self.here(path, answer)?;
            if answer.status().as_u16() != 206 {
                return Ok(false);
            }
            // `bytes FROM-TO/LENGTH`, and nothing else is what was asked for.
            let said = answer.headers().get("content-range");
            let said = said.and_then(|v| v.to_str().ok()).unwrap_or_default();
            let wanted = format!("bytes {from}-{to}/");
            if !said.trim().starts_with(&wanted) {
                return Err(Fault::last(self.failed(format!(
                    "{} gave another part of {} than it was asked for: {said:?} and not {wanted}",
                    self.host,
                    self.url(path)
                ))));
            }
            let read = answer.body_mut().as_reader().read_exact(out);
            read.map_err(|e| self.cut(path, e))?;
            Ok(true)
        })
    }
    /// A whole file into a new file. `most` is the length that the repository gives for
    /// it, and nothing beyond that is taken: a server cannot fill the disk.
    fn whole(&self, path: &str, to: &Path, most: u64) -> Result<u64> {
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
            let mut file = File::create(to).map_err(local)?;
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
            Ok(length)
        })
    }
}

/// Where the record of a chunk lies at the server.
#[derive(Clone, Copy)]
struct Place {
    /// Which pack of the state.
    pack: u32,
    offset: u64,
    stored: u32,
    len: u32,
}
/// Records of one pack that one request brings, with the bytes between them.
struct Span {
    pack: u32,
    from: u64,
    to: u64,
    records: Vec<(Id, Place)>,
}
/// Packs that the server gave whole, because it gives no parts.
#[derive(Default)]
struct Whole {
    files: HashMap<u32, (PathBuf, Arc<File>)>,
}

/// A repository at a web server, as the receiving side reads it: what it asks for is
/// filed in a folder of its own under the IDs that this side computes.
pub(crate) struct Web {
    client: Client,
    address: String,
    pub(crate) info: Info,
    limits: Limits,
    threads: usize,
    /// What the state there names: its packs, from the oldest to the newest.
    packs: Vec<Id>,
    tip: Option<Id>,
    staged: Vec<Id>,
    forgotten: BTreeSet<Id>,
    /// Whether what a branch holds was taken off the forgotten list yet.
    settled: bool,
    dir: PathBuf,
    commits: PathBuf,
    manifests: PathBuf,
    /// The commits that are here already.
    have: BTreeSet<Id>,
    /// The records that were filed.
    filed: HashSet<Id>,
    /// The chunks of the packs whose indices were read, which are the newest `read`.
    index: HashMap<Id, Place>,
    read: usize,
    /// How long each pack is whose index was read, by its number.
    lengths: HashMap<u32, u64>,
    whole: Mutex<Whole>,
}
impl Web {
    /// Find the repository that an address names and read what it says of itself.
    /// `client` has asked there before, and no dvn answered it.
    pub(crate) fn open(mut client: Client, address: &str, limits: Limits) -> Result<Self> {
        let none = || {
            Error::invalid(format!("{address} holds no repository of dvn"))
                .named("not-a-repository")
                .about(address)
        };
        // A bare repository is the folder itself, and one with working files has its
        // history in `.dvn`. A server may answer for what is not there with a page of
        // its own, which is no header.
        let header = |found: &Found| match found {
            Found::Body(body) if body.starts_with(b"RDV ") => Some(body.clone()),
            _ => None,
        };
        let first = client.maybe("FORMAT", 4096)?;
        let format = match header(&first) {
            Some(format) => format,
            None => {
                client.base += "/.dvn";
                let second = client.maybe("FORMAT", 4096)?;
                match (header(&second), &first, &second) {
                    (Some(format), _, _) => format,
                    (None, Found::Refused, _) | (None, _, Found::Refused) => {
                        return Err(client.refused(address));
                    }
                    _ => return Err(none()),
                }
            }
        };
        let (profile, compact, _) = Profile::from_header(&format)?;
        // The state may be replaced between the two requests, and the one before it stays.
        let mut state = None;
        for _ in 0..TRIES {
            let head = client.needed("HEAD", 4096)?;
            let id = std::str::from_utf8(&head).ok().and_then(|s| parse(s).ok());
            let id = id.ok_or_else(|| bad(format!("{address} has a HEAD that names no state")))?;
            if let Found::Body(raw) = client.maybe(&format!("states/{}", hex(&id)), MOST)? {
                state = Some(State::decode(unframe(&raw, b'S', Some(id))?)?);
                break;
            }
        }
        let state = state.ok_or_else(|| client.gone("states"))?;
        let tags = match client.maybe(crate::tags::LIST, MOST)? {
            Found::Body(raw) => crate::tags::listed(&raw).map_err(|e| {
                e.told(|message| format!("{message}: {}", client.url(crate::tags::LIST)))
            })?,
            _ => Vec::new(),
        };
        let forgotten = match client.maybe("forgotten", MOST)? {
            Found::Body(raw) => crate::forget::parse(&raw)?,
            _ => BTreeSet::new(),
        };
        let heads = state.refs.iter();
        let heads =
            heads.filter_map(|(name, id)| Some((name.strip_prefix(HEADS)?.to_string(), *id)));
        let info = Info {
            profile,
            compact,
            bare: state.settings.bare,
            follows_git: false,
            head: state.head.clone(),
            heads: heads.collect(),
            tags,
        };
        let dir = crate::wire::scratch()?;
        Ok(Self {
            client,
            address: address.to_string(),
            info,
            limits,
            threads: limits.threads.clamp(1, WORKERS),
            packs: state.packs.clone(),
            tip: state.tip,
            staged: state.staged.values().copied().collect(),
            settled: forgotten.is_empty(),
            forgotten,
            commits: dir.join("commits"),
            manifests: dir.join("manifests"),
            dir,
            have: BTreeSet::new(),
            filed: HashSet::new(),
            index: HashMap::new(),
            read: 0,
            lengths: HashMap::new(),
            whole: Mutex::default(),
        })
    }
    /// Bring records of one folder there and file them here. Each is compared with the ID
    /// that it was asked for by. Returns the kind and the content of each that is new.
    fn records(&mut self, folder: &str, ids: &[Id], kinds: &[u8]) -> Result<Vec<(u8, Vec<u8>)>> {
        let mut asked = HashSet::new();
        let ids: Vec<Id> = ids
            .iter()
            .copied()
            .filter(|id| !self.filed.contains(id) && asked.insert(*id))
            .collect();
        let client = &self.client;
        let got = crate::parallel::map(self.threads, &ids, |id| -> Result<(u8, Vec<u8>)> {
            let path = format!("{folder}/{}", hex(id));
            let raw = client.needed(&path, MOST)?;
            let about = |e: Error| e.told(|message| format!("{message}: {}", client.url(&path)));
            let kind = *raw
                .get(5)
                .ok_or_else(|| about(bad("a record is cut short")))?;
            if !kinds.contains(&kind) {
                return Err(about(bad(
                    "a record is of another kind than its place says",
                )));
            }
            let payload = unframe(&raw, kind, Some(*id)).map_err(about)?.to_vec();
            Ok((kind, payload))
        });
        let records = Records::new(&match folder {
            "commits" => self.commits.clone(),
            _ => self.manifests.clone(),
        });
        let mut all = Vec::with_capacity(got.len());
        for (id, got) in ids.iter().zip(got) {
            let (kind, payload) = got?;
            records.put(kind, &payload)?;
            self.filed.insert(*id);
            all.push((kind, payload))
        }
        records.flush()?;
        Ok(all)
    }
    /// What the last commit of a branch there holds is not forgotten, whatever the list
    /// says: a repository reads its own list so.
    fn settle(&mut self) -> Result<()> {
        if std::mem::replace(&mut self.settled, true) {
            return Ok(());
        }
        let mut tips: Vec<Id> = self.info.heads.iter().map(|(_, id)| *id).collect();
        tips.extend(self.tip);
        self.records("commits", &tips, b"CM")?;
        let mut trees = Vec::new();
        for tip in &tips {
            trees.push(Commit::load(&self.commits, *tip)?.tree)
        }
        self.records("manifests", &trees, b"T")?;
        for tree in trees {
            for file in load_tree(&self.manifests, tree)?.into_values() {
                self.forgotten.remove(&file);
            }
        }
        for file in &self.staged {
            self.forgotten.remove(file);
        }
        Ok(())
    }
    /// Know where each of these chunks lies. The indices are read from the newest pack
    /// back, as far as it takes: what a repository lacks is mostly in the newest.
    fn find(&mut self, ids: &[Id]) -> Result<()> {
        let mut window = 1;
        loop {
            let missing = ids.iter().find(|id| !self.index.contains_key(*id));
            let Some(missing) = missing else {
                return Ok(());
            };
            let left = self.packs.len() - self.read;
            if left == 0 {
                return Err(bad(format!(
                    "{} has no chunk {} in its packs",
                    self.address,
                    hex(missing)
                )));
            }
            let take = window.min(left);
            let first = left - take;
            let numbers: Vec<usize> = (first..left).rev().collect();
            let (client, packs) = (&self.client, &self.packs);
            let (profile, compact) = (self.info.profile, self.info.compact);
            let read = crate::parallel::map(self.threads, &numbers, |number| {
                let pack = packs[*number];
                let path = format!("packs/{}.idx", hex(&pack));
                let raw = client.needed(&path, INDEX)?;
                Store::listed(&raw, pack, profile, compact)
                    .map_err(|e| e.told(|message| format!("{message}: {}", client.url(&path))))
            });
            // The newest pack that has a chunk is the one that a reader there finds it in.
            for (number, entries) in numbers.iter().zip(read) {
                let entries = entries?;
                // The eight bytes that a pack starts with, its records, and its footer.
                let records: u64 = entries.iter().map(|e| 36 + u64::from(e.2)).sum();
                self.lengths.insert(*number as u32, 8 + records + 48);
                for (id, offset, stored, len) in entries {
                    self.index.entry(id).or_insert(Place {
                        pack: *number as u32,
                        offset,
                        stored,
                        len,
                    });
                }
            }
            self.read += take;
            window = (window * 2).min(WINDOW)
        }
    }
    /// The requests that bring the records of these chunks, each of which is known.
    fn spans(&self, ids: &[Id]) -> Vec<Span> {
        let mut records: Vec<(Id, Place)> = ids.iter().map(|id| (*id, self.index[id])).collect();
        records.sort_unstable_by_key(|(_, place)| (place.pack, place.offset));
        let mut spans: Vec<Span> = Vec::new();
        for (id, place) in records {
            let end = place.offset + 36 + u64::from(place.stored);
            match spans.last_mut() {
                Some(span)
                    if span.pack == place.pack
                        && place.offset <= span.to + GAP
                        && end - span.from <= SPAN =>
                {
                    span.to = end;
                    span.records.push((id, place))
                }
                _ => spans.push(Span {
                    pack: place.pack,
                    from: place.offset,
                    to: end,
                    records: vec![(id, place)],
                }),
            }
        }
        spans
    }
    /// The bytes of a span. A server that gives no parts gives the whole pack once, into a
    /// file in `tmp`, and the spans of that pack are read from there.
    fn fetch(
        client: &Client,
        whole: &Mutex<Whole>,
        tmp: &Path,
        (pack, length): (Id, u64),
        span: &Span,
    ) -> Result<Buffer> {
        let mut bytes = Buffer::new((span.to - span.from) as usize);
        let local = |whole: &Whole| whole.files.get(&span.pack).map(|(_, file)| file.clone());
        let mut file = local(&whole.lock().unwrap());
        let path = format!("packs/{}.pack", hex(&pack));
        if file.is_none() {
            if client.part(&path, span.from, &mut bytes)? {
                return Ok(bytes);
            }
            // One at a time: whoever waited here finds the pack that another brought.
            let mut whole = whole.lock().unwrap();
            file = local(&whole);
            if file.is_none() {
                let to = tmp.join(unique());
                if let Err(e) = client.whole(&path, &to, length) {
                    let _ = fs::remove_file(&to);
                    return Err(e);
                }
                let opened = Arc::new(File::open(&to)?);
                whole.files.insert(span.pack, (to, opened.clone()));
                file = Some(opened)
            }
        }
        let file = file.expect("the pack was brought");
        read_at(&file, &mut bytes, span.from).map_err(|_| {
            bad(format!(
                "the pack {} is shorter than its index says",
                client.url(&path)
            ))
        })?;
        Ok(bytes)
    }
    /// Bring some chunks, none of which is in `store`, into new packs of it. The records
    /// are gathered in a pack in `tmp` first, with those that they build on and that are
    /// not here, and `store` takes over from there what it can read back.
    fn turn(
        &mut self,
        store: &mut Store,
        part: &[Id],
        dir: &Path,
        tmp: &Path,
    ) -> Result<(Vec<Id>, u64, u64)> {
        let form = (self.info.profile, self.info.compact);
        let mut asked: HashSet<Id> = part.iter().copied().collect();
        let mut round: Vec<Id> = part.to_vec();
        let gathered = Store::gather(tmp, tmp, form, self.limits, |take| {
            while !round.is_empty() {
                self.find(&round)?;
                let spans = self.spans(&round);
                let mut next = Vec::new();
                let (client, whole, packs) = (&self.client, &self.whole, &self.packs);
                let lengths = &self.lengths;
                for group in spans.chunks(self.threads) {
                    let bodies = crate::parallel::map(self.threads, group, |span| {
                        let pack = (packs[span.pack as usize], lengths[&span.pack]);
                        Self::fetch(client, whole, tmp, pack, span)
                    });
                    for (span, body) in group.iter().zip(bodies) {
                        let body = body?;
                        for (id, place) in &span.records {
                            let start = (place.offset - span.from) as usize;
                            let record = &body[start..start + 36 + place.stored as usize];
                            if record[..32] != *id || record[32..36] != place.len.to_le_bytes() {
                                return Err(bad(format!(
                                    "a pack and its index disagree on a chunk at {}",
                                    self.address
                                )));
                            }
                            let payload = &record[36..];
                            let form = match place.stored == place.len {
                                true => Form::Alone,
                                false => codec::form(&payload[..payload.len().min(codec::START)])?,
                            };
                            let bases: &[Id] = match &form {
                                Form::Alone => &[],
                                Form::Delta(base) => std::slice::from_ref(base),
                                Form::Dense(bases) => bases,
                            };
                            for base in bases {
                                if !asked.contains(base) && !store.contains(base)? {
                                    asked.insert(*base);
                                    next.push(*base)
                                }
                            }
                            take(*id, place.len, Buffer::copy(payload))?
                        }
                    }
                }
                round = next
            }
            Ok(())
        })?;
        let taken = store.adopt(&gathered, part, dir, tmp);
        gathered.discard();
        taken
    }
    /// Let go of the packs that were brought whole, but for those that `keep` names.
    fn release(&self, keep: &HashSet<u32>) {
        let mut whole = self.whole.lock().unwrap();
        let gone: Vec<u32> = whole
            .files
            .keys()
            .copied()
            .filter(|pack| !keep.contains(pack))
            .collect();
        for pack in gone {
            if let Some((path, file)) = whole.files.remove(&pack) {
                drop(file);
                let _ = fs::remove_file(path);
            }
        }
    }
}
impl Drop for Web {
    fn drop(&mut self) {
        self.release(&HashSet::new());
        let _ = fs::remove_dir_all(&self.dir);
    }
}
/// The pages that a page of a file names, if it names pages and not chunks.
fn children(kind: u8, payload: &[u8]) -> Result<Vec<Id>> {
    if kind != b'N' {
        return Ok(Vec::new());
    }
    let mut r = Reader(payload);
    let count = r.u64()?;
    if count.checked_mul(48) != Some(r.0.len() as u64) {
        return Err(bad("a page of a file is not as long as it says"));
    }
    let mut all = Vec::with_capacity(count as usize);
    for _ in 0..count {
        all.push(r.id()?);
        r.take(16)?;
    }
    Ok(all)
}
impl Source for Web {
    fn commits(&self) -> &Path {
        &self.commits
    }
    fn manifests(&self) -> &Path {
        &self.manifests
    }
    fn have(&mut self, commits: &BTreeSet<Id>) {
        self.have = commits.clone()
    }
    /// The commits are asked for one after another, since each says which came before
    /// it, and those of several branches side by side.
    fn history(&mut self, tips: &[Id], stops: &[Id]) -> Result<()> {
        let mut seen: BTreeSet<Id> = stops.iter().copied().collect();
        let mut open: Vec<Id> = tips.to_vec();
        while !open.is_empty() {
            let round: Vec<Id> = open
                .drain(..)
                .filter(|id| !self.have.contains(id) && seen.insert(*id))
                .collect();
            // One that was filed before is read from where it is.
            for id in round.iter().filter(|id| self.filed.contains(*id)) {
                open.extend(Commit::load(&self.commits, *id)?.parents())
            }
            for (kind, payload) in self.records("commits", &round, b"CM")? {
                open.extend(Commit::parse(&payload, kind == b'M')?.parents())
            }
        }
        Ok(())
    }
    fn trees(&mut self, ids: &[Id]) -> Result<()> {
        self.records("manifests", ids, b"T").map(drop)
    }
    fn files(&mut self, ids: &[(Id, bool)]) -> Result<()> {
        self.settle()?;
        let all: Vec<Id> = ids.iter().map(|(id, _)| *id).collect();
        self.records("manifests", &all, b"F")?;
        // The pages of the files that are wanted whole, level by level: a page says which
        // pages are below it. A page that was filed before came with all below it.
        let mut round = Vec::new();
        for (id, whole) in ids {
            if *whole && !self.forgotten.contains(id) {
                let raw = get(&self.manifests, b'F', *id)?;
                let mut r = Reader(&raw);
                r.take(20)?;
                round.push(r.id()?)
            }
        }
        while !round.is_empty() {
            let mut next = Vec::new();
            for (kind, payload) in self.records("manifests", &round, b"LN")? {
                next.extend(children(kind, &payload)?)
            }
            round = next
        }
        Ok(())
    }
    fn forgotten(&self, id: &Id) -> bool {
        self.forgotten.contains(id)
    }
    fn chunks(
        &mut self,
        store: &mut Store,
        wanted: &[Id],
        dir: &Path,
        tmp: &Path,
    ) -> Result<(Vec<Id>, u64, u64)> {
        self.find(wanted)?;
        let mut todo: Vec<(Place, Id)> = wanted.iter().map(|id| (self.index[id], *id)).collect();
        todo.sort_unstable_by_key(|(place, _)| (place.pack, place.offset));
        let (mut packs, mut chunks, mut bytes) = (Vec::new(), 0, 0);
        let mut at = 0;
        while at < todo.len() {
            let (start, mut size) = (at, 0u64);
            while at < todo.len() && (size < TURN || at == start) {
                size += 36 + u64::from(todo[at].0.stored);
                at += 1
            }
            let part: Vec<Id> = todo[start..at].iter().map(|(_, id)| *id).collect();
            let got = self.turn(store, &part, dir, tmp);
            // A pack that came whole stays for as long as a later turn reads from it.
            let later: HashSet<u32> = match got.is_ok() {
                true => todo[at..].iter().map(|(place, _)| place.pack).collect(),
                false => HashSet::new(),
            };
            self.release(&later);
            let got = got?;
            packs.extend(got.0);
            chunks += got.1;
            bytes += got.2
        }
        Ok((packs, chunks, bytes))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A login goes over https, and over http to this machine alone.
    #[test]
    fn a_login_goes_only_where_nobody_reads_it() {
        let safe = |address: &str| Client::new(address).unwrap().safe;
        for address in [
            "https://example.org/data.dvn",
            "https://example.org:8443/data.dvn",
            "http://localhost/data.dvn",
            "http://localhost:8080/data.dvn",
            "http://127.0.0.1:8080/data.dvn",
            "http://[::1]:8080/data.dvn",
            "http://[::1]/data.dvn",
        ] {
            assert!(safe(address), "{address}")
        }
        for address in [
            "http://example.org/data.dvn",
            "http://example.org:80/data.dvn",
            "http://localhost.example.org/data.dvn",
            "http://127.0.0.1.example.org/data.dvn",
            "http://10.0.0.1/data.dvn",
            "http://[2001:db8::1]/data.dvn",
        ] {
            assert!(!safe(address), "{address}")
        }
        // Without Git's word for it, an answer 401 has no login to send.
        let client = Client::new("http://example.org/data.dvn").unwrap();
        let error = client.asked(None).unwrap_err();
        assert_eq!((error.name, error.code), ("login-required", 5));
        assert!(error.message.contains("401") && error.message.contains("https"));
    }
}
