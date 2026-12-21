# SneakerNet

`pom.xml` / `build.gradle` / 단일 좌표의 종속성을 **하나의 디렉토리**로 모아 폐쇄망 Nexus에 올리고,
올라간 Nexus에서 **Maven과 Gradle이 모두** 내려받을 수 있게 만드는 도구입니다. Windows 실행 파일(Rust)이라 폐쇄망 PC에 아무것도 설치하지 않아도 됩니다.

같은 방식으로 **npm 패키지, Python(PyPI) 패키지, Ubuntu 패키지(.deb), Docker 이미지**도 함께 받아 Nexus의 npm / pypi / apt / docker 저장소에 올립니다.

```
[인터넷 PC]  Step 1 다운로드 ──► transfer zip ── 반입(USB 등) ──►  [폐쇄망]  Step 2 업로드 ──► Nexus ──► Step 3 확인
```

동료에게 나눠 줄 그림 포함 사용 안내(Obsidian 용)는 [docs/user-guide/SneakerNet-사용-안내.md](docs/user-guide/SneakerNet-사용-안내.md)에 있습니다.

## 준비물

이 프로그램은 zip 파일 두 가지로 옮겨 다닙니다. 둘 다 압축을 풀고 안의 `sneakernet.exe`를 더블클릭해 씁니다.

| zip | 파일 이름 | 들어 있는 것 | 얻는 곳 | 쓰는 곳 |
|---|---|---|---|---|
| **dist zip** (프로그램 배포용) | `sneakernet-<버전>-dist.zip` | 이 프로그램 | [GitHub Releases](https://github.com/reddiana/SneakerNet/releases)에서 받거나 직접 만듦 (아래) | 인터넷 PC에서 Step 1 다운로드 |
| **transfer zip** (폐쇄망 반입용) | `sneakernet-<날짜_시각>-transfer.zip` | 이 프로그램, Step 1에서 받은 라이브러리 | Step 1 끝에 GUI의 `Create transfer zip...` | 폐쇄망 PC로 옮겨(USB 등) Step 2 업로드, Step 3 확인 |

| 단계 | 어디서 | 필요한 것 |
|---|---|---|
| Step 1 다운로드 (collect) | 인터넷 PC | Windows 64비트. 설치할 것 **없음** (JDK, Maven 같은 도구는 없으면 자동으로 받음) |
| Step 2 업로드 (upload) | 폐쇄망 PC | Windows 64비트. 설치할 것 **없음** |
| Step 3 확인 (verify, 선택) | 폐쇄망 PC | JDK, `mvn` 및/또는 `gradle`. 도구를 자동으로 받지 않음 |

- **dist zip 받기**: [GitHub Releases](https://github.com/reddiana/SneakerNet/releases)의 최신 버전에서 `sneakernet-<버전>-dist.zip`을 받습니다.
  `v<버전>` 태그를 push하면 GitHub Actions가 만들어 올립니다 (`.github/workflows/release.yml`).
- **소스에서 직접 만들기**: 아래 "개발"을 보세요. 저장소를 `git clone`한 폴더에는 실행 파일이 없으므로, 쓰기만 할 때는 dist zip을 받으세요.

- **도구 자동 받기** (Step 1, Windows 64비트): 필요한 도구가 없으면 처음 한 번 공식 배포처에서 받아
  `%LOCALAPPDATA%\sneakernet\tools`에 풉니다. 설치, 관리자 권한, `PATH` / `JAVA_HOME` 설정이 필요 없고, 배포처가 알려 주는
  체크섬이 맞아야 씁니다. 그 폴더를 지우면 다시 받습니다.

  | 도구 | 받는 때 | 기본 버전 | 받는 곳 | 받는 크기 |
  |---|---|---|---|---|
  | JDK (Eclipse Temurin) | Maven / Gradle | 17 | api.adoptium.net (파일은 GitHub) | 약 182MB |
  | Maven | Maven / Gradle | 3.9.16 | repo.maven.apache.org | 약 9MB |
  | Gradle | Maven / Gradle | 9.8.0 | services.gradle.org (파일은 GitHub) | 약 145MB |
  | Node.js | npm에서 lock 파일 없이 받을 때 | 26.14.0 | nodejs.org | 약 39MB |
  | Python | Python (pip) | 3.13.17 | www.python.org | 약 30MB |

  - 쓰는 도구는 **직접 지정한 실행 파일**(`--mvn-cmd` 등) → **지정한 버전**(GUI advanced options의 버전 칸, `--maven-version` 등)
    → **설치된 도구**(JDK는 17 이상) → **기본 버전** 순서로 정합니다.
  - Maven / Gradle 수집은 반대 도구용 교차 해석을 위해 JDK, Maven, Gradle을 모두 갖춥니다.
  - `pom.xml`에 버전이 없는 기본 플러그인은 Maven 버전에 따라 달라지므로, 필요하면 `Maven version`을 폐쇄망 빌드와 맞추세요.
  - 기본 버전과 받는 곳(사내 미러)은 `repos.json`의 `tools`에서 바꿉니다. `--no-tool-download`로 끌 수 있습니다.
  - 회사 정책이나 프록시가 받는 곳을 막으면 직접 설치해야 합니다.
- **Python**은 인터넷 PC에서 Python 패키지를 받을 때(`pip download`)만 씁니다. pip이 있는 Python 3.9 이상이 설치돼 있으면 그것을 씁니다.
- **Nexus**: Repository 3의 **maven2 (hosted)** 저장소가 미리 있어야 합니다. Version policy는 Release,
  Deployment policy는 "Allow redeploy"를 권장합니다 (재배포가 금지돼 있어도 이미 있는 파일은 건너뛰고 계속 진행합니다).
  `proxy`, `group` 타입 저장소에는 올릴 수 없습니다.
- **npm / Python / Ubuntu / Docker**를 올리려면 종류마다 hosted 저장소가 따로 있어야 합니다: **npm (hosted)**, **pypi (hosted)**,
  **apt (hosted)**, **docker (hosted)**. apt 저장소는 Ubuntu 버전 하나만 담으므로 버전마다 하나씩 만들고(이름 예: `apt-jammy`),
  만들 때 Distribution(`jammy`)과 서명용 GPG 개인키를 넣습니다 (아래 "Ubuntu (apt)"). Docker 저장소에는 HTTP 커넥터 포트(예: 8082)를 열어 두고, 그 주소(`http://nexus:8082`)를 따로 입력합니다.
- **Docker 프로그램은 어디에도 필요 없습니다.** 이미지는 레지스트리 API로 직접 받고 올립니다.

## 사용법 (GUI)

`sneakernet.exe`를 더블클릭합니다.

맨 위 탭에서 받을 종류(`Maven / Gradle`, `npm`, `Python (pip)`, `Ubuntu (apt)`, `Docker images`)를 고르면, 그 안의 Step 탭이 작업 순서입니다.
Step 탭에는 그 종류에 필요한 칸만 나옵니다 (Step 3 확인은 Maven / Gradle 에만 있습니다).
각 입력란 아래에 설명이 있고, 아래쪽 로그 창에 진행 상황이 나옵니다.

### Step 1: Download — 인터넷 되는 PC에서

`Start download`는 지금 보고 있는 종류만 새 폴더에 받습니다. 여러 종류가 필요하면 종류마다 받고 zip도 따로 만듭니다.

| 탭 | 파일로 넣기 | 한 줄에 하나씩 적기 |
|---|---|---|
| Maven / Gradle | `pom.xml`, `build.gradle[.kts]` | `group:artifact:version` (classifier 가 있으면 `group:artifact:type:classifier:version`) |
| npm | `package-lock.json` (권장) 또는 `package.json` | `이름@버전` (예: `express@4.19.2`) |
| Python (pip) | `requirements.txt` (이름은 자유, `.txt`) | `이름==버전` (예: `requests==2.32.3`) |
| Ubuntu (apt) | — | `apt install` 처럼 `이름` 또는 `이름=버전` (예: `zip`) |
| Docker images | — | `이름:태그` (예: `nginx:1.27`, `ghcr.io/org/app:1.0`) |

- **npm**: `package-lock.json`이 있으면 거기 적힌 버전 그대로 받고 `npm`이 필요 없습니다. `package.json`만 넣으면 같은 폴더의
  lock 파일을 쓰고, 없으면 `npm`으로 버전을 정합니다 (설치는 하지 않으며, `npm`이 없으면 Node.js를 자동으로 받습니다). 다른 운영체제 전용 패키지는 받지 않습니다.
- **Python**: `Python versions`에 **폐쇄망에서 쓸 Python 버전**(예: `3.11`)을 적습니다. 그 버전과 선택한 운영체제용 wheel을
  의존성까지 받습니다. wheel이 없고 소스 배포본만 있는 패키지는 받지 못하고 오류로 알려 줍니다.
- **Ubuntu**: `Ubuntu version`에 **폐쇄망 Ubuntu의 버전**(`jammy`, `22.04`, `22.04.4` 모두 됨, Ubuntu에서 `lsb_release -cs`)을 적습니다.
  그 버전의 저장소(`-updates`, `-security` 포함)에서 가장 높은 버전을 고르고, 필요한 패키지(Pre-Depends, Depends)를 libc6 같은
  기본 패키지까지 모두 받습니다 (apt는 설치돼 있는 것은 건너뜁니다). 추천 패키지(Recommends)는 체크했을 때만 받습니다.
  Windows에서도 되며 apt가 필요 없습니다.
- **Docker**: Linux 이미지를 받습니다 (`linux-x86_64` → linux/amd64, `linux-aarch64` → linux/arm64).
  이미지(플랫폼)마다 `_docker/<이름>_<태그>_<os>-<arch>.tar` 파일 하나로 받으며, Nexus 없이 `docker load -i <파일>.tar`로
  바로 읽을 수 있습니다 (읽으면 `nginx:1.27`처럼 원래 이름이 붙습니다). Nexus에는 원래 레지스트리 주소를 뺀 이름으로 올라갑니다 (`nginx:1.27`, `org/app:1.0`).
- 어느 종류든 직접 적은 것(좌표, 패키지, 이미지) 중 저장소에 없거나 받다가 실패한 것이 있어도 **나머지는 받습니다.**
  받지 못한 것은 로그 끝과 `_report.txt`의 `[실패]` 아래에 이유와 함께 빨간 `오류:` 줄로 모아 보여 주고,
  로그 창에는 `Finished with some failures`가 나옵니다 (명령줄 종료 코드 2). 저장소에 없는 버전이면 있는 최근 버전 목록을,
  없는 이름이면 철자를 확인하라는 안내를 붙입니다. 적은 것이 **모두** 없을 때만 다운로드를 시작하지 않고 끝냅니다.

아래는 `Maven / Gradle` 탭 기준 설명입니다.

1. `Project build files`의 `Add file...`로 프로젝트의 `pom.xml` 또는 `build.gradle[.kts]`를 추가합니다.
   **폐쇄망에서 실제로 빌드할 바로 그 파일**이어야 합니다 (버전이 하나만 달라도 다른 라이브러리가 필요합니다).
   - 여러 개를 한 번에 넣을 수 있고, 파일 이름은 자유입니다 (예: `pom23.xml`, `pom26.xml`). 확장자로 종류를 구분합니다
     (`.xml`/`.pom` → Maven, `.gradle`/`.gradle.kts` → Gradle). 각 파일은 서로 독립된 프로젝트로 해석됩니다.
   - 파일 없이 라이브러리만 받으려면 `Single libraries`에 `group:artifact:version`을 한 줄에 하나씩 적습니다.
     classifier 가 붙은 파일은 Maven 오류에 찍힌 그대로 붙여 넣을 수 있습니다
     (예: `io.netty:netty-resolver-dns-native-macos:jar:osx-x86_64:4.1.141.Final`). 대상 시스템과 관계없이 그 파일을 받습니다.
     저장소에 없는 버전이나 이름은 빼고 나머지를 받으며, 뺀 것은 위와 같이 `오류:` 줄로 알려 줍니다.
     jar가 없는 좌표(parent POM, BOM)도 적을 수 있습니다 (Maven은 `pom` 타입, Gradle은 `platform(...)`으로 받습니다).
     좌표가 아주 많아도(수백 개) 그대로 붙여 넣으면 됩니다.
   - 기본 저장소(Maven Central, Google, Gradle Plugin Portal, Red Hat GA)에 없는 라이브러리는 `Extra repositories`에
     그 저장소 주소를 한 줄에 하나씩 적습니다 (예: `https://packages.confluent.io/maven/`). 로그인이 필요 없는 곳만 됩니다.
     적은 주소는 이 PC에 기억됩니다.
   - `pom.xml`/`build.gradle` 안에 저장소에 없는 버전이나 이름이 있어도 같은 형식의 오류가 나오고, 파일의 몇 번째 줄인지 알려 줍니다.
2. `Target systems`에서 라이브러리를 쓸 운영체제를 고릅니다 (기본: linux-x86_64, windows-x86_64).
3. `Start download`를 누릅니다. 샘플 기준 2분 안팎이 걸립니다. 저장 위치는 묻지 않습니다.
   받는 동안 로그 창에 `좌표 k/N 완료, 지금: <좌표> (받은 크기, 경과 시간)` 같은 진행 상황이 몇 초마다 나옵니다
   (전체 크기는 해석이 끝나야 알 수 있어 보여 주지 않습니다).
   다 받으면 받은 폴더가 탐색기로 열립니다. **Docker 이미지만 받았다면** `_docker` 폴더가 열리고, 그 안의 `.tar` 파일만
   가져가서 `docker load -i <파일>.tar`로 읽으면 되므로 zip을 만들 필요가 없습니다 (Nexus에 올리려면 zip을 만드세요).
4. `Open summary report`로 `_report.txt`를 열어 `[문제]`가 없는지 확인합니다.
5. `Create transfer zip...`을 누르고 zip을 저장할 곳(USB 드라이브 등)을 고릅니다. 마지막으로 고른 위치에서 시작합니다.
   프로그램이 차지하는 크기는 약 1MB입니다.
   zip이 만들어지면 그 폴더가 파일 탐색기로 열리고 zip이 선택되어 있습니다.

| 무엇 | 어디에 | 언제 |
|---|---|---|
| 내려받은 라이브러리 | "다운로드" 폴더의 `sneakernet-<날짜_시각>\` (매번 새 폴더) | `Start download` |
| Maven/Gradle 로그 | "다운로드" 폴더의 `sneakernet-<날짜_시각>-work\` | `Start download` |
| **transfer zip** | 직접 고른 곳의 `sneakernet-<날짜_시각>-transfer.zip` | `Create transfer zip...` |

반입할 것은 **transfer zip 파일 하나**입니다. 그 안에 이 프로그램과 라이브러리가 함께 들어 있습니다.
프로그램을 새로 켠 뒤 `Create transfer zip...`을 누르면 "다운로드" 폴더에서 이전에 받은 `sneakernet-<날짜_시각>` 폴더를 먼저 고르게 합니다.
`Open result folder`는 탐색기에서 zip(아직 없으면 다운로드 폴더)을 보여 줍니다.

### Step 2: Upload to Nexus — 폐쇄망 PC에서

1. transfer zip을 폐쇄망 PC로 옮겨 압축을 풀고 `sneakernet.exe`를 더블클릭합니다.
2. zip에 든 종류의 `Step 2` 탭이 바로 열립니다. `Downloaded folder`는 압축 푼 곳의 `bundle` 폴더로 자동으로 채워집니다.
3. `Nexus address`, `User name`, `Password`와, 그 종류의 저장소를 넣습니다. 비밀번호를 뺀 값은 이 PC에 기억됩니다.
   - `Maven repository` (maven2 hosted), `npm repository` (npm hosted), `PyPI repository` (pypi hosted): 저장소 **이름**
   - `Docker registry address`: docker hosted 저장소의 커넥터 **주소** (예: `http://nexus:8082`). Nexus 주소와 다릅니다.
   - 폴더에 다른 종류가 섞여 있어도 지금 탭의 종류만 올립니다 (CLI 의 `upload --kinds`).
4. 먼저 `Trial run`을 체크하고 `Start upload`를 누릅니다. 아무것도 올리지 않고 올릴 파일 수를 보여 준 뒤 다음을 확인합니다.
   틀린 것은 `오류:` 줄로 나옵니다.
   - Nexus에 접속되는지, 계정과 비밀번호가 맞는지
   - 저장소가 있고 종류가 맞는 hosted인지 (Docker는 레지스트리 주소 접속과 로그인만 확인)
   - **업로드 권한은 확인하지 못합니다.** 실제로 올려 봐야 압니다. 계정을 비우면 업로드에 로그인이 필요한지도 알 수 없습니다.
5. 체크를 풀고 `Start upload`를 누릅니다. 로그 끝에 `업로드 N, 건너뜀 N, 실패 0`이 나오면 끝입니다.

### Step 3: Check — 폐쇄망 PC에서 (선택)

`Maven / Gradle` 탭에만 있습니다. Nexus 하나만 바라보고 빈 캐시에서 원래 프로젝트가 해석되는지 확인합니다
(npm, Python, Docker는 아래 "폐쇄망에서 받아 쓰기"의 명령으로 직접 확인하세요).

1. `Sample projects folder`는 자동으로 채워집니다 (`bundle\_samples`).
2. `Maven program`, `Gradle program`은 PATH에 없어도 흔한 설치 위치에서 찾아 채워집니다.
   비어 있으면 `Choose...`로 설치 폴더의 `bin\mvn.cmd`, `bin\gradle.bat`을 지정합니다. 없는 도구는 `Check with`에서 체크를 풉니다.
3. 비밀번호를 넣고 `Start check`를 누릅니다.

### 문제를 알릴 때

로그창의 내용을 복사해 보내면 됩니다. 프로그램 버전은 창 제목과 오른쪽 위에 `Version <번호> (build <커밋>, <날짜>)`로 보입니다.
실행할 때마다 앞부분에 프로그램의 버전과 커밋, Windows 버전이 찍히고,
도구를 쓸 때 JDK / Maven / Gradle / Node.js / pip 버전과 위치가, 업로드와 확인에서는 Nexus 버전(서버가 알려 주는 값)이 찍힙니다.
실패하면 끝의 `---- 실행 환경 ----` 아래에 이 정보와 실행한 명령(비밀번호는 가림)을 다시 모아 보여 주므로, 뒷부분만 복사해도 됩니다.
다운로드 폴더의 `_report.txt`에도 `[실행 환경]`이 남습니다. 로그에는 파일 경로(Windows 사용자 이름 포함)와 Nexus 주소가 들어 있습니다.

### 알아 둘 것

- 설정 저장 위치: `%APPDATA%\sneakernet\settings.json` (Nexus 주소/저장소/계정, 마지막 zip 저장 위치). 비밀번호는 저장하지 않습니다.
- FAT32로 포맷된 USB는 4 GB를 넘는 파일을 담지 못합니다. zip이 그보다 크면 exFAT/NTFS USB를 쓰세요.
- 잘 안 쓰는 옵션(교차 해석 생략, 다운로드 폴더 직접 지정 등)은 Step 1의 `Show advanced options`에 있습니다. 펼쳐서 창에 다 들어가지 않으면 탭이 세로로 스크롤됩니다.
- 반입이 끝나면 "다운로드" 폴더의 `sneakernet-...` 폴더들은 지워도 됩니다.

## 폐쇄망에서 받아 쓰기 (npm, Python, Ubuntu, Docker)

```bash
npm install --registry http://nexus:8081/repository/npm-hosted/
pip install -r requirements.txt --index-url http://nexus:8081/repository/pypi-hosted/simple --trusted-host nexus
docker pull nexus:8082/nginx:1.27        # 업로드가 끝나면 로그에 이미지마다 이 명령이 나옵니다
```

`package-lock.json`의 `resolved`가 `registry.npmjs.org`를 가리키고 있어도 npm은 `--registry`로 준 주소에서 받습니다.
Docker 커넥터가 HTTP라면 Docker 데몬의 `insecure-registries`에 `nexus:8082`를 넣어야 합니다.
Nexus를 거치지 않고 Docker가 있는 PC에 바로 넣으려면 반입한 폴더의 tar 파일을 읽습니다:

```bash
docker load -i bundle/_docker/nginx_1.27_linux-amd64.tar     # Loaded image: nginx:1.27
```

### Ubuntu (apt)

Nexus 준비 (처음 한 번):

1. 서명 키를 만듭니다 (Ubuntu의 `gpg`):
   ```bash
   gpg --batch --pinentry-mode loopback --passphrase '비밀문구' --quick-gen-key "Nexus APT <nexus-apt@local>" rsa4096 sign never
   gpg --armor --pinentry-mode loopback --passphrase '비밀문구' --export-secret-keys "Nexus APT" > nexus-apt-private.asc
   gpg --armor --export "Nexus APT" > nexus-apt-public.asc
   ```
2. Nexus에서 **apt (hosted)** 저장소를 만듭니다. Name `apt-jammy`, Distribution `jammy`, Signing Key에 `nexus-apt-private.asc`
   내용 전체, Passphrase에 비밀문구. Ubuntu 버전마다 저장소가 하나씩 필요합니다.

Ubuntu PC 설정 (PC마다 한 번):

```bash
sudo gpg --dearmor -o /usr/share/keyrings/nexus-apt.gpg nexus-apt-public.asc
echo "deb [signed-by=/usr/share/keyrings/nexus-apt.gpg] http://nexus:8081/repository/apt-jammy/ jammy main" | sudo tee /etc/apt/sources.list.d/nexus.list
sudo apt update
sudo apt install zip
```

업로드가 끝나면 로그에 이 `deb ...` 줄이 Nexus 주소와 함께 나옵니다. 업로드는 저장소의 Distribution이 받은 Ubuntu 버전과
다르면 올리기 전에 멈춥니다. 닿지 않는 기본 Ubuntu 저장소 때문에 `apt update`가 느리거나 오류를 내면
`/etc/apt/sources.list`의 그 줄들을 주석 처리하세요.

## 업로드는 됐는데 폐쇄망 빌드가 실패할 때

오류 문구로 원인을 구분합니다.

| 오류 문구 | 원인 | 조치 |
|---|---|---|
| `Cannot access ... in offline mode` | 빌드 명령에 `-o`(오프라인)가 있어 Nexus에 접속하지 않음 | 빌드 명령(Dockerfile 등)에서 `-o`를 뺌 |
| `Could not find artifact ... in <저장소>` | Nexus에 그 버전이 없거나, 빌드가 바라보는 저장소에서 보이지 않음 | 아래 두 가지를 확인 |
| `Plugin ...:maven-xxx-plugin:x.y.z ... could not be resolved` | 수집한 PC와 빌드 환경의 Maven 버전이 달라 기본 플러그인 버전이 다름 | 같은 Maven 버전으로 수집하거나, `pom.xml`에 플러그인 버전을 명시 |

- **다른 pom으로 수집하지 않았는지**: 수집 폴더의 `_samples\`에 실제로 사용된 파일 사본이 있습니다. 빌드하는 프로젝트의
  artifactId·버전과 같은지 비교하세요.
- **group 저장소 멤버인지**: 빌드가 `maven-public` 같은 group 저장소에서 받는다면, 업로드한 hosted 저장소가 그 group의
  멤버여야 합니다. 브라우저에서 `<Nexus>/repository/<group 이름>/<그룹 경로>/<artifact>/<버전>/<artifact>-<버전>.pom`을 열어
  내용이 보이는지 확인하면 됩니다.

## 사용법 (명령줄)

GUI는 아래 명령을 그대로 실행합니다. 자동화하거나 GUI를 쓸 수 없을 때 직접 쓰세요.
`sneakernet.exe`는 인자 없이 실행하면 화면으로, 인자를 주면 화면 없이 명령줄로 동작합니다.

```bash
# 1) 인터넷 PC: 수집
sneakernet collect --input pom.xml --out ./bundle
sneakernet collect --input build.gradle --input pom.xml --out ./bundle      # 여러 개도 가능
sneakernet collect --coordinate org.springframework:spring-core:6.1.14 --out ./bundle
sneakernet collect --input package-lock.json --input requirements.txt --python-versions 3.11 \
                             --image nginx:1.27 --npm express@4.19.2 --pypi requests==2.32.3 --out ./bundle

# 2) 프로그램 폴더와 ./bundle 디렉토리를 폐쇄망으로 반입

# 3) 폐쇄망: 업로드 (비밀번호는 환경 변수 NEXUS_PASSWORD 또는 프롬프트 입력)
sneakernet upload --dir ./bundle --url http://nexus:8081 --repo maven-hosted --user admin
sneakernet upload --dir ./bundle --url http://nexus:8081 --user admin \
                           --npm-repo npm-hosted --pypi-repo pypi-hosted --docker-url http://nexus:8082

# 4) 폐쇄망: 검증
sneakernet verify --url http://nexus:8081 --repo maven-hosted --user admin --samples ./bundle/_samples
```

### 스크립트로 자동화할 때

cmd 배치 파일(`.bat`)에서는 그냥 쓰면 됩니다. **PowerShell은 `sneakernet.exe`가 끝나기를 기다리지 않고 다음 줄로 넘어가므로**,
`Start-Process`에 `-Wait -NoNewWindow`를 붙입니다. 붙이지 않으면 아직 받는 중인 폴더를 복사하는 일이 생깁니다.

```powershell
$p = Start-Process .\sneakernet.exe 'collect --input pom.xml --out bundle' -Wait -NoNewWindow -PassThru
if ($p.ExitCode -eq 0) { Copy-Item bundle E:\ -Recurse }   # 0 성공, 1 실패, 2 일부만 받음
```

`$v = & .\sneakernet.exe ...`처럼 바로 변수에 담으면 비어 있습니다. `$v = & .\sneakernet.exe ... | Out-String`으로 받거나, 배치 파일에서 `> log.txt 2>&1`로 저장하세요.
이유는 [docs/architecture.md](docs/architecture.md) 2장에 있습니다.

### collect 옵션

| 옵션 | 설명 |
|---|---|
| `--input FILE` | `pom.xml`, `build.gradle[.kts]`, `package.json` / `package-lock.json`(`.json`), `requirements.txt`(`.txt`) (여러 번 지정 가능) |
| `--coordinate G:A:V` | 단일 종속성 (여러 번 지정 가능). Maven과 Gradle이 각자 해석. `G:A:type:classifier:V`(Maven 형식), `G:A:V:classifier[@ext]`(Gradle 형식)도 받음 |
| `--maven-repo URL` | 기본 저장소 뒤에 더 찾아볼 Maven 저장소 (여러 번 지정 가능, 로그인 없는 곳만) |
| `--npm NAME@VERSION` | npm 패키지 (여러 번 지정 가능) |
| `--pypi NAME==VERSION` | Python 패키지 (여러 번 지정 가능) |
| `--python-versions` | Python 패키지를 쓸 Python 버전, 쉼표 구분 (기본: 설치된 Python의 버전, 없으면 3.13) |
| `--apt NAME[=VERSION]` | Ubuntu 패키지 (여러 번 지정 가능). 종속성까지 모두 받음 |
| `--ubuntu-release` | Ubuntu 버전, 예: `jammy`, `22.04` (기본: `repos.json`의 `apt.default_release` = jammy) |
| `--apt-recommends` | Ubuntu 패키지의 Recommends 도 받음 |
| `--image NAME:TAG` | Docker 이미지 (여러 번 지정 가능) |
| `--out DIR` | 결과 디렉토리 (비어 있어야 함. `--force`를 주면 비우고 다시 만듦) |
| `--platforms` | 기본 `linux-x86_64,windows-x86_64`. `repos.json`의 `platforms`에 정의된 이름 사용 |
| `--repos-config` | 저장소/플랫폼/네이티브 힌트 설정 (기본 `repos.json`: Central, Google, Gradle Plugin Portal, Red Hat GA) |
| `--mvn-cmd`, `--gradle-cmd`, `--npm-cmd` | PATH에 없는 `mvn` / `gradle` / `npm`의 경로 (버전 옵션보다 우선) |
| `--jdk-version`, `--maven-version`, `--gradle-version`, `--node-version` | 그 버전을 자동으로 받아 사용 (설치된 도구보다 우선, Windows 64비트) |
| `--no-tool-download` | 도구를 자동으로 받지 않고 설치된 것만 사용 |
| `--maven-goals` | 추가로 실행할 Maven 목표, 예: `"verify -DskipTests"` |
| `--no-cross` | 반대 도구용 교차 해석 생략 (빠르지만 덜 완전) |
| `--no-losers` | 충돌로 탈락한 버전 수집 생략 |
| `--work-dir`, `--keep-work` | 작업 디렉토리와 도구별 로그(`logs/`) 보존 |
| `--no-proxy` | 환경 변수와 Windows 설정의 HTTP 프록시 무시 |

### upload / verify 옵션

| 옵션 | 설명 |
|---|---|
| `upload --repo`, `--npm-repo`, `--pypi-repo` | maven2 / npm / pypi hosted 저장소 이름 (폴더에 들어 있는 종류만 필요) |
| `upload --apt-repo` | apt hosted 저장소 이름 (Distribution 이 받은 Ubuntu 버전과 같아야 함) |
| `upload --docker-url` | docker hosted 저장소의 레지스트리 주소, 예: `http://nexus:8082` |
| `upload --kinds maven,npm,pypi,apt,docker` | 고른 종류만 올림 (기본: 폴더에 있는 것 전부). 고르지 않은 종류의 저장소는 필요 없음 |
| `upload --check-exists` | 올리기 전에 존재 여부를 확인해 이미 있는 Maven 파일은 건너뜀 |
| `upload --dry-run` | 시험 실행: 대상 파일을 세고 접속·로그인·저장소를 확인, 올리지 않음 (실패하면 종료 코드 1) |
| `upload --report FILE` | 결과 보고서 경로 (기본 `upload-report.json`) |
| `verify --tools maven,gradle` | 검증할 도구 (설치된 것만 지정) |
| `verify --offline-build` | Maven은 해석 후 `-o package -DskipTests`까지 수행 |
| `verify --mvn-cmd`, `--gradle-cmd` | PATH에 없는 `mvn` / `gradle`의 경로 |

### 산출 디렉토리

```
bundle/
├── com/example/lib/1.0/lib-1.0.jar|pom|module ...   ← Maven2 레이아웃 (Nexus에 올라가는 부분)
├── _npm/<이름>/<이름>-<버전>.tgz                      ← npm 패키지
├── _pypi/<이름>-<버전>-...whl                         ← Python 패키지
├── _apt/<이름>_<버전>_<arch>.deb                      ← Ubuntu 패키지 (sneakernet-apt.json 에 Ubuntu 버전)
├── _docker/<이름>_<태그>_<os>-<arch>.tar           ← Docker 이미지 (docker load -i 로 바로 읽힘)
├── _docker/images.json                               ← Docker 이미지 목록 (업로드용)
├── _artifacts.csv      ← 파일 목록(경로, 크기, 출처)
├── _report.txt         ← 요약, 경고, 문제
└── _samples/           ← verify 에 쓰는 입력 사본
```

`_` 로 시작하는 항목은 Maven 저장소에 올라가지 않습니다 (`_npm`, `_pypi`, `_apt`, `_docker`는 각자의 저장소로 올라갑니다). 체크섬(`.sha1` 등)과 `maven-metadata*.xml`은 Nexus가 직접 만들기 때문에 넣지 않습니다.

## 동작 방식

1. **격리 해석**: 항상 빈 캐시(`-Dmaven.repo.local`, 임시 `GRADLE_USER_HOME`)에서 실제 `mvn` / `gradle`을 실행합니다.
   - Maven: `maven-dependency-plugin:3.8.1:go-offline`(의존성과 플러그인) + `tree -Dverbose`(탈락 버전 파악)
   - Gradle: init script가 compile/runtime/test/annotationProcessor/buildscript 등 **모든 resolvable configuration**을 강제 해석하고, 받지 못한 jar는 실패로 처리
2. **정규화**: Gradle 캐시(해시 디렉토리)를 Maven2 레이아웃으로 변환하고, 잡파일을 제거
3. **교차 해석**: 입력하지 않은 쪽 도구로 직접 의존성과 탈락 버전을 해석 (Maven 입력 → Gradle, Gradle 입력 → Maven).
   Maven은 nearest-wins, Gradle은 highest-wins라 같은 입력에서도 선택 버전이 다를 수 있기 때문입니다.
4. **보강**: POM(parent, import된 BOM 재귀), Gradle `.module`과 그 안의 같은 디렉토리 파일(플랫폼 필터 적용, sources/javadoc 제외),
   대표 아티팩트(jar 등), 탈락 버전, `repos.json`의 `native_hints`에 해당하는 플랫폼별 classifier 파일을 원격에서 채움 (SHA-1 검증)
5. **업로드**: jar 등 → `.pom` → `.module` → `.asc` 순으로 HTTP PUT. 인증 오류는 즉시 중단, 5xx는 재시도

### npm, Python, Ubuntu, Docker

- **npm**: lock 파일의 `resolved` 주소에서 tarball을 받아 `integrity`를 확인합니다. lock 파일이 없으면
  `npm install --package-lock-only`로 lock 파일만 만듭니다. `os` / `cpu` 제한이 있는 패키지는 선택한 플랫폼 것만 받습니다.
- **Python**: 플랫폼과 Python 버전마다 `pip download --only-binary=:all: --platform ... --python-version ...`를 실행합니다.
  pip은 환경 마커(`; sys_platform == "win32"` 등)를 수집 PC 기준으로 평가하므로, 대상 플랫폼 기준으로 평가하도록
  바꿔서 실행합니다 (`rust/src/pip_target.py`).
- **Ubuntu**: apt 없이 Ubuntu 저장소의 `Release`와 `Packages.xz`를 직접 읽어(SHA256 확인) dpkg 규칙으로 버전을 비교하고
  종속성을 따라갑니다. `.deb`는 색인의 SHA256과 맞춰 봅니다. 업로드는 Nexus components API(`apt.asset`)를 씁니다.
- **Docker**: 레지스트리 API로 매니페스트와 블롭을 받아 sha256을 확인하고, `docker save`(Docker 25 이상)와 같은 형식의
  tar로 묶습니다: OCI 이미지 레이아웃(`oci-layout`, `index.json`, `blobs/sha256/`)에 옛 Docker가 읽는 `manifest.json`을 함께
  넣습니다. 레이어는 받은 압축 상태 그대로입니다. 업로드는 이 tar에서 블롭을 꺼내 올리며, 여러 플랫폼을 받았으면
  받은 것만 담은 목록(index)을 새로 만들어 올립니다.
- **업로드**: npm은 `npm publish`와 같은 방식(패키지 정보와 tgz를 함께 `PUT`)으로 올려 Nexus가 메타데이터를 바로 만듭니다. 이미 있는 버전은 건너뛰고, 이미 있는 더 높은 버전이 `latest`에서 밀려나지 않도록 낮은 버전은 `sneakernet-older` 태그로 올립니다. Python은 Nexus의 components API(`/service/rest/v1/components`), Docker는 레지스트리 API로 올립니다.

## 한계 (알아 두세요)

- **Python 소스 배포본**(wheel이 없는 패키지)은 받지 않습니다. **npm의 git / 파일 경로 의존성**도 받지 않습니다 (경고로 알림).
- **Docker**: 로그인이 필요한 비공개 이미지와 Windows 컨테이너 이미지는 받지 않습니다. 여러 플랫폼을 받으면 목록을 새로 만들기
  때문에 태그의 digest가 원본과 다릅니다 (`이미지@sha256:...`로 고정해 쓰는 경우 주의. 플랫폼 하나만 받으면 원본과 같습니다).
- npm / Python / Docker는 Step 3(확인)의 대상이 아닙니다.

- **파일 하나만 입력**하므로 상대경로 parent, 멀티모듈, `apply from:` 등에 의존하는 파일은 해석에 실패할 수 있습니다.
  같은 위치의 `settings.gradle`(include 없는 경우), `gradle.properties`, `gradle/*.toml`은 자동으로 함께 사용합니다. 위험 패턴은 경고로 알려 줍니다.
- **네이티브 라이브러리**: Gradle/Maven을 해당 플랫폼처럼 실행하도록 `os.name` 등을 덮어쓰는 best-effort 방식이고,
  나머지는 `native_hints`와 `.module` 파일명 기반 필터로 보강합니다. 목록에 없는 라이브러리는 `repos.json`에 추가하세요.
  JDK 12 이상에서는 Maven에 다른 OS의 `os.name`을 줄 수 없어(첫 다운로드에서 죽음) 자동으로 덮어쓰기 없이 다시 실행합니다.
  이때 POM의 `<os>` 프로필은 수집하는 PC 기준으로만 켜지므로, 다른 OS용 파일은 `native_hints`에 의존합니다.
- **탈락 버전은 POM/jar/.module까지만** 받습니다. 그 버전의 전이 의존성은 교차 해석이 닿는 범위에서만 포함됩니다.
- **Maven 테스트 provider**(surefire-junit-platform 등)는 테스트가 실제로 실행될 때 해석되므로 `go-offline`만으로는 빠질 수 있습니다.
  이런 경우 `--maven-goals "verify"` (GUI: advanced options의 `Extra Maven goals`)로 실제 빌드를 한 번 돌려 받아 두세요.
- **HTTPS 인증서 오류(`PKIX path building failed`)**: Java 1.7처럼 오래된 JDK로 Maven을 실행하면 납니다
  (Step 1은 17 미만의 설치된 JDK를 쓰지 않고 JDK 17을 받아 씁니다). 회사 SSL 검사로 같은 오류가 나면
  Windows 인증서 저장소(`-Djavax.net.ssl.trustStoreType=Windows-ROOT`)를 쓰도록 해서 자동으로 한 번 더 실행합니다.
- **`Unsupported class file major version 71`**: Gradle이 지원하는 것보다 새 JDK(예: Gradle 9.1 + JDK 27)에서 납니다.
  Step 1 은 기본 JDK 17 로 gradle 을 자동으로 한 번 더 실행합니다. Step 3 에서 나면 JDK 17 이나 더 새 Gradle 을 쓰세요.
- **Red Hat 빌드(`.redhat-` 버전)**: Red Hat GA 저장소에서 받습니다. 다만 Red Hat POM 이 공개되지 않은 버전을 가리키는 경우가 있어
  (예: `commons-digester 2.1.0.redhat-00004` → `commons-beanutils 1.8.3.redhat-7`) 그 의존성은 받지 못합니다.
  프로젝트 pom 으로 받으면 BOM 이 버전을 정해 주어 괜찮을 수 있고, 아니면 공개된 버전을 좌표로 따로 받으세요.
- SNAPSHOT, 인증이 필요한 사내 저장소, Gradle Wrapper 배포본, sources/javadoc은 포함하지 않습니다.
- 라이선스/보안 점검은 하지 않습니다 (`_artifacts.csv`를 점검 도구에 넘길 수 있습니다).

## 개발

소스는 `rust/`에 있고 실행 파일은 `sneakernet.exe` 하나입니다. Rust stable(`x86_64-pc-windows-gnu`)만 있으면 빌드되고, Visual Studio는 필요 없습니다.
코드의 구성과 그렇게 정한 이유, 고칠 때 볼 곳은 [docs/architecture.md](docs/architecture.md)에 있습니다.

```bash
cd rust && cargo build --release && cargo test && cd ..
python run_tests.py                         # 전체 시험, 동시에 8개씩 약 4분 (Python 3.11+, gradle, JDK 17+ 필요)
python run_tests.py test_upload             # 이름에 이 글자가 든 테스트만
python make_dist.py                         # sneakernet-<버전>-dist.zip 을 만듦
python tools/render_gui_screens.py          # 화면을 바꿨으면 사용 안내의 그림을 다시 그림
```

Python은 테스트와 이 스크립트들에만 씁니다. 테스트는 빌드한 실행 파일을 별도 프로세스로 띄우고, 가짜 Maven / npm / PyPI / Ubuntu 저장소,
가짜 Docker 레지스트리, 가짜 Nexus를 상대로 수집, 업로드, 확인, 화면 조작을 끝에서 끝까지 확인합니다.
Maven 수집은 플러그인 다운로드가 필요해서 테스트에서는 `mvn`을 대체하는 스텁을 사용합니다.

실제 `mvn` / `gradle`, npm, PyPI, Ubuntu, Docker Hub에서 받는 것은 따로 확인했습니다. 실제 Nexus 3 업로드는 Python으로 만들었던
0.7.1까지의 버전에서 Maven과 npm(예전 방식인 components API)만 확인했습니다. **Rust로 바꾼 뒤의 업로드와, `npm publish` 방식,
Python / Docker 업로드, 확인(verify)은 실제 Nexus로 아직 확인하지 못했습니다.** 마지막 Python 버전은 태그 `python-0.7.1`에 있습니다.

기능별 자세한 동작은 [docs/specification.md](docs/specification.md)에 있습니다.
