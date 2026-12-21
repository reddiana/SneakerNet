//! Python 판 common.HttpClient 와 같은 규칙: 5xx / 429 / 네트워크 오류는 재시도하고(1, 2, 4초 쉼),
//! 그 밖의 상태 코드는 그대로 돌려준다. 끝내 안 되면 "요청 실패 <방법> <주소>: <이유>".

use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use sha1::Digest;

use crate::Error;
use crate::proxy::Proxies;

pub enum Body {
    Empty,
    Bytes(Vec<u8>),
    /// 파일(또는 파일의 한 구간 (시작, 길이))을 앞뒤 바이트와 함께 흘려 보낸다 (multipart, tar 안의 파일).
    /// 재시도할 때마다 처음부터 다시 연다.
    File { head: Vec<u8>, path: PathBuf, tail: Vec<u8>, range: Option<(u64, u64)> },
}

impl Body {
    pub fn file(path: &Path) -> Body {
        Body::File { head: Vec::new(), path: path.to_path_buf(), tail: Vec::new(), range: None }
    }
}

pub struct Response {
    pub status: u16,
    pub body: Vec<u8>,
    pub server: String,
    pub headers: Vec<(String, String)>,
}

impl Response {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }
}

/// 주소에 따라 프록시를 거치거나 바로 접속한다 (어느 프록시를 쓸지는 proxy.rs).
pub struct Agent {
    direct: ureq::Agent,
    proxied: Vec<(String, ureq::Agent)>, // 프록시 주소 → 그 프록시를 쓰는 agent
    proxies: Proxies,
}

pub fn agent(no_proxy: bool, timeout: u64, redirects: u32) -> Agent {
    let proxies = if no_proxy { Proxies::default() } else { Proxies::from_system() };

    let through = |url: String| {
        let proxy = ureq::Proxy::new(&url).ok()?;
        Some((url, builder(timeout, redirects).proxy(proxy).build()))
    };
    let proxied = proxies.urls().into_iter().filter_map(through).collect();
    Agent { direct: builder(timeout, redirects).build(), proxied, proxies }
}

impl Agent {
    fn request(&self, method: &str, url: &str) -> ureq::Request {
        let proxy = self.proxies.for_url(url);
        let agent = proxy.and_then(|p| self.proxied.iter().find(|(u, _)| u == p)).map(|(_, a)| a).unwrap_or(&self.direct);
        agent.request(method, url)
    }
}

fn builder(timeout: u64, redirects: u32) -> ureq::AgentBuilder {
    let tls = native_tls::TlsConnector::new().expect("TLS 초기화");
    let t = Duration::from_secs(timeout);
    ureq::AgentBuilder::new()
        .tls_connector(Arc::new(tls))
        .timeout_connect(t)
        .timeout_read(t)
        .timeout_write(t)
        .redirects(redirects)
        .max_idle_connections_per_host(16)
        .user_agent("sneakernet/0.1")
}

/// 응답을 파일로 받으면서 해시를 계산한다. progress 에는 (받은 크기, 전체 크기 또는 0)을 넘긴다.
pub fn save(resp: ureq::Response, dest: &Path, algorithm: &str, mut progress: impl FnMut(u64, u64)) -> Result<String, String> {
    let total: u64 = resp.header("Content-Length").and_then(|l| l.parse().ok()).unwrap_or(0);
    let mut hash = Hash::new(algorithm).ok_or_else(|| format!("알 수 없는 체크섬 형식: {algorithm}"))?;
    let mut out = std::fs::File::create(dest).map_err(|e| format!("{}: {e}", dest.display()))?;
    let mut body = resp.into_reader();
    let mut chunk = vec![0u8; 1 << 18];
    let mut done = 0;
    loop {
        let n = body.read(&mut chunk).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        out.write_all(&chunk[..n]).map_err(|e| format!("{}: {e}", dest.display()))?;
        hash.update(&chunk[..n]);
        done += n as u64;
        progress(done, total);
    }
    if total > 0 && done != total {
        return Err(format!("받다가 끊겼습니다 ({done} / {total} bytes)"));
    }
    Ok(crate::common::hex(&hash.finish()))
}

/// GET 응답을 읽지 않은 채로 돌려준다 (큰 파일용). 상태 코드는 모두 Ok 다.
pub fn open(agent: &Agent, url: &str) -> Result<ureq::Response, String> {
    match agent.request("GET", url).call() {
        Ok(r) | Err(ureq::Error::Status(_, r)) => Ok(r),
        Err(ureq::Error::Transport(t)) => Err(t.to_string()),
    }
}

pub enum Hash {
    Sha1(sha1::Sha1),
    Sha256(sha2::Sha256),
    Sha384(sha2::Sha384),
    Sha512(sha2::Sha512),
}

impl Hash {
    pub fn new(name: &str) -> Option<Hash> {
        Some(match name {
            "sha1" => Hash::Sha1(Digest::new()),
            "sha256" => Hash::Sha256(Digest::new()),
            "sha384" => Hash::Sha384(Digest::new()),
            "sha512" => Hash::Sha512(Digest::new()),
            _ => return None,
        })
    }
    pub fn update(&mut self, data: &[u8]) {
        match self {
            Hash::Sha1(h) => h.update(data),
            Hash::Sha256(h) => h.update(data),
            Hash::Sha384(h) => h.update(data),
            Hash::Sha512(h) => h.update(data),
        }
    }
    pub fn finish(self) -> Vec<u8> {
        match self {
            Hash::Sha1(h) => h.finalize().to_vec(),
            Hash::Sha256(h) => h.finalize().to_vec(),
            Hash::Sha384(h) => h.finalize().to_vec(),
            Hash::Sha512(h) => h.finalize().to_vec(),
        }
    }
}

/// 한 번 보낸다. 상태 코드는 모두 Response 로, 연결 오류만 Err 로.
pub fn send(agent: &Agent, method: &str, url: &str, body: &Body, headers: &[(&str, &str)]) -> Result<Response, String> {
    read(method, send_unread(agent, method, url, body, headers)?)
}

/// 보내고, 응답 본문은 읽지 않은 채로 돌려준다.
pub fn send_unread(agent: &Agent, method: &str, url: &str, body: &Body, headers: &[(&str, &str)]) -> Result<ureq::Response, String> {
    let mut req = agent.request(method, url);
    for (k, v) in headers {
        req = req.set(k, v);
    }
    let result = match body {
        Body::Empty if method == "GET" || method == "HEAD" => req.call(),
        Body::Empty => req.send_bytes(b""),
        Body::Bytes(data) => req.send_bytes(data),
        Body::File { head, path, tail, range } => {
            let mut file = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
            let (start, size) = match range {
                Some(r) => *r,
                None => (0, file.metadata().map_err(|e| e.to_string())?.len()),
            };
            file.seek(SeekFrom::Start(start)).map_err(|e| e.to_string())?;
            let length = head.len() as u64 + size + tail.len() as u64;
            let reader = std::io::Cursor::new(head.clone())
                .chain(file.take(size))
                .chain(std::io::Cursor::new(tail.clone()));
            req.set("Content-Length", &length.to_string()).send(reader)
        }
    };
    match result {
        Ok(r) | Err(ureq::Error::Status(_, r)) => Ok(r),
        Err(ureq::Error::Transport(t)) => Err(t.to_string()),
    }
}

pub fn read(method: &str, resp: ureq::Response) -> Result<Response, String> {
    let status = resp.status();
    let server = resp.header("Server").unwrap_or("").to_string();
    let headers = resp
        .headers_names()
        .into_iter()
        .filter_map(|k| resp.header(&k).map(|v| (k.clone(), v.to_string())))
        .collect();
    let mut data = Vec::new();
    if method != "HEAD" {
        resp.into_reader().read_to_end(&mut data).map_err(|e| e.to_string())?;
    }
    Ok(Response { status, body: data, server, headers })
}

pub struct HttpClient {
    pub agent: Agent,
    auth: Option<String>,
    retries: u32,
}

pub fn quote(text: &str, safe: &str) -> String {
    let mut out = String::new();
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || b"_.-~".contains(&b) || safe.as_bytes().contains(&b) {
            out.push(b as char);
        } else {
            out += &format!("%{b:02X}");
        }
    }
    out
}

pub fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let n = chunk.iter().enumerate().fold(0u32, |n, (i, &b)| n | (b as u32) << (16 - 8 * i));
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(T[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

impl HttpClient {
    pub fn new(no_proxy: bool, user: Option<&str>, password: Option<&str>, timeout: u64, retries: u32) -> HttpClient {
        let agent = agent(no_proxy, timeout, 5);
        let auth = user.map(|u| format!("Basic {}", base64(format!("{u}:{}", password.unwrap_or("")).as_bytes())));
        HttpClient { agent, auth, retries }
    }

    pub fn request(&self, method: &str, url: &str, body: &Body, headers: &[(&str, &str)]) -> Result<Response, Error> {
        let mut last = String::new();
        for attempt in 0..=self.retries {
            match self.once(method, url, body, headers) {
                Ok(resp) if resp.status >= 500 || resp.status == 429 => {
                    last = format!("HTTP {} {}", resp.status, String::from_utf8_lossy(&resp.body).trim());
                    last = last.trim().chars().take(200).collect();
                }
                Ok(resp) => return Ok(resp),
                Err(e) => last = e,
            }
            if attempt < self.retries {
                std::thread::sleep(Duration::from_secs(1 << attempt.min(3)));
            }
        }
        Err(Error::new(format!("요청 실패 {method} {url}: {last}")))
    }

    pub fn get(&self, url: &str) -> Result<Response, Error> {
        self.request("GET", url, &Body::Empty, &[])
    }

    pub fn head(&self, url: &str) -> Result<u16, Error> {
        Ok(self.request("HEAD", url, &Body::Empty, &[])?.status)
    }

    fn once(&self, method: &str, url: &str, body: &Body, headers: &[(&str, &str)]) -> Result<Response, String> {
        let mut hdrs: Vec<(&str, &str)> = Vec::new();
        if let Some(auth) = &self.auth {
            hdrs.push(("Authorization", auth));
        }
        hdrs.extend_from_slice(headers);
        send(&self.agent, method, url, body, &hdrs)
    }
}

/// 비밀번호를 화면에 보이지 않게 입력받는다.
pub fn read_password(prompt: &str) -> std::io::Result<String> {
    eprint!("{prompt}");
    std::io::stderr().flush()?;
    let guard = EchoOff::new();
    let mut line = String::new();
    std::io::stdin().read_line(&mut line)?;
    drop(guard);
    eprintln!();
    Ok(line.trim_end_matches(['\r', '\n']).to_string())
}

#[cfg(windows)]
struct EchoOff(Option<(windows_sys::Win32::Foundation::HANDLE, u32)>);

#[cfg(windows)]
impl EchoOff {
    fn new() -> EchoOff {
        use windows_sys::Win32::System::Console::*;
        unsafe {
            let h = GetStdHandle(STD_INPUT_HANDLE);
            let mut mode = 0;
            if GetConsoleMode(h, &mut mode) == 0 {
                return EchoOff(None);
            }
            SetConsoleMode(h, mode & !ENABLE_ECHO_INPUT);
            EchoOff(Some((h, mode)))
        }
    }
}

#[cfg(windows)]
impl Drop for EchoOff {
    fn drop(&mut self) {
        if let Some((h, mode)) = self.0 {
            unsafe { windows_sys::Win32::System::Console::SetConsoleMode(h, mode) };
        }
    }
}

#[cfg(not(windows))]
struct EchoOff;

#[cfg(not(windows))]
impl EchoOff {
    fn new() -> EchoOff {
        EchoOff
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_matches_python() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64("admin:비밀".as_bytes()), "YWRtaW4667mE67CA");
    }

    #[test]
    fn quote_matches_python() {
        assert_eq!(quote("com/ex ample/a+b", "/"), "com/ex%20ample/a%2Bb");
        assert_eq!(quote("a/b", ""), "a%2Fb");
        assert_eq!(quote("한", ""), "%ED%95%9C");
    }
}
