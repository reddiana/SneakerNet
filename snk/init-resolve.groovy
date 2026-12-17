// sneakernet 용 Gradle init script.
// 모든 프로젝트의 해석 가능한 configuration(compile/runtime/test/annotationProcessor/buildscript 등)을
// 강제로 해석해서 Gradle 캐시에 모든 아티팩트를 내려받게 한다.
//
// 입력 시스템 속성:
//   bundler.out      결과 파일을 쓸 디렉토리
//   bundler.repo.N   빌드에 저장소가 하나도 선언되지 않았을 때 쓸 기본 저장소 URL (N = 0, 1, 2 ...)
//   bundler.extra.N  사용자가 추가한 저장소 URL. 빌드가 저장소를 선언했어도 뒤에 덧붙인다 (bundler.repo 에도 들어 있다)
//   bundler.proxy    다운로드 캐시 프록시 주소 (http://127.0.0.1:<포트>/). 빌드에 적힌 http(s) Maven 저장소도
//                    <프록시>/<scheme>/<host>/<path> 로 바꿔 캐시를 거치게 한다 (로그인이 필요한 저장소는 그대로 둔다)
// 출력 파일(bundler.out 아래):
//   gradle-requested.txt   요청된(탈락했을 수도 있는) 모든 g:a:v
//   gradle-direct.txt      각 configuration 루트의 직접 의존성(해석 결과 g:a:v)
//   gradle-selected.txt    해석 결과로 선택된 모든 모듈 g:a:v (requested 에서 빼면 탈락 버전)
//   gradle-unresolved.txt  해석에 실패한 의존성
//   gradle-failures.txt    configuration 해석 중 발생한 예외

import org.gradle.api.artifacts.component.ModuleComponentIdentifier
import org.gradle.api.artifacts.component.ModuleComponentSelector
import org.gradle.api.artifacts.dsl.RepositoryHandler
import org.gradle.api.artifacts.repositories.MavenArtifactRepository
import org.gradle.api.artifacts.result.ResolvedDependencyResult
import org.gradle.api.artifacts.result.UnresolvedDependencyResult

def outDir = new File(System.getProperty('bundler.out') ?: '.')
def readUrls = { String prefix ->
    def urls = []
    for (int i = 0; System.getProperty("${prefix}.${i}") != null; i++) {
        urls << System.getProperty("${prefix}.${i}")
    }
    return urls
}
def repoUrls = readUrls('bundler.repo')
def extraUrls = readUrls('bundler.extra')

def addUrls = { RepositoryHandler handler, List urls, String name ->
    urls.eachWithIndex { String u, int idx ->
        handler.maven { repo ->
            repo.name = "${name}${idx}"
            repo.url = u
            if (u.startsWith('http://')) {
                repo.allowInsecureProtocol = true
            }
        }
    }
}
def proxyBase = System.getProperty('bundler.proxy')
def proxify = { RepositoryHandler handler ->
    if (!proxyBase) return
    handler.withType(MavenArtifactRepository).configureEach { MavenArtifactRepository r ->
        try {
            def u = r.url
            if (u == null || !(u.scheme in ['http', 'https']) || u.toString().startsWith(proxyBase)) return
            // getCredentials() 는 부르기만 해도 로그인 정보를 쓰는 저장소가 되므로 내부 속성으로 본다
            def creds = null
            try { creds = r.configuredCredentials?.getOrNull() } catch (Throwable ignored) { }
            if (creds != null) return
            r.url = proxyBase + u.scheme + '/' + u.toString().substring(u.scheme.length() + 3)
            r.allowInsecureProtocol = true
        } catch (Throwable t) {
            logger.info("[bundler] 저장소 ${r.name} 은(는) 캐시를 거치지 않습니다: ${t.message}")
        }
    }
}
def addRepos = { RepositoryHandler handler -> addUrls(handler, repoUrls, 'bundler') }
def addExtra = { RepositoryHandler handler -> addUrls(handler, extraUrls, 'bundlerExtra') }

def appendLines = { String name, Collection lines ->
    if (lines.isEmpty()) return
    synchronized (outDir) {
        outDir.mkdirs()
        new File(outDir, name).withWriterAppend('UTF-8') { w -> lines.each { w.println(it) } }
    }
}

def state = [drmHasRepos: false]

gradle.settingsEvaluated { settings ->
    try {
        def pm = settings.pluginManagement.repositories
        proxify(pm)
        if (pm.isEmpty()) addRepos(pm) else addExtra(pm)
    } catch (Throwable t) {
        logger.warn("[bundler] pluginManagement 저장소 설정 실패: ${t.message}")
    }
    try {
        def drm = settings.dependencyResolutionManagement.repositories
        proxify(drm)
        state.drmHasRepos = !drm.isEmpty()
        if (state.drmHasRepos) addExtra(drm)
    } catch (Throwable ignored) {
    }
}

gradle.allprojects { project ->
    proxify(project.buildscript.repositories)
    proxify(project.repositories)
    addExtra(project.buildscript.repositories)   // buildscript 의 classpath 는 afterEvaluate 보다 먼저 해석된다
    project.afterEvaluate {
        try {
            if (!project.repositories.isEmpty()) addExtra(project.repositories)
            else if (!state.drmHasRepos) addRepos(project.repositories)
        } catch (Throwable t) {
            logger.warn("[bundler] ${project.path} 기본 저장소 설정 실패: ${t.message}")
        }
    }

    project.tasks.register('bundlerResolveAll') {
        doLast {
            def requested = new TreeSet<String>()
            def direct = new TreeSet<String>()
            def selected = new TreeSet<String>()
            def unresolved = new TreeSet<String>()
            def failures = new TreeSet<String>()

            [project.configurations, project.buildscript.configurations].each { container ->
                new ArrayList(container).each { cfg ->
                    if (!cfg.canBeResolved) return
                    logger.lifecycle("[bundler] resolving ${project.path}:${cfg.name}")   // 진행 표시용 (gradle.py 가 읽는다)
                    try {
                        def rr = cfg.incoming.resolutionResult
                        rr.allComponents.each { comp ->
                            def cid = comp.id
                            if (cid instanceof ModuleComponentIdentifier) {
                                selected << "${cid.group}:${cid.module}:${cid.version}".toString()
                            }
                        }
                        rr.allDependencies.each { dep ->
                            if (dep instanceof UnresolvedDependencyResult) {
                                unresolved << "${dep.requested.displayName} (${project.path}:${cfg.name}) : ${dep.failure.message?.readLines()?.getAt(0)}".toString()
                            }
                            def sel = dep.requested
                            if (sel instanceof ModuleComponentSelector) {
                                def vc = sel.versionConstraint
                                def ver = vc.strictVersion ?: vc.requiredVersion ?: vc.preferredVersion
                                if (ver && ver ==~ /[A-Za-z0-9_.\-]+/ && !ver.startsWith('latest.')) {
                                    requested << "${sel.group}:${sel.module}:${ver}".toString()
                                }
                            }
                        }
                        rr.root.dependencies.each { dep ->
                            if (dep instanceof ResolvedDependencyResult && dep.selected.id instanceof ModuleComponentIdentifier) {
                                def id = dep.selected.id
                                direct << "${id.group}:${id.module}:${id.version}".toString()
                            }
                        }
                        // 실제 파일 다운로드. lenient 로 계속 진행하되, 받지 못한 아티팩트는 실패로 기록한다.
                        def collection = cfg.incoming.artifactView { view -> view.lenient(true) }.artifacts
                        collection.artifacts
                        collection.failures.each { f ->
                            unresolved << "artifact (${project.path}:${cfg.name}) : ${f.message?.readLines()?.getAt(0)}".toString()
                        }
                    } catch (Throwable t) {
                        failures << "${project.path}:${cfg.name} ${t.class.simpleName}: ${t.message?.readLines()?.getAt(0)}".toString()
                    }
                }
            }

            appendLines('gradle-requested.txt', requested)
            appendLines('gradle-direct.txt', direct)
            appendLines('gradle-selected.txt', selected)
            appendLines('gradle-unresolved.txt', unresolved)
            appendLines('gradle-failures.txt', failures)
        }
    }
}
