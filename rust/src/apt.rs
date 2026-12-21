//! Ubuntu(apt) 수집: Ubuntu 저장소의 색인(Packages)을 읽어 패키지와 그 종속성(.deb)을 모두 받는다.
//!
//! apt 나 dpkg 없이 Windows 에서도 돌도록 색인을 직접 해석한다. apt 처럼 같은 릴리스의 release / -updates / -security
//! 포켓을 모두 보고 가장 높은 버전을 고른다. Pre-Depends 와 Depends 는 끝까지 따라가고(이미 설치돼 있을 기본 패키지도
//! 받는다), Recommends 는 고른 경우에만 따라간다 (apt 는 저장소에 없는 Recommends 는 조용히 건너뛴다).
//!
//! .deb 는 out/_apt 에 모으고, 어느 Ubuntu 릴리스용인지 _apt/sneakernet-apt.json 에 적는다
//! (Nexus 의 apt hosted 저장소는 릴리스(distribution) 하나만 담기 때문에 업로드할 때 맞는지 확인한다).

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::io::Read;
use std::path::Path;
use std::sync::Arc;

use serde_json::{Value, json};

use crate::cache::Cache;
use crate::common::{Config, Found, Missing, Platform, Ticker, make_dir, mib, parallel, sha256_hex, strings, unique, write};
use crate::http::{self, HttpClient};
use crate::upload::repr;
use crate::{Error, envinfo, info, re};

// 번호로 적어도 알아듣도록. 표에 없는 릴리스는 코드명으로 적으면 된다.
const RELEASES: [(&str, &str); 8] = [
    ("18.04", "bionic"),
    ("20.04", "focal"),
    ("22.04", "jammy"),
    ("24.04", "noble"),
    ("24.10", "oracular"),
    ("25.04", "plucky"),
    ("25.10", "questing"),
    ("26.04", "resolute"),
];

// ------------------------------------------------------------------- 버전 비교 (dpkg 와 같은 규칙)

fn order(c: Option<&u8>) -> i32 {
    match c {
        None => 0,
        Some(c) if c.is_ascii_digit() => 0,
        Some(c) if c.is_ascii_alphabetic() => *c as i32,
        Some(b'~') => -1,
        Some(c) => *c as i32 + 256,
    }
}

fn compare_part(a: &str, b: &str) -> Ordering {
    let (mut a, mut b) = (a.as_bytes(), b.as_bytes());
    let digit = |s: &[u8]| s.first().is_some_and(u8::is_ascii_digit);
    while !a.is_empty() || !b.is_empty() {
        while (!a.is_empty() && !digit(a)) || (!b.is_empty() && !digit(b)) {
            let by = order(a.first()).cmp(&order(b.first()));
            if by != Ordering::Equal {
                return by;
            }
            a = a.get(1..).unwrap_or_default();
            b = b.get(1..).unwrap_or_default();
        }
        let number = |s: &[u8]| s.iter().take_while(|c| c.is_ascii_digit()).count();
        let (na, nb) = (number(a), number(b));
        let strip = |s: &[u8]| s.iter().take_while(|c| **c == b'0').count();
        let (x, y) = (&a[strip(&a[..na])..na], &b[strip(&b[..nb])..nb]);
        let by = x.len().cmp(&y.len()).then(x.cmp(y));
        if by != Ordering::Equal {
            return by;
        }
        (a, b) = (&a[na..], &b[nb..]);
    }
    Ordering::Equal
}

/// dpkg --compare-versions 와 같은 순서.
pub fn compare_versions(a: &str, b: &str) -> Ordering {
    fn split(v: &str) -> (u64, &str, &str) {
        let (epoch, rest) = v.split_once(':').map(|(e, r)| (e.parse().unwrap_or(0), r)).unwrap_or((0, v));
        let (upstream, revision) = rest.rsplit_once('-').unwrap_or((rest, ""));
        (epoch, upstream, revision)
    }
    let (a, b) = (split(a), split(b));
    a.0.cmp(&b.0).then_with(|| compare_part(a.1, b.1)).then_with(|| compare_part(a.2, b.2))
}

/// 의존성 하나: 이름과 버전 조건
type Relation = (String, Option<(String, String)>);

fn satisfies(version: &str, wanted: &Option<(String, String)>) -> bool {
    let Some((op, wanted)) = wanted else { return true };
    let c = compare_versions(version, wanted);
    match op.as_str() {
        "<<" => c.is_lt(),
        "<" | "<=" => c.is_le(),
        "=" => c.is_eq(),
        ">=" | ">" => c.is_ge(),
        _ => c.is_gt(),
    }
}

// ------------------------------------------------------------------------------ 입력

/// 'zip' 또는 'zip=3.0-12build2' (apt install 과 같은 형식).
pub fn parse_spec(text: &str) -> Result<(String, Option<String>), Error> {
    match re!(r"^([a-z0-9][a-z0-9+.\-]+)(?:=(\S+))?$").captures(text.trim()) {
        Some(c) => Ok((c[1].into(), c.get(2).map(|v| v.as_str().into()))),
        None => Err(Error::new(format!(
            "Ubuntu 패키지 형식이 올바르지 않습니다 (예: zip 또는 zip=3.0-12build2): {}",
            repr(text.trim())
        ))),
    }
}

/// 'jammy', '22.04', '22.04.4' → 'jammy'.
pub fn release_codename(text: Option<&str>, default: &str) -> Result<String, Error> {
    let value = text.filter(|t| !t.is_empty()).unwrap_or(default).trim().to_lowercase();
    if re!(r"^\d+\.\d+(\.\d+)?$").is_match(&value) {
        let short = value.split('.').take(2).collect::<Vec<_>>().join(".");
        return RELEASES.iter().find(|(n, _)| *n == short).map(|(_, name)| name.to_string()).ok_or_else(|| {
            Error::new(format!(
                "Ubuntu {value} 의 코드명을 모릅니다. 코드명으로 적어 주세요 (예: jammy, noble). 알고 있는 번호: {}",
                RELEASES.map(|(n, _)| n).join(", ")
            ))
        });
    }
    if !re!("^[a-z]+$").is_match(&value) {
        return Err(Error::new(format!("Ubuntu 버전 형식이 올바르지 않습니다 (예: 22.04 또는 jammy): {}", repr(&value))));
    }
    Ok(value)
}

pub struct Settings {
    mirror: String,
    ports_mirror: String,
    pub default_release: String,
    components: Vec<String>,
    pockets: Vec<String>,
}

impl Settings {
    pub fn new(cfg: &Config) -> Settings {
        let apt = cfg.data.get("apt");
        let get = |key: &str| apt.and_then(|a| a.get(key));
        let text = |key: &str, default: &str| get(key).and_then(Value::as_str).unwrap_or(default).to_string();
        let url = |key: &str, default: &str| format!("{}/", text(key, default).trim_end_matches('/'));
        let list = |key: &str, default: &[&str]| match get(key) {
            Some(v) => strings(Some(v)),
            None => default.iter().map(|s| s.to_string()).collect(),
        };
        Settings {
            mirror: url("mirror", "https://archive.ubuntu.com/ubuntu/"),
            ports_mirror: url("ports_mirror", "https://ports.ubuntu.com/ubuntu-ports/"),
            default_release: text("default_release", "jammy"),
            components: list("components", &["main", "restricted", "universe", "multiverse"]),
            pockets: list("pockets", &["", "-updates", "-security"]),
        }
    }

    fn mirror_for(&self, arch: &str) -> &str {
        if matches!(arch, "amd64" | "i386") { &self.mirror } else { &self.ports_mirror }
    }
}

// ------------------------------------------------------------------------------ 색인

#[derive(Debug, Default)]
pub struct Package {
    pub name: String,
    pub version: String,
    arch: String,
    filename: String,
    size: u64,
    sha256: String,
    mirror: String,
    depends: String, // Pre-Depends 와 Depends
    recommends: String,
    provides: Vec<(String, Option<String>)>,
}

impl std::fmt::Display for Package {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "{}={}", self.name, self.version)
    }
}

/// 'a (>= 1) | b, c' → [[(a, >= 1), b], [c]].
fn parse_relations(text: &str) -> Vec<Vec<Relation>> {
    let rx = re!(r"^([a-z0-9][a-z0-9+.\-]*)(?::[a-z0-9\-]+)?\s*(?:\(\s*(<<|<=|=|>=|>>|<|>)\s*([^)\s]+)\s*\))?");
    let one = |alt: &str| -> Option<Relation> {
        let c = rx.captures(alt.trim())?;
        Some((c[1].into(), c.get(2).map(|op| (op.as_str().into(), c[3].into()))))
    };
    text.split(',').map(|part| part.split('|').filter_map(one).collect()).filter(|alts: &Vec<_>| !alts.is_empty()).collect()
}

/// Packages 색인(deb822) → Package 목록.
fn parse_packages(text: &str, mirror: &str) -> Vec<Package> {
    let mut found = Vec::new();
    for stanza in text.split("\n\n") {
        let mut fields: HashMap<&str, String> = HashMap::new();
        let mut key = "";
        for line in stanza.lines() {
            if line.starts_with([' ', '\t']) {
                if let Some(value) = fields.get_mut(key) {
                    value.push(' ');
                    value.push_str(line.trim());
                }
                continue;
            }
            let (name, value) = line.split_once(':').unwrap_or((line, ""));
            key = name;
            if matches!(
                name,
                "Package" | "Version" | "Architecture" | "Depends" | "Pre-Depends" | "Recommends" | "Provides" | "Filename" | "Size"
                    | "SHA256"
            ) {
                fields.insert(name, value.trim().to_string());
            }
        }
        if !["Package", "Version", "Filename"].iter().all(|k| fields.contains_key(k)) {
            continue;
        }
        let mut take = |key: &str| fields.remove(key).unwrap_or_default();
        let provides = parse_relations(&take("Provides"))
            .into_iter()
            .map(|mut alts| alts.swap_remove(0))
            .map(|(name, v)| (name, v.filter(|(op, _)| op == "=").map(|(_, v)| v)))
            .collect();
        let depends: Vec<String> = [take("Pre-Depends"), take("Depends")].into_iter().filter(|d| !d.is_empty()).collect();
        found.push(Package {
            name: take("Package"),
            version: take("Version"),
            arch: take("Architecture"),
            filename: take("Filename"),
            size: take("Size").parse().unwrap_or(0),
            sha256: take("SHA256"),
            mirror: mirror.into(),
            depends: depends.join(", "),
            recommends: take("Recommends"),
            provides,
        });
    }
    found
}

/// 한 아키텍처의 패키지 색인 (릴리스의 모든 포켓과 구성 요소를 합친 것).
struct Index {
    release: String,
    arch: String,
    packages: HashMap<String, Vec<Arc<Package>>>, // 이름 → 버전마다 하나
    providers: HashMap<String, Vec<(Arc<Package>, Option<String>)>>,
}

impl Index {
    fn new(release: &str, arch: &str) -> Index {
        Index { release: release.into(), arch: arch.into(), packages: HashMap::new(), providers: HashMap::new() }
    }

    fn add(&mut self, packages: Vec<Package>) {
        for p in packages {
            let versions = self.packages.entry(p.name.clone()).or_default();
            if versions.iter().any(|v| v.version == p.version) {
                continue; // -updates 와 -security 에 같은 버전이 함께 있다
            }
            let p = Arc::new(p);
            versions.push(p.clone());
            for (name, version) in &p.provides {
                self.providers.entry(name.clone()).or_default().push((p.clone(), version.clone()));
            }
        }
    }

    /// 이 이름(실제 패키지 또는 가상 패키지)과 버전 조건을 만족하는 것들, 좋은 것부터.
    fn candidates(&self, (name, wanted): &Relation) -> Vec<Arc<Package>> {
        let real = self.packages.get(name).into_iter().flatten().filter(|p| satisfies(&p.version, wanted));
        let mut real: Vec<Arc<Package>> = real.cloned().collect();
        real.sort_by(|a, b| compare_versions(&b.version, &a.version));
        let mut newest: BTreeMap<&str, &Arc<Package>> = BTreeMap::new(); // 제공하는 패키지마다 가장 높은 버전 하나
        for (p, version) in self.providers.get(name).into_iter().flatten() {
            if !provides(version, wanted) {
                continue;
            }
            let best = newest.entry(&p.name).or_insert(p);
            if compare_versions(&p.version, &best.version).is_gt() {
                *best = p;
            }
        }
        real.extend(newest.into_values().cloned());
        real
    }

    fn place(&self) -> String {
        format!("(Ubuntu {}, {})", self.release, self.arch)
    }

    fn describe_missing(&self, name: &str, version: Option<&str>) -> String {
        let place = self.place();
        let Some(known) = self.packages.get(name) else {
            let providers: BTreeSet<&str> =
                self.providers.get(name).into_iter().flatten().map(|(p, _)| p.name.as_str()).collect();
            if providers.is_empty() {
                return format!("오류: 이런 Ubuntu 패키지는 없습니다: {name} {place}\n오류:   이름의 철자를 확인하세요.");
            }
            let shown: Vec<&str> = providers.into_iter().take(10).collect();
            return format!(
                "오류: {name} 은(는) 여러 패키지가 제공하는 가상 패키지입니다 {place}\n오류:   이 중 하나를 적어 주세요: {}",
                shown.join(", ")
            );
        };
        let version = version.unwrap_or("");
        let mut versions: Vec<&str> = known.iter().map(|p| p.version.as_str()).collect();
        versions.sort_by(|a, b| compare_versions(a, b));
        format!(
            "오류: 버전 {version} 은(는) 없습니다: {name}={version} {place}\n오류:   {name} 의 버전: {}",
            versions[versions.len().saturating_sub(8)..].join(", ")
        )
    }
}

fn provides(version: &Option<String>, wanted: &Option<(String, String)>) -> bool {
    wanted.is_none() || version.as_ref().is_some_and(|v| satisfies(v, wanted))
}

fn sha_key(sha256: &str) -> String {
    format!("sha256/{}/{sha256}", sha256.get(..2).unwrap_or("__"))
}

fn load_index(client: &HttpClient, settings: &Settings, release: &str, arch: &str, cache: &Cache) -> Result<Index, Error> {
    let mirror = settings.mirror_for(arch);
    let mut index = Index::new(release, arch);
    let bad = |code: u16, url: &str| Error::new(format!("Ubuntu 저장소에서 받지 못했습니다 (HTTP {code}): {url}"));
    for pocket in &settings.pockets {
        let base = format!("{mirror}dists/{release}{pocket}/");
        let resp = client.get(&format!("{base}Release"))?;
        match resp.status {
            200 => {}
            404 if pocket.is_empty() => {
                return Err(Error::new(format!(
                    "Ubuntu 저장소에 {release} 릴리스가 없습니다: {base}\n\
                     오류:   Ubuntu 버전(코드명)을 확인하세요. 지원이 끝난 릴리스는 old-releases.ubuntu.com 으로 \
                     옮겨지므로 repos.json 의 apt.mirror 를 바꿔야 합니다."
                )));
            }
            404 => continue,
            code => return Err(bad(code, &format!("{base}Release"))),
        }
        let text = String::from_utf8_lossy(&resp.body).to_string();
        let sums: HashMap<&str, (&str, u64)> = text
            .split_once("SHA256:")
            .map(|(_, s)| s)
            .unwrap_or(&text)
            .lines()
            .filter_map(|line| {
                let parts: Vec<&str> = line.strip_prefix(' ')?.split_whitespace().collect();
                let [sum, size, name] = parts[..] else { return None };
                (sum.len() == 64).then_some((name, (sum, size.parse().ok()?)))
            })
            .collect();
        for comp in &settings.components {
            let rel = format!("{comp}/binary-{arch}/Packages.xz");
            let Some((sum, size)) = sums.get(rel.as_str()) else { continue }; // 이 포켓에 없는 구성 요소
            // 색인은 Release 에 적힌 SHA256 으로 찾는다 (Release 는 매번 새로 받으므로 색인이 바뀌면 다시 받는다)
            let data = match cache.read("apt", &sha_key(sum)).filter(|d| sha256_hex(d) == *sum) {
                Some(data) => {
                    info!("Ubuntu 색인: {release}{pocket} {rel} (다운로드 캐시)");
                    data
                }
                None => {
                    info!("Ubuntu 색인 받는 중: {release}{pocket} {rel} ({:.1} MiB)", mib(*size));
                    let url = format!("{base}{rel}");
                    let resp = client.get(&url)?;
                    if resp.status != 200 {
                        return Err(bad(resp.status, &url));
                    }
                    if sha256_hex(&resp.body) != *sum {
                        return Err(Error::new(format!("Ubuntu 색인의 체크섬이 Release 와 다릅니다: {url}")));
                    }
                    cache.put("apt", &sha_key(sum), &resp.body);
                    resp.body
                }
            };
            let mut text = Vec::new();
            lzma_rust2::XzReader::new(&data[..], true)
                .read_to_end(&mut text)
                .map_err(|e| Error::new(format!("Ubuntu 색인의 압축을 풀지 못했습니다: {base}{rel}: {e}")))?;
            index.add(parse_packages(&String::from_utf8_lossy(&text), mirror));
        }
    }
    info!("Ubuntu {release} {arch} 색인: 패키지 {}개", index.packages.len());
    Ok(index)
}

// ------------------------------------------------------------------------------ 해석

pub struct Plan {
    pub release: String,
    pub arches: Vec<String>,
    packages: BTreeMap<String, Arc<Package>>, // Filename → Package
    pub missing: Missing,                     // 적은 것 중 저장소에 없는 것
    pub failed: Missing,                      // 종속성을 채우지 못한 것
    pub warnings: Vec<String>,
}

/// (받을 것, 적은 것 중 없는 것, 종속성을 채우지 못한 것)
fn resolve(index: &Index, specs: &[(String, Option<String>)], recommends: bool) -> (Vec<Arc<Package>>, Missing, Missing) {
    let mut chosen: Vec<Arc<Package>> = Vec::new();
    let mut seen: HashSet<(String, String)> = HashSet::new();
    let mut queue: VecDeque<(Arc<Package>, String)> = VecDeque::new();
    let mut missing = Missing::new();
    let mut failed: Vec<(String, Vec<String>)> = Vec::new();
    let mut take = |p: Arc<Package>, root: &str, chosen: &mut Vec<Arc<Package>>, queue: &mut VecDeque<_>| {
        if seen.insert((p.name.clone(), p.version.clone())) {
            chosen.push(p.clone());
            queue.push_back((p, root.to_string()));
        }
    };

    for (name, version) in specs {
        let spec = version.as_ref().map(|v| format!("{name}={v}")).unwrap_or(name.clone());
        let found = match version {
            Some(v) => index.packages.get(name).into_iter().flatten().find(|p| p.version == *v).cloned(),
            None => {
                let all = index.candidates(&(name.clone(), None));
                let names: HashSet<&str> = all.iter().map(|p| p.name.as_str()).collect();
                all.iter().find(|p| p.name == *name).or(all.first().filter(|_| names.len() == 1)).cloned()
            }
        };
        match found {
            Some(p) => take(p, &spec, &mut chosen, &mut queue),
            None => missing.push((spec, index.describe_missing(name, version.as_deref()))),
        }
    }

    while let Some((package, root)) = queue.pop_front() {
        let needed = parse_relations(&package.depends).into_iter().map(|r| (r, true));
        let optional = if recommends { parse_relations(&package.recommends) } else { Vec::new() };
        for (alts, required) in needed.chain(optional.into_iter().map(|r| (r, false))) {
            let satisfied = |(name, wanted): &Relation| {
                chosen.iter().any(|p| {
                    (p.name == *name && satisfies(&p.version, wanted))
                        || p.provides.iter().any(|(n, v)| n == name && provides(v, wanted))
                })
            };
            if alts.iter().any(satisfied) {
                continue;
            }
            if let Some(best) = alts.iter().find_map(|alt| index.candidates(alt).into_iter().next()) {
                take(best, &root, &mut chosen, &mut queue);
            } else if required {
                let shown = |(n, w): &Relation| w.as_ref().map(|(op, v)| format!("{n} ({op} {v})")).unwrap_or(n.clone());
                let why = format!("{package} 이(가) 요구하는 {}", alts.iter().map(shown).collect::<Vec<_>>().join(" | "));
                match failed.iter_mut().find(|(r, _)| *r == root) {
                    Some((_, whys)) => whys.push(why),
                    None => failed.push((root.clone(), vec![why])),
                }
            }
        }
    }
    let failed = failed
        .into_iter()
        .map(|(root, whys)| {
            let lines: String = unique(whys).iter().map(|w| format!("\n오류:   저장소에 없습니다: {w}")).collect();
            let text = format!("오류: 종속성을 모두 채우지 못했습니다: {root} {}{lines}", index.place());
            (root, text)
        })
        .collect();
    (chosen, missing, failed)
}

/// 색인을 받아 받을 .deb 목록을 정한다 (아직 받지 않는다).
pub fn plan(
    specs: &[String], release: &str, platforms: &[Platform], settings: &Settings, client: &HttpClient, recommends: bool,
    cache: &Cache,
) -> Result<Plan, Error> {
    let parsed = specs.iter().map(|s| parse_spec(s)).collect::<Result<Vec<_>, _>>()?;
    let arches = unique(platforms.iter().map(|p| p.get("apt_arch").to_string()).filter(|a| !a.is_empty()));
    if arches.is_empty() {
        return Err(Error::new(
            "Ubuntu 패키지: 선택한 대상 시스템 중 Ubuntu 용(linux-x86_64, linux-aarch64)이 없습니다.",
        ));
    }
    let mirrors = unique(arches.iter().map(|a| settings.mirror_for(a)));
    envinfo::note(format!("Ubuntu 저장소: {release}, {} ({})", arches.join(", "), mirrors.join(", ")));
    let mut plan = Plan {
        release: release.into(),
        arches,
        packages: BTreeMap::new(),
        missing: Vec::new(),
        failed: Vec::new(),
        warnings: Vec::new(),
    };
    let mut absent: Vec<(String, Vec<String>)> = Vec::new(); // 적은 것 → 아키텍처마다의 설명
    for arch in &plan.arches {
        let index = load_index(client, settings, release, arch, cache)?;
        let (packages, missing, failed) = resolve(&index, &parsed, recommends);
        plan.packages.extend(packages.into_iter().map(|p| (p.filename.clone(), p)));
        for (spec, text) in missing {
            match absent.iter_mut().find(|(s, _)| *s == spec) {
                Some((_, texts)) => texts.push(text),
                None => absent.push((spec, vec![text])),
            }
        }
        for (spec, text) in failed {
            if !plan.failed.iter().any(|(s, _)| *s == spec) {
                plan.failed.push((spec, text));
            }
        }
    }
    for (spec, texts) in absent {
        if texts.len() == plan.arches.len() {
            plan.missing.push((spec, texts[0].clone())); // 어느 아키텍처에도 없다
        } else {
            let first = |t: &String| t.lines().next().unwrap_or("").trim_start_matches("오류: ").to_string();
            plan.warnings.push(format!(
                "Ubuntu 패키지 {spec} 은(는) 일부 아키텍처에만 있습니다: {}",
                texts.iter().map(first).collect::<Vec<_>>().join(" / ")
            ));
        }
    }
    Ok(plan)
}

// --------------------------------------------------------------------------- 다운로드

fn download(client: &HttpClient, p: &Package, target: &Path, cache: &Cache) -> Result<(), String> {
    let url = format!("{}{}", p.mirror, p.filename);
    if !p.sha256.is_empty() && cache.copy_to("apt", &sha_key(&p.sha256), target) {
        return Ok(());
    }
    let mut attempt = 0;
    loop {
        attempt += 1;
        let got = http::open(&client.agent, &url).and_then(|r| match r.status() {
            200 => http::save(r, target, "sha256", |_, _| ()),
            code => Err(format!("HTTP {code}")),
        });
        let problem = match got {
            Ok(sum) if p.sha256.is_empty() || sum == p.sha256 => {
                if !p.sha256.is_empty() {
                    cache.put_file("apt", &sha_key(&p.sha256), target);
                }
                return Ok(());
            }
            Ok(_) => format!("체크섬이 색인과 다릅니다: {url}"),
            Err(e) => format!("받지 못했습니다: {url}: {e}"),
        };
        let _ = std::fs::remove_file(target);
        if attempt == 3 {
            return Err(problem);
        }
    }
}

/// out/_apt 에 .deb 를 받는다.
pub fn collect(plan: &Plan, out: &Path, client: &HttpClient, workers: usize, cache: &Cache) -> Result<Found, Error> {
    let dest = out.join("_apt");
    make_dir(&dest)?;
    let packages: Vec<&Arc<Package>> = plan.packages.values().collect();
    let total = packages.iter().map(|p| p.size).sum();
    info!("Ubuntu 패키지 {}개 받는 중 ({:.1} MiB)", packages.len(), mib(total));
    let ticker = Ticker::new("Ubuntu 패키지 받기", packages.len());
    let results = parallel(&packages, workers, |p| {
        let result = download(client, p, &dest.join(p.filename.rsplit('/').next().unwrap_or("")), cache);
        ticker.step();
        result
    });
    let names: Vec<String> = packages.iter().map(|p| format!("{p} ({})", p.arch)).collect();
    let info = json!({"release": plan.release, "architectures": plan.arches, "packages": names});
    write(&dest.join("sneakernet-apt.json"), serde_json::to_string_pretty(&info).unwrap_or_default())?;
    let count = results.iter().filter(|r| r.is_ok()).count();
    Ok(Found { count, problems: results.into_iter().filter_map(Result::err).collect(), ..Default::default() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dpkg_version_order() {
        for (low, high) in [
            ("1.0", "1.1"),
            ("1.9", "1.10"),
            ("1.0~rc1", "1.0"),
            ("1.0", "1.0a"),
            ("1.0-1", "1.0-1ubuntu1"),
            ("3.0-12build2", "3.0-12ubuntu0.1"),
            ("9.9", "1:0.1"),
            ("2.35-0ubuntu3", "2.35-0ubuntu3.1"),
            ("1.0a", "1.0+b"),
            ("1.0~~", "1.0~"),
        ] {
            assert_eq!(compare_versions(low, high), Ordering::Less, "{low} < {high}");
            assert_eq!(compare_versions(high, low), Ordering::Greater, "{high} > {low}");
        }
        assert_eq!(compare_versions("1.0", "0:1.0"), Ordering::Equal);
        assert_eq!(compare_versions("1.01", "1.1"), Ordering::Equal);
    }

    #[test]
    fn specs_and_releases() {
        assert_eq!(parse_spec("zip=3.0-12").unwrap(), ("zip".into(), Some("3.0-12".into())));
        assert_eq!(parse_spec("libstdc++6").unwrap().0, "libstdc++6");
        assert!(parse_spec("Zip Tool").is_err());
        for (text, name) in [(None, "jammy"), (Some("22.04.4"), "jammy"), (Some("24.04"), "noble"), (Some("Focal"), "focal")] {
            assert_eq!(release_codename(text, "jammy").unwrap(), name);
        }
        assert!(release_codename(Some("23.10"), "jammy").is_err());
        assert!(release_codename(Some("jammy jellyfish"), "jammy").is_err());
    }

    const PACKAGES: &str = "Package: app\nVersion: 1.0\nFilename: pool/app_1.0.deb\nDepends: mta, libx (>= 2) | liby:any\n\
        Pre-Depends: base\nRecommends: extra, nowhere\nDescription: x\n continued\n\n\
        Package: base\nVersion: 1\nFilename: pool/base.deb\n\n\
        Package: libx\nVersion: 1\nFilename: pool/libx.deb\n\n\
        Package: liby\nVersion: 5\nFilename: pool/liby.deb\n\n\
        Package: extra\nVersion: 1\nFilename: pool/extra.deb\n\n\
        Package: postfix\nVersion: 3\nFilename: pool/postfix.deb\nProvides: mta, smtp (= 2)\n\n\
        Package: exim\nVersion: 3\nFilename: pool/exim.deb\nProvides: mta\n\n\
        Package: broken\nVersion: 1\nFilename: pool/broken.deb\nDepends: gone (>= 9) | also-gone\n";

    fn index() -> Index {
        let mut index = Index::new("jammy", "amd64");
        index.add(parse_packages(PACKAGES, "http://m/"));
        index.add(parse_packages("Package: base\nVersion: 2\nFilename: pool/base2.deb\n", "http://m/"));
        index
    }

    fn names(specs: &[&str], recommends: bool) -> (Vec<String>, Missing, Missing) {
        let specs: Vec<_> = specs.iter().map(|s| parse_spec(s).unwrap()).collect();
        let (chosen, missing, failed) = resolve(&index(), &specs, recommends);
        (chosen.iter().map(|p| p.to_string()).collect(), missing, failed)
    }

    #[test]
    fn dependencies_are_followed() {
        assert_eq!(names(&["app"], false).0, ["app=1.0", "base=2", "exim=3", "liby=5"]);
        // 이미 고른 것이 채우면 다른 것을 더하지 않는다
        assert_eq!(names(&["app", "postfix"], false).0, ["app=1.0", "postfix=3", "base=2", "liby=5"]);
        let (chosen, _, failed) = names(&["app"], true); // 저장소에 없는 Recommends 는 넘어간다
        assert!(chosen.contains(&"extra=1".to_string()) && failed.is_empty());
        assert_eq!(names(&["base=1"], false).0, ["base=1"]);
        assert_eq!(names(&["smtp"], false).0, ["postfix=3"]);
    }

    #[test]
    fn what_is_not_there() {
        let (_, missing, failed) = names(&["mta", "zipp", "base=9", "broken"], false);
        assert!(missing[0].1.contains("이 중 하나를 적어 주세요: exim, postfix"));
        assert!(missing[1].1.contains("이런 Ubuntu 패키지는 없습니다: zipp (Ubuntu jammy, amd64)"));
        assert!(missing[2].1.ends_with("base 의 버전: 1, 2"));
        assert!(failed[0].1.ends_with("저장소에 없습니다: broken=1 이(가) 요구하는 gone (>= 9) | also-gone"));
    }
}
