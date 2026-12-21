# SneakerNet 기능 동작 명세

기준: sneakernet 0.2.0 (커밋 `18ad346`, 2026-12-01). 이 문서는 코드가 **실제로 하는 동작**을 적는다.
사용 방법은 [README](../README.md), 준비물을 줄인 결정의 배경은 [ADR 0001](adr/0001-reduce-prerequisites.md)에 있다.
동작을 바꾸면 이 문서도 함께 고친다.

## 1. 개요

### 1.1 목적

인터넷이 되는 PC에서 라이브러리를 받아 폐쇄망의 Nexus Repository 3 에 올리고, 폐쇄망의 빌드 도구가 그 Nexus 만으로
동작하게 한다.

| 종류 | 입력 | 받는 것 | Nexus 저장소 형식 |
|---|---|---|---|
| Maven / Gradle | `pom.xml`, `build.gradle[.kts]`, `group:artifact:version` | jar, pom, `.module` 과 전이 의존성 | maven2 (hosted) |
| npm | `package-lock.json`, `package.json`, `이름@버전` | tarball(`.tgz`) 과 전이 의존성 | npm (hosted) |
| PyPI | `requirements.txt`, `이름==버전` | wheel(`.whl`) 과 전이 의존성 | pypi (hosted) |
| Ubuntu (apt) | `이름`, `이름=버전` + Ubuntu 버전 | `.deb` 와 Pre-Depends / Depends 전체 | apt (hosted) |
| Docker | `이름:태그` | 이미지(`docker load` 용 tar) | docker (hosted) |

### 1.2 단계

```
[인터넷 PC]  collect ──► 반입 디렉토리 ──(zip, USB 등)──► [폐쇄망 PC]  upload ──► Nexus ──► verify
```

| 단계 | 실행 위치 | 필요한 것 | 하는 일 |
|---|---|---|---|
| collect | 인터넷 PC | 없음 (JDK / Maven / Gradle / Node.js / Python 은 없으면 자동으로 받음) | 반입 디렉토리를 만든다 |
| upload | 폐쇄망 PC | 없음 | 반입 디렉토리를 Nexus 에 올린다 |
| verify | 폐쇄망 PC | JDK, mvn 또는 gradle | Nexus 만으로 해석되는지 확인한다 (Maven / Gradle 만) |

### 1.3 구성

| 파일 | 역할 |
|---|---|
| `rust/src/gui/` | `sneakernet.exe` 의 시작점과 Win32 GUI |
| `rust/src/lib.rs` | CLI (`collect` / `upload` / `verify`). 구현은 같은 폴더의 모듈 |
| `rust/src/init-resolve.groovy`, `init-nexus.groovy` | Gradle init script (수집용, 검증용). exe 에 들어 있다 |
| `rust/src/pip_target.py` | pip 의 환경 마커를 대상 플랫폼 것으로 바꿔 실행하는 스크립트. exe 에 들어 있다 |
| `repos.json` | 저장소, 플랫폼, 네이티브 힌트, 도구 기본 버전 설정. exe 에 들어 있다 |
| `make_dist.py` | dist zip(프로그램 배포용) 생성 |

실행하는 PC 는 64비트 Windows 여야 한다. DLL 이나 런타임을 따로 설치하지 않는다.

`sneakernet.exe` 는 인자가 없으면 GUI 로, 하나라도 있으면 CLI 로 동작한다 (모르는 인자면 사용법을 알리고 종료 코드 2).
CLI 의 출력은 부른 쪽의 콘솔에 나온다. PowerShell 은 끝나기를 기다리지 않으므로 `Start-Process -Wait` 로 부른다.
내부 구조와 그 이유는 [아키텍처](architecture.md) 문서에 있다.

### 1.4 공통 규칙

- **오류 줄**: 사용자에게 보이는 오류는 모두 `오류:` 로 시작한다 (GUI 가 빨갛게 표시한다).
- **종료 코드**

  | 코드 | 의미 |
  |---|---|
  | 0 | 성공 |
  | 1 | 실패 (`오류:` 메시지 또는 예외). upload / verify 의 일부 실패도 1 |
  | 2 | collect 가 끝났지만 받지 못한 것(`[실패]`)이나 문제(`[문제]`)가 있음. 나머지는 받았다 |
  | 130 | 사용자가 중단 (Ctrl+C) |

- **HTTP**: 5xx, 429, 네트워크 오류는 최대 3번 다시 시도한다 (대기 1, 2, 4초, 시간 제한 60초). 그 밖의 상태 코드는
  다시 시도하지 않는다. 프록시는 환경 변수(`HTTP_PROXY` 등)를 쓰고, 없으면 Windows 인터넷 옵션의 것을 쓴다.
  `--no-proxy` 를 주면 쓰지 않는다.
- **실행 환경 기록**: 실행할 때마다 로그 앞부분에 sneakernet 버전과 커밋, OS, 실행 파일 위치, 고른 도구(mvn, gradle, java,
  npm, node, python)의 버전, Nexus 의 `Server` 헤더를 찍는다. 종료 코드가 0 이 아니면 끝에 `---- 실행 환경 ----` 아래 한 번 더
  모아 찍고, 비밀번호를 가린 명령줄을 붙인다 (인자가 60개를 넘으면 앞 40개만).
- **`--args-file <파일>`**: 파일의 각 줄을 인자 하나로 읽는다. Windows 명령줄 길이 한도(32767자)를 넘는 경우를 위한 것으로,
  GUI 가 명령줄이 8000자를 넘으면 자동으로 쓴다.

## 2. 설정 (`repos.json`)

`--repos-config` 로 다른 파일을 지정할 수 있다. 지정하지 않으면 `sneakernet.exe` 옆의 `repos.json` 을, 그것도 없으면 exe 에 들어 있는
것을 쓴다. 옆에 둔 `repos.json` 은 transfer zip 에도 함께 들어간다.

| 키 | 내용 | 기본값 |
|---|---|---|
| `repositories` | Maven 저장소 목록 (`id`, `url`). 비어 있으면 오류 | Maven Central, Google, Gradle Plugin Portal, Red Hat GA (`.redhat-` 버전) |
| `npm_registry` | npm 저장소 | `https://registry.npmjs.org/` |
| `pypi_index` | PyPI simple 색인 | `https://pypi.org/simple/` |
| `apt` | Ubuntu 저장소: `mirror`(amd64, i386), `ports_mirror`(그 밖의 아키텍처), `default_release`, `components`, `pockets` | `https://archive.ubuntu.com/ubuntu/`, `https://ports.ubuntu.com/ubuntu-ports/`, `jammy`, main / restricted / universe / multiverse, 릴리스 / `-updates` / `-security` |
| `tools` | 자동으로 받을 도구의 기본 버전과 받는 곳 | JDK 17, Maven 3.9.16, Gradle 9.8.0, Node.js 26.14.0, Python 3.13.17 |
| `default_platforms` | `--platforms` 를 주지 않았을 때의 대상 | `linux-x86_64`, `windows-x86_64` |
| `platforms` | 플랫폼 정의 | 위 둘 + `linux-aarch64`, `macos-x86_64`, `macos-aarch64` |
| `native_hints` | 플랫폼별 classifier 파일을 추가로 받을 좌표 | netty, JavaFX, LWJGL, protoc, grpc |

플랫폼 정의의 필드와 쓰이는 곳:

| 필드 | 쓰이는 곳 |
|---|---|
| `os_name`, `os_arch` | Maven / Gradle 실행 시 `-Dos.name`, `-Dos.arch` |
| `detected_name`, `detected_arch`, `detected_classifier` | Maven 의 `-Dos.detected.*` (os-maven-plugin 용) |
| `os_tokens`, `arch_tokens` | 파일 이름 필터(`.module` 의 파일), npm 의 `os` / `cpu` 필터, pip 환경 마커 |
| `apt_arch` | Ubuntu 아키텍처 (`amd64`, `arm64`). 없으면 그 플랫폼은 Ubuntu 수집에서 빠진다 |
| `pip_platforms` | `pip download --platform` 태그. 없으면 그 플랫폼은 PyPI 수집에서 건너뛴다 (경고) |
| `docker_platform` | 받을 이미지 플랫폼 (`linux/amd64` 등). 선택한 플랫폼에 하나도 없으면 `linux/amd64` 를 받는다 (경고) |

SNAPSHOT 버전과 로그인이 필요한 저장소(사내 저장소 등)는 대상이 아니다.

**Maven 저장소 추가** (`--maven-repo URL`, 여러 번):

- `repositories` 뒤에 붙으므로 기본 저장소를 먼저 찾는다. 이미 있는 주소는 한 번만 쓴다. id 는 `extra<번호>-<호스트>`.
- `http://` / `https://` 주소만 받는다. 계정(`@`), 공백, `?` `#` `&` 등이 있으면 오류.
- Maven / Gradle 을 받을 때는 다운로드 전에 접속을 확인한다. 접속 자체가 안 되면 오류로 끝난다 (응답 코드는 보지 않는다).
- Gradle 은 빌드가 저장소를 선언했어도 추가 저장소를 뒤에 덧붙인다 (pluginManagement, `dependencyResolutionManagement`,
  프로젝트 저장소). buildscript 의 저장소에는 빌드 파일을 읽기 전에 넣으므로, 그 classpath 만은 추가 저장소를 먼저 본다.
- `_report.txt` 에 추가한 저장소를 적는다.

## 3. collect

### 3.1 입력

| 인자 | 형식 | 비고 |
|---|---|---|
| `--input` | 파일 경로 (여러 번) | 파일 이름은 자유. **확장자로 종류를 정한다** |
| `--coordinate` | `group:artifact:version` (여러 번). `g:a:type:v`, `g:a:type:classifier:v`(끝에 `:scope` 허용), `g:a:v:classifier[@ext]` 도 받는다 | 이 꼴이 아니면 오류. 아래 "classifier 좌표" 참고 |
| `--npm` | `이름@버전`, `@scope/이름@버전` (여러 번) | 버전을 빼면 `latest` |
| `--pypi` | `이름==버전` (여러 번) | 범위 지정 등 다른 형식은 그대로 pip 에 넘긴다 |
| `--image` | `이름:태그`, `레지스트리/경로:태그`, `이름@sha256:...` (여러 번) | 태그를 빼면 `latest` |
| `--apt` | Ubuntu 패키지 `이름` 또는 `이름=버전` (여러 번, `apt install` 과 같은 형식) | 이 꼴이 아니면 오류. 3.11 |
| `--ubuntu-release` | 코드명(`jammy`) 또는 번호(`22.04`, `22.04.4`) | 기본 `apt.default_release`. 모르는 번호는 오류 |
| `--apt-recommends` | | Recommends 도 받는다 |

`--input` 의 확장자별 종류:

| 확장자 | 종류 |
|---|---|
| `.gradle`, `.gradle.kts` | Gradle |
| `.xml`, `.pom` | Maven |
| `.json` | npm |
| `.txt` | PyPI |
| 그 밖 | 오류 |

classifier 좌표 (`common::parse_coordinate`):

- Maven 오류나 `dependency:list` 에 찍힌 좌표를 그대로 붙여 넣을 수 있게 한다
  (예: `io.netty:netty-resolver-dns-native-macos:jar:osx-x86_64:4.1.141.Final`).
  `netty-all` 처럼 POM 이 다른 OS 용 jar 를 항상 필요한 것으로 적어 두면, 대상 시스템과 관계없이 그 파일이 있어야 빌드된다.
- 네 부분은 셋째가 알려진 type(`jar`, `pom`, `test-jar`, `war`, `exe` 등)이면 Maven 형식 `g:a:type:v`, 아니면 Gradle 형식 `g:a:v:classifier`.
- 의존성은 같은 POM 을 쓰므로 `g:a:v` 로 해석하고, classifier / type 파일은 보강 단계에서 따로 받는다 (대상 시스템 거르기 없음).
- 다운로드 전에 그 파일이 저장소에 있는지도 확인한다. 없으면 `오류: <적은 좌표> - 저장소에 <파일> 파일이 없습니다` 로 빼고 나머지를 받는다.

입력이 하나도 없거나 `--input` 파일이 없으면 오류로 끝난다.

### 3.2 전체 흐름

1. 설정과 플랫폼을 읽고 입력을 해석한다.
2. **존재 확인**: 직접 적은 것(좌표, npm / PyPI / Ubuntu 패키지, Docker 이미지)이 저장소에 있는지 다운로드 전에 확인한다 (3.3).
3. 출력 디렉토리를 준비한다. 비어 있지 않으면 오류이고, `--force` 면 지우고 다시 만든다.
4. 작업 디렉토리를 만든다. `--work-dir` 을 주면 그곳을 (있던 것은 지우고) 쓰고 끝나도 남긴다. 주지 않으면 임시 폴더를 쓰고
   `--keep-work` 가 없으면 끝날 때 지운다. 로그는 `<작업 디렉토리>/logs/` 에 있다.
5. 종류별 수집을 차례로 한다: Maven / Gradle (3.4) → npm (3.5) → PyPI (3.6) → Ubuntu (3.11) → Docker (3.7).
   이때 다운로드 캐시를 쓴다 (3.12).
6. `_artifacts.csv`, `_report.txt` 를 쓰고 요약을 출력한다 (3.8).

### 3.3 존재 확인과 부분 실패

다운로드 전에 직접 적은 것을 저장소에 물어, **없는 것이 확실한 것**만 뺀다.

| 종류 | 확인 방법 | "없음" 의 기준 |
|---|---|---|
| 좌표 | 저장소마다 POM 을 GET (8개 병렬) | 모든 저장소가 404 |
| npm | 저장소의 패키지 문서를 GET | 404, 또는 `1.2.3` 꼴의 버전이 `versions` 에 없음 |
| PyPI | simple 색인의 패키지 페이지를 GET | 404, 또는 `==버전` 이 파일 목록에 없음 (`1.0` 과 `1.0.0` 은 같게 본다) |
| Docker | 레지스트리의 매니페스트를 GET | 401 / 403 / 404 또는 그 밖의 실패 |
| Ubuntu | 받은 색인(3.11)에서 찾음 | 대상 아키텍처 모두에 그 이름(또는 그것을 제공하는 패키지)이나 버전이 없음. 일부 아키텍처에만 없으면 경고 |

- 없는 버전이면 최근 버전 8개를, 없는 이름이면 철자 확인 안내를 `오류:` 줄로 만든다. 좌표는 찾아본 저장소 목록도 붙인다.
  좌표의 버전이 없으면 빌드 번호만 다른 판(`1.8.3.redhat-7` 이면 `1.8.3` 으로 시작하는 버전)도 "다른 판" 으로 보여 준다.
- 저장소에 닿지 못하면(네트워크 오류) 판단하지 않고 그대로 진행한다 (좌표, npm, PyPI).
  Docker 는 레지스트리에 닿지 못한 이미지도 "없음"으로 보고 뺀다.
- 적은 것이 **모두** 없고 `--input` 파일도 없으면 받기 전에 오류로 끝난다 (종료 코드 1).
- 일부만 없으면 뺀 것을 경고로 알리고 나머지를 받는다. 뺀 것은 끝에 `[실패]` 아래 다시 보여 준다 (종료 코드 2).
- 좌표를 확인할 때 받은 POM 에서 `<packaging>` 을 읽어 둔다. `pom` 인 좌표(parent, BOM)는 3.4.3 에서 다르게 해석한다.

부분 실패가 허용되는 범위:

| 상황 | 동작 |
|---|---|
| 저장소에 없는 좌표 / 패키지 / 이미지 | 빼고 계속, 종료 코드 2 |
| 해석 중 실패한 좌표 (Maven 또는 Gradle) | 그 좌표만 `[실패]`, 나머지는 받음, 종료 코드 2. 이유에 "찾지 못했다" 는 좌표가 있으면 모든 저장소에 직접 확인해 "요구하는 것이 설정된 저장소 어디에도 없습니다" 와 있는 버전을 앞에 붙인다 (Maven 은 저장소 하나만 적기 때문) |
| npm 이 해석하지 못한 `이름@버전` | 그 패키지만 `[실패]`, 나머지는 받음, 종료 코드 2 |
| npm tarball 다운로드 실패, 보강 중 POM 없음 | `[문제]` 로 기록, 종료 코드 2 |
| **빌드 파일**(`pom.xml`, `build.gradle`) 해석 실패 | 전체 중단, 종료 코드 1 (3.4.6) |
| pip download 실패 | 전체 중단, 종료 코드 1 |
| Docker 이미지 받기 실패 (존재 확인 통과 후) | 전체 중단, 종료 코드 1 |

전체 중단으로 끝나면 출력 디렉토리에 그때까지 받은 것이 남지만 `_artifacts.csv` 와 `_report.txt` 는 없다.

### 3.4 Maven / Gradle

#### 3.4.1 도구 선택

| 조건 | mvn | gradle |
|---|---|---|
| Maven 입력 파일이 있음 | 필수 | |
| Gradle 입력 파일이 있음 | | 필수 |
| 좌표가 있거나 교차 해석을 함 (`--no-cross` 가 아님) | 있으면 쓰고, 자동 받기가 켜져 있으면 받아서 갖춘다 | 같음 |

좌표가 있는데 둘 다 없으면 오류다. 한쪽만 있으면 그 도구로만 해석하고 경고를 남긴다. 도구를 찾는 순서는 6장에 있다.

#### 3.4.2 빌드 파일 해석 (1차)

입력 파일을 하나씩, **독립된 임시 프로젝트**로 복사해 해석한다. 선택한 플랫폼마다 한 번씩 실행한다.
모든 실행은 작업 디렉토리의 빈 로컬 저장소(`m2`)와 빈 Gradle 홈(`gradle-home`)을 쓰고, 사용자의 `~/.m2/settings.xml` 은
쓰지 않는다 (전용 settings 와 빈 global settings 를 준다. 저장소는 `repos.json` 의 것, SNAPSHOT 은 끔).

**Maven** (`pom.xml` 만 복사)

1. `mvn -B -ntp ... org.apache.maven.plugins:maven-dependency-plugin:3.8.1:go-offline` — 의존성과 플러그인을 모두 받는다.
   플러그인 버전은 고정이다. 실패하면 전체 중단.
2. `dependency:tree -Dverbose` — 직접 의존성과 충돌 / 중복으로 탈락한 버전을 뽑는다. 실패하면 경고만 하고 탈락 버전
   수집을 건너뛴다.
3. `--maven-goals` 가 있으면 그 목표를 추가로 실행한다 (예: `verify -DskipTests`). 실패하면 전체 중단.

대상 플랫폼이 호스트와 다르면 `-Dos.name`, `-Dos.arch`, `-Dos.detected.*` 를 준다. JDK 12 이상에서는 다른 OS 이름을 주면
첫 HTTP 연결에서 죽으므로(`SocketOptions`), 이를 감지하면 `os.name` / `os.arch` 없이 다시 실행하고 이후에도 뺀다.
이때 `<os>` 프로필 활성화는 호스트 기준이 된다.

**Gradle** (빌드 파일과 함께 같은 폴더의 `gradle.properties`, `gradle/*.toml` 을 복사)

- `settings.gradle[.kts]` 는 `include` 가 없을 때만 복사한다. 있으면 쓰지 않고 단일 프로젝트용 settings 를 만든다 (경고).
- `gradle -I init-resolve.groovy --gradle-user-home <빈 홈> --no-daemon --continue bundlerResolveAll` 을 실행한다.
- init script 의 `bundlerResolveAll` 태스크는 프로젝트와 buildscript 의 **해석 가능한 모든 configuration**
  (compile, runtime, test, annotationProcessor 등)을 해석하고 아티팩트를 받는다.
- 빌드에 저장소 선언이 하나도 없을 때만 `repos.json` 의 저장소를 넣는다 (pluginManagement, 프로젝트 저장소).
  `--maven-repo` 로 추가한 저장소는 선언이 있어도 덧붙인다 (2장).
- 대상 플랫폼이 호스트와 다르면 `-Dos.name`, `-Dos.arch` 를 준다.
- 결과 파일: 요청된 좌표, 직접 의존성, 선택된 좌표, 해석 실패, configuration 예외. 요청된 것에서 선택된 것을 빼면 탈락 버전이다.
- 아티팩트 다운로드는 lenient 로 진행하되 받지 못한 것은 해석 실패로 기록한다. 해석 실패가 하나라도 있으면 전체 중단,
  configuration 예외는 경고만 한다.

**사전 경고** (해석은 계속한다)

| 패턴 | 경고 |
|---|---|
| pom 의 `<relativePath>` 에 값이 있음 | 로컬 parent 를 찾지 못해 실패할 수 있음 |
| pom 의 `<modules>` | 하위 모듈은 수집되지 않음 |
| Gradle 의 `libs.` / `versionCatalogs` | 같은 위치의 `gradle/libs.versions.toml` 을 함께 복사해 씀 |
| Gradle 의 `apply from:` / `rootProject.file(` | 다른 파일을 참조해 실패할 수 있음 |

#### 3.4.3 좌표 해석

좌표는 **두 도구가 각자**, 플랫폼마다 한 번씩 해석한다. 좌표끼리는 서로 영향을 주지 않는다 (버전 충돌 없음).

| | Maven | Gradle |
|---|---|---|
| 방식 | 좌표 하나당 모듈 하나(`m<번호>`)인 리액터를 만들어 `-fae` 로 `go-offline` | 좌표 하나당 configuration 하나(`c<번호>`)인 빌드를 만들어 `bundlerResolveAll` |
| jar 가 없는 좌표 (packaging `pom`: parent, BOM) | `<type>pom</type>` 의존성 | `platform('...')` 의존성 |
| 실패한 좌표 찾기 | 로그의 `Failed to execute goal ... on project m<번호>` | 해석 실패 줄의 `(:c<번호>)` |

- Gradle configuration 에는 java 런타임 속성(Usage=java-runtime, Category=library, LibraryElements=jar, Bundling=external,
  TargetJvmEnvironment=standard-jvm)을 준다. 속성이 없으면 변형이 여럿인 라이브러리(guava 의 jre / android)를 고르지 못한다.
- 실패한 좌표는 `오류: 해석하지 못했습니다: <좌표>` 아래 도구, 플랫폼, 이유, 로그 경로를 붙여 `[실패]` 에 넣는다.
- 어느 좌표가 실패했는지 알 수 없는 실패(도구 자체가 실행되지 않음 등)는 전체 중단이다.

#### 3.4.4 교차 해석

Nexus 를 Maven 과 Gradle 이 모두 쓸 수 있도록, **입력하지 않은 쪽 도구**로 한 번 더 해석한다 (`--no-cross` 로 끔).
두 도구는 같은 의존성에서 다른 버전과 다른 메타데이터 파일을 고를 수 있기 때문이다.

| 입력 | 교차 해석 도구 | 해석하는 좌표 |
|---|---|---|
| Maven 빌드 파일 | Gradle | 직접 의존성 + 탈락 버전 |
| Gradle 빌드 파일 | Maven | 직접 의존성 + 탈락 버전 |

- 좌표 해석(3.4.3)과 같은 방식을 쓰되 플랫폼 덮어쓰기 없이(호스트 기준) 한 번만 한다.
- 이미 받은 것 중 jar / aar / war 가 없는 좌표는 jar 없는 좌표로 넘긴다.
- 실패해도 경고만 한다. 도구가 없으면 건너뛰고 경고한다.

#### 3.4.5 정규화와 보강

**정규화**: Maven 로컬 저장소와 Gradle 캐시(`caches/modules-2/files-2.1`)를 Maven2 레이아웃 하나로 합친다.
같은 경로의 파일은 먼저 들어온 것을 둔다. 다음은 넣지 않는다.

- SNAPSHOT 버전 (개수를 경고로 알린다)
- `maven-metadata*`, `_remote.repositories`, `resolver-status.properties`, `*.lastUpdated`, `*.part`, `*.tmp`,
  체크섬 파일(`.sha1`, `.md5`, `.sha256`, `.sha512`), `.DS_Store`, `Thumbs.db` — Nexus 가 스스로 만들거나 올리면 안 되는 파일

**보강**: 받은 모든 좌표(와 `--no-losers` 가 아니면 탈락 버전)에 대해, 없는 파일을 저장소에서 직접 받아 채운다
(`--workers` 개 병렬, 기본 8).

| 대상 | 내용 |
|---|---|
| POM | 좌표의 POM. parent POM 과 `import` 된 BOM 은 재귀적으로 (버전의 `${속성}` 은 parent 까지 따라가 풀어 본다) |
| `.module` | Gradle 모듈 메타데이터 |
| 대표 아티팩트 | POM 의 packaging 에 따른 파일: jar 계열 → `.jar`, `aar`, `war`, `zip`. `pom` 은 없음 |
| `.module` 에 적힌 파일 | 같은 디렉토리의 파일 중 대상 플랫폼에 맞는 것. 파일 이름에 OS / CPU 토큰이 없으면 공통 파일로 본다 |
| 네이티브 | `native_hints` 에 맞는 좌표의 플랫폼별 classifier 파일 |

- 받은 파일은 저장소의 `.sha1` 이 있으면 대조하고, 다르면 그 저장소의 것은 쓰지 않는다.
- sources, javadoc(문서 변형)은 받지 않는다.
- POM 을 찾지 못한 좌표는 `[문제]`, 404 가 아닌 HTTP 오류는 `[경고]` 로 남긴다 (경고는 50건까지).
- 오래된 POM 의 HTML 엔티티(`&oslash;` 등)는 숫자 참조로 바꿔 다시 읽는다.
- 탈락 버전은 그 버전의 POM / jar / `.module` 까지만 받는다 (그 버전의 전이 의존성은 받지 않는다).

#### 3.4.6 빌드 파일 해석 실패의 설명

빌드 파일 해석이 실패하면 원인이 "저장소에 없는 좌표"인지 확인해 그 사실을 앞세운다.

1. 오류 메시지와 Maven / Gradle 로그에서 "찾지 못했다"는 좌표를 뽑는다.
2. pom 이면 본문의 parent / dependency / plugin / extension 중 버전까지 적힌 좌표도 더한다 (Maven 은 첫 실패만 알려 주므로).
   버전의 `${속성}` 은 같은 파일의 `<properties>` 로 바꾸고, SNAPSHOT 과 버전 범위는 뺀다.
3. 이 좌표들을 3.3 과 같은 방법으로 확인해, 없는 것을 줄 번호와 함께 보여 준다.
   줄 번호가 없는 좌표는 파일에 직접 적힌 것이 아니라 다른 라이브러리가 요구하는 것이라는 안내를 붙인다.
4. 없는 것이 확인되지 않으면 원래 오류(로그 끝부분)를 그대로 낸다.

#### 3.4.7 SSL 검사 환경

Windows 에서 mvn / gradle 이 `PKIX path building failed` 로 실패하면 `-Djavax.net.ssl.trustStoreType=Windows-ROOT` 를 넣어
한 번 더 실행하고, 이후 실행에는 처음부터 넣는다.

### 3.5 npm

1. **lock 파일 정하기** (입력 파일마다)

   | 입력 | lock |
   |---|---|
   | `lockfileVersion` 이 있는 `.json` | 그 파일 |
   | `package.json` + 같은 폴더에 `package-lock.json` / `npm-shrinkwrap.json` | 그 lock 파일 |
   | `package.json` 만 | `npm install --package-lock-only --ignore-scripts --no-audit --no-fund` 로 만든다 (설치는 하지 않음) |

2. **`이름@버전`**: 패키지마다 따로 프로젝트를 만들어 lock 을 만든다 (동시에 최대 4개). 한 `package.json` 에 모으면
   같은 패키지의 다른 메이저 버전이 peer 의존성으로 충돌하기 때문이다. 실패한 패키지는 `[실패]` 에 넣고 나머지를 계속한다.
3. **프록시**: npm 을 처음 쓰기 전에 npm 설정의 `proxy` / `https-proxy` 에 TCP 연결(5초)을 해 본다. 닿지 않으면 프록시 없이
   실행한다 (경고). 실행 중 네트워크 오류가 나도 프록시 없이 한 번 더 한다.
4. **받을 것 고르기**: lock 의 항목 중 `resolved` 가 http(s) 주소인 것. git 이나 파일 경로를 가리키는 것은 받지 않는다 (경고).
   `os` / `cpu` 제한이 있는 패키지는 대상 플랫폼 중 하나에 맞을 때만 받는다. 같은 주소는 한 번만 받는다.
5. **다운로드**: `--workers` 개 병렬로 `_npm/<패키지 이름>/<tarball 파일 이름>` 에 받는다. lock 의 `integrity` 와 맞지 않거나
   HTTP 200 이 아니면 `[문제]` 로 남긴다.

Node.js / npm 은 lock 을 만들어야 할 때만 필요하다. lock 파일만 입력하면 npm 을 쓰지 않는다.

### 3.6 PyPI

대상 플랫폼 × `--python-versions` (기본: 설치된 Python 의 버전, 없으면 3.13) 조합마다 한 번씩 pip 을 실행한다.

```
python pip_target.py <마커 환경> download --dest <out>/_pypi --only-binary=:all: --implementation cp
       --python-version <X.Y> --platform <태그>... --index-url <색인> [-r requirements.txt]... [이름==버전]...
```

- **wheel 만** 받는다. 소스 배포본만 있는 패키지는 받지 못하고 오류다.
- **환경 마커**: pip 은 `; sys_platform == "win32"` 같은 마커를 수집하는 PC 기준으로 평가한다. `pip_target.py` 가 pip 의
  마커 환경을 대상 플랫폼의 값(`sys_platform`, `platform_system`, `os_name`, `platform_machine`, `python_version` 등)으로
  덮어쓴 뒤 pip 을 실행한다. 그래서 Windows PC 에서 받아도 linux 전용 의존성은 linux 쪽에서만 받는다.
- 색인이 `http://` 이면 `--trusted-host` 를 준다. `--no-proxy` 면 `NO_PROXY=*` 로 실행한다.
- 한 조합이라도 실패하면 전체 중단이다. 로그에 `No matching distribution found for ...` 가 있으면 받지 못한 패키지와
  대상(플랫폼, Python 버전)을 `오류:` 줄로 보여 준다.

### 3.7 Docker

docker 프로그램 없이 레지스트리 HTTP API(v2)로 직접 받는다.

- **이름 해석**: 첫 부분에 `.` 이나 `:` 가 있거나 `localhost` 이면 레지스트리 주소로 본다. 아니면 Docker Hub 이고,
  `/` 가 없는 이름에는 `library/` 를 붙인다. `localhost` / `127.0.0.1` 은 http, 그 밖은 https 로 접속한다.
- **인증**: 401 응답의 `Bearer realm=...` 안내에 따라 익명 토큰을 받는다. 블롭의 리다이렉트는 인증 헤더 없이 따라간다.
- **플랫폼**: 매니페스트 목록이면 대상 플랫폼의 `docker_platform` 에 맞는 것만 받는다. 맞는 것이 없으면 오류이고 있는 플랫폼을
  알려 준다. 단일 매니페스트 이미지는 플랫폼이 달라도 그대로 받고 경고한다. schema 1 이미지는 지원하지 않는다.
- **검증**: 매니페스트와 블롭의 digest 를 확인한다. 이미지끼리 겹치는 레이어는 한 번만 받는다.
- **출력**: 이미지 × 플랫폼마다 `_docker/<이름>_<태그>_<os>-<arch>.tar` 하나 (이름의 `/` 등은 `_` 로 바꾼다).
  Docker 25 이상의 `docker save` 와 같은 형식(OCI 레이아웃 + `manifest.json`)이며 `docker load -i` 로 읽힌다.
  레이어는 압축된 그대로 둔다. `_docker/images.json` 에 이미지 이름, 태그, 플랫폼별 digest 와 tar 이름을 적는다.
- **이름**: `docker load` 뒤의 이름은 Docker Hub 이미지는 짧은 이름(`nginx:1.27`), 그 밖은 `레지스트리/경로:태그` 다.
  Nexus 에 올릴 때는 원래 레지스트리 주소와 `library/` 를 뺀 이름을 쓴다.

### 3.8 산출물

```
<out>/
  org/…/<artifact>/<version>/…     Maven2 레이아웃 (maven2 저장소에 올릴 것)
  _npm/<패키지>/<파일>.tgz
  _pypi/<파일>.whl
  _apt/<이름>_<버전>_<아키텍처>.deb, sneakernet-apt.json
  _docker/images.json, <이미지>.tar
  _samples/                         입력을 복사한 샘플 프로젝트 (verify 용)
  _artifacts.csv                    모든 파일의 path, size, origin
  _report.txt                       요약 보고서
```

- `_` 로 시작하는 것은 Maven 업로드 대상이 아니다.
- `_artifacts.csv` 의 origin: `maven`, `gradle` (어느 도구가 받았는지), `enrich:<저장소 id>` (보강으로 받음), `npm`, `pypi`, `apt`, `docker`.
- `_samples`: 빌드 파일은 `NN-<폴더 이름>-maven|gradle`, 좌표는 `coordinates` (좌표를 직접 의존성으로 가진 `pom.xml` 과
  `build.gradle`), npm 은 `npm-NN` / `npm-packages`, PyPI 는 `pypi-NN`.
- `_report.txt` 의 내용: 플랫폼, 종류별 개수와 크기, 보강으로 추가한 수, 자동으로 받아 쓴 도구, `[경고]`, `[문제]`,
  `[실패]` (받지 못한 것과 `오류:` 줄), `[실행 환경]`. 같은 내용을 화면에도 출력한다.

### 3.9 진행 표시

| 구간 | 표시 |
|---|---|
| mvn / gradle 실행 | 3초마다 로그를 읽어, 해석 중인 좌표가 바뀌거나 15초가 지나면 "좌표 k/N 완료, 지금: <좌표> (받은 크기, 경과 시간)" |
| 좌표 존재 확인 (20개 초과), 보강 | 10초마다 "k/N 완료 (경과 시간)" |
| npm | 패키지별 해석 결과, 다운로드 10% 마다 |
| 도구 자동 받기 | 10% 마다 받은 크기 |

받은 크기는 캐시 폴더 크기의 증가분이다. 전체 크기는 해석이 끝나기 전에는 알 수 없어 보여 주지 않는다.

### 3.10 옵션 요약

| 옵션 | 기본 | 동작 |
|---|---|---|
| `--out` | (필수) | 결과 디렉토리 |
| `--platforms` | `default_platforms` | 대상 플랫폼, 쉼표 구분 |
| `--python-versions` | 설치된 Python 의 버전, 없으면 3.13 | PyPI 대상 Python 버전 (`X.Y`, 쉼표 구분) |
| `--ubuntu-release` | `apt.default_release` | Ubuntu 패키지를 쓸 Ubuntu 버전 |
| `--apt-recommends` | 끔 | Ubuntu 패키지의 Recommends 도 받음 |
| `--mvn-cmd`, `--gradle-cmd`, `--npm-cmd` | | 실행 파일 경로 |
| `--jdk-version`, `--maven-version`, `--gradle-version`, `--node-version` | | 받아 쓸 버전 (설치된 것보다 우선) |
| `--no-tool-download` | 끔 | 없는 도구를 받지 않음 |
| `--maven-goals` | | 추가로 실행할 Maven 목표 |
| `--no-cross` | 끔 | 교차 해석을 하지 않음 |
| `--no-losers` | 끔 | 탈락 버전을 받지 않음 |
| `--workers` | 8 | 보강, npm, Ubuntu, Docker 의 동시 다운로드 수 (Docker 는 최대 4) |
| `--work-dir`, `--keep-work` | | 작업 디렉토리와 로그를 남김 |
| `--force` | 끔 | 비어 있지 않은 출력 디렉토리를 지움 |
| `--no-proxy` | 끔 | 환경 변수와 Windows 설정의 프록시를 무시 |
| `--cache-dir` | `%LOCALAPPDATA%\sneakernet\cache` | 다운로드 캐시 위치 (3.12) |
| `--no-cache` | 끔 | 다운로드 캐시를 읽지도 채우지도 않음 |

### 3.11 Ubuntu (apt)

apt 나 dpkg 없이(Windows 에서) Ubuntu 저장소의 색인을 직접 읽어 해석한다 (`rust/src/apt.rs`).

- **대상**: `--ubuntu-release` 의 코드명과, 대상 플랫폼 중 `apt_arch` 가 있는 것(`linux-x86_64` → amd64, `linux-aarch64` → arm64).
  하나도 없으면 오류다. 아키텍처마다 따로 해석해 합친다 (`Architecture: all` 패키지는 한 번만 받는다).
- **색인**: 포켓(릴리스, `-updates`, `-security`) × 구성 요소마다 `dists/<suite>/Release` 와
  `<구성 요소>/binary-<아키텍처>/Packages.xz` 를 받는다. `Packages.xz` 는 Release 의 SHA256 과 맞춰 본다 (서명은 확인하지 않는다.
  HTTPS 로 받는다). Release 에 없는 구성 요소, 없는 포켓은 건너뛴다. 릴리스 자체가 404 면 오류다.
  jammy amd64 는 색인이 약 12만 개이고 받는 데 30초쯤 걸린다.
- **고르기**: 이름만 적으면 모든 포켓에서 가장 높은 버전 (apt 와 같다. 비교는 dpkg 규칙). `=버전` 이면 그 버전.
  실제 패키지가 없고 제공하는 패키지(Provides)가 하나뿐이면 그것, 여럿이면 오류로 후보를 보여 준다.
- **종속성**: Pre-Depends 와 Depends 를 끝까지 따라간다. 이미 고른 것이 만족하면 넘어가고, 아니면 `a | b` 의 앞에서부터
  조건(`<<`, `<=`, `=`, `>=`, `>>`)을 만족하는 가장 높은 버전(없으면 Provides)을 고른다. 고른 버전이 조건에 안 맞으면 다른 버전도
  함께 받는다. libc6 같은 기본 패키지도 받는다 (apt 는 설치된 것은 건너뛴다). Recommends 는 `--apt-recommends` 일 때만 따르고,
  채우지 못해도 실패가 아니다 (apt 도 저장소에 없는 Recommends 는 건너뛴다). Suggests 는 받지 않는다.
- **부분 실패**: Depends 를 채우지 못하면 적은 패키지별로 `오류: 종속성을 모두 채우지 못했습니다` 와 없는 것을 `[실패]` 에 넣고,
  찾은 것은 받는다 (종료 코드 2).
- **다운로드**: `<mirror><Filename>` 을 `--workers` 개 병렬로 받아 색인의 SHA256 과 맞춰 본다 (3번까지 다시 받는다).
  맞지 않으면 `[문제]` 다. `_apt/<Filename 의 파일 이름>` 에 두고, `_apt/sneakernet-apt.json` 에 릴리스, 아키텍처, 받은 목록을 적는다.

### 3.12 다운로드 캐시

한 번 받은 파일을 캐시 폴더(`--cache-dir`, 시험할 때는 환경 변수 `SNEAKERNET_CACHE_DIR`)에 두고, 다음 실행부터는
네트워크에서 받지 않고 캐시에서 가져온다. 출력 디렉토리에는 예전처럼 이번 실행에 필요한 것만 들어간다 (캐시 전체가 아니다).
지우지 않는다 (크기 제한 없음). 지우면 다음 실행에서 다시 채운다.

| 종류 | 방법 | 찾는 열쇠 |
|---|---|---|
| Maven / Gradle (mvn, gradle) | 캐시 프록시 `rust/src/cache.rs` 의 `MavenProxy` (127.0.0.1 의 빈 포트). mvn settings 와 init script 의 저장소 주소를 `http://127.0.0.1:<포트>/<scheme>/<host>/<path>` 로 바꾼다. 빌드 파일에 적힌 http(s) Maven 저장소도 init script 가 바꾼다 (로그인 정보가 있는 저장소는 그대로). pom.xml 의 `<repositories>` 는 바꾸지 않는다 | 원래 URL (host + path) |
| 보강, 좌표 존재 확인 | 보강(`enrich.rs`)과 `missing_coordinates` 가 캐시를 먼저 본다 | 원래 URL |
| npm | lock 의 tarball. 꺼낼 때 integrity 를 다시 확인한다 | tarball URL |
| Ubuntu | .deb 와 `Packages.xz`. Release 는 매번 받고, 색인은 Release 의 SHA256 으로 찾는다 | SHA256 |
| Docker | 블롭과 매니페스트 (받을 때 digest 확인) | digest |
| PyPI | 캐시하지 않는다. pip 이 자기 캐시를 쓴다 | |

- Maven 에서 넣는 것은 200 응답이고, `maven-metadata*`, SNAPSHOT, 확장자 없는 경로는 넣지 않는다.
- 프록시는 404 를 기억하지 않는다 (새로 나온 버전을 놓치지 않도록). 보강 단계는 모든 저장소가 404 를 준 파일(classifier, `.module` 등)을
  `cache/missing/<저장소 목록 해시>/` 에 기록해 30일 동안 다시 묻지 않는다. 접속 실패는 기록하지 않고, 저장소를 더하면 다시 묻는다.
  (guava 좌표 하나로 두 번째 실행 92초 → 44초, 2026-12-17)
- 프록시가 원래 저장소에 닿지 못하면 502 를 준다. 오류 이유와 로그 꼬리의 프록시 주소는 원래 주소로 되돌려 보여 준다 (`MavenProxy.unmap`).
- `_report.txt` 에 "다운로드 캐시: 이전에 받은 파일 N개 … 새로 받은 M개 …" 한 줄을 남긴다.

## 4. upload

### 4.1 대상 정하기

| 종류 | 폴더에서 찾는 것 | 올릴 곳 |
|---|---|---|
| maven | `_` 로 시작하지 않는 최상위 폴더 아래, 경로가 4단계 이상인 파일 (잡파일, `.` 으로 시작하는 파일, SNAPSHOT 제외) | `--repo` |
| npm | `_npm/**/*.tgz` | `--npm-repo` |
| pypi | `_pypi/` 의 `.whl`, `.tar.gz`, `.zip` | `--pypi-repo` |
| apt | `_apt/*.deb` | `--apt-repo` |
| docker | `_docker/images.json` 의 이미지 | `--docker-url` |

- `--kinds` (쉼표 구분)를 주면 그 종류만 올린다. 그 종류가 폴더에 없으면 오류다. 알 수 없는 종류도 오류다.
- 올릴 것이 있는 종류마다 올릴 곳이 지정돼 있어야 한다. 없으면 **올리기 전에** 오류다.
- 올릴 것이 하나도 없으면 오류다.
- `--url`, `--docker-url` 에 `://` 가 없으면 `http://` 를 붙인다.
- 계정: `--user` (upload 와 verify, 없으면 로그인하지 않는다). 비밀번호: `--password` → 환경 변수 `NEXUS_PASSWORD` → 터미널 입력. 계정은 있는데 비밀번호가 셋 다 없으면 오류다. 인증은 Basic 이다.

### 4.2 사전 점검

`/service/rest/v1/status` 와 `/service/rest/v1/repositories` 를 조회한다.

- 저장소가 목록에 없거나 형식이 `<형식> hosted` 가 아니면 오류다 (같은 형식의 hosted 저장소 이름을 알려 준다).
- 목록 조회가 401 / 403 이거나 실패하면 경고만 하고 계속한다.
- Docker 대상(`--docker-url`)은 사전 점검하지 않는다.
- apt: `/service/rest/v1/repositories/apt/hosted/<repo>` 의 `apt.distribution` 이 `sneakernet-apt.json` 의 릴리스와 다르면
  **올리기 전에** 오류다 (Nexus 의 apt hosted 저장소는 릴리스 하나만 담는다). 읽지 못하면 경고만 한다.

### 4.3 올리는 방법

| 종류 | 방법 | 이미 있는 것 |
|---|---|---|
| maven | `PUT <url>/repository/<repo>/<경로>` | `--check-exists` 면 HEAD 로 먼저 확인해 건너뜀. 재배포 금지 저장소의 400 응답도 건너뜀으로 센다 |
| npm | `npm publish` 와 같은 방식: 패키지 정보(JSON) + base64 tgz 를 `PUT <url>/repository/<repo>/<이름>` | 저장소의 패키지 문서를 먼저 GET 해서 있는 버전은 올리지 않음 |
| pypi | components API: `POST <url>/service/rest/v1/components?repository=<repo>` (multipart, 필드 `pypi.asset`) | 재배포 금지 응답은 건너뜀 |
| apt | components API (multipart, 필드 `apt.asset`). Nexus 가 .deb 의 control 을 읽어 색인을 만든다 | 재배포 금지 응답은 건너뜀 |
| docker | 레지스트리 API: 블롭(HEAD 후 없으면 POST + PUT) → 플랫폼별 매니페스트 → 태그 | 블롭은 HEAD 가 200 이면 건너뜀 |

**순서**: Maven 파일은 아티팩트(jar 등) → `.pom` → `.module` → `.asc` 순서로, 단계마다 `--workers` 개 병렬(기본 4)로 올린다.
그다음 PyPI 파일, Ubuntu 패키지와 npm 패키지, 마지막에 Docker 이미지를 올린다.
Ubuntu 패키지를 올렸으면 끝에 Ubuntu PC 의 `sources.list.d` 에 넣을 줄을 보여 준다.

**npm 세부**

- tgz 안의 `package.json` 에서 이름과 버전을 읽는다 (없으면 그 파일은 실패). README 가 있으면 함께 보낸다.
- 한 패키지의 버전들은 **낮은 것부터 차례로** 올린다.
- dist-tag: 저장소에 `latest` 가 없거나, 올리는 버전이 지금의 `latest` 보다 높으면 `latest` 로 올린다 (정식 버전은
  prerelease 인 latest 를 대신하고, prerelease 는 정식 latest 를 대신하지 않는다). 그 밖에는 `sneakernet-older` 태그로
  올려 이미 있는 더 높은 버전의 `latest` 를 밀어내지 않는다.

**Docker 세부**

- tar 에서 매니페스트, 설정, 레이어를 꺼내 올린다. 이미지 이름은 `images.json` 의 `name` 이다.
- 플랫폼이 여럿이면 받은 플랫폼만 담은 매니페스트 목록을 새로 만들어 태그로 올린다. 하나면 그 매니페스트를 태그로 올린다.
- 끝나면 `docker pull <주소>/<이름>:<태그>` 를 출력한다.

### 4.4 실패 처리

| 응답 | 동작 |
|---|---|
| 401 / 403 | **즉시 중단** (계정 또는 업로드 권한) |
| 404 | **즉시 중단** (저장소 경로 없음) |
| 그 밖의 실패 | 그 파일만 실패로 기록하고 계속 |
| Docker 업로드 중 오류 | 중단 |

- 결과는 `--report` (기본 `upload-report.json`) 에 `uploaded` / `skipped` / `failed` 목록으로 쓴다. 중단돼도 그때까지의 결과를 쓴다.
- 200개마다 진행 수를 출력하고, 끝에 `완료: 업로드 N, 건너뜀 N, 실패 N` 을 출력한다.
- 실패가 하나라도 있으면 종료 코드 1 이다.

### 4.5 시험 실행 (`--dry-run`)

아무것도 올리지 않고 대상 수를 세고 다음을 확인한다.

| 항목 | 확인 방법 | 결과 |
|---|---|---|
| Nexus 접속 | status 조회 | 200 이 아니면 실패 |
| 로그인 | status 또는 저장소 목록이 401 이면 실패 | 계정 없이 접속했으면 "확인 못함" |
| 저장소 | 목록에 있고 형식이 맞는 hosted 인지 | 목록을 조회하지 못하면 "확인 못함" |
| apt Distribution | 저장소 설정의 distribution 과 받은 릴리스 | 다르면 실패, 읽지 못하면 "확인 못함" |
| Docker 레지스트리 | `<docker-url>/v2/` 조회 | 200 확인, 401 / 403 로그인 실패, 그 밖은 주소 오류 |

실패가 있으면 종료 코드 1 이다. **업로드 권한은 확인하지 못한다** (실제로 올려 봐야 안다).

## 5. verify

올린 Nexus **하나만** 보게 하고 빈 캐시에서 샘플 프로젝트를 해석한다. Nexus 에 없는 파일이 있으면 실패한다.
Maven / Gradle 만 대상이다.

- `--samples`: 프로젝트 디렉토리, 프로젝트들이 든 디렉토리(`<out>/_samples`), 또는 빌드 파일. 작업 디렉토리에 복사해 쓴다.
- `--tools`: `maven`, `gradle` (기본 둘 다). 고른 도구는 PATH 또는 `--mvn-cmd` / `--gradle-cmd` 에 있어야 한다.
  **verify 는 도구를 자동으로 받지 않는다.**

| 도구 | 방법 | 실패 기준 |
|---|---|---|
| Maven | settings 에 `<mirrorOf>*</mirrorOf>` 로 Nexus 를 지정하고 빈 로컬 저장소에서 `dependency:go-offline`. `--offline-build` 면 이어서 `mvn -o package -DskipTests` | 종료 코드가 0 이 아님 |
| Gradle | `init-nexus.groovy` 가 모든 Maven 저장소(프로젝트, buildscript, pluginManagement, dependencyResolutionManagement)의 주소를 Nexus 로 바꾸고, 빈 Gradle 홈에서 `bundlerResolveAll` | 종료 코드가 0 이 아니거나 해석 실패가 있음 |

- 계정이 있으면 Maven 은 settings 의 `<server>`, Gradle 은 환경 변수로 넘긴다.
- 샘플마다 `[OK]` / `[실패]` 와 로그 끝부분을 출력하고 `결과: k/N 성공` 을 낸다. 실패가 있으면 종료 코드 1.
- 맞는 샘플이 하나도 없으면 오류다.

## 6. 도구 자동 받기 (collect 전용)

호스트가 64비트 Windows 일 때만 받는다. 다른 OS 이거나 `--no-tool-download` 면 설치된 것만 쓴다.

**mvn / gradle / npm 을 고르는 순서**

1. 명시한 실행 파일 (`--mvn-cmd` 등)
2. 지정한 버전 (`--maven-version` 등) — 받아 둔 것이 없으면 받는다
3. PATH 에 있는 것
4. `repos.json` 의 기본 버전을 받는다

**JDK**

1. `--jdk-version` 을 주면 그 버전을 받는다.
2. 아니면 설치된 것(`JAVA_HOME` → PATH)을 쓴다. 단, 실행되고 버전이 17 이상이고 `javac` 가 있어야 한다.
   맞지 않으면 그 이유를 로그에 남기고 쓰지 않는다.
3. 쓸 것이 없으면 기본 버전을 받는다.

**Python** (PyPI 수집의 pip 에만 쓴다): PATH 의 `python` / `python3` / `py` 중 3.9 이상이고 pip 이 있는 것을 쓰고, 없으면 기본 버전을 받는다.

고른 JDK 는 이 실행의 `JAVA_HOME` 과 `PATH` 앞에 넣어 mvn / gradle 이 물려받게 한다.

gradle 이 `Unsupported class file major version N` 으로 실패하면 (그 Gradle 이 지원하는 것보다 새 JDK, 예: Gradle 9.1 + JDK 27)
기본 버전 JDK(없으면 받는다)를 `JAVA_HOME` 으로 해서 한 번 더 실행하고, 이후 gradle 실행에는 처음부터 그 JDK 를 쓴다.
mvn 은 그대로 둔다. Step 3(verify)처럼 받을 수 없으면 경고만 남기고 실패한다.

**받는 방법**

| 도구 | 받는 곳 | 체크섬 |
|---|---|---|
| JDK | Adoptium API (Eclipse Temurin, Windows x64) | sha256 |
| Maven | Maven Central 의 `apache-maven-<버전>-bin.zip` | sha512 |
| Gradle | `services.gradle.org` 의 `gradle-<버전>-bin.zip` | sha256 |
| Node.js | `nodejs.org` 의 `node-v<버전>-win-x64.zip` | sha256 (`SHASUMS256.txt`) |
| Python | python.org 의 `python-<버전>-amd64.zip` (pip 포함) | sha256 (python.org 의 색인 `index-windows.json`) |

- 배포처가 알려 주는 체크섬과 맞을 때만 `%LOCALAPPDATA%\sneakernet\tools\<도구>-<버전>` 에 푼다. 설치나 관리자 권한은 없다.
- 이미 받아 둔 것은 다시 받지 않는다. 받다가 멈추면 임시 폴더만 남고 다음에 다시 받는다.
- 받지 못하면 이유와 함께 오류로 끝난다 (인터넷, 프록시, 버전 번호 확인 안내).
- 자동으로 받아 쓴 도구는 `_report.txt` 에 남는다.

## 7. GUI

화면 문구는 영어다. 자기 자신을 CLI 로 하위 프로세스로 실행하고 출력을 로그창에 보여 준다.
CLI 와 CLI 가 부르는 mvn / gradle / npm / pip 은 모두 창 없이(`CREATE_NO_WINDOW`) 실행한다.

### 7.1 화면 구조

- 최상위 탭이 종류: **Maven / Gradle**, **npm**, **Python (pip)**, **Ubuntu (apt)**, **Docker images**. 고른 탭은 파랑.
- 종류 탭 안에 Step 탭: **Step 1: Download**, **Step 2: Upload to Nexus**, (Maven / Gradle 만) **Step 3: Check**. 고른 탭은 초록.
- 탭마다 안내문, 입력란마다 회색 설명이 있다.
- 창 제목과 오른쪽 위에 `Version <번호> (build <커밋>, <날짜>)` 를 보인다.
- 아래에 진행 상태 줄, `Stop`, `Clear log`, 로그창(가로 스크롤 없이 줄바꿈).
- 로그 색: `오류` / `ERROR` / `[문제]` / `[실패]` 는 빨강, `WARNING` / `[경고]` 는 노랑, 실행한 명령(`$ ...`)은 파랑.

### 7.2 Step 1: Download

| 입력 | CLI 인자 |
|---|---|
| 파일 목록 (Ubuntu, Docker 는 없음) | `--input` |
| 한 줄에 하나씩 적는 칸 | 종류에 따라 `--coordinate` / `--npm` / `--pypi` / `--apt` / `--image` |
| Extra repositories (Maven 탭, 한 줄에 하나) | `--maven-repo`. 설정 파일에 저장한다. 주소 꼴이 아니면 안내 창 |
| Target systems | `--platforms` (Docker 탭에는 `docker_platform`, Ubuntu 탭에는 `apt_arch` 가 있는 플랫폼만 보인다) |
| Python versions (Python 탭) | `--python-versions` |
| Ubuntu version, Also download recommended packages (Ubuntu 탭) | `--ubuntu-release`, `--apt-recommends` |
| Empty the folder first… | `--force` |
| 고급: one build tool only / no older versions (Maven 탭) | `--no-cross` / `--no-losers` |
| 고급: Keep logs (기본 켬) | `--work-dir <다운로드 폴더>-work` |
| 고급: more detail | `-v` |
| 고급: Download everything again (Python 탭에는 없음) | `--no-cache` |
| 고급: JDK / Maven / Gradle version (Maven 탭), Node.js version (npm 탭) | `--jdk-version` 등 |
| 고급: Extra Maven goals | `--maven-goals` |
| 고급: Download folder | `--out` |

- 그 종류의 입력만 넘기므로 Step 1 은 그 종류만 받는다.
- 실행 전 확인: 입력이 하나도 없음, 좌표가 `group:artifact:version` / `group:artifact:type:classifier:version` 꼴이 아님, 대상 시스템이 하나도 없음 → 안내 창.
- **Start download**: "다운로드" 폴더의 새 폴더 `sneakernet-<날짜_시각>` 에 받는다. 위치를 묻지 않고 zip 도 만들지 않는다.
  자동으로 정한 폴더가 이미 있으면 새 이름으로 바꾼다.
- 버전 칸을 채운 도구는 실행 파일 경로를 넘기지 않는다 (경로가 버전보다 우선하므로).
- 끝나면 그 폴더를 탐색기로 연다. Docker 탭은 `_docker` 폴더를 연다 (tar 만 가져가면 된다).
- 종료 코드 2 는 "Finished with some failures" 로 보고 폴더를 연다. 그 밖의 0 이 아닌 코드는 "Failed" 다.
- **Create transfer zip...**: transfer zip(폐쇄망 반입용)을 만든다 (7.5). **Open result folder**, **Open summary report**(`_report.txt`)도 있다.

### 7.3 Step 2: Upload to Nexus

- `upload --dir <폴더> --kinds <종류> --report <폴더>-upload-<종류>-report.json` 을 실행하므로 그 종류만 올린다.
- 입력: Downloaded folder, Nexus address, User name, Password, 종류에 맞는 저장소 칸 하나
  (Maven repository / npm repository / PyPI repository / APT repository / Docker registry address).
- Downloaded folder 는 프로그램 주변에서 `_artifacts.csv` 가 있는 폴더를 찾아 미리 채운다.
- 선택: **Skip files that are already in Nexus** (`--check-exists`, Maven 탭만), **Trial run** (`--dry-run`).
- 계정을 적었으면 비밀번호가 있어야 실행한다. 비밀번호는 명령줄이 아니라 환경 변수 `NEXUS_PASSWORD` 로 넘긴다.

### 7.4 Step 3: Check (Maven / Gradle)

- `verify --samples <폴더> --tools <고른 도구>` 를 실행한다.
- Sample projects folder 는 Step 2 에서 폴더를 고르면 그 안의 `_samples` 로 채워진다.
- Maven program / Gradle program 은 PATH 와 흔한 설치 위치(환경 변수 `MAVEN_HOME` / `GRADLE_HOME`, Program Files,
  JetBrains, wrapper, chocolatey)에서 찾아 미리 채운다.
- 선택: **Also run a complete offline Maven build** (`--offline-build`).

### 7.5 transfer zip (폐쇄망 반입용)

`Create transfer zip...` 을 눌렀을 때만 만든다.

1. 이번 실행에서 받은 것이 없으면(`_report.txt` 가 있는 폴더가 없으면) 이전 다운로드 폴더를 고르게 한다.
2. 저장 위치를 묻는다 (USB 등). 다운로드 폴더 안에는 저장할 수 없다. 마지막 위치를 기억한다.
3. 만들고 나면 탐색기에서 zip 을 선택한 상태로 연다.

```
<이름>-transfer.zip
  READ ME FIRST.txt
  sneakernet.exe      프로그램 (압축 후 약 0.9 MB)
  repos.json          (고쳐 쓰는 PC 에서 만들었을 때만) 설정
  bundle/             수집 결과
```

- 프로그램 옆에 수집 결과 폴더(`_artifacts.csv` 가 있는 폴더)가 있으면 `bundle/` 에 든 종류의 탭에서 Step 2 가 열린다 (npm / PyPI / Ubuntu / Docker 만 들어 있으면 그 탭, 그 밖에는 Maven / Gradle).
- 이미 압축된 파일(jar, tgz, whl, deb 등)은 다시 압축하지 않는다.
- 프로그램을 `bundle/` 안이 아니라 옆에 두는 것은 내려받은 아티팩트가 있는 폴더에서 프로그램을 실행하지 않기 위해서다.

**dist zip** (프로그램 배포용, `python make_dist.py [경로]`, 기본 `sneakernet-<버전>-dist.zip`): `sneakernet.exe`(Step 1 부터). 수집 결과는 없다. `v<버전>` 태그를 push 하면 GitHub Actions
(`.github/workflows/release.yml`)가 빌드해 GitHub Release 에 올린다. 태그가 `rust/Cargo.toml` 의 버전과 다르면 실패한다.

### 7.6 저장되는 설정

`%APPDATA%\sneakernet\settings.json` 에 Nexus 주소, 저장소 이름들, 계정, Docker 레지스트리 주소, Python versions,
zip 저장 위치, 도구 버전 칸을 저장한다. **비밀번호는 저장하지 않는다.**

### 7.7 실행 제어

- 한 번에 하나만 실행한다. 실행 중에는 Start 버튼들이 꺼지고 `Stop` 이 켜진다.
- `Stop` 은 Windows 에서 하위 프로세스 트리(mvn / gradle 포함)를 함께 끝낸다. zip 만들기도 멈추고 만들던 파일을 지운다.
- 하위 프로세스를 띄우지 못하면 로그창에 `ERROR` 로 보여 준다.
- 실패하면 첫 `오류` 줄을 상태 줄에도 보여 준다.

## 8. 한계

- 빌드 파일을 하나씩 독립적으로 해석한다. 상대 경로 parent, 멀티모듈, `apply from:` 등은 실패하거나 불완전할 수 있다 (경고만).
- 탈락 버전은 POM / jar / `.module` 까지만 받는다.
- `pom.xml` 에 버전이 없는 기본 플러그인은 수집한 PC 의 Maven 버전 기준으로 받는다.
- JDK 12 이상에서는 Maven 의 `<os>` 프로필이 호스트 기준으로 활성화된다. 다른 플랫폼의 네이티브 파일은 `native_hints` 와
  `.module` 보강에 의존한다.
- PyPI 는 wheel 만, Docker 는 linux 이미지만 받는다.
- sources, javadoc, Gradle Wrapper, SNAPSHOT, 사내 저장소는 대상이 아니다.
- 매번 전체를 반입한다. 증분, 체크섬 매니페스트, 라이선스 점검은 없다.
- 프로그램과 도구 자동 받기는 64비트 Windows 전용이다.
- verify 는 Maven / Gradle 만 한다.

## 9. 실제 환경 검증 상태

명세대로 구현돼 있지만 실제 환경에서 확인한 범위는 다르다.

| 기능 | 상태 |
|---|---|
| Maven / Gradle collect (실제 mvn, gradle) | 확인 |
| Maven 파일 upload (실제 Nexus) | Python 으로 만든 0.7.1 까지만 확인 (810개). Rust 로 바꾼 뒤에는 **미확인** (가짜 Nexus 로만 시험) |
| 폐쇄망 PC 에서 exe 실행 (백신, 보안 정책) | **미확인** |
| npm collect, PyPI collect, Docker collect (실제 저장소) | 확인 |
| 도구 자동 받기 | 확인 |
| npm upload — `npm publish` 방식 | **미확인** (가짜 서버로만 시험. 이전의 components API 방식은 실제 Nexus 에서 확인했다) |
| PyPI upload, Docker upload | **미확인** (가짜 서버로만 시험) |
| 만든 tar 의 실제 `docker load` | **미확인** (형식 검사만 통과) |
| `--dry-run` 의 로그인 판정 (Nexus 가 틀린 계정에 401 을 준다는 전제) | **미확인** |
| verify (실제 Nexus) | **미확인** (실제 mvn + 임시 서버로는 확인) |
| SSL 검사 환경의 `Windows-ROOT` 재실행 | **미확인** |
| jar 없는 좌표(parent / BOM) 해석 | 좌표 4개만 확인 |
