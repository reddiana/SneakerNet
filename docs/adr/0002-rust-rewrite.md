# ADR 0002: Rust로 다시 작성할지

- 상태: **구현함** (2026-12-18 결정, 2026-12-21 전환 완료. 폐쇄망 PC 에서의 실행과 실제 Nexus 업로드 확인은 남음)
- 날짜: 2026-11-30 (2026-12-18 결정 반영)
- 관련: [ADR 0001: 실행 준비물 줄이기](0001-reduce-prerequisites.md)

## 배경

[ADR 0001](0001-reduce-prerequisites.md)에서 폐쇄망 PC에 Python을 설치하지 않도록 반입용 zip에 Python을 넣는 방법을 검토했다.
이에 대해 사용자가 "Rust 버전을 만들면 zip에 Python을 넣을 필요가 없다"고 제안했다. Windows 실행 파일로 만들면 맞는 말이다.

검토 시점의 코드는 테스트를 빼고 Python과 Groovy 약 4,000줄이다 (`sneakernet.py`, `sneakernet_gui.py`, `snk/`).

## 검토한 범위

아래의 작업량과 위험은 검토하면서 한 예상이며 시제품으로 확인한 것은 없다.

| 범위 | 얻는 것 | 부담 |
|---|---|---|
| 업로드만 Rust (CLI와 업로드 화면) | 폐쇄망 업로드에 준비물 없음 | 업로드 기능을 Python과 Rust 두 곳에서 고쳐야 함 |
| 전체를 Rust로 | 실행 파일 하나, 코드도 한 벌 | 코드와 GUI를 다시 작성하고 다시 검증해야 함 |

### 전체를 바꿔도 남는 준비물

- Maven/Gradle 수집에는 JDK, `mvn`, `gradle`이 필요하다.
- PyPI 수집은 `pip`으로 의존성을 해석하므로 Python이 필요하다. 없애려면 pip의 해석 기능을 직접 만들어야 해서 권하지 않는다.
- 폐쇄망의 확인 단계에는 JDK와 `mvn`/`gradle`이 필요하다.

즉 인터넷 PC의 불편은 Rust로 풀리지 않으며, ADR 0001의 도구 자동 받기가 따로 필요하다.

### 옮길 때의 위험

- 실제 `mvn`, `gradle`, npm 저장소, Nexus를 상대로 찾아 고친 예외 처리가 많아, 빠뜨리면 같은 문제를 다시 겪는다.
- tkinter를 그대로 쓸 수 없어 Rust GUI 라이브러리로 화면을 새로 만들어야 한다.
- 서명하지 않은 exe는 회사 백신이나 보안 정책에 막힐 수 있다. 작은 exe를 먼저 반입해 실행되는지 확인해야 한다.
- 이 PC에는 Rust가 있는지 확실하지 않다 (Bash의 PATH에서 `cargo`, `rustc`를 찾지 못했다).

## 권장안 (결정 전)

- 목적이 "폐쇄망에 Python을 설치하지 않기"뿐이면 zip에 Python을 넣는 쪽(ADR 0001의 B)이 훨씬 적은 작업이다.
- 실행 파일 하나로 배포하고 앞으로도 Rust로 관리하려면 전체 전환을 고려할 만하다.
  업로드부터 옮겨 실제 Nexus에서 확인한 뒤 수집을 옮기고, 전환이 끝나면 Python 코드는 없앤다.
- 먼저 업로드 CLI만 시제품으로 만들어, 폐쇄망에서 exe가 실행되고 업로드되는지 확인한 뒤 전체 전환을 정한다.
  Rust를 새로 설치해야 하면 먼저 사용자에게 확인한다.

> 2026-12-01: ADR 0001에서 Python 동봉(B)을 결정해 구현했다. 그래서 "폐쇄망에 Python을 설치하지 않기"만을 위해서는
> Rust로 옮길 이유가 없다. 이 문서에서 B와 Rust 중 하나를 고른다는 말은 그 전의 것이다.

## 남은 결정

1. ~~Rust로 옮길지~~ → 옮긴다 (2026-12-18).
2. ~~시제품부터 만들지~~ → 업로드부터 옮기고, 폐쇄망에서 exe 가 실행되는지 본 뒤 계속한다.
3. ~~GUI 라이브러리~~ → Win32 직접 (2026-12-21, 아래 "3~5단계").

## 결정 (2026-12-18)

사용자가 Rust로 옮기기로 했다. 목적은 **반입 zip 용량 줄이기**이고, "테스트 케이스를 충분히 확보하고 진행"하라고 했다.
아래 순서, 테스트 방식, 도구 선택은 내가 정했다. 사용자가 보고 바꿀 수 있다.

### 측정 (2026-12-18, Python 3.15.2, zip 압축 후)

| 반입 zip 안 | 크기 |
|---|---|
| `python/` 동봉 Python (pip 포함) | 19.9 MB (pip 빼면 17.9 MB). 큰 것: `libcrypto-3.dll` 6.1 MB, Tcl/Tk DLL 5.7 MB, `python315.dll` 7.8 MB (압축 전) |
| `sneakernet/` 프로그램 | 0.1 MB |
| `bundle/` 받은 라이브러리 | 받은 것에 따라 다름 (예: 71 MB) |

Rust 실행 파일이 `python/` 을 대신한다. 실행 파일 크기는 첫 시제품에서 잰다 (GUI 포함 압축 후 수 MB 예상, 확인 전).

### 순서

반입 zip 에 필요한 것은 폐쇄망에서 쓰는 Step 2(업로드)와 Step 3(확인)뿐이므로 그것부터 옮긴다.
3단계가 끝나면 반입 zip 에서 Python 을 뺄 수 있어 목적을 이룬다. 4단계부터는 코드를 한 벌로 만드는 일이다.

1. **업로드 CLI** (`upload`, Maven → npm → PyPI → apt → Docker). 끝나면 폐쇄망 PC 에 exe 를 반입해 백신·보안 정책에 막히지 않는지,
   실제 Nexus 에 올라가는지 확인한다. 막히면 여기서 다시 정한다.
2. **확인 CLI** (`verify`).
3. **GUI Step 2 / 3** 과 반입 zip: 반입 zip 에 Python 대신 exe 를 넣는다. 그동안 Step 1 은 Python 프로그램(dist zip)이 맡는다.
   반입 zip 을 받은 PC 에서 다시 다운로드(Step 1)를 하려면 dist zip 이 따로 있어야 한다.
4. **수집** (`collect`): Maven/Gradle 보강, npm, apt, Docker, 도구 자동 받기, 캐시 프록시.
   PyPI 는 `pip download` 를 계속 쓰므로 Python 이 필요하다. 도구 자동 받기처럼 Python embeddable 을 받아 pip 만 돌린다.
5. **GUI Step 1**, dist zip 을 exe 로. 끝나면 Python 코드(`snk/`, `sneakernet*.py`)를 지운다. 테스트는 Python 으로 남는다.

각 단계는 Python 버전과 같은 명령줄, 같은 출력 문구(`오류:` 줄, `[확인]` 줄 등 GUI 와 테스트가 읽는 것)를 낸다.
옮기는 동안 GUI(Python)는 옮긴 명령을 exe 로 부를 수 있다.

### 테스트

- 끝에서 끝까지 테스트는 Python 그대로 둔다. 가짜 Nexus, 가짜 저장소, 가짜 레지스트리는 테스트 도구일 뿐이라 반입 zip 에 들어가지 않는다.
  `tests/helpers.run_cli` 는 환경 변수 `SNEAKERNET_CLI` 에 실행 파일이 있으면 그것을 별도 프로세스로 띄우고,
  없으면 지금처럼 `sneakernet.main` 을 부른다. **같은 테스트가 Python 버전과 Rust 버전을 모두 통과해야 한다.**
  (외부 명령 래퍼로 Python CLI 를 띄워 업로드 테스트 7개가 통과하는 것을 확인했다.)
- 2026-12-18 테스트 84개 중 CLI 를 부르는 것은 34개, Python 함수를 직접 부르는 것은 50개다.
  직접 부르는 테스트는 그 모듈을 옮길 때 같은 입력과 기대값으로 Rust 의 `#[test]` 로 옮긴다.
- 모듈을 옮기기 **전에** 그 기능의 CLI 테스트에 빈 곳이 없는지 보고, 모자라면 Python 버전에 먼저 테스트를 더해 통과시킨다.
  그 테스트가 Rust 버전의 기준이 된다.
- 옮기는 동안에는 `SNEAKERNET_CLI_COMMANDS=upload` 처럼 옮긴 명령만 실행 파일로 돌리고, 반입 폴더를 만드는 collect 는 Python 으로 돌린다.
- 업로드 (2026-12-18): `tests/test_upload.py` 17개를 더했다. collect 없이 반입 폴더를 직접 만들고 `snk` 를 import 하지 않아,
  Python 버전을 지운 뒤에도 남는다. 다룬 것: 올리는 파일과 빼는 파일, 내용 그대로인지, 올리는 순서, 주소 형식, `--check-exists`,
  재배포 금지 저장소, 503 재시도와 끝내 실패한 파일, 인증 실패, `NEXUS_PASSWORD`, 저장소 문제, 입력 오류, 접속 실패,
  npm 태그·scoped 이름·체크섬·README, 깨진 tgz, PyPI sdist, apt Distribution 을 못 읽을 때, 모든 종류를 한 번에, 대상 누락 안내,
  옛 형식 Docker 폴더. 가짜 Nexus 에 실패를 일부러 내는 옵션(`fail`, `flaky`, `repos_status`)을 더했다.
  HTTP 라이브러리가 만드는 오류 문구(예: urllib 의 "HTTP Error 500")는 검사하지 않는다.
- 실제 환경에서 찾아 고친 예외(이 문서 "옮길 때의 위험", CLAUDE.md 의 "실제 환경에서 확인한 것")는 테스트가 없으면 옮기기 전에 테스트로 만든다.

### 도구

- Rust stable, 대상 `x86_64-pc-windows-gnu`. Visual Studio Build Tools(수 GB, 회사 라이선스 확인 필요)가 없어도
  rustup 이 링커를 함께 설치한다. 이 PC 에는 2026-12-18 현재 Rust 가 없다.
- HTTP 는 `ureq` 2 + `native-tls`(Windows 의 schannel)다. OpenSSL DLL 이 없고, Windows 인증서 저장소를 쓰므로
  회사 SSL 검사 인증서도 Python 처럼 믿는다. rustls 는 ring / aws-lc 가 C 컴파일러를 요구해 이 PC 에서 빌드되지 않는다.
  `schannel` 0.1.28+ / `windows-sys` 0.61 은 GNU 툴체인에서 dlltool + 어셈블러(as)를 요구해 역시 빌드되지 않아,
  `native-tls = "=0.2.12"`, `schannel 0.1.27`(Cargo.lock), `windows-sys 0.59`(미리 만든 import 라이브러리)로 고정했다.
- GUI 라이브러리는 3단계 전에 크기와 한글 표시를 시제품으로 보고 정한다 (후보: egui, Win32 직접).
- 소스는 이 저장소의 `rust/` 에 둔다.

## 진행

### 1단계 upload (2026-12-18, `rust/`)

- Maven, npm, PyPI, apt, Docker 업로드와 시험 실행(`--dry-run`)을 모두 옮겼다. 인자, 출력 문구, 보고서 JSON 은 Python 버전과 같다.
  버전은 빌드할 때 `snk/__init__.py` 의 `__version__` 을, 커밋은 git 을 읽어 넣는다 (`rust/build.rs`).
  upload 밖의 명령(collect, verify)은 "아직 없습니다" 로 끝난다 (종료 코드 2).
- `SNEAKERNET_CLI=rust/target/release/sneakernet.exe SNEAKERNET_CLI_COMMANDS=upload python run_tests.py` 로
  전체 101개가 통과한다 (업로드를 부르는 test_pipeline / test_packages / test_apt / test_cache 포함). Rust 단위 테스트 8개.
- 릴리스 exe 0.93 MB, zip 압축 0.48 MB (동봉 Python 19.9 MB). DLL 없이 단독 실행되고, 실제 HTTPS(repo1.maven.org)에 접속됐다.
- Python 버전과 다른 점 (알고 둔 것):
  - 프록시: 환경 변수(`HTTP_PROXY` 등)만 읽는다. Python urllib 은 환경 변수가 없으면 Windows 인터넷 옵션의 프록시도 읽는다.
  - 끝내 실패한 요청의 이유 문구 (`HTTP 500 <본문>` / 연결 오류는 ureq 의 영어 문구). 테스트는 앞부분만 본다.
  - 실행 환경 줄: Python 줄 대신 `실행 파일: <경로>`, 첫 줄 끝에 `Rust 판`.
- **남은 확인**: 폐쇄망 PC 에서 백신·보안 프로그램이 exe 를 막지 않는지, 실제 Nexus 에 올라가는지 (사용자).

### 2단계 verify (2026-12-21)

- 먼저 `tests/test_verify.py` 를 Python 버전에 더했다 (가짜 mvn / gradle, 15개. 그 밖에 Rust 버전에서만 도는 것 3개).
  다룬 것: 샘플 찾기와 복사, 도구 찾기, 넘기는 인자와 settings.xml, 로그인, 로그 끝부분 표시, `--offline-build`,
  인증서 오류 재실행, 해석 실패 목록, 너무 새 JDK, 임시 폴더 삭제.
- `SNEAKERNET_CLI_COMMANDS=upload,verify` 로 전체 119개 통과 (실제 Gradle 로 하는 verify 2개 포함). Rust 단위 테스트 12개.
  exe 1.02 MB. init script 두 개는 exe 에 들어 있다.
- 실제 Maven 3.10.3 으로도 확인했다: Maven Central 을 Nexus 주소로 보여 주는 임시 서버에서 `--offline-build` 까지 성공,
  jar 하나를 404 로 만들면 그 좌표를 대며 실패. **실제 Nexus 로는 아직 확인하지 않았다.**
- Python 버전과 다른 점: `http://` 없는 주소를 받는다 (upload 와 같게. Python 버전은 죽는다). 같은 `--work-dir` 로 다시 실행할 수 있다.
  터미널이 아닌데 비밀번호가 없으면 오류로 끝난다 (Python 버전은 Windows 에서 입력을 기다리며 멈춘다. upload 도 같다).

### 마지막 Python 버전의 tag (2026-12-21 사용자 요구)

- `python-0.7.1` = main 93c6dbc. 자동 릴리스 조건(`v*`)에 걸리지 않는 이름이다.
- Python 코드를 지우기 전에 Python 버전이 더 바뀌면, 지우기 직전 커밋에 `python-<버전>` 을 새로 단다.

### 3~5단계 collect, GUI, Python 코드 삭제 (2026-12-21)

사용자가 "python을 rust로 전환하는 것"이 요건이라고 확인하고 "시제품 없이 끝까지 진행"하라고 해서, 폐쇄망 확인을 기다리지 않고
collect(4단계) → GUI 전체와 zip(3, 5단계) 순서로 한 번에 옮기고 Python 코드를 지웠다.

- **결과**: 배포 zip 과 반입 zip 에서 프로그램이 차지하는 크기가 약 20 MB 에서 약 1 MB 로 줄었다
  (실행 파일 하나로 합친 뒤에는 `sneakernet.exe` 1.8 MB, 압축 후 0.9 MB). Windows 에 기본으로 있는 DLL 만 쓴다.
- **실행 파일은 `sneakernet.exe` 하나** (2026-12-21 사용자 결정). 인자가 없으면 화면, 있으면 명령줄로 동작하고, 화면은 자기 자신을 하위 프로세스로 띄운다.
  처음에는 화면(`Start sneakernet.exe`)과 명령줄(`sneakernet/sneakernet.exe`) 두 파일이었다. 하나로 합치면서 화면용 exe 가 되어
  PowerShell 에서 직접 부를 때 끝나기를 기다리지 않는다. 화면으로 쓰는 사람에게는 보이지 않는 단점이라 받아들였다.
  원리와 부르는 방법은 [아키텍처](../architecture.md) 2장.
- **GUI 는 Win32 직접** (windows-sys). 표준 컨트롤이라 한글 입력기와 화면 읽기 프로그램이 그대로 동작하고 가장 작다.
  egui 등은 OpenGL 과 한글 글꼴이 따로 필요하고, 이 PC 의 툴체인에서 빌드되는지도 불확실했다. 시제품으로 비교하지는 않았다.
- **PyPI** 는 계속 `pip download` 를 쓴다. pip 이 있는 Python 이 없으면 python.org 의 zip 을 자동으로 받는다 (약 30 MB, 인터넷 PC 에만).
- **프록시**: 환경 변수가 없으면 Windows 인터넷 옵션도 읽는다 (`proxy.rs`). 1단계에 적은 차이는 없어졌다.
- xz 는 `lzma-rust2` 다. `lzma-rs` 는 블록이 여러 개인 실제 Ubuntu 색인을 읽지 못했다.
- 버전은 `rust/Cargo.toml` 에 적는다. 전환한 첫 버전은 0.8.0 이다.
- **테스트**: 끝에서 끝까지 테스트는 Python 그대로이고 실행 파일만 상대한다 (`SNEAKERNET_CLI_COMMANDS` 는 없앴다).
  Python 함수를 부르던 테스트는 Rust `#[test]` 나 CLI 테스트로 옮겼다. 전에 없던 화면 테스트(`tests/test_gui.py`)는
  창을 숨겨 띄우고 창 메시지로 조작한다.
- **Python 버전과의 비교** (2026-12-21): `samples/pom.xml` 을 실제 mvn / gradle 로 같은 PC 에서 두 버전이 받게 했더니
  받은 파일 601개의 이름과 내용이 모두 같았다. `samples/build.gradle` 도 받은 라이브러리가 모두 같다
  (602개. `_artifacts.csv` 의 줄 순서와 `_samples` 의 settings.gradle 줄바꿈 문자만 다르다).
- **exe 실행이 막히거나 멈춘 사례** (2026-12-21, 개발 PC, AhnLab V3 실시간 검사 켜짐): 복사한 `sneakernet.exe` 하나가 몇 분 동안
  `Permission denied` 로 실행되지 않았고, 내용이 같은 다른 복사본은 2분 가까이 멈췄다가 정상 실행됐다. 다른 폴더에 새로 복사한 6개는
  바로 실행됐다. 사용자에 따르면 PC 보안 솔루션이 막은 것으로 보이며, 사용자가 승인했다.
  보안 솔루션이 있는 다른 PC 에서도 처음 실행할 때 승인이 필요할 수 있다.
- **실제 저장소로 확인한 것** (2026-12-21): `samples/pom.xml` (370 GAV)과 좌표 3개를 실제 mvn / gradle 로, npm, PyPI(Python 자동 받기 포함),
  Ubuntu jammy `zip`, Docker `hello-world` / `alpine:3.20`.
- **남은 확인** (사용자만 할 수 있음): 폐쇄망 PC 에서 백신·보안 정책이 서명 없는 exe 를 막지 않는지, 실제 Nexus 업로드와 확인.
  막히면 태그 `python-0.7.1` 의 Python 버전으로 돌아갈 수 있다.
- 저장소를 git clone 해서 쓰던 동료는 이제 GitHub Release 의 dist zip 을 받아야 한다 (저장소에는 실행 파일이 없다).
