//! Docker 이미지 업로드 (Python 판 snk/docker.py 의 Registry, push, check_docker).
//! 반입 폴더의 `_docker/images.json` 과 이미지마다의 tar(`docker save` 형식)에서 블롭을 꺼내 레지스트리 v2 API 로 올린다.

use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;

use serde_json::{Value, json};

use crate::Error;
use crate::http::{self, Body, Response, base64, quote};
use crate::upload::{Check, State, repr};

pub const INDEX_TYPES: [&str; 2] =
    ["application/vnd.oci.image.index.v1+json", "application/vnd.docker.distribution.manifest.list.v2+json"];

/// 레지스트리 v2 클라이언트. Bearer 토큰 인증, 블롭 리다이렉트, 5xx/네트워크 오류 재시도를 처리한다.
pub struct Registry {
    agent: http::Agent,
    retries: u32,
    basic: Option<String>,
    auth: Mutex<Option<String>>,
}

impl Registry {
    pub fn new(no_proxy: bool, user: Option<&str>, password: Option<&str>, timeout: u64, retries: u32) -> Registry {
        let basic = user
            .filter(|u| !u.is_empty())
            .map(|u| format!("Basic {}", base64(format!("{u}:{}", password.unwrap_or("")).as_bytes())));
        // 리다이렉트는 직접 따라간다 (인증 헤더를 넘기지 않으려고)
        Registry { agent: http::agent(no_proxy, timeout, 0), retries, auth: Mutex::new(basic.clone()), basic }
    }

    fn send(&self, method: &str, url: &str, headers: &[(&str, &str)], body: &Body, auth: bool) -> Result<ureq::Response, String> {
        let token = self.auth.lock().unwrap().clone();
        let mut hdrs: Vec<(&str, &str)> = headers.to_vec();
        if auth
            && let Some(t) = &token {
                hdrs.push(("Authorization", t));
            }
        http::send_unread(&self.agent, method, url, body, &hdrs)
    }

    /// 401 응답의 'Bearer realm=...' 안내에 따라 토큰을 받아 온다.
    fn login(&self, challenge: &str) -> bool {
        let c = challenge.trim_start();
        if c.len() < 6 || !c[..6].eq_ignore_ascii_case("bearer") || !c[6..].starts_with(char::is_whitespace) {
            return false;
        }
        let params = parse_challenge(&c[6..]);
        let Some(realm) = params.iter().find(|(k, _)| k == "realm").map(|(_, v)| v.clone()).filter(|r| !r.is_empty()) else {
            return false;
        };
        let mut query = url::form_urlencoded::Serializer::new(String::new());
        for key in ["service", "scope"] {
            if let Some((_, v)) = params.iter().find(|(k, _)| k == key) {
                query.append_pair(key, v);
            }
        }
        let query = query.finish();
        let target = if query.is_empty() { realm } else { format!("{realm}?{query}") };
        let saved = std::mem::replace(&mut *self.auth.lock().unwrap(), self.basic.clone());
        let token = self
            .send("GET", &target, &[], &Body::Empty, true)
            .and_then(|r| http::read("GET", r))
            .ok()
            .filter(|r| r.status == 200)
            .and_then(|r| serde_json::from_slice::<Value>(&r.body).ok())
            .and_then(|d| {
                ["token", "access_token"]
                    .iter()
                    .find_map(|k| d.get(*k).and_then(Value::as_str).filter(|t| !t.is_empty()).map(str::to_string))
            });
        *self.auth.lock().unwrap() = match &token {
            Some(t) => Some(format!("Bearer {t}")),
            None => saved,
        };
        token.is_some()
    }

    pub fn open(&self, method: &str, url: &str, headers: &[(&str, &str)], body: &Body) -> Result<Response, Error> {
        let resp = self.open_unread(method, url, headers, body)?;
        http::read(method, resp).map_err(|e| Error::new(format!("요청 실패 {method} {url}: {e}")))
    }

    /// 블롭을 파일로 받으면서 digest 를 확인한다. 받다가 끊기면 다시 받는다.
    pub fn download(&self, url: &str, target: &Path, digest: &str) -> Result<(), Error> {
        let (algorithm, expected) = digest.split_once(':').unwrap_or(("", digest));
        let mut attempt = 0;
        loop {
            attempt += 1;
            let resp = self.open_unread("GET", url, &[], &Body::Empty)?;
            if resp.status() != 200 {
                return Err(Error::new(format!("블롭을 받지 못했습니다 (HTTP {}): {url}", resp.status())));
            }
            let done = crate::common::write_atomic(target, |tmp| {
                let sum = http::save(resp, tmp, algorithm, |_, _| ()).map_err(std::io::Error::other)?;
                if sum == expected { Ok(()) } else { Err(std::io::Error::other("블롭의 체크섬이 맞지 않습니다")) }
            });
            match done {
                Ok(()) => return Ok(()),
                Err(e) if attempt == 3 => return Err(Error::new(format!("{e}: {url}"))),
                Err(_) => self.pause(1),
            }
        }
    }

    fn open_unread(&self, method: &str, url: &str, headers: &[(&str, &str)], body: &Body) -> Result<ureq::Response, Error> {
        let mut last = String::new();
        let mut logged_in = false;
        let mut attempt = 0;
        while attempt <= self.retries {
            match self.send(method, url, headers, body, true) {
                Ok(resp) => {
                    if resp.status() == 401 && !logged_in && self.login(resp.header("WWW-Authenticate").unwrap_or("")) {
                        logged_in = true;
                        continue;
                    }
                    let mut resp = resp;
                    if matches!(resp.status(), 301 | 302 | 303 | 307 | 308) && (method == "GET" || method == "HEAD")
                        && let Some(loc) = resp.header("Location").map(str::to_string) {
                            match self.send(method, &join(url, &loc), &[], &Body::Empty, false) {
                                Ok(r) => resp = r,
                                Err(e) => {
                                    last = e;
                                    attempt += 1;
                                    self.pause(attempt);
                                    continue;
                                }
                            }
                        }
                    if resp.status() < 500 && resp.status() != 429 {
                        return Ok(resp);
                    }
                    last = format!("HTTP {}", resp.status());
                }
                Err(e) => last = e,
            }
            attempt += 1;
            self.pause(attempt);
        }
        Err(Error::new(format!("요청 실패 {method} {url}: {last}")))
    }

    fn pause(&self, attempt: u32) {
        if attempt <= self.retries {
            std::thread::sleep(Duration::from_secs(1 << attempt.min(3)));
        }
    }
}

/// `realm="...",service="..."` 의 (이름, 값) 목록.
fn parse_challenge(text: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(eq) = rest.find("=\"") {
        let key: String = rest[..eq].chars().rev().take_while(|c| c.is_alphanumeric() || *c == '_').collect::<String>().chars().rev().collect();
        let after = &rest[eq + 2..];
        let Some(end) = after.find('"') else { break };
        if !key.is_empty() {
            out.push((key, after[..end].to_string()));
        }
        rest = &after[end + 1..];
    }
    out
}

/// urllib.parse.urljoin
fn join(base: &str, location: &str) -> String {
    url::Url::parse(base).and_then(|b| b.join(location)).map(|u| u.to_string()).unwrap_or_else(|_| location.to_string())
}

/// json.dumps 의 기본 출력 (", " / ": ", ASCII 로). 만든 index 의 digest 가 Python 판과 같도록.
pub fn py_dumps(v: &Value) -> String {
    match v {
        Value::Null => "null".into(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        Value::String(s) => {
            let mut o = String::from("\"");
            for c in s.chars() {
                match c {
                    '"' => o += "\\\"",
                    '\\' => o += "\\\\",
                    '\n' => o += "\\n",
                    '\r' => o += "\\r",
                    '\t' => o += "\\t",
                    '\u{8}' => o += "\\b",
                    '\u{c}' => o += "\\f",
                    c if (c as u32) < 0x20 || (c as u32) > 0x7e => {
                        let mut buf = [0u16; 2];
                        for u in c.encode_utf16(&mut buf) {
                            o += &format!("\\u{u:04x}");
                        }
                    }
                    c => o.push(c),
                }
            }
            o + "\""
        }
        Value::Array(a) => format!("[{}]", a.iter().map(py_dumps).collect::<Vec<_>>().join(", ")),
        Value::Object(m) => {
            let items: Vec<String> = m.iter().map(|(k, v)| format!("{}: {}", py_dumps(&json!(k)), py_dumps(v))).collect();
            format!("{{{}}}", items.join(", "))
        }
    }
}

/// 시험 실행: 레지스트리의 /v2/ 에 접속해 주소와 로그인을 확인한다.
pub fn check(reg: &Registry, url: &str, user: Option<&str>) -> Vec<Check> {
    let code = match reg.open("GET", &format!("{url}/v2/"), &[], &Body::Empty) {
        Ok(r) => r.status,
        Err(e) => return vec![(State::Failed, format!("Docker 레지스트리 접속: 연결하지 못했습니다. ({})", e.message))],
    };
    match code {
        200 => vec![
            (State::Ok, format!("Docker 레지스트리 접속: {url}")),
            match user {
                Some(u) => (State::Ok, format!("Docker 로그인: 계정 {}", repr(u))),
                None => (State::Unknown, "Docker 로그인: 계정 없이 접속했습니다. 업로드에 로그인이 필요한지는 알 수 없습니다.".into()),
            },
        ],
        401 | 403 => vec![
            (State::Ok, format!("Docker 레지스트리 접속: {url}")),
            (State::Failed, format!("Docker 로그인: HTTP {code}. 계정, 비밀번호, 저장소 권한을 확인하세요.")),
        ],
        _ => vec![(
            State::Failed,
            format!("Docker 레지스트리 접속: HTTP {code} 응답입니다. docker (hosted) 저장소의 HTTP 커넥터 주소(예: http://nexus:8082)인지 확인하세요: {url}"),
        )],
    }
}

fn fail(code: u16, what: &str, body: &[u8]) -> Error {
    let detail = crate::upload::first_line_200(body);
    match code {
        401 | 403 => Error::new(format!("HTTP {code}: Docker 레지스트리 인증/권한 오류입니다 ({what}). 계정과 저장소의 권한을 확인하세요.")),
        404 => Error::new(format!(
            "HTTP 404: Docker 레지스트리 주소가 올바르지 않습니다 ({what}). docker (hosted) 저장소의 HTTP 커넥터 주소(예: http://nexus:8082)인지 확인하세요."
        )),
        _ => Error::new(format!("HTTP {code} {detail} ({what})")),
    }
}

fn push_blob(reg: &Registry, base: &str, archive: &Path, offset: u64, size: u64, digest: &str) -> Result<&'static str, Error> {
    if reg.open("HEAD", &format!("{base}/blobs/{digest}"), &[], &Body::Empty)?.status == 200 {
        return Ok("skipped");
    }
    let start = format!("{base}/blobs/uploads/");
    let r = reg.open("POST", &start, &[], &Body::Empty)?;
    let Some(location) = r.header("Location").filter(|_| matches!(r.status, 201 | 202)) else {
        return Err(fail(r.status, &start, &r.body));
    };
    let mut target = join(&start, location);
    target += if target.contains('?') { "&" } else { "?" };
    target += &format!("digest={}", quote(digest, ""));
    let body = Body::File { head: Vec::new(), path: archive.to_path_buf(), tail: Vec::new(), range: Some((offset, size)) };
    let r = reg.open("PUT", &target, &[("Content-Type", "application/octet-stream")], &body)?;
    if !matches!(r.status, 201 | 202 | 204) {
        return Err(fail(r.status, &format!("{base}/blobs/{digest}"), &r.body));
    }
    Ok("uploaded")
}

fn put_manifest(reg: &Registry, base: &str, reference: &str, media: &str, data: &[u8]) -> Result<(), Error> {
    let what = format!("{base}/manifests/{reference}");
    let r = reg.open("PUT", &what, &[("Content-Type", media)], &Body::Bytes(data.to_vec()))?;
    if !matches!(r.status, 200..=202) {
        return Err(fail(r.status, &what, &r.body));
    }
    Ok(())
}

pub type Record = (&'static str, String, String); // (상태, 경로, 설명)

fn s<'a>(v: &'a Value, k: &str) -> &'a str {
    v.get(k).and_then(Value::as_str).unwrap_or("")
}

/// _docker 의 이미지를 레지스트리에 올린다. 올린 이미지를 받을 때 쓸 이름 목록을 돌려준다.
/// 결과는 오류가 나도 그때까지 올린 것이 남도록 out 에 바로 넣는다.
pub fn push(bundle: &Path, images: &[Value], url: &str, reg: &Registry, out: &mut Vec<Record>) -> Result<Vec<String>, Error> {
    let root = bundle.join("_docker");
    let host = url.split_once("://").map(|(_, h)| h).unwrap_or(url);
    let mut pushed = Vec::new();
    for image in images {
        let name = s(image, "name");
        let base = format!("{url}/v2/{name}");
        let mut entries = Vec::new();
        let mut single = Vec::new();
        let manifests = image.get("manifests").and_then(Value::as_array).cloned().unwrap_or_default();
        for entry in &manifests {
            let archive = s(entry, "archive");
            if archive.is_empty() {
                return Err(Error::new(format!("{} 은(는) 이전 형식(blobs 폴더)으로 받은 Docker 이미지입니다. 이미지를 다시 받으세요.", root.display())));
            }
            let path = root.join(archive);
            let members = std::fs::File::open(&path)
                .map_err(|e| e.to_string())
                .and_then(|mut f| crate::tar::index(&mut f))
                .map_err(|e| Error::new(format!("Docker 이미지 파일을 읽을 수 없습니다: {} ({e})", path.display())))?;
            let blob = |digest: &str| {
                let want = format!("blobs/{}", digest.replace(':', "/"));
                members.iter().find(|m| m.name == want).map(|m| (m.offset, m.size))
            };
            let digest = s(entry, "digest");
            let Some((off, size)) = blob(digest) else {
                return Err(Error::new(format!("Docker 이미지 파일에 매니페스트가 없습니다: {}", path.display())));
            };
            let data = read_range(&path, off, size).map_err(|e| Error::new(format!("Docker 이미지 파일을 읽을 수 없습니다: {} ({e})", path.display())))?;
            let doc: Value = serde_json::from_slice(&data).map_err(|e| Error::new(format!("Docker 매니페스트를 읽지 못했습니다: {} ({e})", path.display())))?;
            let mut descs = vec![doc.get("config").cloned().unwrap_or(Value::Null)];
            descs.extend(doc.get("layers").and_then(Value::as_array).cloned().unwrap_or_default());
            for desc in descs {
                let d = s(&desc, "digest");
                if let Some((o, n)) = blob(d) {
                    let state = push_blob(reg, &base, &path, o, n, d)?;
                    out.push((state, format!("_docker/{archive}/{d}"), String::new()));
                }
            }
            let media = s(entry, "mediaType");
            put_manifest(reg, &base, digest, media, &data)?;
            entries.push(json!({"mediaType": media, "size": data.len(), "digest": digest,
                                "platform": entry.get("platform").cloned().unwrap_or(Value::Null)}));
            single = data;
        }
        let tag = s(image, "tag");
        if !tag.is_empty() {
            if entries.len() > 1 {
                // 받은 플랫폼만 담은 목록을 새로 만든다
                let media = Some(s(image, "index_media_type")).filter(|m| !m.is_empty()).unwrap_or(INDEX_TYPES[0]);
                let index = py_dumps(&json!({"schemaVersion": 2, "mediaType": media, "manifests": entries}));
                put_manifest(reg, &base, tag, media, index.as_bytes())?;
            } else if let Some(first) = entries.first() {
                put_manifest(reg, &base, tag, s(first, "mediaType"), &single)?;
            }
        }
        let pull = if tag.is_empty() {
            format!("{host}/{name}@{}", manifests.first().map(|m| s(m, "digest")).unwrap_or(""))
        } else {
            format!("{host}/{name}:{tag}")
        };
        let shown_tag = match image.get("tag") {
            Some(Value::String(t)) => t.clone(),
            _ => "None".into(),
        };
        out.push(("uploaded", format!("_docker/{name}:{shown_tag}"), pull.clone()));
        pushed.push(pull);
    }
    Ok(pushed)
}

fn read_range(path: &Path, offset: u64, size: u64) -> std::io::Result<Vec<u8>> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = std::fs::File::open(path)?;
    f.seek(SeekFrom::Start(offset))?;
    let mut data = vec![0u8; size as usize];
    f.read_exact(&mut data)?;
    Ok(data)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn challenge_and_dumps() {
        let p = parse_challenge(r#" realm="http://r/token",service="reg",scope="repository:app:push,pull""#);
        assert_eq!(p[0], ("realm".into(), "http://r/token".into()));
        assert_eq!(p[2], ("scope".into(), "repository:app:push,pull".into()));
        assert_eq!(py_dumps(&json!({"a": [1, "é"], "b": {"c": null}})), r#"{"a": [1, "\u00e9"], "b": {"c": null}}"#);
        assert_eq!(join("http://h:1/v2/app/blobs/uploads/", "/v2/x?y=1"), "http://h:1/v2/x?y=1");
    }
}
