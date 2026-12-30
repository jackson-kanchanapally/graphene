//! Minimal, dependency-light HTTP/1.1 MITM proxy (std threads + rustls).
//!
//! * Plain HTTP requests are forwarded and logged.
//! * HTTPS `CONNECT` tunnels are decrypted with a per-host leaf certificate
//!   signed by a local graphene CA (`~/.graphene/ca/graphene-ca.pem`), unless
//!   the host is in `passthrough_hosts` or MITM is disabled.
//! * Only HTTP/1.1 is offered via ALPN, so clients fall back from h2.
//! * `Accept-Encoding` is stripped so bodies are logged as plain text.
//!
//! Limitations (use `passthrough_hosts` for these): WebSockets, gRPC/h2-only
//! clients, certificate-pinned hosts, chunked streaming responses (SSE).

use anyhow::{Context, Result};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName};
use std::collections::HashMap;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::{Exchange, body_text};

trait Stream: Read + Write + Send {}
impl<T: Read + Write + Send> Stream for T {}

/// Network conditions the proxy simulates (see `network` steps).
#[derive(Debug, Clone, Default)]
pub struct Faults {
    /// Refuse every connection, as if the device had no network.
    pub offline: bool,
    /// Added before each request is forwarded.
    pub latency_ms: u64,
    /// Response bandwidth limit in KB/s (0 = unlimited).
    pub kbps: u64,
    /// Requests that graphene answers instead of the server.
    pub fail: Vec<super::Answer>,
}

pub struct ProxyHandle {
    stop: Arc<AtomicBool>,
    pub port: u16,
    pub faults: Arc<Mutex<Faults>>,
    /// Only decrypt, record and slow down connections from iOS simulator processes (used while the proxy is the
    /// Mac's system proxy: the Mac's own apps don't trust graphene's CA and must pass through untouched).
    pub simulators_only: Arc<AtomicBool>,
    /// With `simulators_only`: the one simulator (UDID) whose traffic is this run's. Simulators share the Mac's
    /// proxy, so another simulator's calls come here too: they go to the proxy of the run capturing that
    /// simulator (macproxy's registry), or pass through untouched when no run does.
    pub simulator: Arc<Mutex<Option<String>>>,
}

impl ProxyHandle {
    pub fn stop(&mut self) {
        if !self.stop.swap(true, Ordering::SeqCst) {
            // Wake the accept loop.
            let _ = TcpStream::connect(("127.0.0.1", self.port));
        }
    }
}

impl Drop for ProxyHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Folder holding the local CA (override with GRAPHENE_HOME).
pub fn ca_dir() -> PathBuf {
    crate::util::graphene_home().join("ca")
}

pub struct Ca {
    cert: rcgen::Certificate,
    key: rcgen::KeyPair,
    pub pem_path: PathBuf,
}

fn ymd_now() -> (i32, u8, u8) {
    use chrono::Datelike;
    let d = chrono::Local::now().date_naive();
    (d.year(), d.month() as u8, 1)
}

impl Ca {
    pub fn load_or_create() -> Result<Ca> {
        let dir = ca_dir();
        let pem_path = dir.join("graphene-ca.pem");
        let key_path = dir.join("graphene-ca.key");
        if pem_path.is_file() && key_path.is_file() {
            let key = rcgen::KeyPair::from_pem(&std::fs::read_to_string(&key_path)?)?;
            let params = rcgen::CertificateParams::from_ca_cert_pem(&std::fs::read_to_string(&pem_path)?)?;
            let cert = params.self_signed(&key)?;
            return Ok(Ca { cert, key, pem_path });
        }
        std::fs::create_dir_all(&dir)?;
        let key = rcgen::KeyPair::generate()?;
        let mut params = rcgen::CertificateParams::new(Vec::<String>::new())?;
        params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
        params.distinguished_name.push(rcgen::DnType::CommonName, "graphene local testing CA");
        params.distinguished_name.push(rcgen::DnType::OrganizationName, "graphene");
        params.key_usages =
            vec![rcgen::KeyUsagePurpose::KeyCertSign, rcgen::KeyUsagePurpose::CrlSign, rcgen::KeyUsagePurpose::DigitalSignature];
        let (y, m, d) = ymd_now();
        params.not_before = rcgen::date_time_ymd(y - 1, m, d);
        params.not_after = rcgen::date_time_ymd(y + 9, m, d);
        let cert = params.self_signed(&key)?;
        std::fs::write(&pem_path, cert.pem())?;
        std::fs::write(&key_path, key.serialize_pem())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&key_path, std::fs::Permissions::from_mode(0o600));
        }
        Ok(Ca { cert, key, pem_path })
    }

    fn leaf(&self, host: &str) -> Result<(Vec<CertificateDer<'static>>, PrivateKeyDer<'static>)> {
        let key = rcgen::KeyPair::generate()?;
        let mut p = rcgen::CertificateParams::new(vec![host.to_string()])?;
        p.distinguished_name.push(rcgen::DnType::CommonName, host);
        p.extended_key_usages = vec![rcgen::ExtendedKeyUsagePurpose::ServerAuth];
        // Apple rejects leaf certificates valid for more than 825 days.
        let (y, m, d) = ymd_now();
        p.not_before = rcgen::date_time_ymd(y, m, d);
        p.not_after = rcgen::date_time_ymd(y + 1, m, d);
        let cert = p.signed_by(&key, &self.cert, &self.key)?;
        Ok((vec![cert.der().clone(), self.cert.der().clone()], PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key.serialize_der()))))
    }
}

/// What it guards stays usable after a panic elsewhere: one broken connection must not end the capture.
fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// The simulator of a process (see `process_simulator`).
type Simulator = Option<Option<String>>;

/// How long the simulator of a process is remembered.
const PID_KNOWN: Duration = Duration::from_secs(60);

/// How many hosts' certificates are kept.
const HOSTS_KEPT: usize = 500;

struct Ctx {
    ca: Option<Ca>,
    store: Arc<Mutex<Vec<Exchange>>>,
    passthrough: Vec<String>,
    counter: AtomicU64,
    client_cfg: Arc<rustls::ClientConfig>,
    server_cfgs: Mutex<HashMap<String, Arc<rustls::ServerConfig>>>,
    provider: Arc<rustls::crypto::CryptoProvider>,
    faults: Arc<Mutex<Faults>>,
    simulators_only: Arc<AtomicBool>,
    simulator: Arc<Mutex<Option<String>>>,
    /// Process id → the simulator it runs in (see `process_simulator`).
    sim_pids: Mutex<HashMap<u32, (Instant, Simulator)>>,
    port: u16,
}

/// Who a connection to the proxy comes from, in system proxy mode.
#[derive(Debug, PartialEq)]
enum Client {
    /// One of the Mac's own apps, or a simulator nobody captures: tunnelled untouched.
    Mac,
    /// This run's simulator.
    Ours,
    /// A simulator another run captures, on this proxy port: the connection is handed to it.
    Other(u16),
}

impl Ctx {
    /// Who this connection comes from. (macOS: the client end of a loopback connection is found with `lsof`, its
    /// program and parents with `ps`.)
    fn client(&self, client_port: u16) -> Client {
        let Some(pid) = loopback_client_pid(client_port, self.port) else { return Client::Mac };
        // (Not for long: the number of a process that ended is given to another one.)
        let known = {
            let mut pids = lock(&self.sim_pids);
            pids.retain(|_, (at, _)| at.elapsed() < PID_KNOWN);
            pids.get(&pid).map(|(_, sim)| sim.clone())
        };
        let sim = known.unwrap_or_else(|| {
            let sim = process_simulator(pid);
            lock(&self.sim_pids).insert(pid, (Instant::now(), sim.clone()));
            sim
        });
        let own = lock(&self.simulator).clone();
        classify(sim, own.as_deref(), self.port, super::macproxy::capture_port)
    }
}

fn classify(sim: Option<Option<String>>, own: Option<&str>, port: u16, capture_port: impl Fn(&str) -> Option<u16>) -> Client {
    match sim {
        None => Client::Mac,
        // A simulator process whose simulator is not known is taken as ours.
        Some(None) => Client::Ours,
        Some(Some(u)) if own.is_none_or(|o| o == u) => Client::Ours,
        Some(Some(u)) => match capture_port(&u) {
            Some(p) if p != port => Client::Other(p),
            _ => Client::Mac,
        },
    }
}

/// The simulator a process runs in: `Some(Some(udid))`, `Some(None)` for a simulator process whose simulator
/// cannot be told, `None` for a process of the Mac. An app's binary lives in its simulator's folder
/// (`…/CoreSimulator/Devices/<UDID>/…`); a daemon of the shared runtime (nsurlsessiond) does not, but its parent
/// `launchd_sim` names that folder.
fn process_simulator(pid: u32) -> Option<Option<String>> {
    let mut pid = pid;
    let mut sim = false;
    for _ in 0..6 {
        let out = std::process::Command::new("ps").args(["-o", "ppid=,args=", "-p", &pid.to_string()]).output().ok()?;
        let line = String::from_utf8_lossy(&out.stdout).trim().to_string();
        let (ppid, args) = line.split_once(' ').unwrap_or((&line, ""));
        if let Some(u) = simulator_in(args) {
            return Some(Some(u.to_string()));
        }
        sim |= args.contains("/CoreSimulator/");
        match ppid.trim().parse::<u32>() {
            Ok(p) if p > 1 => pid = p,
            _ => break,
        }
    }
    sim.then_some(None)
}

/// The simulator UDID in a program path or command line (`…/CoreSimulator/Devices/<UDID>/…`).
fn simulator_in(args: &str) -> Option<&str> {
    let rest = args.split_once("/CoreSimulator/Devices/")?.1;
    let udid = rest.split('/').next()?;
    (udid.len() >= 8 && udid.chars().all(|c| c.is_ascii_hexdigit() || c == '-')).then_some(udid)
}

/// The process owning the client end of a loopback connection to the proxy, from `lsof` (netstat's pid
/// column names a delegating process, not the iOS simulator process that owns the socket).
fn loopback_client_pid(client_port: u16, _proxy_port: u16) -> Option<u32> {
    let out = std::process::Command::new("lsof")
        .args(["-nP", &format!("-iTCP@127.0.0.1:{client_port}"), "-sTCP:ESTABLISHED", "-Fp"])
        .output()
        .ok()?;
    parse_lsof_pid(&String::from_utf8_lossy(&out.stdout), std::process::id())
}

/// `-Fp` output lists `p<pid>` for each process with a matching socket: the proxy itself and its client.
fn parse_lsof_pid(out: &str, own: u32) -> Option<u32> {
    out.lines().filter_map(|l| l.strip_prefix('p')?.trim().parse().ok()).find(|&p| p != own)
}

impl Ctx {
    fn server_cfg(&self, host: &str) -> Result<Arc<rustls::ServerConfig>> {
        if let Some(c) = lock(&self.server_cfgs).get(host) {
            return Ok(c.clone());
        }
        let ca = self.ca.as_ref().context("no CA")?;
        let (chain, key) = ca.leaf(host)?;
        let mut cfg = rustls::ServerConfig::builder_with_provider(self.provider.clone())
            .with_safe_default_protocol_versions()?
            .with_no_client_auth()
            .with_single_cert(chain, key)?;
        cfg.alpn_protocols = vec![b"http/1.1".to_vec()];
        let cfg = Arc::new(cfg);
        let mut kept = lock(&self.server_cfgs);
        if kept.len() >= HOSTS_KEPT {
            kept.clear();
        }
        kept.insert(host.to_string(), cfg.clone());
        drop(kept);
        Ok(cfg)
    }
}

pub fn start(port: u16, mitm: bool, passthrough: Vec<String>, store: Arc<Mutex<Vec<Exchange>>>) -> Result<ProxyHandle> {
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let mut roots = rustls::RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let mut client_cfg = rustls::ClientConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()?
        .with_root_certificates(roots)
        .with_no_client_auth();
    client_cfg.alpn_protocols = vec![b"http/1.1".to_vec()];

    let faults = Arc::new(Mutex::new(Faults::default()));
    let simulators_only = Arc::new(AtomicBool::new(false));
    let simulator = Arc::new(Mutex::new(None));
    let ctx = Arc::new(Ctx {
        ca: if mitm { Some(Ca::load_or_create()?) } else { None },
        store,
        passthrough,
        counter: AtomicU64::new(0),
        client_cfg: Arc::new(client_cfg),
        server_cfgs: Mutex::new(HashMap::new()),
        provider,
        faults: faults.clone(),
        simulators_only: simulators_only.clone(),
        simulator: simulator.clone(),
        sim_pids: Mutex::new(HashMap::new()),
        port,
    });
    let listener = TcpListener::bind(("127.0.0.1", port)).with_context(|| format!("proxy port {port} is busy (set network.proxy_port)"))?;
    let stop = Arc::new(AtomicBool::new(false));
    let stop2 = stop.clone();
    std::thread::spawn(move || {
        for conn in listener.incoming() {
            if stop2.load(Ordering::SeqCst) {
                break;
            }
            let Ok(s) = conn else { continue };
            let ctx = ctx.clone();
            std::thread::spawn(move || {
                let _ = handle_client(s, ctx);
            });
        }
    });
    Ok(ProxyHandle { stop, port, faults, simulators_only, simulator })
}

struct Head {
    method: String,
    target: String,
    status: u16,
    start: String,
    headers: Vec<(String, String)>,
}

impl Head {
    fn get(&self, k: &str) -> Option<&str> {
        self.headers.iter().find(|(h, _)| h.eq_ignore_ascii_case(k)).map(|(_, v)| v.as_str())
    }
}

fn read_head<R: BufRead>(r: &mut R) -> io::Result<Option<Head>> {
    let mut start = String::new();
    loop {
        start.clear();
        if r.read_line(&mut start)? == 0 {
            return Ok(None);
        }
        if !start.trim().is_empty() {
            break;
        }
    }
    let mut headers = vec![];
    let mut total = 0;
    loop {
        let mut line = String::new();
        let n = r.read_line(&mut line)?;
        total += n;
        if n == 0 || line.trim_end().is_empty() || total > 128 * 1024 {
            break;
        }
        if let Some((k, v)) = line.trim_end().split_once(':') {
            headers.push((k.trim().to_string(), v.trim().to_string()));
        }
    }
    let start = start.trim_end().to_string();
    let mut parts = start.splitn(3, ' ');
    let a = parts.next().unwrap_or("").to_string();
    let b = parts.next().unwrap_or("").to_string();
    let status = if a.starts_with("HTTP/") { b.parse().unwrap_or(0) } else { 0 };
    Ok(Some(Head { method: a, target: b, status, start, headers }))
}

/// Returns (body, delimited_by_eof).
fn read_body<R: BufRead>(r: &mut R, h: &Head, response: bool, req_method: &str) -> io::Result<(Vec<u8>, bool)> {
    if response && (h.status / 100 == 1 || h.status == 204 || h.status == 304 || req_method == "HEAD") {
        return Ok((vec![], false));
    }
    if h.get("transfer-encoding").is_some_and(|v| v.to_ascii_lowercase().contains("chunked")) {
        let mut body = vec![];
        loop {
            let mut line = String::new();
            if r.read_line(&mut line)? == 0 {
                break;
            }
            let size = usize::from_str_radix(line.trim().split(';').next().unwrap_or("0"), 16).unwrap_or(0);
            if size == 0 {
                // Trailers until blank line.
                loop {
                    let mut t = String::new();
                    if r.read_line(&mut t)? == 0 || t.trim().is_empty() {
                        break;
                    }
                }
                break;
            }
            let start = body.len();
            body.resize(start + size, 0);
            r.read_exact(&mut body[start..])?;
            let mut crlf = [0u8; 2];
            r.read_exact(&mut crlf)?;
        }
        return Ok((body, false));
    }
    if let Some(cl) = h.get("content-length").and_then(|v| v.parse::<usize>().ok()) {
        let mut body = vec![0; cl];
        r.read_exact(&mut body)?;
        return Ok((body, false));
    }
    if response {
        let mut body = vec![];
        let mut buf = [0u8; 16 * 1024];
        loop {
            match r.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => body.extend_from_slice(&buf[..n]),
                Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => break,
                Err(e) => return Err(e),
            }
        }
        return Ok((body, true));
    }
    Ok((vec![], false))
}

fn split_host_port(s: &str, default: u16) -> (String, u16) {
    if let Some(rest) = s.strip_prefix('[') {
        // IPv6 literal: [::1]:443
        return match rest.split_once("]:") {
            Some((h, p)) => (h.to_string(), p.parse().unwrap_or(default)),
            None => (rest.trim_end_matches(']').to_string(), default),
        };
    }
    match s.rsplit_once(':') {
        Some((h, p)) if p.parse::<u16>().is_ok() => (h.to_string(), p.parse().unwrap()),
        _ => (s.to_string(), default),
    }
}

fn handle_client(s: TcpStream, ctx: Arc<Ctx>) -> Result<()> {
    s.set_read_timeout(Some(Duration::from_secs(120)))?;
    // Traffic of the Mac's own apps (system proxy mode) is passed through: not decrypted, recorded or slowed.
    // Another run's simulator goes, untouched, to that run's proxy.
    let ours = !ctx.simulators_only.load(Ordering::SeqCst)
        || match s.peer_addr().map(|a| ctx.client(a.port())).unwrap_or(Client::Mac) {
            Client::Ours => true,
            Client::Mac => false,
            Client::Other(port) => return tunnel(s, "127.0.0.1", port),
        };
    if ours && lock(&ctx.faults).offline {
        // Close without answering: to the app this looks like no network.
        let _ = s.shutdown(Shutdown::Both);
        return Ok(());
    }
    let mut r = BufReader::new(s);
    let Some(head) = read_head(&mut r)? else { return Ok(()) };
    if head.method.eq_ignore_ascii_case("CONNECT") {
        let (host, port) = split_host_port(&head.target, 443);
        r.get_mut().write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")?;
        let tcp = r.into_inner();
        let pass = !ours || ctx.ca.is_none() || ctx.passthrough.iter().any(|p| host.ends_with(p.as_str()));
        if pass {
            return tunnel(tcp, &host, port);
        }
        let conn = rustls::ServerConnection::new(ctx.server_cfg(&host)?)?;
        let tls: Box<dyn Stream> = Box::new(rustls::StreamOwned::new(conn, tcp));
        serve(BufReader::new(tls), None, Some((host, port)), &ctx)
    } else {
        let client: Box<dyn Stream> = Box::new(r.get_ref().try_clone()?);
        // Keep bytes already buffered by `r` by continuing to read through it.
        serve_plain(r, client, head, &ctx, ours)
    }
}

/// Plain HTTP: the BufReader owns the read side; `w` is a clone for writing.
fn serve_plain(mut r: BufReader<TcpStream>, mut w: Box<dyn Stream>, first: Head, ctx: &Ctx, ours: bool) -> Result<()> {
    let mut pending = Some(first);
    let mut upstream: Option<(String, BufReader<Box<dyn Stream>>)> = None;
    loop {
        let head = match pending.take() {
            Some(h) => h,
            None => match read_head(&mut r)? {
                Some(h) => h,
                None => return Ok(()),
            },
        };
        let (body, _) = read_body(&mut r, &head, false, &head.method)?;
        let url = head.target.clone();
        let rest = url.strip_prefix("http://").unwrap_or(&url);
        let (authority, path) = rest.find('/').map(|i| (&rest[..i], &rest[i..])).unwrap_or((rest, "/"));
        let (host, port) = split_host_port(authority, 80);
        let keep = exchange(&mut w, &head, body, &url, path, &host, port, false, &mut upstream, ctx, ours)?;
        if !keep {
            return Ok(());
        }
    }
}

fn serve(mut client: BufReader<Box<dyn Stream>>, first: Option<Head>, tls_target: Option<(String, u16)>, ctx: &Ctx) -> Result<()> {
    let mut pending = first;
    let mut upstream: Option<(String, BufReader<Box<dyn Stream>>)> = None;
    let (host, port) = tls_target.context("missing target")?;
    loop {
        let head = match pending.take() {
            Some(h) => h,
            None => match read_head(&mut client) {
                Ok(Some(h)) => h,
                _ => return Ok(()),
            },
        };
        let (body, _) = read_body(&mut client, &head, false, &head.method)?;
        let path = head.target.clone();
        let authority = if port == 443 { host.clone() } else { format!("{host}:{port}") };
        let url = format!("https://{authority}{path}");
        let w = client.get_mut();
        let keep = exchange(w, &head, body, &url, &path, &host, port, true, &mut upstream, ctx, true)?;
        if !keep {
            return Ok(());
        }
    }
}

/// Connect preferring IPv4, with a per-address timeout, so a dead IPv6 route
/// doesn't stall every request for the OS connect timeout.
fn tcp_connect(host: &str, port: u16) -> io::Result<TcpStream> {
    use std::net::ToSocketAddrs;
    let mut addrs: Vec<std::net::SocketAddr> = (host, port).to_socket_addrs()?.collect();
    addrs.sort_by_key(|a| !a.is_ipv4());
    let mut last = io::Error::new(io::ErrorKind::NotFound, format!("no addresses for {host}"));
    for a in addrs {
        match TcpStream::connect_timeout(&a, Duration::from_secs(5)) {
            Ok(s) => return Ok(s),
            Err(e) => last = e,
        }
    }
    Err(last)
}

fn connect(host: &str, port: u16, tls: bool, ctx: &Ctx) -> Result<Box<dyn Stream>> {
    let tcp = tcp_connect(host, port).with_context(|| format!("connect {host}:{port}"))?;
    tcp.set_read_timeout(Some(Duration::from_secs(90)))?;
    tcp.set_nodelay(true)?;
    if !tls {
        return Ok(Box::new(tcp));
    }
    let name = ServerName::try_from(host.to_string())?;
    let conn = rustls::ClientConnection::new(ctx.client_cfg.clone(), name)?;
    Ok(Box::new(rustls::StreamOwned::new(conn, tcp)))
}

const HOP: &[&str] =
    &["proxy-connection", "proxy-authorization", "accept-encoding", "expect", "content-length", "transfer-encoding", "keep-alive", "te"];

/// Forward one request; returns whether the client connection stays open.
#[allow(clippy::too_many_arguments)]
fn exchange(
    client: &mut Box<dyn Stream>,
    head: &Head,
    body: Vec<u8>,
    url: &str,
    path: &str,
    host: &str,
    port: u16,
    tls: bool,
    upstream: &mut Option<(String, BufReader<Box<dyn Stream>>)>,
    ctx: &Ctx,
    record: bool,
) -> Result<bool> {
    let started = crate::util::now_ms();
    let t0 = Instant::now();
    let mut req = format!("{} {} HTTP/1.1\r\n", head.method, path);
    let mut has_host = false;
    for (k, v) in &head.headers {
        if HOP.contains(&k.to_ascii_lowercase().as_str()) {
            continue;
        }
        has_host |= k.eq_ignore_ascii_case("host");
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    if !has_host {
        req.push_str(&format!("Host: {host}\r\n"));
    }
    if !body.is_empty() || matches!(head.method.as_str(), "POST" | "PUT" | "PATCH") {
        req.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    req.push_str("\r\n");

    let key = format!("{host}:{port}:{tls}");
    let mut ex = Exchange {
        id: ctx.counter.fetch_add(1, Ordering::SeqCst) + 1,
        started_ms: started,
        method: head.method.clone(),
        url: url.to_string(),
        req_headers: head.headers.iter().filter(|(k, _)| !k.to_ascii_lowercase().starts_with("proxy-")).cloned().collect(),
        req_body: body_text(&body),
        source: "proxy".into(),
        ..Default::default()
    };

    let faults = if record { lock(&ctx.faults).clone() } else { Faults::default() };
    if faults.latency_ms > 0 {
        std::thread::sleep(Duration::from_millis(faults.latency_ms));
    }
    if let Some(answer) = super::Answer::to(&faults.fail, url) {
        let (status, body, kind) = (answer.status, answer.body(), answer.content_type());
        ex.status = status;
        ex.injected = true;
        ex.resp_body = body.clone();
        ex.duration_ms = t0.elapsed().as_millis() as u64;
        lock(&ctx.store).push(ex);
        client.write_all(
            format!("HTTP/1.1 {status} Simulated\r\nContent-Type: {kind}\r\nContent-Length: {}\r\n\r\n{body}", body.len()).as_bytes(),
        )?;
        client.flush()?;
        return Ok(true);
    }

    let mut result: Result<(Head, Vec<u8>, bool)> = Err(anyhow::anyhow!("not sent"));
    for attempt in 0..2 {
        if upstream.as_ref().is_none_or(|(k, _)| k != &key) || attempt > 0 {
            match connect(host, port, tls, ctx) {
                Ok(s) => *upstream = Some((key.clone(), BufReader::new(s))),
                Err(e) => {
                    result = Err(e);
                    break;
                }
            }
        }
        let up = &mut upstream.as_mut().unwrap().1;
        let sent = up.get_mut().write_all(req.as_bytes()).and_then(|_| up.get_mut().write_all(&body)).and_then(|_| up.get_mut().flush());
        if sent.is_err() {
            continue; // stale keep-alive connection: reconnect once
        }
        match read_head(up) {
            Ok(Some(mut rh)) => {
                while rh.status / 100 == 1 && rh.status != 101 {
                    match read_head(up)? {
                        Some(n) => rh = n,
                        None => break,
                    }
                }
                let (rb, eof) = read_body(up, &rh, true, &head.method)?;
                result = Ok((rh, rb, eof));
                break;
            }
            Ok(None) if attempt == 0 => continue,
            Ok(None) => result = Err(anyhow::anyhow!("upstream closed connection")),
            Err(e) => {
                result = Err(e.into());
                break;
            }
        }
    }
    ex.duration_ms = t0.elapsed().as_millis() as u64;

    match result {
        Ok((rh, rb, eof)) => {
            ex.status = rh.status;
            ex.resp_headers = rh.headers.clone();
            ex.resp_body = body_text(&rb);
            let mut out = format!("{}\r\n", rh.start);
            let no_body = rh.status / 100 == 1 || rh.status == 204 || rh.status == 304 || head.method == "HEAD";
            for (k, v) in &rh.headers {
                let lk = k.to_ascii_lowercase();
                if lk == "transfer-encoding" || (lk == "content-length" && !no_body) || (lk == "connection" && eof) {
                    continue;
                }
                out.push_str(&format!("{k}: {v}\r\n"));
            }
            if !no_body {
                out.push_str(&format!("Content-Length: {}\r\n", rb.len()));
            }
            if eof {
                out.push_str("Connection: close\r\n");
            }
            out.push_str("\r\n");
            if record {
                lock(&ctx.store).push(ex);
            }
            client.write_all(out.as_bytes())?;
            if faults.kbps > 0 {
                // A slow link: 1/10 of the bandwidth every 100 ms.
                let chunk = (faults.kbps as usize * 1024 / 10).max(1);
                for part in rb.chunks(chunk) {
                    client.write_all(part)?;
                    client.flush()?;
                    std::thread::sleep(Duration::from_millis(100));
                }
            } else {
                client.write_all(&rb)?;
            }
            client.flush()?;
            let close = eof
                || rh.get("connection").is_some_and(|v| v.eq_ignore_ascii_case("close"))
                || head.get("connection").is_some_and(|v| v.eq_ignore_ascii_case("close"))
                || rh.status == 101;
            if eof {
                *upstream = None;
            }
            Ok(!close)
        }
        Err(e) => {
            ex.status = 0;
            ex.error = Some(e.to_string());
            if record {
                lock(&ctx.store).push(ex);
            }
            let msg = format!("graphene proxy: upstream error: {e}");
            let _ = client.write_all(
                format!(
                    "HTTP/1.1 502 Bad Gateway\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{msg}",
                    msg.len()
                )
                .as_bytes(),
            );
            let _ = client.flush();
            Ok(false)
        }
    }
}

fn tunnel(client: TcpStream, host: &str, port: u16) -> Result<()> {
    let up = tcp_connect(host, port)?;
    let (mut c2, mut u2) = (client.try_clone()?, up.try_clone()?);
    let (mut c1, mut u1) = (client, up);
    let t = std::thread::spawn(move || {
        let _ = io::copy(&mut c2, &mut u2);
        let _ = u2.shutdown(Shutdown::Write);
    });
    let _ = io::copy(&mut u1, &mut c1);
    let _ = c1.shutdown(Shutdown::Write);
    let _ = t.join();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_client_of_a_loopback_connection() {
        assert_eq!(parse_lsof_pid("p900\nf12\np36476\nf30\n", 900), Some(36476));
        assert_eq!(parse_lsof_pid("p900\n", 900), None);
    }

    #[test]
    fn hands_another_runs_simulator_to_its_proxy() {
        let registered = |u: &str| match u {
            "BBBB-2222" => Some(8081),
            "AAAA-1111" => Some(8080),
            _ => None,
        };
        let sim = |u: &str| Some(Some(u.to_string()));
        assert_eq!(classify(sim("AAAA-1111"), Some("AAAA-1111"), 8080, registered), Client::Ours);
        assert_eq!(classify(sim("BBBB-2222"), Some("AAAA-1111"), 8080, registered), Client::Other(8081));
        assert_eq!(classify(sim("CCCC-3333"), Some("AAAA-1111"), 8080, registered), Client::Mac, "nobody captures it");
        assert_eq!(classify(None, Some("AAAA-1111"), 8080, registered), Client::Mac);
        assert_eq!(classify(Some(None), Some("AAAA-1111"), 8080, registered), Client::Ours);
        assert_eq!(classify(sim("BBBB-2222"), None, 8080, registered), Client::Ours, "no simulator set: every one is ours");
    }

    #[test]
    fn reads_the_simulator_from_a_path_or_launchd_sim() {
        let app = "/Users/me/Library/Developer/CoreSimulator/Devices/0A1B2C3D-4E5F-6071-8293-A4B5C6D7E8F9/data/Containers/Bundle/Application/X/Demo.app/Demo";
        assert_eq!(simulator_in(app), Some("0A1B2C3D-4E5F-6071-8293-A4B5C6D7E8F9"));
        let launchd = "launchd_sim /Users/me/Library/Developer/CoreSimulator/Devices/AAAA1111-2222/data/var/run/launchd_bootstrap.plist";
        assert_eq!(simulator_in(launchd), Some("AAAA1111-2222"));
        assert_eq!(simulator_in("/Library/Developer/CoreSimulator/Volumes/iOS_23F77/usr/libexec/nsurlsessiond"), None);
    }

    #[test]
    fn host_port() {
        assert_eq!(split_host_port("api.x.com:8443", 443), ("api.x.com".into(), 8443));
        assert_eq!(split_host_port("api.x.com", 443), ("api.x.com".into(), 443));
    }

    #[test]
    fn chunked_body() {
        let raw = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n6\r\n world\r\n0\r\n\r\n";
        let mut r = BufReader::new(&raw[..]);
        let h = read_head(&mut r).unwrap().unwrap();
        assert_eq!(h.status, 200);
        let (b, eof) = read_body(&mut r, &h, true, "GET").unwrap();
        assert_eq!(b, b"hello world");
        assert!(!eof);
    }

    /// End-to-end: plain HTTP through the proxy to a tiny local server.
    #[test]
    fn proxies_plain_http() {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let sport = server.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let (mut s, _) = server.accept().unwrap();
            let mut r = BufReader::new(s.try_clone().unwrap());
            let h = read_head(&mut r).unwrap().unwrap();
            let _ = read_body(&mut r, &h, false, &h.method).unwrap();
            s.write_all(b"HTTP/1.1 503 Service Unavailable\r\nContent-Type: application/json\r\nContent-Length: 15\r\nConnection: close\r\n\r\n{\"err\":\"down\"}\n").unwrap();
        });
        let store = Arc::new(Mutex::new(vec![]));
        let pport = {
            let l = TcpListener::bind("127.0.0.1:0").unwrap();
            l.local_addr().unwrap().port()
        };
        let mut h = start(pport, false, vec![], store.clone()).unwrap();
        let mut c = TcpStream::connect(("127.0.0.1", pport)).unwrap();
        write!(c, "POST http://127.0.0.1:{sport}/login HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}")
            .unwrap();
        let mut resp = String::new();
        c.read_to_string(&mut resp).unwrap();
        assert!(resp.starts_with("HTTP/1.1 503"), "{resp}");
        assert!(resp.contains("{\"err\":\"down\"}"));
        let st = store.lock().unwrap();
        assert_eq!(st.len(), 1);
        assert_eq!(st[0].status, 503);
        assert_eq!(st[0].req_body, "{}");
        assert!(st[0].url.ends_with("/login"));
        drop(st);

        // Simulated server error: answered by the proxy, marked as injected.
        h.faults.lock().unwrap().fail.push(super::super::Answer { url_contains: "/balance".into(), status: 503, body: None });
        let mut c = TcpStream::connect(("127.0.0.1", pport)).unwrap();
        write!(c, "GET http://127.0.0.1:{sport}/balance HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n").unwrap();
        let mut buf = [0u8; 256];
        let n = c.read(&mut buf).unwrap();
        assert!(String::from_utf8_lossy(&buf[..n]).starts_with("HTTP/1.1 503"));
        assert!(store.lock().unwrap().last().unwrap().injected);

        // An answer of the test's own, given later for the same address.
        let answer = super::super::Answer { url_contains: "/balance".into(), status: 200, body: Some("{\"balance\":7}".into()) };
        h.faults.lock().unwrap().fail.push(answer);
        let mut c = TcpStream::connect(("127.0.0.1", pport)).unwrap();
        write!(c, "GET http://127.0.0.1:{sport}/balance HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n").unwrap();
        let n = c.read(&mut buf).unwrap();
        let said = String::from_utf8_lossy(&buf[..n]).to_string();
        assert!(said.starts_with("HTTP/1.1 200") && said.ends_with("{\"balance\":7}"), "{said}");

        // Offline: the connection closes without an answer.
        h.faults.lock().unwrap().offline = true;
        let mut c = TcpStream::connect(("127.0.0.1", pport)).unwrap();
        let _ = write!(c, "GET http://127.0.0.1:{sport}/x HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n");
        let mut resp = String::new();
        let _ = c.read_to_string(&mut resp);
        assert!(resp.is_empty());
        h.stop();
    }
}
