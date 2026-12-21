# ADR 0001: 실행 준비물 줄이기

- 상태: **결정** (2026-12-01 구현. Python이 없는 PC에서의 실행과 폐쇄망 반입 시험은 남음)
- 2026-12-21: Rust 로 옮기면서([ADR 0002](0002-rust-rewrite.md)) B(Python 동봉)는 없앴다. A(도구 자동 받기)는 그대로이고, Python 도 자동으로 받는 도구가 되었다
- 날짜: 2026-11-30 (2026-12-01 검토 반영)
- 관련: [ADR 0002: Rust로 다시 작성할지](0002-rust-rewrite.md)

## 배경

실행 준비물이 많아서 불편하다. 인터넷 PC와 폐쇄망 PC 둘 다 해당한다.
작성자의 PC에는 필요한 것이 설치되어 있지만, 이 도구를 함께 쓸 동료의 PC에는 없을 것이다.
현재 필요한 것은 다음과 같다.

| 단계 | 어디서 | 필요한 것 |
|---|---|---|
| Step 1 다운로드 | 인터넷 PC | Python 3. 받을 종류에 따라 JDK 17+, `mvn`, `gradle`, `npm` (lock 파일이 없을 때), `pip` (Python 패키지) |
| Step 2 업로드 | 폐쇄망 PC | Python 3 |
| Step 3 확인 (선택) | 폐쇄망 PC | Python 3, JDK, `mvn` 및/또는 `gradle` |

## 검토한 방법

두 방법은 서로 대신하는 것이 아니며, 동료가 쓰려면 둘 다 필요하다.
A만 만들면 동료는 인터넷 PC에 여전히 Python을 설치해야 한다.

| PC | 동료가 하는 일 | 필요한 방법 |
|---|---|---|
| 인터넷 PC | 배포 zip을 풀고 더블클릭 | B (Python 동봉), 나머지 도구는 A |
| 폐쇄망 PC | 반입 zip을 풀고 더블클릭 | B (인터넷 PC에서 쓴 Python을 반입 zip에도 복사) |

양쪽 PC가 Windows일 때를 전제로 한다.
따로 적은 측정값 말고는, 아래의 크기, 작업량, 효과는 검토하면서 한 예상이며 시제품으로 확인한 것은 없다.

### A. 도구 자동 받기 (인터넷 PC)

JDK, Maven, Gradle, Node가 없으면 첫 다운로드 때 공식 배포처에서 zip으로 받는다.

- 설치하지 않고 `%LOCALAPPDATA%\sneakernet\tools`에 풀어 쓴다. 관리자 권한, `PATH`, `JAVA_HOME` 설정이 필요 없다.
- 지금 보는 탭에 필요한 것만 받는다. Docker 탭은 아무것도 받지 않는다.
- Maven / Gradle 탭은 입력이 `pom.xml` 하나여도 JDK, `mvn`, `gradle`을 모두 갖춰야 한다.
  지금은 반대쪽 도구가 없으면 경고만 남기고 교차 해석을 건너뛰어(`snk/collect.py`), Maven과 Gradle 양쪽 지원이 보장되지 않는다.
- 쓰는 도구는 **지정한 버전, 설치된 도구, 기본 버전** 순서로 정한다. JDK는 버전 조건(17+)에 맞아야 쓴다.
- Maven과 Gradle 모두 버전을 지정할 수 있어야 한다. `pom.xml`에 버전이 없는 기본 플러그인은 Maven 버전에 따라 달라질 수 있어
  폐쇄망 빌드 환경에 맞춰야 하고, 오래된 `build.gradle`은 최신 Gradle에서 실패할 수 있다.
- 받은 파일은 체크섬을 확인한다. 버전과 해시를 `repos.json`에 고정할지, 배포처가 주는 해시를 쓸지 정해야 한다.
- JDK는 배포판마다 라이선스 조건이 달라 어느 것을 받을지 정해야 한다 (예: Temurin).
- 단점: 처음 한 번 수백 MB를 더 받는다. 회사 정책이나 프록시가 배포처를 막으면 직접 설치해야 한다.
  그러면 동료에게는 효과가 없으므로, 만들기 전에 동료 PC 환경에서 배포처에 접속되는지 확인한다.

### B. 도구를 Python과 함께 배포하기 (양쪽 PC)

프로그램을 Python과 함께 배포 zip으로 나눠 주고, 반입용 zip에는 같은 Python을 넣을지 물어서 넣는다.
`Start sneakernet.bat`은 동봉한 Python이 있으면 그것을, 없으면 PC에 설치된 Python을 실행한다.

반입용 zip에 Python을 넣을지 묻기:

- 폐쇄망 PC에 Python이 있는지는 상황마다 다르고, 있으면 빼서 zip 크기를 줄일 수 있다.
- `Create transfer zip...`을 누르면 저장 위치를 고르기 전에 묻는다. GUI 문구는 영어로 한다. 예:
  "Include Python in the zip? Choose Yes if the air-gapped PC may not have Python. The zip gets about 20 MB bigger."
- 기본값은 **포함**이다. 빼고 반입했는데 Python이 없으면 다시 반입해야 한다.
- zip의 `READ ME FIRST.txt`는 지금 "Python 3 required"라고 적혀 있으므로, 선택에 맞게 바꾼다.
- 포함한 zip과 뺀 zip을 모두 시험해야 한다.
- 배포 zip에는 이 질문이 없다. Python이 없으면 GUI가 뜨지 않으므로, 동료에게 줄 때는 Python을 넣는 것을 기본으로 한다.

나머지:

- 압축을 풀고 더블클릭하면 실행된다. 동료 PC에 Python이 있는지, 어느 버전인지에 영향받지 않고, 쓰는 Python 버전이 고정된다.
- 인터넷 PC에서 Python 패키지를 받으려면 동봉한 Python에 `pip`이 있어야 한다. 폐쇄망 업로드에는 필요 없다.
- tkinter가 포함된 Python이어야 한다. 인터넷 PC에 설치된 Python을 복사하는 방법이 가장 간단해 보이지만,
  Python이 없는 PC에서 실행되는지 시험해야 한다. 공식 embeddable zip에는 tkinter가 없는 것으로 알고 있다 (확인하지 않았다).
  python-build-standalone과 PyInstaller도 후보이며 시험하지 않았다.
  PyInstaller exe는 ADR 0002의 exe처럼 백신이나 보안 정책에 막힐 수 있다.
- 크기 측정 (2026-12-01, 작성자 PC의 Python 3.15 폴더를 파일별로 압축한 합계): 전체 약 109MB,
  테스트, 문서, `site-packages`, `include`, `libs`, `idlelib`, `Scripts` 등을 빼면 약 21MB.
  줄인 폴더가 실행되는지는 시험하지 않았다. `site-packages`를 뺐으므로 `pip`은 포함되지 않은 크기다.
- 매번 전체를 반입하므로, Python을 넣으면 반입 zip이 매번 그만큼 늘어난다.
- 실행 파일과 DLL이 든 zip이 폐쇄망 반입 검사를 통과하는지 확인해야 한다.
- 지금 반입 zip의 bat은 PATH의 Python만 부르므로(`sneakernet_gui.py`의 `START_BAT`), 위의 실행 순서대로 바꿔야 한다.

### 권하지 않는 방법

- 모든 도구를 담은 Docker 이미지: Docker가 새 준비물이 되고 GUI를 쓰기 번거로워진다.
- Maven/Gradle 없이 Python으로 직접 의존성 해석: 실제 도구와 결과가 달라져 폐쇄망 빌드에서 라이브러리가 빠질 수 있다.

## 한계

폐쇄망의 확인 단계(Step 3)에는 A와 B를 모두 만들어도 JDK와 `mvn`/`gradle`이 필요하다.
선택 단계이므로 이번 범위에서는 뺀다.

## 결정

A와 B를 모두 만든다. B의 방식(동봉할 Python의 종류와 구성)은 2번 시험 결과에 따라 조정한다.
다음 순서로 만든다. 당장 시험할 곳이 없어 시험보다 B 개발을 먼저 한다 (2026-12-01).
시험에서 막히면 B를 일부 다시 만들 수 있다.

1. **B:** 배포 zip과 반입 zip에 Python을 동봉한다.
2. **반입과 실행 시험:** 동봉한 Python이 Python이 없는 PC에서 실행되는지, 폐쇄망 반입 검사를 통과하는지 확인한다.
   Python이 없는 환경에서 실행을 확인하기 전에는 푸시하지 않는다.
3. **A:** 동료 PC 환경에서 배포처 접속을 확인한 뒤 도구 자동 받기를 만든다.

폐쇄망의 Python 문제는 폐쇄망 PC를 위한 Rust 전환([ADR 0002](0002-rust-rewrite.md))으로도 풀 수 있다.
다만 B를 만들면 동료가 Python을 설치하지 않아도 되므로, 그것만을 위해 Rust로 옮길 이유는 없어진다.
Rust로 옮겨도 PyPI 수집에는 Python이 계속 필요하다.

## 구현하면서 정한 것 (2026-12-01)

사용자가 개발 중의 결정과 병합, 푸시를 맡겼다 ("알아서 결정하고 나중에 알려주세요", "머지/푸시도 알아서 하세요").
그래서 시험(2번)과 동료 PC의 배포처 접속 확인을 하기 전에 A까지 구현해 `main`에 합쳤다.
위의 "Python이 없는 환경에서 실행을 확인하기 전에는 푸시하지 않는다"는 이 위임에 따라 적용하지 않았다.

| 항목 | 결정 | 이유 |
|---|---|---|
| 동봉할 Python | zip을 만드는 PC의 설치 폴더에서 필요한 파일만 복사 (`snk/pyruntime.py`) | 따로 받을 것이 없고 tkinter가 들어 있다 |
| `pip` | 배포 zip에만 넣는다 | 폐쇄망 업로드에는 필요 없다 |
| 동봉 Python이 안 될 때 | bat이 설치된 Python으로 넘어간다 | 시험 전이라 대비한다 |
| 배포 zip 만들기 | GUI가 아니라 `make_dist.py` | 작성자만 쓴다 |
| 체크섬 | `repos.json`에 고정하지 않고 배포처가 주는 값을 쓴다 | 버전을 바꿀 때 해시를 고칠 필요가 없다. 받다가 깨진 것은 잡지만, 배포처의 파일과 해시가 함께 바뀐 것은 잡지 못한다 |
| JDK 배포판 | Eclipse Temurin 17 | 무료로 쓸 수 있고 API로 버전과 해시를 준다 |
| 기본 버전 | Maven 3.9.16, Gradle 9.8.0 (이전에 실제 수집을 확인한 버전), Node.js 26.14.0 (작업일에 nodejs.org 목록의 최신 LTS) | |
| 설치된 JDK | 17 이상이고 `javac`가 있어야 쓴다 | JRE를 거른다 |
| 설치된 `mvn`, `gradle`, `npm` | 버전을 검사하지 않고 쓴다 | 문제가 있으면 버전을 지정해 피할 수 있다 |
| 자동 받기 대상 | Windows 64비트만. 확인 단계(`verify`)는 제외 | 위의 전제와 한계 |

## 확인한 것 (2026-12-01, 작성자 PC)

- 배포 zip을 새 폴더에 풀고 환경 변수를 줄여 실행: 로드한 모듈과 확인한 DLL(`vcruntime140`, `tcl90`, `libssl`)이 그 폴더의 것이고
  Tk 창, HTTPS, `pip`이 동작했다. 반입 zip의 bat은 동봉 Python으로 GUI를 띄웠고, 동봉 Python을 일부러 고장 내면 설치된 Python으로 넘어갔다.
- `PATH`에 System32만 두고 `JAVA_HOME` 없이 실제 수집: 네 도구를 받아 `samples/pom.xml`(491 GAV), npm, PyPI를 받았다.
- 이 PC에는 Windows Sandbox가 없어, **Python이 설치되지 않은 PC에서의 실행은 확인하지 못했다.**
