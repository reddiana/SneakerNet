# SneakerNet 아키텍처

코드를 고치는 사람을 위한 문서다. **어떻게 구성했고 왜 그렇게 했는지, 고칠 때 어디를 봐야 하는지**를 적는다.

- 무엇을 하는지(옵션, 출력, 규칙): [기능 명세](specification.md)
- 결정의 배경과 버린 대안: [ADR 0001 준비물 줄이기](adr/0001-reduce-prerequisites.md), [ADR 0002 Rust 전환](adr/0002-rust-rewrite.md)

## 1. 큰 그림

```
 인터넷 PC                                            폐쇄망 PC
┌──────────────────────────────┐                  ┌──────────────────────────────┐
│ sneakernet.exe (화면)         │                  │ sneakernet.exe (화면)         │
│   │ 자기 자신을 인자와 함께 실행  │                  │   │                          │
│   ▼                          │   반입 zip        │   ▼                          │
│ sneakernet.exe collect ...   │ ───(USB 등)────►  │ sneakernet.exe upload ...    │──► Nexus 3
│   │                          │                  │ sneakernet.exe verify ...    │◄── (hosted 저장소)
│   ├─ mvn / gradle / npm / pip│                  │   └─ mvn / gradle            │
│   └─ HTTP 로 직접 받기         │                  └──────────────────────────────┘
└──────────────────────────────┘
```

세 명령은 서로를 부르지 않는다. `collect` 가 만든 **폴더**가 둘 사이의 유일한 약속이다 (4장).
그래서 폐쇄망 쪽은 수집 코드와 관계없이 고치고 시험할 수 있다.

구현은 Rust 크레이트 하나(`rust/`)다. Python 은 테스트와 개발용 스크립트에만 쓴다.

## 2. 실행 파일은 하나, 프로세스는 둘

`sneakernet.exe` 의 시작점은 `rust/src/gui/main.rs` 의 `main` 이다.

| 실행 | 동작 |
|---|---|
| 인자 없음 (더블클릭) | 화면 (`show_window`) |
| 인자 있음 | 명령줄 (`sneakernet::cli_main`, `lib.rs`) |

화면에서 Start 를 누르면 `App::spawn` 이 **같은 exe 를 인자와 함께 하위 프로세스로** 띄우고 출력을 로그창에 옮긴다.
프로세스를 나눈 이유는 세 가지다.

- 몇 분씩 걸리는 일을 해도 화면이 멈추지 않는다.
- `Stop` 이 하위 프로세스 트리(mvn, gradle 과 그 자식까지)를 `taskkill /T` 로 통째로 끝낼 수 있다.
- 화면과 명령줄의 동작이 갈라지지 않는다. 화면이 하는 일은 로그창 첫 줄의 `$ sneakernet ...` 명령과 같다.

예외는 반입 zip 만들기다. 파일을 묶기만 하므로 화면 프로세스의 스레드에서 한다 (`App::write_zip`, `files::write_transfer_zip`).

### 화면용 exe 로 만든 까닭

Windows 의 exe 파일 앞부분에는 "콘솔용 / 화면용" 가운데 하나가 적혀 있다 (PE 헤더의 subsystem, 빌드할 때 정해진다).
Windows 와 셸은 **프로그램 코드가 실행되기 전에** 이 값을 보고 동작을 정하므로, 프로그램이 인자를 보고 바꿀 수 없다.

| 적힌 값 | 더블클릭 | PowerShell 에서 실행 |
|---|---|---|
| 콘솔용 | 검은 콘솔 창이 함께 뜬다 | 끝날 때까지 기다리고 출력이 보인다 |
| **화면용** (지금) | 콘솔 창이 없다 | 기다리지 않고, 출력도 저절로는 보이지 않는다 |

대부분 더블클릭으로 쓰므로 화면용으로 만들었다 (`#![windows_subsystem = "windows"]`). Java 의 `java.exe` / `javaw.exe` 처럼
파일을 둘로 나누면 단점이 없어지지만, 파일 하나가 배포와 보안 프로그램 승인에 단순해서 하나로 했다 (2026-12-21 사용자 결정).

남는 문제는 이렇게 처리한다.

- **출력**: `win::use_parent_console` 이 부른 쪽의 콘솔에 붙는다. 파이프나 파일로 이미 연결된 것은 그대로 둔다. `AttachConsole` 이 그것까지 콘솔로 바꾸므로 되돌려 놓는다
  (화면이 띄운 경우와 테스트가 그렇다). `tests/test_console.py` 가 진짜 콘솔에서 확인한다.
- **기다리기**: 셸이 정하는 일이라 프로그램이 바꿀 수 없다. 부르는 쪽에서 기다리게 한다. 2026-12-21 확인한 결과:

| 부르는 방법 | 기다리는가 | 출력, 종료 코드 |
|---|---|---|
| cmd 배치 파일 (`> log.txt` 포함) | 예 | 정상 |
| PowerShell `Start-Process ... -Wait -NoNewWindow -PassThru` | 예 | 정상 (`.ExitCode`) |
| PowerShell `& sneakernet.exe ... \| Out-Host` (변수에 담을 때는 `\| Out-String`) | 예 | 정상 (`$LASTEXITCODE`) |
| PowerShell `$v = & sneakernet.exe ...`, `$(& sneakernet.exe ...)` | **아니오** | 출력이 비고, 프로그램은 닫힌 파이프에 쓰다 죽는다 |

## 3. 소스 구성

아래로 갈수록 바탕이 되는 것이다.

| 층 | 파일 (`rust/src/`) | 하는 일 |
|---|---|---|
| 화면 | `gui/main.rs` | 탭과 칸 구성, 인자 만들기, 하위 프로세스, 로그창 |
| | `gui/page.rs` | Step 탭 하나의 배치와 스크롤 |
| | `gui/files.rs` | 설정 저장, 폴더와 도구 찾기, 반입 zip |
| | `gui/win.rs` | Win32 호출 감싸기. `unsafe` 는 되도록 여기와 창 프로시저에만 둔다 |
| 명령 | `lib.rs`, `cli.rs` | 명령 고르기, 인자 해석, 실패할 때 실행 환경 출력 |
| | `collect.rs`, `upload.rs`, `verify.rs` | 명령마다의 흐름 |
| 수집 | `maven.rs`, `gradle.rs`, `init-resolve.groovy` | mvn / gradle 을 실제로 돌려 해석 |
| | `stage.rs`, `enrich.rs` | 받은 것을 한 폴더로 합치고, 모자란 파일 채우기 |
| | `npm_fetch.rs`, `pypi.rs` + `pip_target.py`, `apt.rs`, `docker_pull.rs` | 나머지 종류 |
| | `tools.rs`, `cache.rs` | 도구 자동 받기, 다운로드 캐시와 Maven 프록시 |
| 업로드 | `npm.rs`, `docker.rs` | npm publish 방식, 레지스트리 API. Maven / PyPI / apt 는 `upload.rs` 안에 있다 |
| 확인 | `init-nexus.groovy` | Gradle 의 저장소를 모두 Nexus 로 바꾼다 |
| 바탕 | `common.rs` | 좌표, `repos.json`, 플랫폼 거르기, 파일 쓰기, 병렬 실행, 진행 표시 |
| | `http.rs`, `proxy.rs` | 요청과 재시도, 프록시 |
| | `proc.rs` | 자식 프로세스 실행, 인증서 / JDK 문제 때 다시 실행 |
| | `envinfo.rs` | 로그에 남기는 버전 정보 |
| | `pom.rs`, `entities.rs`, `zip.rs`, `tar.rs` | 파일 형식 |

`repos.json`, init script 두 개, `pip_target.py` 는 빌드할 때 exe 안에 들어간다. 실행할 때 필요하면 작업 폴더에 써서 쓴다.

## 4. 반입 폴더: collect 와 upload 사이의 약속

```
bundle/
  <group>/<artifact>/<version>/...   Maven2 레이아웃. 그대로 maven2 저장소의 경로가 된다
  _npm/  _pypi/  _apt/  _docker/     나머지 종류
  _samples/                          입력한 빌드 파일 사본 (verify 가 쓴다)
  _artifacts.csv                     목록. 이 파일이 있으면 화면이 수집 결과 폴더로 본다
  _report.txt                        요약. 다운로드가 끝까지 갔다는 표시이기도 하다
```

`_` 로 시작하는 것은 Maven 업로드 대상이 아니다. 새 종류를 더할 때도 이 규칙을 지킨다.

이 폴더에는 **이번에 필요한 것만** 들어가야 한다. 그래서 캐시나 PC 의 `~/.m2` 를 그대로 쓰지 않는다 (5.2).
내려받은 파일이 있는 폴더에서는 프로그램을 실행하지 않는다. zip 에서도 exe 를 `bundle/` 밖에 둔다.

## 5. collect 의 흐름 (Maven / Gradle)

`collect.rs` 의 `run` → `collect_java`.

1. **존재 확인**: 직접 적은 좌표가 저장소에 있는지 먼저 본다. 없는 것은 빼 두고 나머지를 받는다.
2. **1차 해석**: 입력한 도구로, 대상 플랫폼마다 한 번씩. 좌표는 Maven 과 Gradle 둘 다로 해석한다.
3. **교차 해석**: 입력하지 않은 쪽 도구로 직접 의존성과 탈락 버전을 다시 해석한다.
4. **정규화** (`stage.rs`): Maven 로컬 저장소와 Gradle 캐시를 Maven2 레이아웃 하나로 합친다. 2, 3 이 끝날 때마다 한다.
5. **보강** (`enrich.rs`): parent POM, BOM, `.module`, 네이티브 파일, 탈락 버전 등 모자란 것을 저장소에서 직접 받는다.

### 5.1 의존성 해석을 직접 만들지 않은 까닭

Maven 과 Gradle 의 해석 규칙(충돌, BOM, 변형 고르기, 플러그인)을 흉내 내면 실제 빌드와 달라진다. 그래서 도구를 빈 저장소에서
실제로 돌리고, 도구가 내려받은 파일을 가져온다. 교차 해석과 보강은 Nexus 를 Maven 과 Gradle 이 함께 쓰기 때문에 필요하다.
두 도구는 같은 라이브러리에서 서로 다른 파일을 요구한다 (예: Gradle 은 `.module`, Maven 은 parent POM).

Ubuntu 만 예외로 해석을 직접 한다. Windows 에는 apt 가 없고, 규칙이 색인(`Packages`)만으로 정해지기 때문이다.

### 5.2 다운로드 캐시가 프록시인 까닭

캐시를 `~/.m2` 처럼 직접 쓰게 하면 예전에 받은 것까지 섞여 "이번에 필요한 것"을 알 수 없다. 그래서 mvn / gradle 에는 매번 빈 저장소를 주고,
원격 저장소 주소를 `http://127.0.0.1:<포트>/https/<host>/...` 로 바꿔 준다. `MavenProxy` 가 캐시에 있으면 디스크에서, 없으면 원래 저장소에서 받아 준다.

- 로그에는 프록시 주소가 찍힌다. 사용자에게 보여 줄 때는 `MavenProxy::unmap` 으로 되돌린다.
- `pom.xml` 의 `<repositories>` 는 프록시를 거치지 않는다.
- 바뀔 수 있는 파일(`maven-metadata`, SNAPSHOT)과 404 는 캐시하지 않는다. 보강만 "모든 저장소에 없음"을 30일 기억한다.

### 5.3 Gradle init script

`init-resolve.groovy` 는 모든 configuration 을 lenient 로 해석한다. lenient 는 실패를 조용히 넘기므로 실패 목록을 따로 파일에 적는다.
`[bundler] resolving ::c<번호>` 줄은 진행 표시가 읽는다. 문구를 바꾸면 `gradle.rs` 도 함께 고친다.

## 6. 밖의 프로그램을 띄울 때

**자식 프로세스는 모두 `proc::command` 로 띄운다.** 콘솔 창 없이, 빈 표준 입력으로 실행한다. 그냥 띄우면 콘솔 창이 열리고,
그 창이 닫히면 자식이 `0xC000013A` 로 출력 없이 죽는다.

mvn / gradle 은 `proc::run_java`, `proc::run_gradle` 로 돌린다. 출력에서 아는 문제를 보면 한 번 더 실행한다.

| 로그에 나온 것 | 하는 일 |
|---|---|
| `PKIX path building failed` | Windows 인증서 저장소를 쓰게 해서 다시 실행 (회사 SSL 검사) |
| `Unsupported class file major version` | 기본 JDK 로 다시 실행 (JDK 가 Gradle 보다 새것) |
| `SocketOptions` | `os.name` 덮어쓰기를 빼고 다시 실행 (`maven.rs`, JDK 12+) |

npm 은 네트워크 오류면 프록시 없이 다시 실행한다 (`npm_fetch.rs`).

## 7. 화면과 명령줄이 주고받는 것

화면은 아래만 보고 판단한다. 바꾸면 양쪽과 `tests/test_gui.py` 를 함께 고친다.

| 무엇 | 뜻 |
|---|---|
| 종료 코드 | 0 성공, 1 실패, 2 일부만 받음(collect), 130 중단 |
| 줄의 시작 글자 (`오류`, `ERROR`, `[문제]`, `[실패]`, `WARNING`, `[경고]`) | 글자색. 첫 오류 줄은 상태 줄에도 보인다 |
| `NEXUS_PASSWORD` 환경 변수 | 비밀번호. 명령줄과 로그에 남기지 않는다 |
| `--args-file` | 인자가 8000자를 넘으면 파일로 넘긴다 (Windows 명령줄 한도 32767자) |

화면 쪽 스레드 규칙: 창은 화면 스레드에서만 만진다. 출력을 읽는 스레드는 `Event` 를 채널에 넣고, 100ms 타이머의 `drain` 이 로그창에 옮긴다.

## 8. 테스트

- **끝에서 끝까지** (`tests/`, Python): 빌드한 exe 를 띄워 가짜 저장소 / 가짜 Nexus / 가짜 mvn 을 상대로 확인한다. 내부 함수를 부르지 않아 구현을 바꿔도 남는다.
- **화면** (`tests/test_gui.py`, `gui_driver.py`): 창을 숨겨 띄우고 창 메시지로 칸을 채우고 단추를 누른다. 파일 선택 창은 숨길 수 없어 잠깐 보인다.
- **단위** (`cargo test`): 해석 규칙과 파일 형식.

지킬 것:

- 테스트마다 빈 포트와 자기 임시 폴더를 쓴다. 동시에 여러 개가 돈다.
- 단추를 누른 뒤에는 정해진 시간을 쉬지 말고 결과가 나타날 때까지 기다린다 (`Gui._wait`).
- 탐색기를 여는 코드는 `explorer_allowed()` 를 본다. 이것을 빠뜨린 곳이 있어, 테스트가 띄운 탐색기 창 13개가 CPU 를 다 쓰고
  관계없는 화면 테스트까지 시간 초과로 실패한 적이 있다 (2026-12-21).

## 9. 고칠 때 볼 곳

| 하려는 일 | 볼 곳 |
|---|---|
| 옵션 더하기 | 명령 파일의 `OPTIONS` → 화면에도 있으면 `gui/main.rs` → 명세 |
| 화면의 칸 더하기 | `gui/main.rs`, 회색 설명을 붙인다 → `test_gui.py` → `python tools/render_gui_screens.py` 로 그림 다시 그리기 |
| 저장소, 플랫폼, 도구의 기본 버전 바꾸기 | `repos.json` (코드는 고치지 않는다) |
| 새 종류 더하기 | `apt.rs` 와 `upload.rs` 의 apt 부분이 가장 최근 본보기. `_<종류>/` 폴더, `KINDS`, `bundle_kind`, 존재 확인, 시험 실행까지 |
| 새 외부 도구나 서버 쓰기 | `envinfo::tool` / `envinfo::note` 로 버전을 로그에 남긴다 |

### 문제를 쫓을 때

1. 받은 로그의 `실행 환경` 부분에서 커밋과 도구 버전을 본다. 동료의 버전이 최신이 아닐 수 있다.
2. 화면의 문제인지 가르려면 로그창의 `$ sneakernet ...` 명령을 그대로 직접 실행해 본다.
3. mvn / gradle 이 실패했으면 작업 폴더(`--work-dir`, 화면에서는 다운로드 폴더 옆의 `...-work`)의 `logs/` 를 본다.
4. 라이브러리가 빠졌으면 `_artifacts.csv` 의 출처 칸으로 어느 단계에서 들어왔는지 본다.
5. 실행이 아예 막히거나 몇 분 멈추면 보안 프로그램을 의심한다 (ADR 0002 의 사례).

## 10. 빌드와 배포

- 툴체인은 `x86_64-pc-windows-gnu`. Visual Studio 와 C 런타임 재배포 패키지가 필요 없고, Windows 에 있는 DLL 만 쓴다.
  `native-tls`, `schannel`, `windows-sys` 의 버전을 고정한 이유는 ADR 0002 "도구" 에 있다.
- 버전은 `rust/Cargo.toml`, 커밋은 `build.rs` 가 넣는다.
- `make_dist.py` 가 배포 zip 을 만들고, `v<버전>` 태그를 push 하면 GitHub Actions 가 같은 일을 해 Release 에 올린다.
