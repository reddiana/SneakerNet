//! Docker 이미지 수집: 레지스트리 HTTP API(v2)로 직접 내려받는다. docker 프로그램은 필요 없다.
//!
//! 반입 디렉토리의 _docker/ 구조:
//!   images.json                      이미지 목록 (이름, 태그, 플랫폼별 매니페스트 digest 와 tar 파일 이름)
//!   <이름>_<태그>_<os>-<arch>.tar       이미지 하나(플랫폼 하나). `docker load -i` 로 바로 읽힌다.
//!
//! tar 는 Docker 25 이상의 `docker save` 와 같은 형식이다: OCI 이미지 레이아웃(oci-layout, index.json, blobs/sha256/<hex>)에
//! 옛 Docker 가 읽는 manifest.json 을 함께 넣는다. 레이어는 레지스트리에서 받은 압축 상태 그대로 둔다 (docker load 가 풀어 읽는다).

use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};

use crate::cache::Cache;
use crate::common::{Found, Missing, Platform, make_dir, parallel, remove_dir, replace_file, sha256_hex, unique, write, write_atomic};
use crate::docker::{INDEX_TYPES, Registry, py_dumps};
use crate::http::Body;
use crate::upload::repr;
use crate::{Error, info, re, tar};

const MANIFEST_TYPES: [&str; 2] =
    ["application/vnd.oci.image.manifest.v1+json", "application/vnd.docker.distribution.manifest.v2+json"];
const HUB: [&str; 3] = ["docker.io", "index.docker.io", "registry-1.docker.io"];

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ImageRef {
    text: String,
    registry: String,
    repo: String,
    tag: Option<String>,
    digest: Option<String>,
}

impl std::fmt::Display for ImageRef {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(&self.text)
    }
}

impl ImageRef {
    /// 'nginx:1.27', 'bitnami/redis:7.2', 'ghcr.io/org/app:1.0', 'nginx@sha256:...' 를 해석한다.
    pub fn parse(text: &str) -> Result<ImageRef, Error> {
        let (rest, digest) = text.trim().split_once('@').unwrap_or((text.trim(), ""));
        let (registry, path) = match rest.split_once('/') {
            Some((first, path)) if !path.is_empty() && (first.contains(['.', ':']) || first == "localhost") => (first, path),
            _ => ("docker.io", rest),
        };
        let (path, tag) = match path.rsplit_once(':') {
            Some((p, t)) if !t.contains('/') => (p, Some(t)),
            _ => (path, None),
        };
        let ok = !path.is_empty()
            && path.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || b"._-/".contains(&c))
            && tag.is_none_or(|t| re!(r"^\w[\w.\-]*$").is_match(t))
            && (digest.is_empty() || re!(r"^[a-z0-9]+:[a-f0-9]{32,}$").is_match(digest));
        if !ok {
            return Err(Error::new(format!(
                "Docker 이미지 형식이 올바르지 않습니다 (이름:태그 이어야 함, 예: nginx:1.27): {}",
                repr(text)
            )));
        }
        let hub = HUB.contains(&registry) && !path.contains('/');
        Ok(ImageRef {
            text: text.trim().into(),
            registry: registry.into(),
            repo: if hub { format!("library/{path}") } else { path.into() },
            tag: tag.map(str::to_string).or(digest.is_empty().then(|| "latest".into())),
            digest: Some(digest.to_string()).filter(|d| !d.is_empty()),
        })
    }

    fn hub(&self) -> bool {
        HUB.contains(&self.registry.as_str())
    }

    fn reference(&self) -> &str {
        self.digest.as_deref().or(self.tag.as_deref()).unwrap_or("latest")
    }

    /// Nexus 에 올릴 이름: 원래 레지스트리 주소는 빼고, Docker Hub 공식 이미지의 library/ 도 뺀다.
    fn name(&self) -> &str {
        self.repo.strip_prefix("library/").filter(|_| self.hub()).unwrap_or(&self.repo)
    }

    /// docker load 뒤 이미지 이름 (태그 제외). Docker Hub 이미지는 docker 가 보여 주는 짧은 이름으로.
    fn load_name(&self) -> String {
        if self.hub() { self.name().into() } else { format!("{}/{}", self.registry, self.repo) }
    }

    fn full_name(&self) -> String {
        format!("{}/{}", if self.hub() { "docker.io" } else { &self.registry }, self.repo)
    }

    fn base(&self) -> String {
        let host = if self.hub() { "registry-1.docker.io" } else { &self.registry };
        let local = matches!(host.split(':').next(), Some("localhost" | "127.0.0.1"));
        format!("{}://{host}/v2/{}", if local { "http" } else { "https" }, self.repo)
    }
}

/// 선택된 플랫폼 중 컨테이너 이미지가 있는 것 ('linux/amd64' 등). 하나도 없으면 linux/amd64.
pub fn wanted_platforms(platforms: &[Platform]) -> Vec<String> {
    let found = unique(platforms.iter().map(|p| p.get("docker_platform").to_string()).filter(|p| !p.is_empty()));
    if found.is_empty() { vec!["linux/amd64".into()] } else { found }
}

fn text<'a>(v: &'a Value, path: &str) -> &'a str {
    v.pointer(path).and_then(Value::as_str).unwrap_or("")
}

fn list(v: &Value, key: &str) -> Vec<Value> {
    v.get(key).and_then(Value::as_array).cloned().unwrap_or_default()
}

/// 매니페스트의 (내용, JSON, 종류)
fn get_manifest(reg: &Registry, image: &ImageRef, reference: &str) -> Result<(Vec<u8>, Value, String), Error> {
    let accept = [INDEX_TYPES, MANIFEST_TYPES].concat().join(", ");
    let base = image.base();
    let resp = reg.open("GET", &format!("{base}/manifests/{reference}"), &[("Accept", &accept)], &Body::Empty)?;
    let code = resp.status;
    if matches!(code, 401 | 403 | 404) {
        return Err(Error::new(format!(
            "이런 Docker 이미지는 없습니다 (또는 로그인이 필요한 비공개 이미지입니다): {image}\n\
             오류:   이름과 태그의 철자를 확인하세요. (HTTP {code}, {base})"
        )));
    }
    if code != 200 {
        return Err(Error::new(format!("Docker 이미지 정보를 받지 못했습니다 (HTTP {code}): {image}")));
    }
    let doc: Value = serde_json::from_slice(&resp.body)
        .map_err(|_| Error::new(format!("Docker 이미지 정보를 읽을 수 없습니다: {image}")))?;
    let header = resp.header("Content-Type").unwrap_or("").split(';').next().unwrap_or("").trim().to_string();
    let media = Some(text(&doc, "/mediaType").to_string()).filter(|m| !m.is_empty()).unwrap_or(header);
    Ok((resp.body, doc, media))
}

/// 직접 적은 이미지 중 레지스트리에서 찾지 못한 것 → 설명('오류:' 로 시작하는 줄들).
pub fn check_refs(images: &[ImageRef], no_proxy: bool) -> Missing {
    let mut missing = Missing::new();
    for image in images {
        let reg = Registry::new(no_proxy, None, None, 30, 1);
        if let Err(e) = get_manifest(&reg, image, image.reference()) {
            // 이어지는 줄에 이미 '오류:' 가 붙어 있기도 하다 (get_manifest)
            let line = |(i, l): (usize, &str)| match i {
                _ if l.starts_with("오류:") => l.to_string(),
                0 => format!("오류: {l}"),
                _ => format!("오류:   {l}"),
            };
            missing.push((image.to_string(), e.message.lines().enumerate().map(line).collect::<Vec<_>>().join("\n")));
        }
    }
    missing
}

fn blob_path(root: &Path, digest: &str) -> Result<PathBuf, Error> {
    let (algorithm, hex) = digest.split_once(':').unwrap_or(("", ""));
    let ok = |s: &str| !s.is_empty() && s.bytes().all(|c| c.is_ascii_alphanumeric());
    if !ok(algorithm) || !ok(hex) {
        return Err(Error::new(format!("Docker 블롭의 digest 가 이상합니다: {}", repr(digest))));
    }
    Ok(root.join("blobs").join(algorithm).join(hex))
}

struct Manifest {
    data: Vec<u8>,
    doc: Value,
    digest: String,
    media: String,
    platform: Value,
}

impl Manifest {
    fn config(&self) -> &str {
        text(&self.doc, "/config/digest")
    }

    /// 다른 곳에서 받는 레이어(Windows 기본 레이어, urls 가 있다)는 레지스트리에 없다
    fn layers(&self) -> Vec<String> {
        let here = |l: &Value| list(l, "urls").is_empty();
        list(&self.doc, "layers").iter().filter(|l| here(l)).map(|l| text(l, "/digest").to_string()).collect()
    }
}

struct Puller<'a> {
    root: &'a Path,  // _docker
    store: &'a Path, // 블롭을 모아 두는 곳
    wanted: &'a [String],
    no_proxy: bool,
    workers: usize,
    stats: Option<&'a Cache>,
}

fn platform_key(platform: &Value) -> String {
    let part = |k: &str| platform.get(k).and_then(Value::as_str).unwrap_or("None");
    format!("{}/{}", part("os"), part("architecture"))
}

impl Puller<'_> {
    /// 이미지 하나를 받아 플랫폼마다 tar 로 묶고, images.json 에 넣을 기록을 돌려준다.
    fn pull(&self, image: &ImageRef) -> Result<Value, Error> {
        let reg = Registry::new(self.no_proxy, None, None, 120, 3);
        let (data, top, media) = get_manifest(&reg, image, image.reference())?;
        let mut index_media = Value::Null;
        let mut manifests = Vec::new();
        if INDEX_TYPES.contains(&media.as_str()) || top.get("manifests").is_some() {
            index_media = json!(if media.is_empty() { INDEX_TYPES[0] } else { &media });
            let mut available = Vec::new();
            for entry in list(&top, "manifests") {
                let platform = entry.get("platform").cloned().unwrap_or(json!({}));
                let key = platform_key(&platform);
                if self.wanted.contains(&key) {
                    let digest = text(&entry, "/digest").to_string();
                    let (data, doc, _) = get_manifest(&reg, image, &digest)?;
                    if digest.split_once(':').map(|(_, h)| h) != Some(&sha256_hex(&data)) {
                        return Err(Error::new(format!("매니페스트의 체크섬이 맞지 않습니다: {image} ({key})")));
                    }
                    let media = Some(text(&entry, "/mediaType")).filter(|m| !m.is_empty()).unwrap_or(MANIFEST_TYPES[0]).into();
                    manifests.push(Manifest { data, doc, digest, media, platform });
                } else if !["", "unknown"].contains(&text(&platform, "/os")) {
                    available.push(key);
                }
            }
            if manifests.is_empty() {
                let available = unique(available).join(", ");
                return Err(Error::new(format!(
                    "{image}: 선택한 플랫폼({})용 이미지가 없습니다. 있는 플랫폼: {}",
                    self.wanted.join(", "),
                    if available.is_empty() { "없음" } else { &available }
                )));
            }
        } else {
            let digest = format!("sha256:{}", sha256_hex(&data));
            let media = if media.is_empty() { MANIFEST_TYPES[1].into() } else { media };
            manifests.push(Manifest { data, doc: top, digest, media, platform: Value::Null });
        }

        let mut blobs = Vec::new();
        for m in &manifests {
            if m.config().is_empty() {
                return Err(Error::new(format!("{image}: 지원하지 않는 옛 이미지 형식(schema 1)입니다.")));
            }
            let path = blob_path(self.store, &m.digest)?;
            write_atomic(&path, |tmp| std::fs::write(tmp, &m.data)).map_err(crate::common::io_error(&path))?;
            blobs.push(m.config().to_string());
            blobs.extend(m.layers());
        }
        let base = image.base();
        let results = parallel(&unique(blobs), self.workers.min(4), |digest| {
            let target = blob_path(self.store, digest)?;
            let hit = target.is_file();
            if !hit {
                reg.download(&format!("{base}/blobs/{digest}"), &target, digest)?;
            }
            if let Some(stats) = self.stats {
                stats.note(hit, target.metadata().map(|m| m.len()).unwrap_or(0));
            }
            Ok(())
        });
        results.into_iter().collect::<Result<Vec<()>, Error>>()?;

        let mut entries = Vec::new();
        for m in &mut manifests {
            if m.platform.is_null() {
                // 단일 매니페스트는 플랫폼을 설정 블롭에서 읽는다
                let path = blob_path(self.store, m.config())?;
                let config: Value =
                    std::fs::read(path).ok().and_then(|d| serde_json::from_slice(&d).ok()).unwrap_or_default();
                m.platform = json!({"os": config.get("os"), "architecture": config.get("architecture")});
            }
            let label = image.tag.clone().unwrap_or_else(|| {
                image.reference().split_once(':').map(|(_, h)| h.chars().take(12).collect()).unwrap_or_default()
            });
            let name = format!("{}_{label}_{}", image.name(), platform_key(&m.platform).replace('/', "-"));
            let archive = re!(r"[^\w.\-]").replace_all(&name, "_").to_string() + ".tar";
            self.write_archive(&self.root.join(&archive), m, image)?;
            entries.push(json!({"digest": m.digest, "mediaType": m.media, "platform": m.platform, "archive": archive}));
        }
        Ok(json!({"source": image.to_string(), "name": image.name(), "tag": image.tag, "index_media_type": index_media,
                  "manifests": entries}))
    }

    /// `docker load -i` 로 읽히는 tar 를 만든다 (docker save 와 같은 OCI 레이아웃 + manifest.json).
    fn write_archive(&self, path: &Path, m: &Manifest, image: &ImageRef) -> Result<(), Error> {
        let blob = |digest: &str| format!("blobs/{}", digest.replace(':', "/"));
        let mut entry = Map::new();
        entry.insert("mediaType".into(), json!(m.media));
        entry.insert("digest".into(), json!(m.digest));
        entry.insert("size".into(), json!(m.data.len()));
        let mut tags = Vec::new();
        if let Some(tag) = &image.tag {
            let names = json!({"io.containerd.image.name": format!("{}:{tag}", image.full_name()),
                               "org.opencontainers.image.ref.name": tag});
            entry.insert("annotations".into(), names);
            tags.push(format!("{}:{tag}", image.load_name()));
        }
        let index = json!({"schemaVersion": 2, "mediaType": INDEX_TYPES[0], "manifests": [entry]});
        let layers = m.layers();
        let paths: Vec<String> = layers.iter().map(|d| blob(d)).collect();
        let legacy = json!([{"Config": blob(m.config()), "RepoTags": tags, "Layers": paths}]);

        let part = path.with_extension("tar.part");
        let err = crate::common::io_error(path);
        let fill = || -> std::io::Result<()> {
            let mut out = tar::Writer::create(&part)?;
            out.directory("blobs")?;
            out.directory("blobs/sha256")?;
            out.bytes(&blob(&m.digest), &m.data)?;
            for digest in unique(std::iter::once(m.config().to_string()).chain(layers)) {
                let source = blob_path(self.store, &digest).map_err(|e| std::io::Error::other(e.message))?;
                out.file(&blob(&digest), &source)?;
            }
            out.bytes("index.json", py_dumps(&index).as_bytes())?;
            out.bytes("manifest.json", py_dumps(&legacy).as_bytes())?;
            out.bytes("oci-layout", b"{\"imageLayoutVersion\":\"1.0.0\"}")?;
            out.finish()?;
            replace_file(&part, path)
        };
        fill().map_err(err)
    }
}

/// out/_docker 에 이미지를 tar 로 모은다.
pub fn collect(
    images: &[ImageRef], out: &Path, work: &Path, platforms: &[Platform], no_proxy: bool, workers: usize, cache: &Cache,
) -> Result<Found, Error> {
    let root = out.join("_docker");
    make_dir(&root)?;
    // 이미지끼리 같은 레이어를 한 번만 받도록 모아 두는 곳. 다운로드 캐시가 있으면 그 안에 두어 다음 실행에도 쓴다
    // (블롭은 digest 로 찾고, 받을 때 digest 를 확인한다)
    let kept = cache.path("docker", "store");
    let store = kept.clone().unwrap_or_else(|| work.join("docker-blobs"));
    let wanted = wanted_platforms(platforms);
    let mut found = Found::default();
    if platforms.iter().all(|p| p.get("docker_platform").is_empty()) {
        found.warnings.push("Docker: 선택한 플랫폼에 컨테이너용이 없어 linux/amd64 이미지를 받았습니다.".into());
    }
    let puller =
        Puller { root: &root, store: &store, wanted: &wanted, no_proxy, workers, stats: kept.is_some().then_some(cache) };
    let mut records = Vec::new();
    for image in images {
        info!("Docker 이미지 받기: {image} ({})", wanted.join(", "));
        let record = puller.pull(image)?;
        for entry in list(&record, "manifests") {
            let key = platform_key(&entry["platform"]);
            if !wanted.contains(&key) {
                found.warnings.push(format!("Docker: {image} 은(는) {key} 용 이미지 하나뿐이라 그대로 받았습니다."));
            }
        }
        records.push(record);
    }
    if kept.is_none() {
        let _ = remove_dir(&store);
    }
    found.count = records.len();
    write(&root.join("images.json"), serde_json::to_string_pretty(&records).unwrap_or_default())?;
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_names() {
        let p = |t: &str| ImageRef::parse(t).unwrap();
        let nginx = p("nginx");
        assert_eq!((nginx.repo.as_str(), nginx.tag.as_deref(), nginx.name()), ("library/nginx", Some("latest"), "nginx"));
        assert_eq!(nginx.base(), "https://registry-1.docker.io/v2/library/nginx");
        let app = p("ghcr.io/org/app:1.0");
        assert_eq!((app.name(), app.load_name().as_str()), ("org/app", "ghcr.io/org/app"));
        assert_eq!(p("localhost:5000/app").base(), "http://localhost:5000/v2/app");
        assert_eq!(p("bitnami/redis:7.2").full_name(), "docker.io/bitnami/redis");
        let pinned = p(&format!("nginx@sha256:{}", "a".repeat(64)));
        assert!(pinned.tag.is_none() && pinned.reference().starts_with("sha256:"));
        for bad in ["", "Nginx", "nginx:", "nginx:a b", "nginx@sha256:x"] {
            assert!(ImageRef::parse(bad).is_err(), "{bad}");
        }
        assert!(blob_path(Path::new("s"), "sha256:../x").is_err());
    }
}
