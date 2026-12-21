//! 정규화: Maven 로컬 저장소와 Gradle 캐시를 하나의 Maven2 레이아웃 디렉토리(stage)로 합친다.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use crate::Error;
use crate::common::{Gav, copy, is_junk, make_dir, walk};

#[derive(Default)]
pub struct Stage {
    pub root: PathBuf,
    pub origins: HashMap<String, String>, // 파일 → 어디서 왔는지 (_artifacts.csv)
    pub snapshots: BTreeSet<String>,      // 건너뛴 SNAPSHOT 디렉토리
}

impl Stage {
    fn take(&mut self, src: &Path, rel: String, origin: &str) -> Result<(), Error> {
        let dest = self.root.join(&rel);
        if !dest.exists() {
            make_dir(dest.parent().unwrap_or(&self.root))?;
            copy(src, &dest)?;
            self.origins.insert(rel, origin.into());
        }
        Ok(())
    }

    pub fn import_maven(&mut self, m2: &Path) -> Result<(), Error> {
        for (rel, src) in walk(m2) {
            let parts: Vec<&str> = rel.split('/').collect();
            if parts.len() < 4 || is_junk(parts[parts.len() - 1]) {
                continue;
            }
            if parts[parts.len() - 2].ends_with("-SNAPSHOT") {
                self.snapshots.insert(parts[..parts.len() - 1].join("/"));
                continue;
            }
            self.take(&src, rel, "maven")?;
        }
        Ok(())
    }

    /// caches/modules-2/files-2.1/<group>/<artifact>/<version>/<해시>/<파일>
    pub fn import_gradle(&mut self, home: &Path) -> Result<(), Error> {
        for (rel, src) in walk(&home.join("caches").join("modules-2").join("files-2.1")) {
            let [group, artifact, version, _, name] = rel.split('/').collect::<Vec<_>>()[..] else { continue };
            if is_junk(name) {
                continue;
            }
            if version.ends_with("-SNAPSHOT") {
                self.snapshots.insert(format!("{group}/{artifact}/{version}"));
                continue;
            }
            self.take(&src, format!("{}/{artifact}/{version}/{name}", group.replace('.', "/")), "gradle")?;
        }
        Ok(())
    }
}

/// Maven 레이아웃 디렉토리를 훑어 GAV 별 파일 이름을 모은다.
pub fn scan(root: &Path) -> BTreeMap<Gav, Vec<String>> {
    let mut found: BTreeMap<Gav, Vec<String>> = BTreeMap::new();
    for (rel, _) in walk(root) {
        let parts: Vec<&str> = rel.split('/').collect();
        if parts.len() < 4 || parts[0].starts_with('_') {
            continue;
        }
        let n = parts.len();
        let (artifact, version, name) = (parts[n - 3], parts[n - 2], parts[n - 1]);
        if name.starts_with(&format!("{artifact}-{version}")) {
            found.entry(Gav::new(&parts[..n - 3].join("."), artifact, version)).or_default().push(name.into());
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::TempDir;

    fn put(root: &Path, rel: &str) {
        let p = root.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, rel).unwrap();
    }

    #[test]
    fn both_caches_become_one_layout() {
        let tmp = TempDir::new(&std::env::temp_dir(), "snk-test-").unwrap();
        let (m2, home) = (tmp.0.join("m2"), tmp.0.join("gh"));
        for name in ["lib-1.0.jar", "lib-1.0.pom", "lib-1.0.jar.sha1", "_remote.repositories", "lib-1.0.pom.lastUpdated"] {
            put(&m2, &format!("org/foo/lib/1.0/{name}"));
        }
        put(&m2, "org/foo/lib/maven-metadata-central.xml");
        let files = "caches/modules-2/files-2.1";
        put(&home, &format!("{files}/org.foo.bar/lib/1.0/aaa/lib-1.0.module"));
        put(&home, &format!("{files}/org.foo/snap/1.0-SNAPSHOT/zzz/snap-1.0-SNAPSHOT.jar"));
        let mut stage = Stage { root: tmp.0.join("stage"), ..Default::default() };
        stage.import_maven(&m2).unwrap();
        stage.import_gradle(&home).unwrap();
        let files: Vec<String> = walk(&stage.root).into_iter().map(|f| f.0).collect();
        assert_eq!(
            files,
            ["org/foo/bar/lib/1.0/lib-1.0.module", "org/foo/lib/1.0/lib-1.0.jar", "org/foo/lib/1.0/lib-1.0.pom"]
        );
        assert_eq!(stage.snapshots, BTreeSet::from(["org.foo/snap/1.0-SNAPSHOT".to_string()]));
        assert_eq!(stage.origins["org/foo/bar/lib/1.0/lib-1.0.module"], "gradle");
        let gavs: Vec<Gav> = scan(&stage.root).into_keys().collect();
        assert_eq!(gavs, [Gav::new("org.foo", "lib", "1.0"), Gav::new("org.foo.bar", "lib", "1.0")]);
    }
}
