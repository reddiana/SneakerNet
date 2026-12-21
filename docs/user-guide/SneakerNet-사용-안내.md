---
title: SneakerNet 사용 안내
tags: [sneakernet, 폐쇄망, nexus]
---

# SneakerNet 사용 안내

## 소개

**SneakerNet** 은 인터넷이 되는 PC에서 라이브러리와 패키지를 받아, **폐쇄망의 Nexus Repository 3** 에 올려 주는 도구입니다.
폐쇄망의 빌드(Maven, Gradle, npm, pip, apt, docker)는 그 Nexus 하나만 바라보면 됩니다.

받을 수 있는 것:

| 종류 | 무엇을 넣나 | Nexus 저장소 형식 | 안내 |
|---|---|---|---|
| Maven / Gradle | `pom.xml`, `build.gradle`, `group:artifact:version` | maven2 (hosted) | Maven / Gradle (2장) |
| npm | `package-lock.json`, `package.json`, `이름@버전` | npm (hosted) | npm (3장) |
| Python (pip) | `requirements.txt`, `이름==버전` | pypi (hosted) | Python (4장) |
| Ubuntu (apt) | `apt install` 할 패키지 이름 | apt (hosted) | Ubuntu (5장) |
| Docker 이미지 | `이름:태그` | docker (hosted) | Docker (6장) |

**종속성까지 모두** 받습니다. 예를 들어 `spring-core` 하나를 적으면 그것이 필요로 하는 라이브러리도 함께 받고,
Ubuntu 의 `zip` 을 적으면 `libc6` 같은 기본 패키지까지 받습니다.

### 작업 흐름

```
[인터넷 PC]                                    [폐쇄망 PC]
Step 1 Download ──► transfer zip ──(USB 등)──► Step 2 Upload ──► Nexus ──► (Step 3 Check)
```

| 단계 | 어디서 | 하는 일 |
|---|---|---|
| **Step 1: Download** | 인터넷 PC | 적은 것과 그 종속성을 새 폴더에 받고, `Create transfer zip...` 으로 반입할 zip 하나를 만든다 |
| **Step 2: Upload to Nexus** | 폐쇄망 PC | zip 을 풀고 실행해 Nexus 에 올린다 |
| **Step 3: Check** (선택) | 폐쇄망 PC | Maven / Gradle 만. Nexus 만으로 원래 프로젝트가 해석되는지 확인한다 |

반입할 것은 **transfer zip 파일 하나**입니다. 그 안에 프로그램과 받은 파일이 함께 들어 있어서
폐쇄망 PC 에 아무것도 설치하지 않아도 Step 2 를 할 수 있습니다.

### 화면 둘러보기

![SneakerNet 화면](images/00-overview.svg)

1. **종류 탭** (파랑): 무엇을 받을지 고릅니다. 고른 탭이 파랗게 칠해집니다.
2. **Step 탭** (초록): 그 종류의 작업 순서입니다. 왼쪽부터 차례로 합니다.
3. **로그 창**: 진행 상황이 나옵니다. 빨간 줄은 오류, 노란 줄은 경고입니다.
4. **버전**: 문제를 알릴 때 이 번호를 함께 알려 주세요.

화면 글은 영어입니다. 입력란마다 아래에 회색 설명이 있으니 그것만 읽어도 쓸 수 있게 되어 있습니다.

> [!NOTE]
> 이 문서의 그림은 실제 프로그램을 띄워 컨트롤의 위치와 글자를 읽어 그린 것입니다 (`tools/render_gui_screens.py`).
> 글꼴과 테두리 모양은 실제 화면과 조금 다를 수 있지만 배치와 문구는 같습니다. 주소와 경로는 예시입니다.

### 차례

1. 준비: 프로그램 받기와 Nexus 저장소 만들기
2. Maven / Gradle ← 가장 자세한 안내. 다른 종류도 먼저 읽어 두면 좋습니다
3. npm
4. Python (pip)
5. Ubuntu (apt)
6. Docker 이미지
7. 문제 해결

## 1. 준비: 프로그램 받기와 Nexus 저장소 만들기


### 1.1 인터넷 PC 에 프로그램 받기

GitHub Releases(https://github.com/reddiana/SneakerNet/releases) 의 최신 버전에서
`sneakernet-<버전>-dist.zip` 을 받아 아무 곳에나 풉니다. **Windows 64비트 PC 라면 아무것도 설치하지 않아도 됩니다.**

> [!WARNING] 저장소를 git clone 해서 쓰던 경우
> 0.8.0 부터는 `git pull` 로 받은 폴더에 실행 파일이 없습니다. 위의 dist zip 을 받아 쓰세요. 새 버전도 같은 곳에서 받습니다.

압축을 푼 폴더의 **`sneakernet.exe`** 를 더블클릭하면 창이 열립니다.
프로그램은 이 파일 하나입니다.

> [!NOTE] 보안 프로그램이 승인을 물을 수 있습니다
> 서명되지 않은 프로그램이라 PC 의 보안 프로그램이 처음 실행할 때 막거나 승인을 요구할 수 있습니다.
> 창은 떴는데 `Start download` 에서 막힐 수도 있습니다 (작업을 시작할 때 프로그램이 자기 자신을 한 번 더 실행합니다). 새 버전을 받으면 다시 물을 수 있습니다.

#### 도구는 자동으로 받습니다

Maven / Gradle, npm, Python 패키지를 받을 때 필요한 도구가 PC 에 없으면, 처음 한 번 공식 배포처에서 받아
`%LOCALAPPDATA%\sneakernet\tools` 에 풀어 씁니다. 설치, 관리자 권한, `PATH` 설정이 필요 없습니다.

| 도구 | 언제 | 기본 버전 | 받는 크기 |
|---|---|---|---|
| JDK (Temurin) | Maven / Gradle | 17 | 약 182MB |
| Maven | Maven / Gradle | 3.9.16 | 약 9MB |
| Gradle | Maven / Gradle | 9.8.0 | 약 145MB |
| Node.js | npm 에서 lock 파일 없이 받을 때 | 26.14.0 | 약 39MB |
| Python | Python (pip) | 3.13.17 | 약 30MB |

처음 실행은 도구를 받느라 몇 분 더 걸립니다. 회사 정책이나 프록시가 배포처를 막으면 직접 설치해야 합니다.
Ubuntu, Docker 는 별도 도구가 필요 없습니다 (Docker 프로그램도 필요 없습니다).

### 1.2 폐쇄망 Nexus 에 저장소 만들기 (처음 한 번)

Nexus 관리 화면의 **Repositories → Create repository** 에서 **hosted** 형식으로 만듭니다.
쓰는 종류만 만들면 됩니다. 이름은 자유이며, 아래는 프로그램의 기본값입니다.

| 종류 | Recipe | 이름 예 | 설정 |
|---|---|---|---|
| Maven / Gradle | **maven2 (hosted)** | `maven-hosted` | Version policy: Release, Deployment policy: Allow redeploy 권장 |
| npm | **npm (hosted)** | `npm-hosted` | |
| Python | **pypi (hosted)** | `pypi-hosted` | |
| Ubuntu | **apt (hosted)** | `apt-jammy` | Distribution: `jammy`, Signing Key: GPG 개인키 (Ubuntu (5장) 참고) |
| Docker | **docker (hosted)** | `docker-hosted` | HTTP 커넥터 포트(예: 8082)를 연다 |

> [!WARNING]
> `proxy` 나 `group` 형식 저장소에는 올릴 수 없습니다. 반드시 **hosted** 에 올립니다.

> [!TIP]
> 빌드가 `maven-public` 같은 **group** 저장소에서 받는다면, 올린 hosted 저장소를 그 group 의 **멤버로 추가**해야
> 빌드에서 보입니다. 업로드는 됐는데 빌드가 못 찾는 경우 가장 먼저 확인할 곳입니다.

올릴 계정에는 그 저장소에 쓰기 권한(`nx-repository-view-<형식>-<이름>-add`, `-edit`)이 있어야 합니다.

### 1.3 반입할 매체

transfer zip 은 받는 양에 따라 수백 MB 를 넘을 수 있습니다.
**FAT32 로 포맷된 USB 는 4GB 를 넘는 파일을 담지 못합니다.** zip 이 그보다 크면 exFAT 이나 NTFS 매체를 씁니다.

## 2. Maven / Gradle 라이브러리 반입


맨 위 종류 탭에서 **Maven / Gradle** 을 고릅니다. Step 1 → Step 2 → (Step 3) 순서로 진행합니다.
다른 종류(npm, Python, Ubuntu, Docker)도 흐름은 같으므로 이 문서를 먼저 읽어 두면 좋습니다.

### Step 1: Download — 인터넷 PC 에서

![Maven / Gradle Step 1](images/10-maven-step1.svg)

1. **`Add file...`** 로 프로젝트의 `pom.xml` 이나 `build.gradle` / `build.gradle.kts` 를 넣습니다.
   - **폐쇄망에서 실제로 빌드할 바로 그 파일**이어야 합니다. 버전 하나만 달라도 필요한 라이브러리가 달라집니다.
   - 여러 개를 넣을 수 있고 파일 이름은 자유입니다 (예: `pom23.xml`, `pom26.xml`). 각 파일은 따로 해석됩니다.
2. **`Single libraries`** 에는 파일 없이 받을 라이브러리를 한 줄에 하나씩 적습니다. 파일과 함께 써도 됩니다.
   ```
   org.springframework:spring-core:6.1.14
   com.google.guava:guava:33.3.1-jre
   ```
   - Maven 오류에 찍힌 classifier 좌표도 그대로 붙여 넣을 수 있습니다:
     `io.netty:netty-resolver-dns-native-macos:jar:osx-x86_64:4.1.141.Final`
   - parent POM 이나 BOM(jar 가 없는 좌표)도 적을 수 있고, 수백 개를 한 번에 붙여 넣어도 됩니다.
   - **`Extra repositories`** 는 보통 비워 둡니다. Maven Central, Google, Gradle Plugin Portal, Red Hat 은 항상 찾아봅니다.
     여기에 없는 라이브러리를 받을 때만 그 저장소 주소를 한 줄에 하나씩 적습니다 (로그인이 필요 없는 곳만).
     적은 주소는 다음에 열어도 남아 있습니다.
     ```
     https://packages.confluent.io/maven/
     ```
3. **`Target systems`** 에서 라이브러리를 쓸 운영체제를 고릅니다. 기본값(linux-x86_64, windows-x86_64)이면 대부분 충분합니다.
   netty, JavaFX 처럼 운영체제마다 파일이 다른 라이브러리만 영향을 받습니다.
4. **`Start download`** 를 누릅니다. 저장 위치는 묻지 않고 "다운로드" 폴더에 `sneakernet-<날짜_시각>` 폴더를 새로 만듭니다.
   - 몇 초마다 로그에 `좌표 k/N 완료, 지금: <좌표> (받은 크기, 경과 시간)` 이 나옵니다.
   - 라이브러리 수에 따라 몇 분에서 수십 분 걸립니다. 처음에는 JDK / Maven / Gradle 을 받느라 더 걸립니다.
   - 끝나면 받은 폴더가 탐색기로 열립니다.
5. **`Create transfer zip...`** 을 누릅니다 (아래 "transfer zip 만들기").
6. **`Open summary report`** 로 `_report.txt` 를 열어 `[문제]`, `[실패]` 가 없는지 확인합니다.

> [!NOTE] 일부만 실패했을 때
> 적은 것 중 저장소에 없는 버전이나 이름이 있어도 **나머지는 받습니다.** 받지 못한 것은 로그 끝과 `_report.txt` 의
> `[실패]` 아래에 빨간 `오류:` 줄로 이유와 함께 나오고, 로그에 `Finished with some failures` 가 찍힙니다.
> 없는 버전이면 있는 최근 버전 목록을, 없는 이름이면 철자를 확인하라는 안내를 붙여 줍니다.
> `pom.xml` 안의 잘못된 버전도 같은 형식으로 **파일의 몇 번째 줄인지**까지 알려 줍니다.

#### transfer zip 만들기

`Create transfer zip...` 을 누르면 **저장 위치**를 묻습니다. USB 드라이브 등을 고릅니다. 다음에는 마지막으로 고른 위치에서 시작합니다.

다 만들어지면 그 폴더가 탐색기로 열리고 zip 이 선택되어 있습니다. 이 **zip 파일 하나만** 폐쇄망으로 가져가면 됩니다.

| 무엇 | 어디에 |
|---|---|
| 받은 라이브러리 | "다운로드" 폴더의 `sneakernet-<날짜_시각>\` (매번 새 폴더) |
| Maven / Gradle 로그 | "다운로드" 폴더의 `sneakernet-<날짜_시각>-work\` |
| **transfer zip** | 직접 고른 곳의 `sneakernet-<날짜_시각>-transfer.zip` |

> [!TIP]
> 프로그램을 껐다 켠 뒤에 `Create transfer zip...` 을 누르면, 이전에 받아 둔 `sneakernet-<날짜_시각>` 폴더를 먼저 고르게 합니다
> (`-work` 로 끝나는 폴더가 아닙니다). 반입이 끝나면 "다운로드" 폴더의 `sneakernet-...` 폴더들은 지워도 됩니다.

#### 고급 옵션 (보통은 건드리지 않음)

`Show advanced options` 를 누르면 나옵니다. 창에 다 들어가지 않으면 탭 오른쪽에 스크롤바가 생깁니다 (마우스 휠도 됩니다).

![고급 옵션](images/11-maven-step1-advanced.svg)

| 옵션 | 언제 쓰나 |
|---|---|
| Faster but less complete: resolve with one build tool only | Maven 과 Gradle 중 한쪽만 Nexus 를 쓸 때. 보통은 양쪽으로 해석해 둘 다 되게 합니다 |
| Do not download older versions that lost a version conflict | 쓰지 않음 (빌드가 깨질 수 있습니다) |
| Keep the Maven / Gradle logs | 기본 켬. 실패 원인 분석용 `-work` 폴더 |
| JDK / Maven / Gradle version | **폐쇄망 빌드의 Maven 버전과 맞추고 싶을 때** 적습니다 (예: `3.8.8`). 비우면 설치된 것, 없으면 기본 버전 |
| Extra Maven goals | 폐쇄망 오프라인 빌드에서 테스트 라이브러리(surefire provider 등)가 빠질 때 `verify` 를 적습니다 |
| Download everything again (do not reuse earlier downloads) | 받은 파일이 깨졌다고 의심될 때만. 보통은 끕니다 (아래 "다운로드 캐시") |
| Download folder | 받을 폴더를 직접 정할 때 |

### Step 2: Upload to Nexus — 폐쇄망 PC 에서

1. transfer zip 을 폐쇄망 PC 로 옮겨 **압축을 풀고** `sneakernet.exe` 를 더블클릭합니다.
   zip 안에서 바로 실행하지 말고 반드시 풀어서 실행합니다.
2. zip 에 든 종류의 **Step 2 탭이 바로 열립니다.**

![Maven / Gradle Step 2](images/12-maven-step2.svg)

1. **`Downloaded folder`** — 압축 푼 곳의 `bundle` 폴더가 자동으로 채워집니다. 비어 있으면 `Choose...` 로 고릅니다.
2. **`Nexus address`** — 예: `http://nexus.mycompany.local:8081`
3. **`User name` / `Password`** — 올릴 권한이 있는 Nexus 계정. 비밀번호는 저장하지 않으므로 매번 넣습니다
   (나머지 값은 이 PC 에 기억됩니다).
4. **`Maven repository`** — maven2 (hosted) 저장소의 **이름** (예: `maven-hosted`).
5. 먼저 **`Trial run`** 을 체크한 채로 해 봅니다. 아무것도 올리지 않고 올릴 파일 수를 센 뒤, Nexus 접속, 계정, 저장소 이름과
   형식을 확인합니다. 틀린 것은 빨간 `오류:` 줄로 나옵니다. (업로드 권한은 실제로 올려 봐야 압니다.)
6. 통과하면 `Trial run` 체크를 풀고 **`Start upload`** 를 누릅니다.
   로그 끝에 `완료: 업로드 N, 건너뜀 N, 실패 0` 이 나오면 끝입니다.

- `Skip files that are already in Nexus` 를 체크하면 파일마다 Nexus 에 먼저 물어 이미 있는 것은 올리지 않습니다
  (시작이 느려지는 대신 같은 파일을 두 번 올리지 않음). 체크하지 않아도 재배포가 막힌 저장소에서는 이미 있는 파일을
  건너뛰고 계속 진행합니다.
- 결과 보고서는 `bundle` 옆에 `bundle-upload-maven-report.json` 으로 남습니다.

### Step 3: Check (선택) — 폐쇄망 PC 에서

Nexus **하나만** 바라보고 **빈 캐시**에서 원래 프로젝트가 해석되는지 확인합니다. 이 PC 에 JDK 와 `mvn` 또는 `gradle` 이
있어야 합니다 (Step 3 은 도구를 자동으로 받지 않습니다).

![Maven / Gradle Step 3](images/13-maven-step3.svg)

1. **`Sample projects folder`** — Step 2 에서 폴더를 고르면 `bundle\_samples` 로 자동으로 채워집니다.
2. **`Maven program` / `Gradle program`** — PATH 에 없어도 흔한 설치 위치에서 찾아 채워집니다.
   비어 있으면 `Choose...` 로 설치 폴더의 `bin\mvn.cmd`, `bin\gradle.bat` 을 고릅니다.
3. **`Check with`** — 설치되지 않은 도구는 체크를 풉니다.
4. 비밀번호를 넣고 **`Start check`**. `Check passed: builds can get everything they need from Nexus.` 가 나오면 성공입니다.

### 폐쇄망 빌드에서 쓰기

빌드의 `settings.xml`(Maven) 이나 `repositories { }`(Gradle) 가 Nexus 를 가리키게 합니다.
group 저장소를 쓴다면 올린 hosted 저장소가 그 group 의 멤버여야 합니다 (준비 (1장) 참고).
그래도 실패하면 문제 해결 (7장) 의 "업로드는 됐는데 빌드가 실패할 때" 를 봅니다.

## 3. npm 패키지 반입


### Step 1: Download — 인터넷 PC 에서

종류 탭에서 **npm** 을 고릅니다.

![npm Step 1](images/20-npm-step1.svg)

1. **`Add file...`** 로 프로젝트의 `package-lock.json`(권장) 이나 `package.json` 을 넣습니다.
   - `package-lock.json` 이 있으면 **거기 적힌 버전 그대로** 받고, npm 도 필요 없습니다.
   - `package.json` 만 넣으면 같은 폴더의 lock 파일을 쓰고, 없으면 npm 으로 버전을 정합니다
     (설치는 하지 않습니다. npm 이 없으면 Node.js 를 자동으로 받습니다).
2. 파일 없이 받을 패키지는 **`Single packages`** 에 `이름@버전` 으로 한 줄에 하나씩 적습니다.
   ```
   express@4.19.2
   @types/node@20.14.0
   ```

`Target systems` 에서 고른 운영체제용 파일만 받습니다 (esbuild 처럼 운영체제마다 파일이 다른 패키지).
`Start download` → `Create transfer zip...` 은 Maven / Gradle (2장) 과 같습니다.

### Step 2: Upload to Nexus — 폐쇄망 PC 에서

![npm Step 2](images/21-npm-step2.svg)

입력은 Maven 과 같고, 저장소 칸만 **`npm repository`**(npm hosted 저장소 이름, 예: `npm-hosted`) 입니다 ①.
`Trial run` 으로 먼저 확인한 뒤 올립니다.

- `npm publish` 와 같은 방식으로 올리므로 Nexus 에서 따로 작업할 필요가 없습니다.
- 이미 있는 버전은 건너뜁니다. 이미 있는 더 높은 버전이 `latest` 에서 밀려나지 않도록, 낮은 버전은 `sneakernet-older` 태그로 올립니다.

### 폐쇄망에서 쓰기

```bash
npm install --registry http://nexus.mycompany.local:8081/repository/npm-hosted/
```

`package-lock.json` 의 `resolved` 가 `registry.npmjs.org` 를 가리키고 있어도 npm 은 `--registry` 로 준 주소에서 받습니다.
매번 적기 번거로우면 프로젝트의 `.npmrc` 에 `registry=...` 를 적어 둡니다.

> [!WARNING]
> git 주소나 파일 경로로 적은 의존성은 받지 않습니다 (경고로 알려 줍니다).

## 4. Python 패키지 반입


### Step 1: Download — 인터넷 PC 에서

종류 탭에서 **Python (pip)** 을 고릅니다. 아래 그림은 `requests==2.32.3` 을 받은 뒤의 화면입니다.

![Python Step 1](images/30-python-step1.svg)

1. 프로젝트의 `requirements.txt` 를 `Add file...` 로 넣거나 (이름은 자유, `.txt`),
   **`Single packages`** 에 `이름==버전` 으로 한 줄에 하나씩 적습니다. 예: `requests==2.32.3`
2. **`Python versions`** 에 **폐쇄망에서 쓸 Python 버전**을 적습니다 (예: `3.11`, 여러 개면 `3.11,3.12`).
   이 PC 의 Python 버전이 아니라 **설치할 곳의 버전**입니다. 파일이 버전마다 다르기 때문입니다.
3. `Target systems` 에서 설치할 곳의 운영체제를 고르고 `Start download`. 로그 ③ 처럼
   `PyPI 파일 N개` 가 나오면 끝입니다. 이어서 `Create transfer zip...`.

- 고른 운영체제와 Python 버전마다 wheel(`.whl`) 을 종속성까지 받습니다.
  `pywin32; sys_platform == 'win32'` 같은 조건도 **대상 운영체제 기준**으로 판단합니다.
- 이 PC 에 pip 이 있는 Python (3.9 이상)이 있으면 그것을 쓰고, 없으면 자동으로 받습니다.

> [!WARNING]
> wheel 이 없고 소스 배포본(`.tar.gz`)만 있는 패키지는 받지 못하고 오류로 알려 줍니다.

### Step 2: Upload to Nexus — 폐쇄망 PC 에서

![Python Step 2](images/31-python-step2.svg)

저장소 칸이 **`PyPI repository`**(pypi hosted 저장소 이름, 예: `pypi-hosted`) 인 것 말고는 Maven 과 같습니다 ①.

### 폐쇄망에서 쓰기

```bash
pip install -r requirements.txt --index-url http://nexus.mycompany.local:8081/repository/pypi-hosted/simple --trusted-host nexus.mycompany.local
```

Nexus 가 HTTP 이면 `--trusted-host` 가 필요합니다. 매번 적기 번거로우면 `pip.ini`(Windows) / `pip.conf`(Linux) 의
`[global]` 에 `index-url`, `trusted-host` 를 적어 둡니다.

## 5. Ubuntu 패키지(.deb) 반입


Windows PC 에서도 받을 수 있고 apt 나 Ubuntu 가 필요 없습니다.

### Step 1: Download — 인터넷 PC 에서

종류 탭에서 **Ubuntu (apt)** 를 고릅니다. 아래 그림은 `zip` 을 받은 뒤의 화면입니다.

![Ubuntu Step 1](images/40-ubuntu-step1.svg)

1. **`Packages`** 에 `apt install` 뒤에 적듯이 한 줄에 하나씩 적습니다. 예: `zip`, `unzip`, 버전을 고정하려면 `zip=3.0-12ubuntu0.1`
2. **`Ubuntu version`** 에 **폐쇄망 Ubuntu 의 버전**을 적습니다. `jammy`, `22.04`, `22.04.4` 모두 됩니다.
   폐쇄망 Ubuntu 에서 `lsb_release -cs` 로 확인할 수 있습니다.
3. `Start download`. 로그 ③ 처럼 Ubuntu 색인을 받은 뒤 `Ubuntu 패키지 N개` 가 나오면 끝입니다.
   색인을 받느라 처음 30초 정도 걸립니다. 이어서 `Create transfer zip...`.

- 그 버전의 저장소(`-updates`, `-security` 포함)에서 가장 높은 버전을 고르고, 필요한 패키지(Pre-Depends, Depends)를
  `libc6` 같은 기본 패키지까지 **모두** 받습니다. 이미 설치된 것은 apt 가 알아서 건너뜁니다.
- 추천 패키지(Recommends)는 `Also download recommended packages` 를 체크했을 때만 받습니다
  (체크하지 않으면 `apt install --no-install-recommends` 와 같습니다).
- `Target systems` 는 보통 `linux-x86_64`(amd64) 입니다.

### Nexus 준비 (처음 한 번)

apt (hosted) 저장소는 **서명 키**가 있어야 만들 수 있습니다. Ubuntu PC 에서 키를 만듭니다:

```bash
gpg --batch --pinentry-mode loopback --passphrase '비밀문구' --quick-gen-key "Nexus APT <nexus-apt@local>" rsa4096 sign never
gpg --armor --pinentry-mode loopback --passphrase '비밀문구' --export-secret-keys "Nexus APT" > nexus-apt-private.asc
gpg --armor --export "Nexus APT" > nexus-apt-public.asc
```

Nexus 에서 **apt (hosted)** 저장소를 만듭니다:

| 항목 | 값 |
|---|---|
| Name | `apt-jammy` (Ubuntu 버전을 이름에 넣으면 헷갈리지 않습니다) |
| Distribution | `jammy` |
| Signing Key | `nexus-apt-private.asc` 내용 전체 |
| Passphrase | 위의 비밀문구 |

apt 저장소 하나는 Ubuntu 버전 하나만 담습니다. 22.04 와 24.04 를 함께 쓰면 저장소를 두 개 만듭니다.

### Step 2: Upload to Nexus — 폐쇄망 PC 에서

![Ubuntu Step 2](images/41-ubuntu-step2.svg)

저장소 칸이 **`APT repository`**(예: `apt-jammy`) 인 것 말고는 Maven 과 같습니다 ①.
저장소의 Distribution 이 Step 1 에서 고른 Ubuntu 버전과 다르면 **올리기 전에 멈춥니다.**
업로드가 끝나면 로그에 Ubuntu 에 넣을 `deb ...` 줄이 Nexus 주소와 함께 나옵니다.

### 폐쇄망 Ubuntu 에서 쓰기 (PC 마다 한 번)

`nexus-apt-public.asc`(공개키) 를 Ubuntu PC 로 옮긴 뒤:

```bash
sudo gpg --dearmor -o /usr/share/keyrings/nexus-apt.gpg nexus-apt-public.asc
echo "deb [signed-by=/usr/share/keyrings/nexus-apt.gpg] http://nexus.mycompany.local:8081/repository/apt-jammy/ jammy main" | sudo tee /etc/apt/sources.list.d/nexus.list
sudo apt update
sudo apt install zip
```

> [!TIP]
> 닿지 않는 기본 Ubuntu 저장소 때문에 `apt update` 가 느리거나 오류를 내면 `/etc/apt/sources.list` 의 그 줄들을 `#` 으로 주석 처리합니다.

## 6. Docker 이미지 반입


**Docker 프로그램은 어디에도 필요 없습니다.** 이미지는 레지스트리에서 직접 받습니다.

### Step 1: Download — 인터넷 PC 에서

종류 탭에서 **Docker images** 를 고릅니다.

![Docker Step 1](images/50-docker-step1.svg)

1. **`Images`** 에 `이름:태그` 를 한 줄에 하나씩 적습니다.
   ```
   nginx:1.27
   bitnami/redis:7.2
   ghcr.io/org/app:1.0
   ```
2. `Target systems` 에서 이미지 플랫폼을 고르고 (보통 `linux-x86_64` = linux/amd64) **`Start download`**.

이미지(플랫폼)마다 `_docker\<이름>_<태그>_<os>-<arch>.tar` 파일 하나로 받고, 끝나면 `_docker` 폴더가 열립니다.

### 가져가는 방법 두 가지

#### A. Docker 가 있는 PC 에 바로 넣기 (Nexus 없이)

`.tar` 파일만 가져가서 읽습니다. **zip 을 만들 필요가 없습니다.**

```bash
docker load -i nginx_1.27_linux-amd64.tar     # Loaded image: nginx:1.27
```

#### B. Nexus 에 올리기

`Create transfer zip...` 으로 zip 을 만들어 가져갑니다.

![Docker Step 2](images/51-docker-step2.svg)

**`Docker registry address`** 는 Nexus 주소와 **다릅니다** ①. docker (hosted) 저장소에 연 **HTTP 커넥터의 주소**를
적습니다 (예: `http://nexus.mycompany.local:8082`). 업로드가 끝나면 로그에 이미지마다 `docker pull` 명령이 나옵니다.

```bash
docker pull nexus.mycompany.local:8082/nginx:1.27
```

- Nexus 에는 원래 레지스트리 주소를 뺀 이름으로 올라갑니다 (`ghcr.io/org/app:1.0` → `org/app:1.0`).
- 커넥터가 HTTP 이면 Docker 데몬 설정(`daemon.json`)의 `insecure-registries` 에 `nexus.mycompany.local:8082` 를 넣어야 합니다.

> [!WARNING]
> - 로그인이 필요한 비공개 이미지와 Windows 컨테이너 이미지는 받지 않습니다.
> - 플랫폼을 여러 개 받으면 목록(index)을 새로 만들기 때문에 태그의 digest 가 원본과 달라집니다.
>   `이미지@sha256:...` 으로 고정해 쓰는 경우 주의하세요 (플랫폼 하나만 받으면 원본과 같습니다).

## 7. 문제 해결


### 로그 읽는 법

| 로그창의 색 / 표시 | 뜻 |
|---|---|
| 파란 `$ sneakernet ...` | 프로그램이 실행한 명령 |
| 노란 `WARNING`, `[경고]` | 참고할 것. 대개 그대로 진행해도 됩니다 |
| 빨간 `오류:`, `ERROR`, `[문제]`, `[실패]` | 확인이 필요한 것. 이유와 해결 방법이 같은 줄에 있습니다 |
| `Finished with some failures` | 일부를 받지 못했지만 나머지는 받았습니다. 빨간 줄을 확인하세요 |
| `Failed (exit code N)` | 실패. 창 아래쪽 `Progress:` 줄에도 첫 오류가 나옵니다 |

### 자주 묻는 것

**Q. `Start download` 가 오래 걸리고 멈춘 것 같아요.**
몇 초마다 `좌표 k/N 완료` 같은 진행 줄이 나오면 진행 중입니다. 처음 실행이면 JDK / Maven / Gradle 을 받느라 더 걸립니다.
정말 멈췄다면 `Stop` 으로 멈추고 로그를 복사해 알려 주세요.

**Q. `Could not find artifact ...` / 저장소에 없다는 오류가 나요.**
적은 버전이나 이름이 찾아본 저장소에 없는 것입니다. 오류 줄에 있는 최근 버전 목록을 보고 버전을 고칩니다.
그 라이브러리를 따로 배포하는 저장소가 있으면 그 주소를 Step 1 의 `Extra repositories` 에 적고 다시 받습니다.
`.redhat-` 버전 중에는 공개 저장소 어디에도 없는 것이 있어 받을 수 없습니다.

**Q. `PKIX path building failed` 가 나와요.**
회사 SSL 검사나 오래된 Java 때문입니다. 프로그램이 Windows 인증서 저장소를 쓰도록 바꿔 자동으로 한 번 더 실행합니다.
그래도 실패하면 로그를 알려 주세요.

**Q. Step 2 에서 401 / 로그인 오류가 나요.**
`User name`, `Password` 를 확인합니다. 비밀번호는 저장되지 않아 매번 넣어야 합니다.
`Trial run` 은 통과했는데 실제 업로드가 403 이면 그 계정에 저장소 쓰기 권한이 없는 것입니다.

**Q. Step 2 에서 저장소가 없거나 형식이 다르다고 해요.**
저장소 칸에는 **hosted** 저장소의 **이름**을 적습니다 (주소가 아닙니다. Docker 만 예외로 커넥터 주소).
proxy / group 저장소에는 올릴 수 없습니다.

**Q. `bundle` 폴더가 자동으로 안 채워져요.**
transfer zip 을 **풀지 않고** 실행했거나, 풀린 폴더 구조가 바뀐 경우입니다. zip 을 풀고 그 안의 `sneakernet.exe` 를 실행하거나,
`Choose...` 로 `bundle` 폴더를 직접 고릅니다.

**Q. `sneakernet.exe` 를 실행해도 창이 안 뜨거나, 창은 뜨는데 `Start ...` 를 눌러도 실행되지 않아요.**
서명되지 않은 프로그램이라 백신이나 보안 프로그램이 `sneakernet.exe` 를 막았을 수 있습니다. 보안 프로그램의 알림이나 격리 목록을 확인하고,
"Windows의 PC 보호" 창이 뜨면 **추가 정보 → 실행** 을 누릅니다. 회사 정책으로 막혀 있으면 보안 담당자에게 허용을 요청해야 합니다.

### 업로드는 됐는데 폐쇄망 Maven 빌드가 실패할 때

| 오류 문구 | 원인 | 조치 |
|---|---|---|
| `Cannot access ... in offline mode` | 빌드 명령에 `-o`(오프라인)가 있어 Nexus 에 접속하지 않음 | 빌드 명령(Dockerfile 등)에서 `-o` 를 뺌 |
| `Could not find artifact ... in <저장소>` | Nexus 에 그 버전이 없거나, 빌드가 보는 저장소에서 안 보임 | 아래 두 가지 확인 |
| `Plugin ...:maven-xxx-plugin:x.y.z ... could not be resolved` | 받은 PC 와 빌드 환경의 Maven 버전이 달라 기본 플러그인 버전이 다름 | Step 1 고급 옵션의 `Maven version` 을 빌드 환경과 맞춰 다시 받거나, `pom.xml` 에 플러그인 버전을 적음 |
| 테스트 관련 플러그인(surefire provider 등)이 없음 | 테스트를 실제로 돌릴 때만 필요한 것이 빠짐 | Step 1 고급 옵션의 `Extra Maven goals` 에 `verify` 를 적고 다시 받음 |

- **다른 pom 으로 받지 않았는지**: 받은 폴더의 `_samples\` 에 실제로 쓴 파일 사본이 있습니다. 빌드하는 프로젝트와 artifactId, 버전이 같은지 비교합니다.
- **group 저장소의 멤버인지**: 빌드가 `maven-public` 같은 group 에서 받는다면 올린 hosted 저장소가 그 group 의 멤버여야 합니다.
  브라우저에서 `<Nexus>/repository/<group 이름>/<그룹 경로>/<artifact>/<버전>/<artifact>-<버전>.pom` 을 열어 보이는지 확인합니다.

### 문제를 알릴 때

**로그창 내용을 복사해서** 보내 주세요. 로그 앞부분에 프로그램 버전(커밋), Windows, 도구 버전이 찍히고,
실패하면 끝의 `---- 실행 환경 ----` 아래에 다시 모아 보여 주므로 **뒷부분만 복사해도 됩니다** (비밀번호는 가려집니다).
창 오른쪽 위의 `Version ...` 도 함께 알려 주세요.

받은 폴더의 `_report.txt` 와 `-work\logs\` 폴더(Maven / Gradle 로그)도 원인을 찾는 데 도움이 됩니다.

> [!NOTE]
> 로그에는 파일 경로(Windows 사용자 이름 포함)와 Nexus 주소가 들어 있습니다.

### 알아 두면 좋은 것

- **다운로드 캐시**: 한 번 받은 라이브러리는 `%LOCALAPPDATA%\sneakernet\cache` 에 남겨 두고, 다음에 다시 필요하면
  인터넷에서 받지 않고 여기서 가져옵니다. 받은 폴더에는 예전처럼 이번에 필요한 것만 들어갑니다.
  Maven / Gradle, npm, Ubuntu, Docker 에 적용됩니다 (Python 은 pip 이 자기 캐시를 씁니다). 공간이 부족하면 그 폴더를 지워도 됩니다.
- 설정은 `%APPDATA%\sneakernet\settings.json` 에 저장됩니다 (Nexus 주소, 저장소, 계정, zip 위치. 비밀번호 제외).
- 받은 폴더 안에서 다른 프로그램을 실행하거나 zip 을 그 안에 저장하지 마세요. 함께 업로드될 수 있습니다.
- 빌드 파일을 하나씩 따로 해석하므로, 상대경로 parent 나 멀티모듈 프로젝트는 실패할 수 있습니다 (경고로 알려 줍니다).
  이때는 빠진 라이브러리를 `Single libraries` 에 좌표로 적어 함께 받습니다.
- SNAPSHOT 버전, 로그인이 필요한 저장소(사내 저장소 등), sources / javadoc 은 받지 않습니다.
