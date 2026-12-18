//! npm 패키지 업로드: npm publish 와 같은 방식 (패키지 정보 JSON + base64 tgz 를 PUT). Python 판 snk/upload.py 의 npm 부분.

use std::cmp::Ordering;
use std::collections::HashSet;
use std::io::Read;
use std::path::Path;

use serde_json::{Map, Value, json};
use sha1::Digest;

use crate::Error;
use crate::http::{Body, HttpClient, base64, quote};
use crate::upload::{first_line_200, is_skip_message, repr};

/// 이미 올라가 있는 더 높은 버전을 latest 에서 밀어내지 않도록, 낮은 버전은 이 태그로 올린다
/// (npm publish --tag 와 같다. 레지스트리는 dist-tags 가 하나는 있어야 받는다).
pub const OLDER_TAG: &str = "sneakernet-older";

pub struct Package {
    pub rel: String,
    pub path: std::path::PathBuf,
    pub pkg: Map<String, Value>,
    pub readme: String,
}

impl Package {
    pub fn name(&self) -> &str {
        self.pkg["name"].as_str().unwrap_or("")
    }
    pub fn version(&self) -> &str {
        self.pkg["version"].as_str().unwrap_or("")
    }
}

/// tgz 안의 package.json 과 README 내용.
pub fn manifest(rel: &str, path: &Path) -> Result<Package, Error> {
    let file_name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let cant_read = |e: String| Error::new(format!("npm tgz 를 읽지 못했습니다 {file_name}: {e}"));
    let raw = std::fs::read(path).map_err(|e| cant_read(e.to_string()))?;
    let mut data = Vec::new();
    flate2::read::MultiGzDecoder::new(&raw[..]).read_to_end(&mut data).map_err(|e| cant_read(e.to_string()))?;
    let entries = crate::tar::index(&mut std::io::Cursor::new(&data)).map_err(cant_read)?;
    let files: Vec<(String, Vec<u8>)> = entries
        .into_iter()
        .filter(|e| e.name.matches('/').count() == 1)
        .map(|e| (e.name, data[e.offset as usize..(e.offset + e.size) as usize].to_vec()))
        .collect();
    let Some((_, pkg_bytes)) = files.iter().find(|(n, _)| n.ends_with("/package.json")) else {
        return Err(Error::new(format!("tgz 안에 package.json 이 없습니다: {file_name}")));
    };
    let text = String::from_utf8(pkg_bytes.clone()).map_err(|e| cant_read(e.to_string()))?;
    let pkg: Value = serde_json::from_str(text.strip_prefix('\u{feff}').unwrap_or(&text)).map_err(|e| cant_read(e.to_string()))?;
    let Value::Object(pkg) = pkg else {
        return Err(cant_read("package.json 이 객체가 아닙니다".into()));
    };
    let readme = files
        .iter()
        .find(|(n, _)| n.split_once('/').is_some_and(|(_, f)| f.to_lowercase().starts_with("readme")))
        .map(|(_, b)| String::from_utf8_lossy(&b[..b.len().min(65536)]).to_string())
        .unwrap_or_default();
    let present = |k: &str| match pkg.get(k) {
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Null) | None => false,
        Some(_) => true,
    };
    if !present("name") || !present("version") {
        return Err(Error::new(format!("package.json 에 name / version 이 없습니다: {file_name}")));
    }
    Ok(Package { rel: rel.to_string(), path: path.to_path_buf(), pkg, readme })
}

/// 정식 버전이 같은 번호의 prerelease 보다 높다. 숫자 식별자는 숫자로, 나머지는 글자로 비교한다.
fn semver_key(version: &str) -> Vec<(u8, u128, String)> {
    let v = version.split('+').next().unwrap_or("");
    let (core, pre) = v.split_once('-').unwrap_or((v, ""));
    let num = |x: &str| if !x.is_empty() && x.bytes().all(|b| b.is_ascii_digit()) { x.parse().unwrap_or(u128::MAX) } else { 0 };
    let mut parts: Vec<&str> = core.split('.').collect();
    parts.extend(["0", "0"]);
    let mut key: Vec<(u8, u128, String)> = parts[..3].iter().map(|x| (0, num(x), String::new())).collect();
    if pre.is_empty() {
        key.push((0, 1, String::new()));
        return key;
    }
    key.push((0, 0, String::new()));
    for x in pre.split('.') {
        if !x.is_empty() && x.bytes().all(|b| b.is_ascii_digit()) {
            key.push((0, num(x), String::new()));
        } else {
            key.push((1, 0, x.to_string()));
        }
    }
    key
}

fn cmp_versions(a: &str, b: &str) -> Ordering {
    semver_key(a).cmp(&semver_key(b))
}

fn is_prerelease(v: &str) -> bool {
    v.split('+').next().unwrap_or("").contains('-')
}

pub fn packument_url(url: &str, repo: &str, name: &str) -> String {
    format!("{url}/repository/{}/{}", quote(repo, ""), quote(name, "@/").replace('/', "%2f"))
}

/// 한 패키지의 여러 버전을 낮은 버전부터 차례로 올린다. [(rel, 상태, 설명)]. 이미 있는 버전은 올리지 않는다.
pub fn publish(client: &HttpClient, url: &str, repo: &str, name: &str, mut items: Vec<Package>) -> Result<Vec<(String, &'static str, String)>, Error> {
    let doc_url = packument_url(url, repo, name);
    let r = client.get(&doc_url)?;
    if r.status == 401 || r.status == 403 {
        return Err(Error::fatal(format!("HTTP {}: 인증/권한 오류입니다. 계정과 저장소 {} 의 권한을 확인하세요.", r.status, repr(repo))));
    }
    let mut existing: HashSet<String> = HashSet::new();
    let mut latest = String::new();
    if r.status == 200
        && let Ok(doc) = serde_json::from_slice::<Value>(&r.body) {
            if let Some(v) = doc.get("versions").and_then(Value::as_object) {
                existing.extend(v.keys().cloned());
            }
            latest = doc.pointer("/dist-tags/latest").and_then(Value::as_str).unwrap_or("").to_string();
        }
    items.sort_by(|a, b| cmp_versions(a.version(), b.version()));
    let base_name = name.rsplit('/').next().unwrap_or(name);
    let mut out = Vec::new();
    for item in items {
        let version = item.version().to_string();
        if existing.contains(&version) {
            out.push((item.rel, "skipped", "이미 존재".to_string()));
            continue;
        }
        let (is_pre, latest_is_pre) = (is_prerelease(&version), is_prerelease(&latest));
        let tag = if latest.is_empty()
            || (latest_is_pre && !is_pre)
            || (is_pre == latest_is_pre && cmp_versions(&version, &latest) == Ordering::Greater)
        {
            "latest"
        } else {
            OLDER_TAG
        };
        let data = std::fs::read(&item.path).map_err(|e| Error::new(format!("{}: {e}", item.path.display())))?;
        let shasum: String = sha1::Sha1::digest(&data).iter().map(|b| format!("{b:02x}")).collect();
        let integrity = format!("sha512-{}", base64(&sha2::Sha512::digest(&data)));
        let mut manifest = item.pkg.clone();
        manifest.insert("_id".into(), json!(format!("{name}@{version}")));
        manifest.insert(
            "dist".into(),
            json!({"shasum": shasum, "integrity": integrity,
                   "tarball": format!("{url}/repository/{repo}/{name}/-/{base_name}-{version}.tgz")}),
        );
        if !item.readme.is_empty() && !manifest.contains_key("readme") {
            manifest.insert("readme".into(), json!(item.readme));
        }
        let mut payload = json!({
            "_id": name, "name": name,
            "description": item.pkg.get("description").cloned().unwrap_or(json!("")),
            "dist-tags": {tag: version},
            "versions": {version.clone(): manifest},
            "_attachments": {format!("{name}-{version}.tgz"): {
                "content_type": "application/octet-stream", "data": base64(&data), "length": data.len()}},
        });
        if !item.readme.is_empty() {
            payload["readme"] = json!(item.readme);
        }
        let raw = serde_json::to_vec(&payload).unwrap();
        let r = client.request("PUT", &doc_url, &Body::Bytes(raw), &[("Content-Type", "application/json"), ("npm-command", "publish")])?;
        let msg = first_line_200(&r.body);
        match r.status {
            200 | 201 | 204 => {
                out.push((item.rel, "uploaded", String::new()));
                existing.insert(version.clone());
                if tag == "latest" {
                    latest = version;
                }
            }
            400 | 403 | 409 if is_skip_message(&msg) => out.push((item.rel, "skipped", "재배포 금지 저장소에 이미 존재".into())),
            401 | 403 => {
                return Err(Error::fatal(format!("HTTP {}: 인증/권한 오류입니다. 계정과 저장소 {} 의 업로드 권한을 확인하세요.", r.status, repr(repo))));
            }
            404 => return Err(Error::fatal(format!("HTTP 404: 저장소 {} 를 찾을 수 없습니다.", repr(repo)))),
            s => out.push((item.rel, "failed", format!("HTTP {s} {msg}"))),
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_sort_like_semver() {
        let mut v = vec!["1.0.0", "1.0.0-rc.1", "1.0.0-rc.10", "1.0.0-rc.2", "1.0.0-beta", "0.9", "10.0.0", "2.0.0+build"];
        v.sort_by(|a, b| cmp_versions(a, b));
        assert_eq!(v, ["0.9", "1.0.0-beta", "1.0.0-rc.1", "1.0.0-rc.2", "1.0.0-rc.10", "1.0.0", "2.0.0+build", "10.0.0"]);
    }

    #[test]
    fn scoped_packument_url() {
        assert_eq!(packument_url("http://n", "npm-hosted", "@scope/pkg"), "http://n/repository/npm-hosted/@scope%2fpkg");
    }
}
