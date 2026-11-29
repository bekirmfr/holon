//! Outbound HTTP: the `Performer` that sends a run's `http_request`s (§4.2 of
//! docs/PLATFORM_LAYOUT.md). Every rule is enforced here, at perform time, whatever the flow
//! says:
//!
//! - only hosts the deployment was granted (its `HttpRequest(host)` capabilities), checked again
//!   on every redirect; a redirect to another host carries none of the flow's headers (any may
//!   hold a credential or a secret), and isn't followed when it would resend the body (a 307 or
//!   308 of a request that has one), which may hold a secret too;
//! - no private, loopback, link-local or metadata addresses, checked on the addresses DNS
//!   actually returned and the connection actually uses (so DNS rebinding can't get around it);
//!   a cloud's metadata service never, private addresses granted or not ([`is_metadata`]);
//! - HTTPS only, with certificate checks;
//! - the request's limits: timeouts, request, response and header sizes, redirects.
//!
//! A request that breaks a rule or a limit, or fails, gets no answer: the host gives
//! `{status: 0, error, message}` ([`failure`]), and core reads that form as the request's
//! failure (`holon_core::call_failure`): `fetch failed (error)`, as JavaScript's `fetch` rejects,
//! which a `try` catches and which ends the handler outside one (S2 3a). Each `error` is a word
//! of its own, written where it is made (`failure("dns", …)`); the transport's `message` stays in
//! the run's record of the call, not in the failure.
//!
//! A body is text, or a file (`http_upload`): its bytes are read from the folder as they are sent,
//! never held whole, and must still hash to what the run's handle says.
//!
//! An answer can be forwarded as it is read (`http_stream`, a streamed reply): a 2xx answer's
//! content type, then each piece of its body, go to a [`Forward`] (the route's caller), while the
//! whole body is kept for the run, within the same limits.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::net::{IpAddr, SocketAddr, ToSocketAddrs};

use holon_core::Value;
use holon_host::{Limits, Performer};

/// The `Performer` for one deployment's runs.
#[derive(Debug)]
pub(crate) struct Outbound {
    /// The `host[:port]`s it may call (lowercase).
    pub(crate) allowed: BTreeSet<String>,
    /// Hosts the host revoked since the deploy: a call to one fails as `revoked`, not
    /// `blocked_host`, so the log says why.
    pub(crate) revoked: BTreeSet<String>,
    /// Hosts it may call over plain HTTP: an exception the host grants (§4.2.1), never a default.
    pub(crate) plain_http: BTreeSet<String>,
    /// Whether private addresses are allowed: an exception too.
    pub(crate) allow_private: bool,
}

/// A file sent as a request's body: opened afresh for each send (a redirect may resend it).
pub(crate) trait FileBody: Sync {
    /// Its size, as the run's handle says.
    fn size(&self) -> u64;
    /// Its BLAKE3 hash (hex), as the run's handle says.
    fn hash(&self) -> &str;
    /// Its bytes, from the start; or the failure response to answer instead.
    fn open(&self) -> Result<Box<dyn Read + Send + '_>, Value>;
}

/// What a request sends.
/// Where a streamed call's answer goes as it is read: the route's caller (dataplane.rs).
pub(crate) trait Forward: Send + Sync {
    /// The answer is 2xx: its content type, before its first piece.
    fn head(&self, content_type: &str);
    /// A piece of its body, as read.
    fn chunk(&self, bytes: &[u8]);
}

/// A run's forwarder: the route's caller, for the one streamed call it forwards.
#[derive(Clone)]
pub(crate) struct Forwarder {
    to: std::sync::Arc<dyn Forward>,
    used: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl std::fmt::Debug for Forwarder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Forwarder")
    }
}

impl Forwarder {
    pub(crate) fn new(to: std::sync::Arc<dyn Forward>) -> Forwarder {
        Forwarder { to, used: Default::default() }
    }

    /// The forwarder for a call, the first time one asks: a reply forwards one call.
    pub(crate) fn take(&self) -> Option<&dyn Forward> {
        (!self.used.swap(true, std::sync::atomic::Ordering::SeqCst)).then_some(&*self.to)
    }
}

pub(crate) enum Body<'a> {
    Text(String),
    File(&'a dyn FileBody),
}

/// Reads through, hashing what it reads.
struct Hashing<R> {
    inner: R,
    seen: std::sync::Arc<crate::sync::Mutex<Seen>>,
}

/// What a file body's reader has given so far: its hash, how many bytes, and whether it has
/// ended (at the file's size, or before it if the file shrank).
#[derive(Default)]
struct Seen {
    hasher: blake3::Hasher,
    bytes: u64,
    ended: bool,
}

impl<R: Read> Read for Hashing<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.inner.read(buf)?;
        let mut seen = self.seen.lock().unwrap();
        seen.hasher.update(&buf[..n]);
        seen.bytes += n as u64;
        seen.ended |= n == 0 && !buf.is_empty();
        Ok(n)
    }
}

/// Headers a flow doesn't set: the host writes them from the granted URL and the body it sends.
/// `Host` names the site behind the address: one set by the flow would reach another virtual host
/// on the granted server, never granted itself. The rest frame the message or the connection (a
/// length that isn't the body's would carry a second request on it).
const HOST_HEADERS: &[&str] = &["host", "content-length", "transfer-encoding", "connection", "keep-alive", "te", "trailer", "upgrade", "expect"];

/// The first header in `headers` a flow may not set, if any.
pub(crate) fn refused_header(headers: &BTreeMap<String, Value>) -> Option<&str> {
    headers.keys().map(String::as_str).find(|name| {
        let lower = name.to_ascii_lowercase();
        HOST_HEADERS.contains(&lower.as_str()) || lower.starts_with("proxy-")
    })
}

pub(crate) fn failure(error: &str, message: impl Into<String>) -> Value {
    Value::Record(BTreeMap::from([
        ("status".to_string(), Value::Number(0.0)),
        ("error".to_string(), Value::Text(error.to_string())),
        ("message".to_string(), Value::Text(message.into())),
    ]))
}

/// A URL split into what the rules look at.
struct Target {
    plain: bool,
    authority: String,
    rest: String,
}

/// `scheme://authority/rest`, for `http` and `https` only. The authority is lowercased; anything
/// with credentials (`user@`) is refused.
fn parse_url(url: &str) -> Option<Target> {
    let (plain, after) = if let Some(a) = url.strip_prefix("https://") {
        (false, a)
    } else if let Some(a) = url.strip_prefix("http://") {
        (true, a)
    } else {
        return None;
    };
    let end = after.find(['/', '?', '#']).unwrap_or(after.len());
    let authority = after[..end].to_ascii_lowercase();
    if authority.is_empty() || authority.contains('@') {
        return None;
    }
    let rest = if end < after.len() { after[end..].to_string() } else { "/".to_string() };
    Some(Target { plain, authority, rest })
}

/// The host a request's URL names (`api.example.com`, `127.0.0.1:8080`), lowercased, as a grant
/// names it; none for a URL the host wouldn't call.
pub(crate) fn authority_of(url: &str) -> Option<String> {
    parse_url(url).map(|t| t.authority)
}

impl Outbound {
    /// Whether `target` may be called: a granted host, over HTTPS unless granted plain HTTP.
    fn check(&self, target: &Target) -> Result<(), Value> {
        if self.revoked.contains(&target.authority) {
            return Err(failure("revoked", format!("the host revoked {} for this deployment", target.authority)));
        }
        if !self.allowed.contains(&target.authority) {
            return Err(failure("blocked_host", format!("{} wasn't granted to this deployment", target.authority)));
        }
        if target.plain && !self.plain_http.contains(&target.authority) {
            return Err(failure("blocked_scheme", format!("plain HTTP to {} wasn't granted", target.authority)));
        }
        Ok(())
    }

    fn url(&self, target: &Target) -> String {
        wire_url(target, &self.plain_http)
    }
}

/// `target`'s address as it goes on the wire: plain HTTP to a host granted it (`PlainHttp`),
/// HTTPS to any other, whatever scheme the request names (core writes `https://`).
fn wire_url(target: &Target, plain_http: &BTreeSet<String>) -> String {
    let scheme = if plain_http.contains(&target.authority) { "http" } else { "https" };
    format!("{scheme}://{}{}", target.authority, target.rest)
}

/// `url` as a deployment granted plain HTTP to `plain_http` sends it: what is said of a request
/// says what went, or would go, on the wire. One the host wouldn't call stays as it is.
pub(crate) fn on_the_wire(url: &str, plain_http: &BTreeSet<String>) -> String {
    parse_url(url).map_or_else(|| url.to_string(), |target| wire_url(&target, plain_http))
}

impl Performer for Outbound {
    fn perform(&self, request: &Value, limits: &Limits) -> Value {
        self.perform_forwarding(request, limits, None)
    }
}

impl Outbound {
    /// Perform `request`, its answer forwarded as it is read when `forward` is given.
    pub(crate) fn perform_forwarding(&self, request: &Value, limits: &Limits, forward: Option<&dyn Forward>) -> Value {
        let Value::Record(r) = request else { return failure("bad_request", "not a request record") };
        let (Some(Value::Text(method)), Some(Value::Text(url)), Some(Value::Record(headers)), Some(Value::Text(body))) =
            (r.get("method"), r.get("url"), r.get("headers"), r.get("body"))
        else {
            return failure("bad_request", "a request needs method, url, headers and body");
        };
        self.send(method, url, headers, Body::Text(body.clone()), limits, forward)
    }

    /// Send `body` to `url`, within the rules and `limits`: the response record, or a failure. A
    /// 2xx answer is forwarded as it is read when `forward` is given.
    pub(crate) fn send(&self, method: &str, url: &str, headers: &BTreeMap<String, Value>, body: Body, limits: &Limits, forward: Option<&dyn Forward>) -> Value {
        let size = match &body {
            Body::Text(t) => t.len() as u64,
            Body::File(f) => f.size(),
        };
        if size > limits.max_request_bytes as u64 {
            return failure("too_large", format!("the request body is over {} bytes", limits.max_request_bytes));
        }
        let Some(mut target) = parse_url(url) else { return failure("bad_url", url.to_string()) };
        if let Some(name) = refused_header(headers) {
            return failure("bad_header", format!("{name} is the host's to set, from the granted URL and the body it sends"));
        }

        let allow_private = self.allow_private;
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(limits.connect_timeout)
            .timeout(limits.request_timeout)
            .redirects(0) // followed below, each one checked
            .resolver(move |netloc: &str| -> std::io::Result<Vec<SocketAddr>> {
                let addrs: Vec<SocketAddr> = match stand_in::at(netloc) {
                    Some(at) => vec![at],
                    None => netloc.to_socket_addrs()?.collect(),
                };
                // A cloud's metadata service is never reached, private addresses granted or not.
                let public: Vec<SocketAddr> = addrs.iter().copied().filter(|a| !is_metadata(a.ip()) && (allow_private || !is_private(a.ip()))).collect();
                if public.is_empty() && !addrs.is_empty() {
                    let what = if addrs.iter().any(|a| is_metadata(a.ip())) { "a private address: a cloud's metadata service, never reached" } else { "a private address" };
                    return Err(std::io::Error::new(std::io::ErrorKind::PermissionDenied, what));
                }
                Ok(public)
            })
            .build();

        let mut method = method.to_string();
        let mut body = Some(body);
        let mut redirects = 0;
        let first = target.authority.clone();
        loop {
            if let Err(refused) = self.check(&target) {
                return refused;
            }
            let mut call = agent.request(&method, &self.url(&target));
            // Redirected to another host, none of the flow's headers go along: any of them may
            // hold the first host's credentials or another secret (`authorization`, an API key,
            // what a flow puts in `user-agent`), and a secret's hosts were checked on the URL the
            // flow named. No body goes there either (below), so none says what one is.
            let elsewhere = target.authority != first;
            for (name, value) in headers {
                if let Value::Text(v) = value
                    && !elsewhere
                {
                    call = call.set(name, v);
                }
            }
            let mut sent_seen = None;
            let sent = match &body {
                Some(Body::File(f)) => {
                    let reader = match f.open() {
                        Ok(r) => r,
                        Err(refused) => return refused,
                    };
                    let seen = std::sync::Arc::new(crate::sync::Mutex::new(Seen::default()));
                    sent_seen = Some(std::sync::Arc::clone(&seen));
                    call.set("Content-Length", &f.size().to_string()).send(Hashing { inner: reader.take(f.size()), seen })
                }
                Some(Body::Text(t)) if !t.is_empty() || method == "POST" || method == "PUT" || method == "PATCH" => call.send_bytes(t.as_bytes()),
                _ if method == "POST" || method == "PUT" || method == "PATCH" => call.send_bytes(&[]),
                _ => call.call(),
            };
            // A file that changed while it was sent: the call fails, whatever came back. A send
            // the connection ended before the file was read through (nothing listening, a reset)
            // is that failure, not a change: an empty hash differs from every file's.
            if let (Some(seen), Some(Body::File(f))) = (sent_seen, &body) {
                let seen = seen.lock().unwrap();
                let shrank = seen.ended && seen.bytes < f.size();
                let cut_off = matches!(sent, Err(ureq::Error::Transport(_))) && seen.bytes < f.size() && !shrank;
                if !cut_off && (shrank || seen.hasher.finalize().to_hex().as_str() != f.hash()) {
                    return failure("changed", "the file changed while it was sent: it no longer hashes to the run's handle");
                }
            }
            let response = match sent {
                Ok(response) | Err(ureq::Error::Status(_, response)) => response,
                Err(ureq::Error::Transport(t)) => return transport_failure(&t),
            };
            let status = response.status();
            if (300..400).contains(&status)
                && status != 304
                && let Some(location) = response.header("location")
            {
                if redirects >= limits.max_redirects {
                    return failure("too_many_redirects", format!("more than {} redirects", limits.max_redirects));
                }
                redirects += 1;
                target = match next_target(&target, location) {
                    Some(t) => t,
                    None => return failure("bad_url", format!("redirect to {location}")),
                };
                // 303, and 301/302 after a POST, become a GET without a body, as browsers do.
                if status == 303 || ((status == 301 || status == 302) && method == "POST") {
                    method = "GET".into();
                    body = None;
                }
                // The body is what the flow sent the host it named, and may hold a secret (a
                // token exchange's `client_secret`): it goes to no other host, as the credentials
                // in its headers don't. The flow can call that host itself, if it is granted.
                let has_body = match &body {
                    Some(Body::Text(t)) => !t.is_empty(),
                    Some(Body::File(_)) => true,
                    None => false,
                };
                if has_body && target.authority != first {
                    return failure("blocked_redirect", format!("a {status} to {} would resend the body to another host", target.authority));
                }
                continue;
            }
            return read_response(response, limits, forward);
        }
    }
}

/// Where a redirect's `Location` points: absolute, or a path on the same host.
fn next_target(from: &Target, location: &str) -> Option<Target> {
    if location.starts_with('/') && !location.starts_with("//") {
        Some(Target { plain: from.plain, authority: from.authority.clone(), rest: location.to_string() })
    } else {
        parse_url(location)
    }
}

/// The response record, within the header and body limits; a 2xx one forwarded as it is read.
fn read_response(response: ureq::Response, limits: &Limits, forward: Option<&dyn Forward>) -> Value {
    let status = response.status();
    let mut headers: BTreeMap<String, Value> = BTreeMap::new();
    let mut header_bytes = 0;
    for name in response.headers_names() {
        let values: Vec<&str> = response.all(&name);
        header_bytes += name.len() + values.iter().map(|v| v.len()).sum::<usize>();
        headers.insert(name.to_ascii_lowercase(), Value::Text(values.join(", ")));
    }
    if header_bytes > limits.max_header_bytes {
        return failure("too_large", format!("the response headers are over {} bytes", limits.max_header_bytes));
    }
    let forward = forward.filter(|_| (200..300).contains(&status));
    if let Some(f) = forward {
        f.head(response.header("content-type").unwrap_or("application/octet-stream"));
    }
    let mut bytes = Vec::new();
    let mut reader = response.into_reader().take(limits.max_response_bytes as u64 + 1);
    let mut piece = [0u8; 8192];
    loop {
        match reader.read(&mut piece) {
            Ok(0) => break,
            Ok(n) => {
                bytes.extend_from_slice(&piece[..n]);
                if let Some(f) = forward.filter(|_| bytes.len() <= limits.max_response_bytes) {
                    f.chunk(&piece[..n]);
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) if e.kind() == std::io::ErrorKind::TimedOut => return failure("timeout", e.to_string()),
            Err(e) => return failure("transport", e.to_string()),
        }
    }
    if bytes.len() > limits.max_response_bytes {
        return failure("too_large", format!("the response body is over {} bytes", limits.max_response_bytes));
    }
    Value::Record(BTreeMap::from([
        ("status".to_string(), Value::Number(status as f64)),
        ("headers".to_string(), Value::Record(headers)),
        ("body".to_string(), Value::Text(String::from_utf8_lossy(&bytes).into_owned())),
    ]))
}

fn transport_failure(t: &ureq::Transport) -> Value {
    let text = t.to_string();
    let source_says = |needle: &str| {
        let mut source: Option<&dyn std::error::Error> = std::error::Error::source(t);
        while let Some(s) = source {
            if s.to_string().contains(needle) {
                return true;
            }
            source = s.source();
        }
        text.contains(needle)
    };
    // A timeout is an I/O error of kind TimedOut (or WouldBlock, for a socket read timeout on
    // some platforms) somewhere in the chain; its text varies by OS.
    let timed_out = {
        let mut source: Option<&dyn std::error::Error> = std::error::Error::source(t);
        let mut found = false;
        while let Some(s) = source {
            if let Some(io) = s.downcast_ref::<std::io::Error>() {
                found |= matches!(io.kind(), std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock);
            }
            source = s.source();
        }
        found
    };
    let error = if source_says("a private address") {
        "blocked_address"
    } else if timed_out || source_says("timed out") {
        "timeout"
    } else {
        match t.kind() {
            ureq::ErrorKind::Dns => "dns",
            ureq::ErrorKind::ConnectionFailed => "connect",
            ureq::ErrorKind::TooManyRedirects => "too_many_redirects",
            ureq::ErrorKind::InvalidUrl | ureq::ErrorKind::UnknownScheme => "bad_url",
            _ => "transport",
        }
    };
    failure(error, transport_said(t))
}

/// What a transport failure says, the one way a failed call to anywhere is told: without the URL
/// ureq puts first (its path and query may hold what is computed from a secret, a key in the
/// query), and without the header ureq refused, whose line its message holds whole (`invalid
/// header 'X-Vault-Token: …'`): a header's value is a secret as often as not, and the message
/// goes to a run's record, the timeline, the live status and the console.
pub(crate) fn transport_said(t: &ureq::Transport) -> String {
    if t.kind() == ureq::ErrorKind::BadHeader {
        return "a header's value isn't one a request can carry: a line break, a control character or a byte past ASCII in it".to_string();
    }
    let mut said = t.kind().to_string();
    if let Some(m) = t.message() {
        said = format!("{said}: {m}");
    }
    let mut source: Option<&dyn std::error::Error> = std::error::Error::source(t);
    while let Some(s) = source {
        said = format!("{said}: {s}");
        source = s.source();
    }
    said
}

/// What a failed call says: the status it was answered, or its transport failure as
/// [`transport_said`] tells it.
pub(crate) fn said(e: &ureq::Error) -> String {
    match e {
        ureq::Error::Status(code, _) => format!("it answered {code}"),
        ureq::Error::Transport(t) => transport_said(t),
    }
}

/// Whether `ip` is a cloud's metadata service, which hands whoever asks the machine's
/// credentials: never reached by a flow, even one granted private addresses. 169.254.0.0/16
/// (AWS, GCP and Azure answer at 169.254.169.254, ECS at 169.254.170.2), Alibaba's
/// 100.100.100.200 and AWS's IPv6 `fd00:ec2::254`, however the address is spelled: inside an IPv6
/// one (mapped, IPv4-compatible, 6to4, NAT64), and behind the forms that hide an IPv4 address
/// this host can't tell (NAT64 for local use, Teredo), which are refused whole.
pub(crate) fn is_metadata(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_link_local() || v4.octets() == [100, 100, 100, 200],
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_metadata(IpAddr::V4(v4));
            }
            let seg = v6.segments();
            let v4_at = |hi: u16, lo: u16| IpAddr::V4(std::net::Ipv4Addr::new((hi >> 8) as u8, hi as u8, (lo >> 8) as u8, lo as u8));
            let carried = (seg[..6] == [0, 0, 0, 0, 0, 0] && !v6.is_loopback() && !v6.is_unspecified() && is_metadata(v4_at(seg[6], seg[7])))
                || (seg[0] == 0x2002 && is_metadata(v4_at(seg[1], seg[2])))
                || (seg[..6] == [0x64, 0xff9b, 0, 0, 0, 0] && is_metadata(v4_at(seg[6], seg[7])));
            let hidden = seg[..3] == [0x64, 0xff9b, 1] || seg[..2] == [0x2001, 0];
            carried || hidden || seg == [0xfd00, 0xec2, 0, 0, 0, 0, 0, 0x254]
        }
    }
}

/// Whether `ip` is somewhere a flow must not reach by default: this machine, its network, or a
/// cloud metadata service (OWASP's SSRF list).
pub(crate) fn is_private(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let [a, b, ..] = v4.octets();
            v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local() // 169.254/16, cloud metadata included
                || v4.is_unspecified()
                || v4.is_broadcast()
                || v4.is_multicast()
                || a == 0
                || (a == 100 && (64..128).contains(&b)) // 100.64/10, carrier-grade NAT
                || (a == 192 && b == 0 && v4.octets()[2] == 0) // 192.0.0/24, protocol assignments
                || (a == 198 && (b == 18 || b == 19)) // benchmarking
                || a >= 240 // reserved
        }
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_private(IpAddr::V4(v4));
            }
            let seg = v6.segments();
            let v4_at = |hi: u16, lo: u16| IpAddr::V4(std::net::Ipv4Addr::new((hi >> 8) as u8, hi as u8, (lo >> 8) as u8, lo as u8));
            // An IPv4 address carried inside one: private as it is. IPv4-compatible (::a.b.c.d,
            // deprecated, but a stack may still route it), and 6to4 (2002:aabb:ccdd::/48).
            if seg[..6] == [0, 0, 0, 0, 0, 0] && !v6.is_loopback() && !v6.is_unspecified() {
                return is_private(v4_at(seg[6], seg[7]));
            }
            if seg[0] == 0x2002 && is_private(v4_at(seg[1], seg[2])) {
                return true;
            }
            let first = seg[0];
            v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || (first & 0xfe00) == 0xfc00 // fc00::/7, unique local
                || (first & 0xffc0) == 0xfe80 // fe80::/10, link-local
                || seg[..6] == [0x64, 0xff9b, 0, 0, 0, 0] // 64:ff9b::/96, NAT64: an IPv4 address behind it
                || seg[..3] == [0x64, 0xff9b, 1] // 64:ff9b:1::/48, NAT64 for local use (RFC 8215)
                || seg[..2] == [0x2001, 0] // 2001::/32, Teredo: an IPv4 client hidden in it, unknowable here
                || seg[..2] == [0x2001, 0xdb8] // 2001:db8::/32, documentation: never a real host
        }
    }
}

/// Hosts a test answers itself: a host name looked up goes to a server of the test's on this
/// machine instead of the network, so a flow calling a host on the internet runs, as written,
/// with no network (the editor's fixture of every sample's runs). Only in the tests, and only for
/// the names a test sets; outside them each lookup is `None`, inlined away.
pub(crate) mod stand_in {
    use std::net::SocketAddr;

    #[cfg(test)]
    static AT: crate::sync::Mutex<std::collections::BTreeMap<String, SocketAddr>> = crate::sync::Mutex::new(std::collections::BTreeMap::new());

    /// From now on, `host` is looked up as `at`, in every test of this process.
    #[cfg(test)]
    pub(crate) fn answer(host: &str, at: SocketAddr) {
        AT.lock().unwrap().insert(host.to_ascii_lowercase(), at);
    }

    /// Where `netloc` (`host:port`) is looked up, when a test answers its host.
    #[cfg(test)]
    pub(crate) fn at(netloc: &str) -> Option<SocketAddr> {
        let host = netloc.rsplit_once(':').map_or(netloc, |(h, _)| h);
        AT.lock().unwrap().get(&host.to_ascii_lowercase()).copied()
    }

    #[cfg(not(test))]
    #[inline(always)]
    pub(crate) fn at(_netloc: &str) -> Option<SocketAddr> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::net::TcpListener;
    use std::time::Duration;

    /// A tiny HTTP server on 127.0.0.1 that answers each connection with `respond(request line)`.
    fn serve(respond: impl Fn(&str) -> String + Send + 'static) -> String {
        serve_head(move |head| respond(head.lines().next().unwrap_or("")))
    }

    /// The same, answering with `respond(the request's head)`.
    fn serve_head(respond: impl Fn(&str) -> String + Send + 'static) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                // Read the whole request (head, then Content-Length bytes) before answering:
                // closing on unread data makes the OS reset the connection.
                let mut got = Vec::new();
                let mut buf = [0u8; 8192];
                let head_end = loop {
                    if let Some(i) = got.windows(4).position(|w| w == b"\r\n\r\n") {
                        break Some(i + 4);
                    }
                    match stream.read(&mut buf) {
                        Ok(0) | Err(_) => break None,
                        Ok(n) => got.extend_from_slice(&buf[..n]),
                    }
                };
                let Some(head_end) = head_end else { continue };
                let head = String::from_utf8_lossy(&got[..head_end]).to_string();
                let length: usize = head
                    .lines()
                    .find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse().unwrap_or(0)))
                    .unwrap_or(0);
                while got.len() < head_end + length {
                    match stream.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => got.extend_from_slice(&buf[..n]),
                    }
                }
                let _ = stream.write_all(respond(&head).as_bytes());
                let _ = stream.flush();
            }
        });
        addr
    }

    fn ok(body: &str) -> String {
        format!("HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nX-Seen: yes\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())
    }

    fn request(method: &str, url: &str, body: &str) -> Value {
        Value::Record(BTreeMap::from([
            ("method".to_string(), Value::Text(method.into())),
            ("url".to_string(), Value::Text(url.into())),
            ("headers".to_string(), Value::Record(BTreeMap::from([("x-flow".to_string(), Value::Text("1".into()))]))),
            ("body".to_string(), Value::Text(body.into())),
        ]))
    }

    fn field<'a>(v: &'a Value, k: &str) -> &'a Value {
        let Value::Record(r) = v else { panic!("{v:?}") };
        &r[k]
    }

    /// Allowed to call `addr` over plain HTTP, private addresses included: what a test server
    /// needs, and what the host would have to grant explicitly.
    fn local(addr: &str) -> Outbound {
        let hosts: BTreeSet<String> = [addr.to_string()].into();
        Outbound { allowed: hosts.clone(), revoked: BTreeSet::new(), plain_http: hosts, allow_private: true }
    }

    #[test]
    fn a_granted_host_answers_with_status_headers_and_body() {
        let addr = serve(|line| ok(&format!("you sent {line}")));
        let out = local(&addr).perform(&request("POST", &format!("https://{addr}/items?a=1"), "{}"), &Limits::request_run());
        assert_eq!(field(&out, "status"), &Value::Number(200.0), "{out:?}");
        assert_eq!(field(&out, "body"), &Value::Text("you sent POST /items?a=1 HTTP/1.1".into()));
        assert_eq!(field(field(&out, "headers"), "x-seen"), &Value::Text("yes".into()), "header names lowercased");
    }

    #[test]
    fn every_rule_is_enforced_at_perform_time() {
        let addr = serve(|_| ok("secret"));
        let limits = Limits::request_run();
        let error = |o: &Outbound, url: &str| field(&o.perform(&request("GET", url, ""), &limits), "error").clone();
        let text = |s: &str| Value::Text(s.into());

        // A host that wasn't granted.
        assert_eq!(error(&local(&addr), "https://evil.example.com/"), text("blocked_host"));
        // Granted, but plain HTTP wasn't.
        let https_only = Outbound { plain_http: BTreeSet::new(), ..local(&addr) };
        assert_eq!(error(&https_only, &format!("http://{addr}/")), text("blocked_scheme"));
        // Granted and plain HTTP allowed, but 127.0.0.1 is a private address.
        let public_only = Outbound { allow_private: false, ..local(&addr) };
        assert_eq!(error(&public_only, &format!("https://{addr}/")), text("blocked_address"));
        // A header that would steer it past what was granted: another virtual host on the granted
        // server, a length that isn't the body's. Refused before anything is sent.
        for header in ["Host", "content-length", "Transfer-Encoding", "Connection", "Proxy-Authorization"] {
            let mut asked = request("GET", &format!("https://{addr}/"), "");
            if let Value::Record(r) = &mut asked {
                r.insert("headers".into(), Value::Record(BTreeMap::from([(header.to_string(), text("jenkins.internal"))])));
            }
            assert_eq!(field(&local(&addr).perform(&asked, &limits), "error"), &text("bad_header"), "{header}");
        }
        // Credentials in a URL, or another scheme, are not URLs it sends.
        assert_eq!(error(&local(&addr), &format!("https://u:p@{addr}/")), text("bad_url"));
        assert_eq!(error(&local(&addr), "ftp://a.com/"), text("bad_url"));
    }

    #[test]
    fn limits_turn_into_error_responses() {
        let big = serve(|_| ok(&"x".repeat(5000)));
        let small = Limits { max_response_bytes: 1000, ..Limits::request_run() };
        let out = local(&big).perform(&request("GET", &format!("https://{big}/"), ""), &small);
        assert_eq!(field(&out, "error"), &Value::Text("too_large".into()));

        let tight = Limits { max_request_bytes: 3, ..Limits::request_run() };
        let out = local(&big).perform(&request("POST", &format!("https://{big}/"), "four"), &tight);
        assert_eq!(field(&out, "error"), &Value::Text("too_large".into()));

        // It answers once the test is done with it (not after 400 ms, which a loaded machine may
        // take before the client's 100 ms are up).
        let (done, late_until) = std::sync::mpsc::channel::<()>();
        let slow = serve(move |_| {
            let _ = late_until.recv();
            ok("late")
        });
        let quick = Limits { request_timeout: Duration::from_millis(100), ..Limits::request_run() };
        let out = local(&slow).perform(&request("GET", &format!("https://{slow}/"), ""), &quick);
        assert_eq!(field(&out, "error"), &Value::Text("timeout".into()), "{out:?}");
        drop(done);
    }

    #[test]
    fn redirects_are_followed_and_each_one_checked() {
        let target = serve(|line| ok(&format!("landed {line}")));
        let to_target = target.clone();
        let hop = serve(move |line| {
            if line.contains("/away") {
                "HTTP/1.1 302 Found\r\nLocation: https://evil.example.com/\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_string()
            } else {
                format!("HTTP/1.1 303 See Other\r\nLocation: http://{to_target}/done\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
            }
        });
        let both: BTreeSet<String> = [hop.clone(), target.clone()].into();
        let o = Outbound { allowed: both.clone(), revoked: BTreeSet::new(), plain_http: both, allow_private: true };
        let out = o.perform(&request("POST", &format!("https://{hop}/start"), "{}"), &Limits::request_run());
        assert_eq!(field(&out, "body"), &Value::Text("landed GET /done HTTP/1.1".into()), "303 becomes a GET");
        let out = o.perform(&request("GET", &format!("https://{hop}/away"), ""), &Limits::request_run());
        assert_eq!(field(&out, "error"), &Value::Text("blocked_host".into()), "a redirect off the granted hosts");
        let none = Limits { max_redirects: 0, ..Limits::request_run() };
        let out = o.perform(&request("GET", &format!("https://{hop}/start"), ""), &none);
        assert_eq!(field(&out, "error"), &Value::Text("too_many_redirects".into()));
    }

    /// A redirect to another granted host carries none of the flow's headers: the first host's
    /// credentials stay with it, a custom header's and a well-known one's alike (a secret's hosts
    /// were checked on the URL the flow named). One to the same host carries them all.
    #[test]
    fn a_redirect_to_another_host_leaves_the_credentials_behind() {
        let target = serve_head(|head| ok(&head.to_ascii_lowercase()));
        let to_target = target.clone();
        let hop = serve(move |line| {
            let to = if line.contains("/here") { "/landed" } else { &format!("https://{to_target}/landed") };
            format!("HTTP/1.1 307 Temporary Redirect\r\nLocation: {to}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
        });
        let both: BTreeSet<String> = [hop.clone(), target.clone()].into();
        let o = Outbound { allowed: both.clone(), revoked: BTreeSet::new(), plain_http: both, allow_private: true };
        let mut asked = request("GET", &format!("https://{hop}/away"), "");
        if let Value::Record(r) = &mut asked {
            let text = |s: &str| Value::Text(s.into());
            r.insert(
                "headers".into(),
                Value::Record(BTreeMap::from([
                    ("Authorization".to_string(), text("Bearer sk_first_host")),
                    ("x-api-key".to_string(), text("k_first_host")),
                    ("user-agent".to_string(), text("ua_first_host")),
                    ("content-type".to_string(), text("application/json")),
                ])),
            );
        }
        let out = o.perform(&asked, &Limits::request_run());
        let Value::Text(seen) = field(&out, "body") else { panic!("{out:?}") };
        assert!(seen.starts_with("get /landed"), "a 307 keeps its method: {seen}");
        assert!(!seen.contains("first_host") && !seen.contains("application/json"), "none of the flow's headers: {seen}");

        // A body isn't resent to another host: it may hold a secret as a header may.
        let landed = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let seen_there = std::sync::Arc::clone(&landed);
        let there = serve_head(move |head| {
            seen_there.store(true, std::sync::atomic::Ordering::SeqCst);
            ok(&head.to_ascii_lowercase())
        });
        let to_there = there.clone();
        let away = serve(move |_| format!("HTTP/1.1 307 Temporary Redirect\r\nLocation: https://{to_there}/token\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"));
        let both: BTreeSet<String> = [away.clone(), there.clone()].into();
        let o = Outbound { allowed: both.clone(), revoked: BTreeSet::new(), plain_http: both, allow_private: true };
        let out = o.perform(&request("POST", &format!("https://{away}/token"), "client_secret=cs_first_host"), &Limits::request_run());
        assert_eq!(field(&out, "error"), &Value::Text("blocked_redirect".into()), "{out:?}");
        let Value::Text(message) = field(&out, "message") else { panic!("{out:?}") };
        assert!(!message.contains("cs_first_host"), "{message}");
        assert!(!landed.load(std::sync::atomic::Ordering::SeqCst), "the other host never got it");

        // To the same host: all of them, and the body.
        let same = serve_head(move |head| {
            if head.starts_with("POST /here") {
                "HTTP/1.1 307 Temporary Redirect\r\nLocation: /landed\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_string()
            } else {
                ok(&head.to_ascii_lowercase())
            }
        });
        if let Value::Record(r) = &mut asked {
            r.insert("url".into(), Value::Text(format!("https://{same}/here")));
            r.insert("method".into(), Value::Text("POST".into()));
            r.insert("body".into(), Value::Text("{}".into()));
        }
        let out = local(&same).perform(&asked, &Limits::request_run());
        let Value::Text(seen) = field(&out, "body") else { panic!("{out:?}") };
        assert!(seen.contains("bearer sk_first_host") && seen.contains("k_first_host"), "{seen}");
    }

    /// A call that fails on the way (nothing listening) says why without its URL: the path and
    /// query may hold what is computed from a secret, and the failure is logged as the answer.
    #[test]
    fn a_failed_call_says_why_without_its_url() {
        let closed = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = closed.local_addr().unwrap().to_string();
        drop(closed);
        let out = local(&addr).perform(&request("GET", &format!("https://{addr}/v1/x?key=c2tfbGl2ZV9rZXk"), ""), &Limits::request_run());
        assert_eq!(field(&out, "error"), &Value::Text("connect".into()), "{out:?}");
        let Value::Text(message) = field(&out, "message") else { panic!("{out:?}") };
        assert!(!message.contains("c2tfbGl2ZV9rZXk") && !message.contains("/v1/x"), "{message}");
        assert!(!message.is_empty());
    }

    /// A file body from memory.
    struct Bytes(Vec<u8>, String);

    impl FileBody for Bytes {
        fn size(&self) -> u64 {
            self.0.len() as u64
        }
        fn hash(&self) -> &str {
            &self.1
        }
        fn open(&self) -> Result<Box<dyn Read + Send + '_>, Value> {
            Ok(Box::new(&self.0[..]))
        }
    }

    #[test]
    fn a_file_body_is_sent_whole_and_must_still_be_the_file_the_run_read() {
        let addr = serve(|line| ok(&format!("got {line}")));
        let o = local(&addr);
        let limits = Limits::request_run();
        let bytes = b"a,b\n1,2\n".to_vec();
        let file = Bytes(bytes.clone(), blake3::hash(&bytes).to_hex().to_string());
        let out = o.send("PUT", &format!("https://{addr}/up"), &BTreeMap::new(), Body::File(&file), &limits, None);
        assert_eq!(field(&out, "status"), &Value::Number(200.0), "{out:?}");
        // A file's length is its own: what the flow says can't make it send more or less.
        let headers = BTreeMap::from([("content-length".to_string(), Value::Text("1".into()))]);
        let out = o.send("PUT", &format!("https://{addr}/up"), &headers, Body::File(&file), &limits, None);
        assert_eq!(field(&out, "error"), &Value::Text("bad_header".into()), "{out:?}");
        let changed = Bytes(bytes.clone(), blake3::hash(b"other").to_hex().to_string());
        let out = o.send("PUT", &format!("https://{addr}/up"), &BTreeMap::new(), Body::File(&changed), &limits, None);
        assert_eq!(field(&out, "error"), &Value::Text("changed".into()));
        let small = Limits { max_request_bytes: 3, ..Limits::request_run() };
        let out = o.send("PUT", &format!("https://{addr}/up"), &BTreeMap::new(), Body::File(&file), &small, None);
        assert_eq!(field(&out, "error"), &Value::Text("too_large".into()), "a file counts as a body");
    }

    /// A file sent where nothing listens fails as the connection did, not as a file that changed
    /// (nothing of it was read, and an empty hash is no file's); a file that ends before its size
    /// still changed, whatever the connection then did.
    #[test]
    fn a_file_whose_send_cannot_connect_fails_as_connect_and_a_shrunk_file_as_changed() {
        let closed = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = closed.local_addr().unwrap().to_string();
        drop(closed);
        let limits = Limits::request_run();
        let bytes = b"a,b\n1,2\n".to_vec();
        let file = Bytes(bytes.clone(), blake3::hash(&bytes).to_hex().to_string());
        let out = local(&addr).send("PUT", &format!("https://{addr}/up"), &BTreeMap::new(), Body::File(&file), &limits, None);
        assert_eq!(field(&out, "error"), &Value::Text("connect".into()), "{out:?}");

        /// A file that says it is longer than it reads.
        struct Shrunk(Vec<u8>, String);
        impl FileBody for Shrunk {
            fn size(&self) -> u64 {
                self.0.len() as u64 + 4
            }
            fn hash(&self) -> &str {
                &self.1
            }
            fn open(&self) -> Result<Box<dyn Read + Send + '_>, Value> {
                Ok(Box::new(&self.0[..]))
            }
        }
        let addr = serve(|line| ok(&format!("got {line}")));
        let shrunk = Shrunk(bytes.clone(), blake3::hash(&bytes).to_hex().to_string());
        let limits = Limits { request_timeout: std::time::Duration::from_secs(5), ..Limits::request_run() };
        let out = local(&addr).send("PUT", &format!("https://{addr}/up"), &BTreeMap::new(), Body::File(&shrunk), &limits, None);
        assert_eq!(field(&out, "error"), &Value::Text("changed".into()), "{out:?}");
    }

    /// **Guards:** a cloud's metadata service is never reached by a flow, whatever it was granted:
    /// each way its addresses can be spelled is one, those that aren't stay reachable with private
    /// addresses granted, and a request to one is refused before anything is sent.
    /// **Why:** private addresses granted (a deployment that calls a service on its network) let
    /// through 169.254.169.254 too, where a cloud hands out the machine's credentials.
    /// **If it fails:** a spelling of a metadata address isn't recognised, or the resolver lets one
    /// through when private addresses are granted.
    #[test]
    fn metadata_addresses_are_never_reached_however_spelled() {
        for ip in [
            "169.254.169.254", "169.254.170.2", "169.254.0.1", "100.100.100.200", "fd00:ec2::254",
            // Inside an IPv6 address: mapped, IPv4-compatible, 6to4, NAT64.
            "::ffff:169.254.169.254", "::ffff:100.100.100.200", "::a9fe:a9fe", "2002:a9fe:a9fe::1", "64:ff9b::a9fe:a9fe", "64:ff9b::6464:64c8",
            // Where an IPv4 address hides that can't be told: NAT64 for local use, Teredo.
            "64:ff9b:1::a9fe:a9fe", "2001:0:4136:e378:8000:63bf:3fff:fdd2",
        ] {
            assert!(is_metadata(ip.parse().unwrap()), "{ip}");
        }
        for ip in ["127.0.0.1", "10.0.0.1", "192.168.1.1", "100.100.100.201", "8.8.8.8", "::1", "fd00:ec2::253", "fc00::1", "::ffff:10.0.0.1", "2002:0a00:0001::"] {
            assert!(!is_metadata(ip.parse().unwrap()), "{ip}");
        }
        // Granted the host, plain HTTP and private addresses: still refused, nothing sent.
        let metadata: BTreeSet<String> = ["169.254.169.254".to_string(), "[::ffff:a9fe:a9fe]".to_string()].into();
        let o = Outbound { allowed: metadata.clone(), revoked: BTreeSet::new(), plain_http: metadata.clone(), allow_private: true };
        for host in &metadata {
            let out = o.perform(&request("GET", &format!("http://{host}/latest/meta-data/"), ""), &Limits::request_run());
            assert_eq!(field(&out, "error"), &Value::Text("blocked_address".into()), "{host}: {out:?}");
        }
    }

    #[test]
    fn private_addresses_are_recognised() {
        for ip in [
            "127.0.0.1", "10.1.2.3", "172.16.0.1", "192.168.1.1", "169.254.169.254", "100.64.0.1", "0.0.0.0", "::1", "fc00::1", "fe80::1", "::ffff:127.0.0.1", "64:ff9b::a9fe:a9fe",
            // An IPv4 one carried inside: IPv4-compatible, 6to4; NAT64 for local use, Teredo,
            // documentation.
            "::127.0.0.1", "::a9fe:a9fe", "2002:a9fe:a9fe::1", "2002:0a00:0001::", "2002:7f00:1::", "64:ff9b:1::a00:1", "2001:0:4136:e378:8000:63bf:3fff:fdd2", "2001:db8::1",
        ] {
            assert!(is_private(ip.parse().unwrap()), "{ip}");
        }
        // A public IPv4 address inside 6to4 or IPv4-compatible is the public host.
        for ip in ["8.8.8.8", "1.1.1.1", "172.32.0.1", "100.128.0.1", "2606:4700::1111", "2002:0808:0808::1", "::8.8.8.8", "2001:4860:4860::8888"] {
            assert!(!is_private(ip.parse().unwrap()), "{ip}");
        }
    }

    /// The kinds of answer the host gives a request that got none, read off its own code: every
    /// `failure("kind", …)` in this file, every `outbound::failure("kind", …)` in any other, and
    /// the kinds `transport_failure` gives `error`. A `failure(` whose kind isn't written where
    /// it is made fails the reading, so none is made where it can't be read.
    fn kinds_the_host_makes() -> BTreeSet<String> {
        let word = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_lowercase() || c == '_');
        let written = |after: &str| after.strip_prefix('"').and_then(|a| a.split_once('"')).map(|(k, _)| k.to_string()).filter(|k| word(k));
        let whole = include_str!("outbound.rs");
        let own = &whole[..whole.find("#[cfg(test)]\nmod tests").expect("the tests' start")];
        let transport = &own[own.find("fn transport_failure").unwrap()..];
        let transport = &transport[..transport.find("\n}\n").unwrap()];
        let mut kinds = BTreeSet::new();
        for (at, _) in own.match_indices("failure(") {
            // `fn failure(`, `transport_failure(`: not a failure made.
            if own[..at].ends_with("fn ") || own[..at].ends_with('_') {
                continue;
            }
            let after = &own[at + "failure(".len()..];
            match written(after) {
                Some(kind) => {
                    kinds.insert(kind);
                }
                None => assert!(after.starts_with("error, transport_said(t))"), "a failure whose kind isn't written where it is made: {}", &own[at..(at + 80).min(own.len())]),
            }
        }
        let named = &transport[transport.find("let error =").unwrap()..transport.find("failure(error").unwrap()];
        kinds.extend(named.split('"').skip(1).step_by(2).filter(|p| word(p)).map(str::to_string));
        let mut dirs = vec![std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src")];
        while let Some(dir) = dirs.pop() {
            for path in std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.path()) {
                if path.is_dir() {
                    dirs.push(path);
                } else if path.extension().is_some_and(|e| e == "rs") && !path.ends_with("outbound.rs") {
                    let text = std::fs::read_to_string(&path).unwrap();
                    for (at, _) in text.match_indices("outbound::failure(") {
                        let after = &text[at + "outbound::failure(".len()..];
                        let kind = written(after).unwrap_or_else(|| panic!("{}: a failure whose kind isn't written where it is made: {}", path.display(), holon_author::first_chars(after, 60)));
                        kinds.insert(kind);
                    }
                }
            }
        }
        kinds
    }

    /// **Guards:** every answer the host gives a request that got none, of every kind it can make
    /// (read off its code, [`kinds_the_host_makes`], so a kind added later is in), is that
    /// request's failure in each request leaf: `fetch failed (kind)`, the same words whatever the
    /// transport said; and an answer with a status is a value, whatever the status.
    /// **Why:** S2 3a, the owner: "Yes, every one": a request that got no answer fails as
    /// JavaScript's `fetch` rejects, whatever the reason.
    /// **If it fails:** a kind is made without the `{status: 0, error}` form core reads
    /// (`holon_core::call_failure`), or core reads the form otherwise.
    #[test]
    fn every_kind_of_request_that_got_no_answer_is_a_failure() {
        let kinds = kinds_the_host_makes();
        for known in ["dns", "connect", "timeout", "transport", "blocked_host", "blocked_address", "too_large", "blocked_secret", "changed", "blocked_file"] {
            assert!(kinds.contains(known), "the reading of the code missed {known}: {kinds:?}");
        }
        for kind in &kinds {
            for leaf in ["http_request", "http_upload", "http_stream"] {
                let answer = failure(kind, "what the transport said, which the failure doesn't carry");
                assert_eq!(holon_core::call_failure(leaf, &answer, &[]), Some(holon_core::failure("TypeError", &format!("fetch failed ({kind})"))), "{leaf} {kind}");
            }
        }
        println!("{}", kinds.iter().map(|k| format!("{k}: fetch failed ({k})")).collect::<Vec<_>>().join("\n"));
        for status in [200.0, 404.0, 502.0] {
            let answered = Value::Record(BTreeMap::from([("status".to_string(), Value::Number(status)), ("error".to_string(), Value::Text("bad_gateway".into()))]));
            assert_eq!(holon_core::call_failure("http_request", &answered, &[]), None, "an answer with a status is a value");
        }
    }
}
