# SneakerNet 작업 메모

## 목적
`pom.xml` / `build.gradle` / 단일 좌표(`group:artifact:version`)의 종속성을 하나의 디렉토리로 수집해 폐쇄망 Nexus 3(maven2 hosted)에 올리고,
올라간 Nexus에서 **Maven과 Gradle이 모두** 내려받을 수 있게 한다. 구현은 Rust (Windows 실행 파일 하나) + Gradle init script.
2026-12-21 에 Python 에서 Rust 로 옮겼다 (ADR 0002). 마지막 Python 버전은 태그 `python-0.7.1`. Python 은 테스트와 개발용 스크립트에만 쓴다.
같은 흐름으로 npm 패키지, PyPI 패키지, Docker 이미지도 받아 Nexus의 npm / pypi / docker hosted 저장소에 올린다 (2026-10-14 추가).
Ubuntu 패키지(.deb)도 받아 apt hosted 저장소에 올린다 (2026-12-03 추가, 사용자가 폐쇄망 Ubuntu 22.04.4 에서 zip 을 쓰려고).

## 확정된 요구사항
- 입력: 빌드 파일(`pom.xml` 또는 `build.gradle[.kts]`, 여러 개 가능, 이름 자유 - 확장자로 구분) + 단일 좌표 모드
  - 좌표는 Maven 이 찍는 `g:a:type:classifier:v` 와 Gradle `g:a:v:classifier[@ext]` 도 받는다 (2026-12-02,
    `netty-all` 이 요구하는 `netty-resolver-dns-native-macos:jar:osx-x86_64` 를 GUI 가 거부했다). `common::parse_coordinate`.
    classifier 파일은 대상 시스템과 관계없이 받는다.
- 직접 적은 것(좌표, npm/PyPI 패키지, Docker 이미지) 중 일부가 실패해도 나머지는 받고, 실패한 것만 끝에 `[실패]` 아래
  `오류:` 줄로 모아 보여 준다 (종료 코드 2, GUI 는 "Finished with some failures" 로 보고 폴더를 연다. 2026-11-30 사용자 요구).
  - 저장소에 없는 것(`collect::missing_coordinates`, 종류별 `check_specs` / `check_refs`)은 다운로드 전에 빼 둔다
    (없는 버전이면 최근 버전 목록, 없는 라이브러리면 철자 확인 안내). 적은 것이 모두 없으면 예전처럼 받기 전에 오류로 끝낸다.
  - 해석 중 실패한 좌표는 Maven `-fae` 리액터 로그(`maven::failed_modules`)와 Gradle 의 configuration 번호
    (`gradle::failed_coordinates`)로 어느 좌표인지 찾아 이유와 로그 경로를 붙인다.
    이유에 나온 "찾지 못한" 의존 좌표는 `collect::missing_dependencies` 가 모든 저장소에 직접 확인해 앞에 붙인다
    (2026-12-02, Maven 이 `in central` 만 적어 Red Hat 저장소를 안 본 것처럼 보였다. 실제로는 `commons-beanutils 1.8.3.redhat-7` 이 공개 저장소 어디에도 없다).
  - 오류 줄은 GUI에서 빨갛게 보이도록 모두 `오류:`로 시작한다.
- 빌드 파일 해석이 실패하면 `collect::explain_failure`가 Maven/Gradle 로그에서 "찾지 못한" 좌표(`not_found_gavs`)와
  pom에 버전까지 적힌 좌표(`pom_literal_gavs`, Maven은 첫 실패만 알려 주므로)를 저장소에 직접 확인해 같은 형식으로 보여 준다
  (파일의 줄 번호 포함). 저장소에 없는 것이 확인되지 않으면 원래 오류(로그 끝부분)를 그대로 낸다.
- Nexus는 범용 저장소: 어느 도구로 입력하든 Maven/Gradle 양쪽에서 해석되도록 최대한 보강
- 저장소: Maven Central, Google, Gradle Plugin Portal, Red Hat GA (SNAPSHOT, 사내 저장소 제외)
  - Red Hat GA 는 2026-12-01 사용자 요구로 추가 (`commons-digester:commons-digester:2.1.0.redhat-00004` 처럼 `.redhat-` 버전은 Central 에 없다)
  - 그 밖의 저장소는 사용자가 더한다 (2026-12-08 사용자 요구): `--maven-repo URL`, GUI Maven / Gradle Step 1 의
    `Extra repositories` 칸 (설정 화면은 따로 없다. 칸의 위치와 형식은 내가 정했다). 로그인 없는 곳만.
    기본 저장소 뒤에 붙고, Gradle 은 빌드가 `repositories` 를 선언했어도 덧붙인다 (`bundler.extra.N`).
- 플랫폼: `linux-x86_64`, `windows-x86_64` (`--platforms`로 확장)
- 수집 파일: jar, pom, `.module`, 탈락 버전의 POM/jar (sources, javadoc, Gradle Wrapper 제외)
- 반입: 매번 전체 반입, 체크섬 매니페스트/증분/라이선스 점검 없음 (`_artifacts.csv`만 동봉)
- npm / PyPI / Docker (2026-10-14, 입력 형식과 GUI 배치는 사용자 확인 없이 내가 정했다. 사용자가 보고 바꿀 수 있다)
  - 입력: npm 은 `package-lock.json`/`package.json`(`.json`) + `이름@버전`, PyPI 는 `requirements.txt`(`.txt`) + `이름==버전`,
    Docker 는 `이름:태그`. 직접 적은 것이 저장소에 없으면 Maven 좌표와 같은 형식의 `오류:` 로 다운로드 전에 끝낸다.
  - 반입 디렉토리의 `_npm/`, `_pypi/`, `_docker/` 에 둔다 (`_` 로 시작해 Maven 업로드 대상과 섞이지 않는다).
  - upload 는 폴더에 들어 있는 종류마다 대상(`--repo`, `--npm-repo`, `--pypi-repo`, `--docker-url`)이 있어야 하고, 없으면 올리기 전에 오류. `--kinds` 로 고른 종류만 올리면 나머지 대상은 필요 없다.
  - PyPI 는 wheel 만 (대상 플랫폼 × `--python-versions`), Docker 는 linux 이미지만. docker 프로그램은 쓰지 않는다.
  - Docker 이미지는 `docker load -i` 로 바로 읽히는 tar 로 받는다 (사용자 요구, 2026-10-14). 이미지×플랫폼마다
    `_docker/<이름>_<태그>_<os>-<arch>.tar` 하나, 형식은 Docker 25+ `docker save` 와 같다 (OCI 레이아웃 + manifest.json).
    업로드도 이 tar 에서 블롭을 꺼내 올린다. 이 PC 에 docker 가 없어 실제 `docker load` 는 해 보지 못했고,
    `tests/helpers.py` 의 `check_docker_archive` 가 docker load 의 검사(diff_ids, digest)를 흉내 낸다.
  - verify 는 Maven / Gradle 만 한다.
- Ubuntu (apt) (2026-12-03, 사용자 요구: "종속성이 있으면 모두 다운로드")
  - 입력: `--apt 이름[=버전]` + `--ubuntu-release` (코드명 또는 22.04 / 22.04.4). 기본 릴리스는 사용자의 22.04 → `jammy`.
  - apt 없이 `apt.rs` 가 Ubuntu 저장소의 Release / Packages.xz 를 읽어 dpkg 규칙으로 해석한다. Pre-Depends + Depends 는
    libc6 같은 기본 패키지까지 모두 받고, Recommends 는 `--apt-recommends` 일 때만 (이 기본값은 내가 정했다).
  - Nexus apt hosted 는 릴리스 하나만 담는다. 저장소 이름에 코드명을 넣는다 (`apt-jammy`, 사용자 제안, GUI 기본값).
    업로드 전에 저장소의 Distribution 이 `_apt/sneakernet-apt.json` 의 릴리스와 다르면 멈춘다.
- 단계: collect → upload → verify (업로드/검증은 폐쇄망에서 설치 없이 동작)
- 실행 준비물 줄이기 (2026-12-01, `docs/adr/0001-reduce-prerequisites.md`; 동료 PC에는 도구가 설치돼 있지 않다)
  - dist zip(프로그램 배포용, `python make_dist.py`)과 transfer zip(폐쇄망 반입용)은 `sneakernet.exe` 하나와
    `READ ME FIRST.txt` 이고, transfer zip 에는 `bundle/` 이 더 있다. bat 도 Python 도 없다.
    문서에서는 이 영어 이름을 쓴다 (2026-12-01 사용자 요구, release 파일 이름과 맞춤). dist zip 은 `v<버전>` 태그를 push 하면
    `.github/workflows/release.yml` 이 빌드해 GitHub Release 에 `sneakernet-<버전>-dist.zip` 으로 올린다.
  - Step 1 은 없는 JDK / Maven / Gradle / Node / Python(pip 용)을 받는다. 순서: 명시한 실행 파일 → 지정한 버전 → 설치된 것 → 기본 버전.
    GUI 에서 버전 칸을 채우면 그 도구의 실행 파일 경로는 넘기지 않는다. Step 3 은 받지 않는다.
  - 개발 중의 세부 결정은 ADR 0001 의 표에 있다 (사용자가 맡겼고, 사용자가 보고 바꿀 수 있다).
- Rust 전환 (2026-12-18 사용자 결정, 목적: 반입 zip 용량. `docs/adr/0002-rust-rewrite.md`). 2026-12-21 "시제품 없이 끝까지 진행하세요" 에
  따라 전부 옮기고 Python 코드를 지웠다. 프로그램 크기 약 20 MB → 1.1 MB (zip).
  "테스트를 충분히 확보하고 진행" 이 사용자 요구다: 기능을 바꾸기 전에 그 기능의 CLI / GUI 테스트부터 확인한다.
- GUI (사용자 요구로 확정된 것)
  - 화면 문구는 영어. 설명 없이 쓸 수 있도록 탭마다 안내문, 입력란마다 회색 설명을 둔다. 새 입력란을 추가할 때도 지킨다.
  - 최상위 탭이 종류(Maven / Gradle, npm, Python, Docker), 그 안에 Step 탭 (2026-10-20 사용자 요구). 각 Step 에는 그 종류에
    필요한 칸만 둔다. Step 3 은 Maven / Gradle 에만. Step 1 은 그 종류만 받고, Step 2 는 `upload --kinds <종류>` 로 그 종류만 올린다.
    transfer zip 에서 실행하면 `bundle_kind` 로 폴더에 든 종류의 탭을 연다.
  - Step 1: `Start download`는 라이브러리를 "다운로드" 폴더의 새 폴더(`sneakernet-<날짜_시각>`)에 받기만 한다 (위치를 묻지 않고,
    zip도 만들지 않는다). zip은 `Create transfer zip...` 버튼을 눌렀을 때만 만들고, 그때 저장 위치(USB 등)를 묻는다.
    이번 실행에서 받은 것이 없으면 이전 다운로드 폴더를 먼저 고르게 한다.
    다운로드가 끝나면 그 폴더를 탐색기로 연다. Docker 이미지만 받았으면 `_docker` 폴더를 연다 (tar 만 가져가면 되어 zip 이 필요 없다).
    zip이 만들어지면 그 폴더를 파일 탐색기로 연다 (zip 선택 상태).
    (다운로드 후 자동 zip 생성 + 위치 입력란 방식은 한 번 만들었다가 사용자가 되돌렸다. 다시 제안하지 말 것.)
  - Nexus 주소/저장소/계정과 zip 위치는 `%APPDATA%\sneakernet\settings.json`에 저장. 비밀번호는 저장하지 않는다.
  - transfer zip 의 `sneakernet.exe` 는 Step 2 탭부터 연다 (옆에 `_artifacts.csv` 가 있는 폴더가 있을 때). dist zip 은 Step 1 부터.
  - 로그창은 가로 스크롤 없이 줄바꿈.
  - Step 탭 내용은 창에 다 들어가지 않으면 세로 스크롤된다 (`gui/page.rs`, 2026-12-14 advanced options 가 창 밖으로 나가
    설정할 수 없다는 사용자 보고). 로그창은 최소 8줄을 먼저 차지하고 남는 높이도 갖는다.
  - 창 제목과 오른쪽 위에 `Version <번호> (build <커밋>, <날짜>)` 를 보인다 (2026-12-01 사용자 요구, `version_text`).
    버전은 `rust/Cargo.toml` 의 `version` (0.7.1 까지는 Python 코드에 있었다). 같은 번호 안의 빌드는 커밋으로 구분한다.
    main 에 머지할 때마다 내가 판단해 올린다 (2026-12-01 사용자 지시): 버그 수정은 셋째 자리, 기능 추가나 동작 변경은
    둘째 자리. 문서·테스트만 바뀌면 올리지 않는다. 0.2.0 = POM 전용 좌표 수정 + npm publish 방식 업로드.
    0.2.1 = 동봉 Python 에서 설치 프로그램(exe), NEWS.txt, ensurepip, _test* 제외.
    0.3.0 = 기본 저장소에 Red Hat GA 추가.
    0.3.1 = 좌표 해석 실패 때 요구하는 좌표가 모든 저장소에 없는지 확인해 알려 줌.
    0.4.0 = classifier / type 이 붙은 좌표 입력.
    0.5.0 = Ubuntu(apt) 패키지 수집과 apt hosted 업로드.
    0.5.1 = 없는 Docker 이미지 안내 줄에 `오류:` 가 두 번 붙던 것 수정.
    0.6.0 = Maven 저장소 추가 (`--maven-repo`, `Extra repositories` 칸).
    0.6.1 = Gradle 이 지원하지 않는 새 JDK 면 JDK 17 로 다시 실행.
    0.6.2 = Step 탭 세로 스크롤 (advanced options 가 창 밖으로 나가던 것).
    0.6.3 = mvn / gradle / npm 을 창 없이 실행 (창이 닫히면 0xC000013A 로 죽던 것).
    0.7.0 = 다운로드 캐시.
    0.7.1 = 보강 / 캐시가 같은 파일을 여러 스레드에서 동시에 쓸 때 Windows 에서 WinError 5 로 실패하던 것.
    0.8.0 = Rust 로 전환. zip 에서 Python 과 bat 이 없어지고 `sneakernet.exe` 로 실행
    (처음의 `Start sneakernet.exe` 는 공백이 이상하다고 해 2026-12-21 사용자 의견대로 바꿨고, 화면과 CLI 두 파일도 하나로 합쳤다).
  - 고른 탭은 칠해서 보인다 (종류 탭 파랑, Step 탭 초록, 흰 굵은 글씨. 2026-12-01 사용자 요구, `gui/main.rs` 의 owner-draw 탭).

## 구조
- **`docs/architecture.md` 를 먼저 읽는다** (2026-12-21 사용자 요구: 오픈소스이기도 하고 다음 세션의 디버깅·기능 개선에 도움이 되게).
  구조와 이유, 화면과 CLI 의 약속, 고칠 때 볼 곳, 문제를 쫓는 순서. 구조를 바꾸면 함께 고친다. 아래는 파일 목록 요약이다.
- `rust/` 크레이트 하나에서 `sneakernet.exe` 하나가 나온다. 인자가 없으면 화면, 있으면 CLI.
  화면용(subsystem windows) exe 라 PowerShell 은 끝나기를 기다리지 않는다. 시험할 때는 `Start-Process -Wait -NoNewWindow` 나 `| Out-Host` 를 쓴다.
  - `lib.rs`(`cli_main`) CLI. `cli.rs` 인자 해석, `common.rs` 좌표·설정·플랫폼·진행 표시
  - `src/gui/` exe 의 시작점(`main`)과 화면. Win32 를 직접 쓴다. 자기 자신을 하위 프로세스로 실행하고 출력을 로그창에 보인다
    - `main.rs` 시작점, 화면 구성과 실행, `page.rs` Step 탭의 배치와 스크롤, `win.rs` Win32 감싸기, `files.rs` 설정·폴더/도구 찾기(`find_bundle`, `find_tool`)·transfer zip
    - 같은 이름의 칸(Nexus 주소 등)은 모든 탭에서 함께 바뀐다 (`Shared`)
    - 명령줄이 8000자를 넘으면 인자를 임시 파일에 적어 `--args-file` 로 넘긴다 (2026-12-01, 좌표 581개에서 Windows 명령줄 한도로 먹통)
  - collect: `collect.rs`(진입점, 실패 설명) → `maven.rs`, `gradle.rs`, `stage.rs`(캐시를 Maven2 레이아웃으로), `enrich.rs`(보강),
    `npm_fetch.rs`, `pypi.rs` + `pip_target.py`(대상 플랫폼의 환경 마커로 `pip download`), `apt.rs`, `docker_pull.rs`
  - upload: `upload.rs`, `npm.rs`, `docker.rs`. verify: `verify.rs`
  - `init-resolve.groovy` 모든 resolvable configuration 강제 해석, `init-nexus.groovy` verify 용 저장소 바꿔치기 (exe 에 들어 있다)
  - `http.rs`(재시도), `proxy.rs`(환경 변수, 없으면 Windows 설정), `proc.rs`(자식 프로세스, 인증서 / JDK 재실행), `zip.rs`, `tar.rs`, `pom.rs`
  - `tools.rs` 도구 찾기와 자동 받기 (`%LOCALAPPDATA%\sneakernet\tools`, 시험할 때는 `SNEAKERNET_TOOLS_DIR`)
  - `envinfo.rs` 로그에 남기는 버전 정보 (2026-12-01 사용자 요구: 복사한 로그만 받아 문제를 파악할 수 있게). 새 외부 도구나
    서버를 쓰면 `envinfo::tool` / `envinfo::note` 로 버전을 남긴다. 실패하면 끝에 모아 다시 찍는다 (비밀번호 가림).
    커밋은 `build.rs` 가 빌드할 때 넣는다.
- `make_dist.py` dist zip (빌드한 exe 와 README 를 묶는다)
- `upload --dry-run` (GUI `Trial run`) 은 접속, 로그인, 저장소(Docker 는 `/v2/` 접속과 로그인)를 확인하고 올리지 않는다
  (2026-12-01 사용자 요구). 업로드 권한은 확인하지 못한다. "401 이 아니면 로그인 성공"은
  Nexus 가 틀린 계정에 401 을 준다는 전제이며 **실제 Nexus 로는 아직 확인하지 않았다** (가짜 서버로만 시험).
  실제 업로드의 사전 확인은 목록 조회가 401/403 이면 경고만 한다.
- 다운로드 캐시 (2026-12-17 사용자 요구: 전에 받은 모듈을 다시 받느라 오래 걸린다). `cache.rs`, 명세 3.12.
  `%LOCALAPPDATA%\sneakernet\cache` (`--cache-dir`, 끄기 `--no-cache`, GUI 고급 옵션 `Download everything again`).
  반입 폴더에는 이번 것만 들어가야 해서 캐시를 m2 / gradle-home 으로 쓰지 않고, mvn / gradle 은 127.0.0.1 의
  캐시 프록시(`MavenProxy`)를 저장소로 본다. 빌드 파일에 적힌 저장소도 init script 의 `proxify` 가 프록시로 바꾼다.
  404 는 캐시하지 않는다. pom.xml 의 `<repositories>` 는 프록시를 거치지 않는다. PyPI 는 pip 자체 캐시. 위치·기본값·GUI 는 내가 정했다.
  테스트는 `tests/__init__.py` 가 프로세스마다 빈 캐시(`SNEAKERNET_CACHE_DIR`)를 준다.
- `repos.json` (exe 에 들어 있다. `sneakernet.exe` 옆에 두면 그것을 쓴다) 저장소, 플랫폼, `native_hints`, `tools`(기본 버전과 받는 곳) 설정. `npm_registry`, `pypi_index`, 플랫폼별 `pip_platforms` / `docker_platform` 도 여기 있다.
- `docs/specification.md` 기능 동작 명세 (2026-12-01 사용자 요청). 동작을 바꾸면 함께 고친다.
- `docs/user-guide/SneakerNet-사용-안내.md` 동료용 사용 안내, md 한 파일 + `images/` (2026-12-04 사용자 요청, 폐쇄망 Obsidian 에 올려 공유). 그림(`images/*.svg`)은
  화면 캡처가 아니라 `python tools/render_gui_screens.py` 가 숨겨 띄운 GUI 의 컨트롤을 읽어 그린 SVG 다. GUI 화면을 바꾸면 다시 그리고 문서도 고친다.
  로그창 예시는 `tools/screen_logs/*.log` (실제 실행 로그에서 경로만 바꾼 것). 장 사이는 링크 없이 "(2장)" 처럼 적는다.
  인라인 코드를 `=` 로 시작하지 않는다 (Obsidian Dataview 가 쿼리로 읽어 PARSING FAILED, 2026-12-04).
- `tests/` 빌드한 exe 를 띄워 가짜 저장소 / 가짜 Nexus / 가짜 mvn 을 상대로 시험하는 end-to-end 테스트 (Python). 단위 테스트는 Rust 의 `#[test]`
  - `tests/test_gui.py` + `gui_driver.py` 화면: 창을 숨겨 띄우고(ctypes, 창 메시지) 칸을 채우고 단추를 누른다
  - `tests/test_console.py` 진짜 콘솔에서 직접 실행할 때의 출력
  - 탐색기를 여는 코드는 `explorer_allowed()` 를 본다. 빠뜨리면 테스트마다 사용자의 화면에 탐색기 창이 쌓인다 (2026-12-21, 13개가 CPU 를 다 썼다).
  - `tests/test_apt.py` Ubuntu (`build_fake_ubuntu` 가짜 저장소, 가짜 Nexus 의 apt distribution)
  - `tests/test_packages.py` npm / PyPI / Docker (가짜 npm 저장소, 가짜 PyPI 색인 + 실제 pip, `FakeRegistry`)
- 좌표 모드의 Gradle configuration 에는 java 런타임 속성(Usage, Category, LibraryElements, Bundling, TargetJvmEnvironment)을
  준다. 속성이 없으면 guava 처럼 .module 에 jre/android 변형이 있는 라이브러리를 고르지 못해 실패한다 (2026-11-30, selenium-java 에서 발견).
- jar 가 없는 좌표(parent / BOM, packaging pom)는 Maven 에 `<type>pom</type>`, Gradle 에 `platform(...)` 으로 넘긴다.
  packaging 은 다운로드 전 존재 확인(`collect::missing_coordinates`)에서 POM 을 받아 읽는다.
  2026-12-01 좌표 581개 중 parent / BOM 231개가 `Could not find artifact ...:jar` 로 실패로 나왔고, Gradle 은 junit-bom 처럼
  .module 에 platform 변형만 있는 BOM 에서 실패했다. 수정 후 실제 mvn / gradle 로는 좌표 4개만 확인했다 (581개 전체는 다시 돌려 보지 않음).
- npm `이름@버전` 은 패키지마다 따로 lock 을 만든다 (동시에 4개). 한 package.json 에 모으면 같은 패키지의 다른 메이저 버전이
  peer 의존성으로 충돌한다 (@babel 7/8). npm 을 돌리기 전에 npm 설정의 프록시에 TCP 로 닿는지 먼저 보고, 안 닿으면
  바로 프록시 없이 실행한다 (안 그러면 fetch-timeout 5분 × 재시도로 수십 분 동안 아무 출력 없이 멈춘다).
- 진행 표시 (2026-11-30 사용자 요구): `common::Progress` 를 `proc.rs` 의 실행 함수에 넘기면 3초마다 로그를 읽어
  "좌표 k/N 완료, 지금: <좌표> (받은 크기, 경과 시간)" 을 INFO 로 찍는다. Maven 은 리액터의 `Building m<번호>` 줄,
  Gradle 은 init script 가 찍는 `[bundler] resolving ::c<번호>` 줄을 읽는다. 받은 크기는 m2 / gradle-home 캐시 크기의 증가분이다.
  전체 크기는 해석이 끝나기 전에는 알 수 없어 보여 주지 않는다. npm 은 패키지별 해석과 다운로드 10% 마다 찍는다.
  mvn/gradle 밖에서 오래 도는 곳(다운로드 전 좌표 존재 확인, 보강)은 `common::Ticker` 로 10초마다 "k/N 완료" 를 찍는다
  (2026-12-01, 좌표 581개가 멈춘 것처럼 보인다는 사용자 보고. 존재 확인은 이때 8개 병렬로 바꿨다).
- 회사 SSL 검사가 있으면 Python(Windows 인증서 저장소)은 되는데 Java 는 `PKIX path building failed` 로 실패한다.
  `proc.rs`(mvn/gradle 실행)가 이를 보면 `-Djavax.net.ssl.trustStoreType=Windows-ROOT` 를 넣어 다시 실행하고,
  이후 실행에는 처음부터 넣는다 (대비용, 실제 SSL 검사 환경에서는 아직 시험하지 못했다).
  2026-12-01 동료 PC 의 같은 오류는 자동 JDK 선택 전 버전이 설치된 Java 1.7 을 써서 생긴 것이었다
  (Java 1.8 + 권장 Maven 으로 올리자 해결). 지금은 `tools.MIN_JAVA` 미만이면 JDK 17 을 받아 쓴다.
- 반대로 JDK 가 Gradle 판보다 새것이면 build script 컴파일에서 `Unsupported class file major version 71` 로 죽는다
  (2026-12-14, Gradle 9.1.0 + Zulu JDK 27, 다른 PC 의 로그). Gradle 버전별 최대 JDK 표는 두지 않고, `proc.rs` 가
  이 오류를 보면 collect 가 정해 둔 기본 JDK 로 다시 실행한다.
  가짜 gradle 로만 시험했다 (이 PC 에는 JDK 27 / Gradle 9.1 이 없다).
- GUI 가 띄운 CLI 에는 콘솔이 없어, 자식을 그냥 띄우면 실행마다 새 콘솔 창(Windows 11 은 Windows Terminal)이 열리고
  그 창이 닫히면 자식이 0xC000013A(3221225786)로 출력 없이 죽는다 (2026-12-16, Gradle / Maven 에서 재현).
  자식 프로세스는 모두 `proc::command` (창 없음 + 빈 stdin) 로 띄운다. 새로 띄우는 것도 지킨다.
- `tests/data/pom.xml`, `tests/data/mvn_build_result.txt` 는 테스트가 아니라 사용자가 문제 분석용으로 넣어 둔 자료다.

## 테스트
- 먼저 빌드한다. 테스트는 `rust/target/release/sneakernet.exe` 를 띄운다 (`SNEAKERNET_CLI` 로 바꿀 수 있다).
- `run_tests.py` 는 테스트 메서드마다 프로세스 하나로 동시에 돌린다 (2026-12-02).
  가장 느린 Gradle verify 테스트(약 100초)가 전체 시간을 정한다. 새 테스트도 빈 포트, 각자의 임시 폴더를 써야 한다.
```bash
export PATH="$HOME/.rustup/toolchains/stable-x86_64-pc-windows-gnu/bin:$PATH"
(cd rust && cargo build --release && cargo test)
python run_tests.py                         # 전체, 동시에 8개씩 약 4분 (gradle 필요; Gradle 9 는 JDK 17+)
python run_tests.py test_gui -j 5           # 이름에 이 글자가 든 것만
```

## 실제 환경에서 확인한 것 (2026-10-13, Windows 11, Maven 3.9.16, Gradle 9.8, JDK 17, Python 3.15)
- 실제 `mvn`으로 `samples/pom.xml` collect 통과. `parse_tree`는 실제 `tree -Dverbose` 출력(충돌 포함)과 맞는다.
- 실제 Gradle로 `samples/build.gradle` collect 통과 (106초, 491 GAV).
- 네이티브: netty epoll/tcnative, JavaFX 좌표에서 linux/windows classifier 파일 수집 확인.
- JDK 12+ 에서 Maven에 `-Dos.name`을 다른 OS로 주면 첫 HTTP 연결에서 죽는다(`jdk/net/LinuxSocketOptions`).
  `maven.rs` 가 이를 감지해 `os.name`/`os.arch` 없이 재실행한다. 이때 `<os>` 프로필은 호스트 기준이다. Gradle 쪽은 문제없었다.
- 오래된 POM의 HTML 엔티티(`&oslash;` 등)는 `pom.rs` 가 숫자 참조로 바꿔 다시 읽는다.
- 실제 Nexus 3(사용자의 폐쇄망)에 `upload` 통과 (810개 업로드, 실패 0).
- 사용자의 실제 프로젝트(Keycloak 23.0.0 의존 `basic-auth-flow`) pom으로 collect 통과 (648 GAV, 문제/경고 없음).
- GUI: 코드로 구동해 실제 수집, zip 생성, zip을 풀어 bat 실행(`--step 2`)까지 확인.

## 실제 환경에서 확인한 것 (2026-10-14, npm 11.19, pip 26.2.1)
- 실제 npm 저장소: `--npm esbuild@0.21.5` 로 lock 생성 후 linux-x64 / win32-x64 것만 받음.
- 실제 PyPI: Windows PC 에서 linux + windows, Python 3.12 대상으로 `pywin32; sys_platform == 'win32'` 는 windows 용만,
  `uvloop; sys_platform != 'win32'` 는 linux 용만, click 의 colorama 는 windows 쪽에서만 받음 (마커 바꿔치기 동작).
- 실제 Docker Hub: `hello-world:latest`, `alpine:3.20`, `nginx:1.27-alpine` 의 linux/amd64 를 받음 (토큰 인증, 블롭 리다이렉트).
  만든 tar 는 `check_docker_archive` 통과, 가짜 레지스트리로 push 도 통과.
- 이 PC 의 npm 설정(.npmrc)에는 지금 네트워크에서 닿지 않는 프록시가 들어 있다. `npm_fetch.rs` 가 네트워크 오류를 보면 프록시 없이 다시 실행한다.
  Python(urllib, pip)은 프록시 없이 바로 나간다.

## 실제 환경에서 확인한 것 (2026-12-01, Python 3.15.2)
- 설치된 도구가 안 보이는 환경에서 실제 collect: JDK 17(Temurin), Maven 3.9.16, Gradle 9.8.0, Node 26.14.0 을 받아
  `samples/pom.xml` (491 GAV), npm, PyPI 수집 통과.

## 실제 환경에서 확인한 것 (2026-12-03)
- 실제 Ubuntu 저장소(archive.ubuntu.com, HTTPS)에서 jammy amd64 `--apt zip`: 색인 122646개 34초, .deb 6개(zip, libc6, libbz2-1.0,
  libcrypt1, libgcc-s1, gcc-12-base) SHA256 확인. 실제 Nexus 업로드와 `apt install` 은 아직 (아래 0).

## 실제 환경에서 확인한 것 (2026-12-21, Rust 로 바꾼 뒤)
- 실제 저장소: `samples/pom.xml` 과 좌표 3개(실제 mvn / gradle), npm esbuild, PyPI(Python 자동 받기 포함), Ubuntu jammy `zip`,
  Docker hello-world / alpine. 실제 Nexus 는 아직.

## 아직 검증하지 못한 것 (이어서 할 일)
- **먼저: 폐쇄망 PC 에서 `sneakernet.exe` 실행 (서명 없는 exe 를 백신·보안 정책이 막지 않는지, 반입 검사 통과)과
  Rust 로 바꾼 뒤의 실제 Nexus 업로드.** 사용자가 확인해야 한다. 막히면 태그 `python-0.7.1` 로 돌아갈 수 있다.
  개발 PC(AhnLab V3)에서도 새로 복사한 exe 가 `Permission denied` 로 막히거나 2분 가까이 멈춘 일이 있었다 (2026-12-21, PC 보안 솔루션으로 보이며 사용자가 승인함, ADR 0002).
  다른 PC 에서도 처음 실행할 때 승인이 필요할 수 있다.
  동료 PC 에서 도구 배포처에 접속되는지도 확인하지 못했다. 새 화면은 2026-12-21 사용자가 개발 PC 에서 보고 확인했다.
- `.github/workflows/release.yml` 의 Rust 빌드는 아직 한 번도 돌지 않았다 (push 전). 처음 태그를 push 하기 전에 Actions 에서
  직접 실행(workflow_dispatch)해 zip 이 만들어지는지 본다.
테스트에서 `mvn`은 스텁(`tests/helpers.py`의 `FAKE_MVN`)이다.
0. **Ubuntu .deb 를 실제 Nexus 3.80 apt hosted 에 올리는 것** (components API `apt.asset` 응답 코드, 이미 있을 때 문구,
   `/service/rest/v1/repositories/apt/hosted/<이름>` 의 `apt.distribution`, Ubuntu 의 `apt update` / `apt install zip`).
   사용자가 Nexus 에 `apt-jammy` 를 만드는 중이다 (GPG 키는 만들었다).
0. **PyPI / Docker 를 실제 Nexus 에 올리는 것.** 가짜 서버로만 시험했다. 확인할 것: `pypi.asset` 필드와 응답 코드,
   Docker 커넥터에 Basic 인증으로 올라가는지, Nexus 가 새로 만든 index 를 받아 주는지, 받은 tar 가 실제 `docker load` 로 읽히는지.
   npm 은 2026-11-30 사용자의 폐쇄망 Nexus 에서 확인했다: 219개 중 업로드 196, 건너뜀 23, 실패 0.
   건너뛴 것은 이미 있던 jspdf 4.2.1 묶음 등이며, 실제 Nexus 의 400 문구가 건너뛰기 판정(`upload.rs`)에 맞았다.
   그런데 components API 로 올린 npm 은 Nexus 메타데이터가 없어 Nexus 에서 작업을 돌려야 했다는 보고가 있어 (2026-12-01),
   `npm publish` 와 같은 방식(`npm.rs`: 패키지 정보 + base64 tgz 를 `PUT /repository/<repo>/<이름>`)으로
   바꿨다. **실제 Nexus 로는 아직 확인하지 않았다** (가짜 서버로만 시험). 이미 있는 버전은 GET 으로 보고 올리지 않는다.
   한 패키지의 버전은 낮은 것부터 올리고, 이미 있는 latest 보다 낮거나 prerelease 이면 `latest` 대신
   `sneakernet-older` 태그로 올린다 (레지스트리는 dist-tags 가 하나는 있어야 받는다).
1. **폐쇄망 빌드 실패 원인 확정**: 사용자의 Docker 빌드(`mvn clean package -DskipTests -B -o`)가 실패했다.
   처음에는 다른 프로젝트(Keycloak 26.0.0)의 pom으로 수집했던 것이 원인 중 하나였고, 올바른 pom으로 다시 한 뒤에도 실패한다고 한다.
   새 오류 로그는 아직 받지 못했다. 후보: (a) `-o` 오프라인 모드, (b) 업로드한 hosted 저장소가 빌드가 쓰는 group(`maven-public`)의
   멤버가 아님, (c) 수집 PC와 빌드 이미지의 Maven 버전이 달라 기본 플러그인 버전이 다름. (c)는 추정일 뿐 관찰된 적이 없다.
2. 실제 Nexus를 상대로 한 `verify`(Maven 포함). 폐쇄망 PC에서 mvn/gradle이 PATH에 없어 실패했고, GUI에 위치 지정 칸을 추가한 뒤의
   결과는 아직 모른다. Maven verify 는 2026-12-21 실제 mvn + 임시 서버로 확인했다 (ADR 0002).
3. 실제 프로젝트(Spring Boot, Kotlin 플러그인 등)의 `build.gradle`로 collect
4. Maven 테스트 provider(surefire 등)가 빠지는지 확인
5. 2026-10-14 GUI 를 코드로 구동한 시험에서 단일 좌표 `junit:junit:4.13.2` (+ `hello-world` 이미지) collect 가
   10분 넘게 끝나지 않았다 (Maven 단계로 보임). 원인은 조사하지 않았다. 같은 시험을 npm 으로 바꾸면 바로 끝났다.
6. GUI 화면 배치. 이 PC는 화면 캡처가 차단되어 있어 직접 보지 못했다 (캡처를 다시 시도하지 말 것). 사용자가 보고 알려 준다.
   2026-10-20 종류 탭 → Step 탭 구조로 바꾼 화면은 코드로 구동해 명령 인자만 확인했으나, Rust 화면(같은 구조)은 2026-12-21 사용자가 보고 확인했다.

## 알려진 한계
- 빌드 파일을 하나씩 독립적으로 해석하므로 상대경로 parent, 멀티모듈, `apply from:` 등은 실패할 수 있음 (경고만 출력)
- 탈락 버전은 POM/jar/.module 까지만 수집 (그 버전의 전이 의존성은 교차 해석 범위에서만)
- `pom.xml`에 버전이 없는 기본 플러그인은 수집한 PC의 Maven 버전 기준으로 받는다
- Red Hat POM 은 공개되지 않은 `.redhat-` 버전을 가리키기도 한다 (2026-12-02: digester 2.1.0.redhat-00004 →
  beanutils 1.8.3.redhat-7, Red Hat GA / early-access / JBoss 공개 저장소 어디에도 없음). 저장소 추가로 풀 수 없다.

## 작업 시 주의
- 테스트가 실패하면 먼저 `logs/` (collect 의 `--work-dir`)와 `_report.txt` 를 본다.
- Gradle init script 의 lenient 해석은 다운로드 실패를 삼킨다. 실패는 `artifactView(...).artifacts.failures` 로 별도 기록한다 (과거 결함).
- 다운로드한 아티팩트가 담긴 디렉토리에서 스크립트를 실행하지 말 것. 경로는 인자로 넘긴다.
  같은 이유로 transfer zip은 프로그램을 `bundle/` 안이 아니라 옆(`sneakernet/`)에 둔다.
- Nexus는 폐쇄망에만 있다. upload/verify/빌드 결과는 사용자가 알려 줘야 하고, GUI를 고치면 zip을 다시 만들어 반입해야 반영된다.
- 이 PC의 기본 `JAVA_HOME`은 사용자 변수로 JDK 17(`%USERPROFILE%\.jdks\azul-17.0.18`)이다 (시스템 변수는 JDK 11).
- 떠 있는 `sneakernet.exe` 가 있으면 그 exe 를 다시 빌드할 수 없다 (파일 잠금). 창을 닫고 빌드한다.
- Rust (2026-12-18 winget 으로 rustup 설치, 툴체인 `stable-x86_64-pc-windows-gnu`, rustc 1.100.1). rustup 이 스스로 1.29.4 로
  업데이트한 뒤 `%USERPROFILE%\.cargo\bin` 의 프록시 exe(cargo, rustup 등)가 시작하자마자 멈추고 종료도 되지 않는다
  (CPU 0, 원인 미확인. 회사 보안 프로그램으로 추정). `%USERPROFILE%\.rustup\toolchains\stable-x86_64-pc-windows-gnu\bin`
  을 PATH 앞에 두고 cargo / rustc 를 직접 부르면 빌드된다. clippy 는 `cargo clippy` 대신 그 폴더의 `cargo-clippy.exe clippy`.
  `native-tls` / `schannel` / `windows-sys` 를 올리면 dlltool + 어셈블러가 필요해져 빌드가 깨진다 (ADR 0002 "도구").
