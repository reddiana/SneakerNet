//! 다운로드 캐시: 한 번 받은 파일을 %LOCALAPPDATA%\sneakernet\cache 에 두고 다음 실행부터 다시 받지 않는다.
//!
//! 반입 폴더에는 이번 실행에 필요한 것만 들어가야 하므로 캐시를 Maven 로컬 저장소나 Gradle 캐시로 직접 쓰지 않는다.
//! mvn / gradle 은 `MavenProxy` (127.0.0.1 의 작은 HTTP 서버)를 저장소로 보고, 프록시가 캐시에 있는 파일은 디스크에서 주고
//! 없는 것만 원래 저장소에서 받아 캐시에 넣는다. 그 밖의 다운로드(보강, npm, Docker, Ubuntu)는 `Cache` 를 직접 쓴다.
//!
//! 바뀌지 않는 파일만 넣는다: Maven 은 maven-metadata 와 SNAPSHOT 을 빼고, 나머지는 내용의 해시로 찾는다.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use crate::common::{Repo, local_dir, mib, write_atomic};
use crate::http::HttpClient;
use crate::{Error, debug, info};

/// 저장소에 없던 파일은 이 기간이 지나면 다시 묻는다
const MISSING_AGE: Duration = Duration::from_secs(30 * 86400);

pub fn default_dir() -> PathBuf {
    local_dir("SNEAKERNET_CACHE_DIR", "cache")
}

/// http(s) 주소 → (host[:port], 경로, 쿼리가 있는가)
fn split_url(url: &str) -> Option<(&str, &str, bool)> {
    let rest = url.strip_prefix("https://").or_else(|| url.strip_prefix("http://"))?;
    let rest = rest.split('#').next().unwrap_or("");
    let (rest, query) = rest.split_once('?').map(|(r, q)| (r, !q.is_empty())).unwrap_or((rest, false));
    Some(match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..], query),
        None => (rest, "", query),
    })
}

/// 캐시에서 쓸 이름. 쿼리가 있는 주소 등은 None (캐시하지 않는다).
pub fn url_key(url: &str) -> Option<String> {
    let (host, path, query) = split_url(url)?;
    (!query).then(|| format!("{}/{path}", host.replace(':', "_")))
}

/// 바뀌지 않는 Maven 저장소 파일인가 (메타데이터, SNAPSHOT, 디렉토리 목록은 매번 새로 받는다).
pub fn maven_key(url: &str) -> Option<String> {
    let (_, path, _) = split_url(url)?;
    let name = path.rsplit('/').next().unwrap_or("");
    let fixed = name.contains('.') && !name.contains("maven-metadata") && !path.contains("SNAPSHOT") && !name.ends_with(".lastUpdated");
    if fixed { url_key(url) } else { None }
}

fn unquote(text: &str) -> String {
    let b = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let code = (b[i] == b'%').then(|| text.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(h, 16).ok())).flatten();
        out.push(code.unwrap_or(b[i]));
        i += if code.is_some() { 3 } else { 1 };
    }
    String::from_utf8_lossy(&out).to_string()
}

/// namespace/key 로 파일을 찾는 캐시. root 가 없으면 아무것도 하지 않는다 (--no-cache).
#[derive(Default)]
pub struct Cache {
    pub root: Option<PathBuf>,
    hits: AtomicU64,
    hit_bytes: AtomicU64,
    stored: AtomicU64,
    stored_bytes: AtomicU64,
}

impl Cache {
    pub fn new(root: Option<PathBuf>) -> Cache {
        Cache { root, ..Default::default() }
    }

    /// key 는 '/' 로 나눈 상대 경로. 이상한 key 는 None (캐시하지 않는다).
    pub fn path(&self, namespace: &str, key: &str) -> Option<PathBuf> {
        let parts: Vec<String> = key.split('/').filter(|p| !p.is_empty()).map(unquote).collect();
        let odd = |p: &String| p == "." || p == ".." || p.contains(|c: char| "/\\:*?\"<>|".contains(c) || c < ' ');
        if parts.is_empty() || parts.iter().any(odd) {
            return None;
        }
        Some(parts.iter().fold(self.root.as_ref()?.join(namespace), |p, part| p.join(part)))
    }

    /// 캐시를 직접 쓰는 곳(Docker 블롭)도 적중과 저장을 센다.
    pub fn note(&self, hit: bool, size: u64) {
        let (n, bytes) = if hit { (&self.hits, &self.hit_bytes) } else { (&self.stored, &self.stored_bytes) };
        n.fetch_add(1, Ordering::Relaxed);
        bytes.fetch_add(size, Ordering::Relaxed);
    }

    pub fn has(&self, namespace: &str, key: &str) -> bool {
        self.path(namespace, key).is_some_and(|p| p.is_file())
    }

    pub fn read(&self, namespace: &str, key: &str) -> Option<Vec<u8>> {
        let data = std::fs::read(self.path(namespace, key)?).ok()?;
        self.note(true, data.len() as u64);
        Some(data)
    }

    fn save(&self, namespace: &str, key: &str, fill: impl FnOnce(&Path) -> std::io::Result<()>) {
        let Some(dest) = self.path(namespace, key) else { return };
        match write_atomic(&dest, fill) {
            Ok(()) if namespace != "missing" => self.note(false, dest.metadata().map(|m| m.len()).unwrap_or(0)),
            Ok(()) => {}
            // 캐시에 못 넣어도 받은 것은 쓴다
            Err(e) => debug!("캐시에 넣지 못했습니다: {} ({e})", dest.display()),
        }
    }

    pub fn put(&self, namespace: &str, key: &str, data: &[u8]) {
        self.save(namespace, key, |tmp| std::fs::write(tmp, data));
    }

    pub fn put_file(&self, namespace: &str, key: &str, src: &Path) {
        if !self.has(namespace, key) {
            self.save(namespace, key, |tmp| std::fs::copy(src, tmp).map(|_| ()));
        }
    }

    /// 캐시에 있으면 target 으로 복사하고 true.
    pub fn copy_to(&self, namespace: &str, key: &str, target: &Path) -> bool {
        let Some(src) = self.path(namespace, key).filter(|p| p.is_file()) else { return false };
        let ok = write_atomic(target, |tmp| std::fs::copy(&src, tmp).map(|_| ())).is_ok();
        if ok {
            self.note(true, target.metadata().map(|m| m.len()).unwrap_or(0));
        }
        ok
    }

    /// 얼마 전 모든 저장소에 없다고 확인한 Maven 파일인가 (보강 단계가 매번 같은 것을 묻지 않도록).
    pub fn known_missing(&self, key: &str) -> bool {
        let modified = self.path("missing", key).and_then(|p| p.metadata().ok()?.modified().ok());
        modified.is_some_and(|t| t.elapsed().unwrap_or_default() < MISSING_AGE)
    }

    pub fn mark_missing(&self, key: &str) {
        self.put("missing", key, b"");
    }

    pub fn summary(&self) -> Option<String> {
        let root = self.root.as_ref()?;
        let n = |a: &AtomicU64| a.load(Ordering::Relaxed);
        Some(format!(
            "다운로드 캐시: 이전에 받은 파일 {}개({:.1} MiB)는 다시 받지 않았고, 새로 받은 {}개({:.1} MiB)를 넣었습니다 ({})",
            n(&self.hits),
            mib(n(&self.hit_bytes)),
            n(&self.stored),
            mib(n(&self.stored_bytes)),
            root.display()
        ))
    }

    /// Maven 저장소 GET. 바뀌지 않는 파일은 캐시에서 주고, 새로 받은 200 응답은 캐시에 넣는다.
    pub fn maven_get(&self, client: &HttpClient, url: &str) -> Result<(u16, Vec<u8>), Error> {
        let key = maven_key(url);
        if let Some(data) = key.as_ref().and_then(|k| self.read("maven", k)) {
            return Ok((200, data));
        }
        let resp = client.get(url)?;
        if let Some(k) = key.filter(|_| resp.status == 200) {
            self.put("maven", &k, &resp.body);
        }
        Ok((resp.status, resp.body))
    }
}

/// mvn / gradle 이 저장소 대신 보는 HTTP 서버. /<scheme>/<host>/<path> → <scheme>://<host>/<path>.
/// 프로그램이 끝날 때까지 돈다.
pub struct MavenProxy {
    pub base: String,
}

impl MavenProxy {
    pub fn start(cache: Arc<Cache>, client: HttpClient) -> Result<MavenProxy, Error> {
        let fail = |e: std::io::Error| Error::new(format!("다운로드 캐시 서버를 띄우지 못했습니다: {e} (--no-cache 로 끌 수 있습니다)"));
        let listener = TcpListener::bind(("127.0.0.1", 0)).map_err(fail)?;
        let port = listener.local_addr().map_err(fail)?.port();
        info!("다운로드 캐시 사용: {}", cache.root.as_deref().unwrap_or(Path::new("")).display());
        let client = Arc::new(client);
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let (cache, client) = (cache.clone(), client.clone());
                std::thread::spawn(move || {
                    let _ = serve(stream, &cache, &client);
                });
            }
        });
        Ok(MavenProxy { base: format!("http://127.0.0.1:{port}/") })
    }

    pub fn url(&self, url: &str) -> String {
        match url.split_once("://") {
            Some((scheme @ ("http" | "https"), rest)) if !url.starts_with(&self.base) => format!("{}{scheme}/{rest}", self.base),
            _ => url.to_string(),
        }
    }

    pub fn repos(&self, repos: &[Repo]) -> Vec<Repo> {
        repos.iter().map(|r| Repo { url: self.url(&r.url), ..r.clone() }).collect()
    }

    /// 로그에 찍힌 프록시 주소를 원래 저장소 주소로 되돌린다.
    pub fn unmap(&self, text: &str) -> String {
        text.replace(&format!("{}https/", self.base), "https://").replace(&format!("{}http/", self.base), "http://")
    }
}

/// 연결 하나에서 오는 요청들을 차례로 처리한다 (keep-alive).
fn serve(stream: TcpStream, cache: &Cache, client: &HttpClient) -> std::io::Result<()> {
    let _ = stream.set_nodelay(true);
    let mut out = stream.try_clone()?;
    let mut input = BufReader::new(stream);
    loop {
        let mut line = String::new();
        if input.read_line(&mut line)? == 0 {
            return Ok(());
        }
        let mut words = line.split_whitespace();
        let (method, target, version) = (words.next().unwrap_or(""), words.next().unwrap_or(""), words.next().unwrap_or(""));
        let (mut close, mut length) = (version == "HTTP/1.0", 0u64);
        loop {
            let mut header = String::new();
            if input.read_line(&mut header)? == 0 {
                return Ok(());
            }
            let Some((name, value)) = header.trim_end().split_once(':') else { break };
            match name.to_ascii_lowercase().as_str() {
                "connection" => close = value.trim().eq_ignore_ascii_case("close"),
                "content-length" => length = value.trim().parse().unwrap_or(0),
                _ => {}
            }
        }
        std::io::copy(&mut (&mut input).take(length), &mut std::io::sink())?;
        let (code, body) = match method {
            "GET" | "HEAD" => answer(target, cache, client),
            _ => (405, Vec::new()),
        };
        let head = format!(
            "HTTP/1.1 {code} {}\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\n{}\r\n",
            if code == 200 { "OK" } else { "-" },
            body.len(),
            if close { "Connection: close\r\n" } else { "" }
        );
        out.write_all(head.as_bytes())?;
        // HEAD 도 GET 으로 받는다 (길이를 알려 주려고. 곧 GET 할 파일이라 캐시에 넣어 둔다)
        if method != "HEAD" {
            out.write_all(&body)?;
        }
        out.flush()?;
        if close {
            return Ok(());
        }
    }
}

fn answer(target: &str, cache: &Cache, client: &HttpClient) -> (u16, Vec<u8>) {
    let upstream = match target.trim_start_matches('/').split_once('/') {
        Some((scheme @ ("http" | "https"), rest)) if !rest.is_empty() => format!("{scheme}://{rest}"),
        _ => return (404, Vec::new()),
    };
    cache.maven_get(client, &upstream).unwrap_or_else(|e| {
        debug!("프록시가 받지 못했습니다: {}", e.message);
        (502, e.message.into_bytes())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::TempDir;

    const JAR: &str = "com/example/lib/1.0/lib-1.0.jar";

    #[test]
    fn what_is_cached() {
        assert_eq!(maven_key(&format!("https://repo1:81/maven2/{JAR}")).unwrap(), format!("repo1_81//maven2/{JAR}"));
        for rel in ["com/lib/maven-metadata.xml", "com/lib/1.0-SNAPSHOT/lib-1.0-SNAPSHOT.jar", "com/lib/", "com/a.jar?x=1"] {
            assert!(maven_key(&format!("https://repo1/maven2/{rel}")).is_none(), "{rel}");
        }
        let cache = Cache::new(Some("c".into()));
        assert!(cache.path("maven", "h/../x").is_none());
        assert!(cache.path("maven", "h/%2e%2e/x").is_none());
        assert!(cache.path("maven", "h/a%5Cb").is_none());
        assert!(Cache::default().path("maven", "h/x").is_none());
    }

    #[test]
    fn proxy_serves_cached_files() {
        let tmp = TempDir::new(&std::env::temp_dir(), "snk-test-").unwrap();
        let cache = Arc::new(Cache::new(Some(tmp.0.clone())));
        let url = format!("http://127.0.0.1:9/maven2/{JAR}"); // 닿지 않는 저장소
        cache.put("maven", &maven_key(&url).unwrap(), b"jar bytes");
        let proxy = MavenProxy::start(cache, HttpClient::new(true, None, None, 5, 0)).unwrap();
        let client = HttpClient::new(true, None, None, 5, 0);
        let r = client.get(&proxy.url(&url)).unwrap();
        assert_eq!((r.status, r.body.as_slice()), (200, &b"jar bytes"[..]));
        assert_eq!(client.head(&proxy.url(&url)).unwrap(), 200);
        assert_eq!(client.get(&format!("{}nope", proxy.base)).unwrap().status, 404);
        assert_eq!(proxy.unmap(&format!("in x ({})", proxy.url(&url))), format!("in x ({url})"));
        assert_eq!(proxy.url(&proxy.base), proxy.base);
    }
}
