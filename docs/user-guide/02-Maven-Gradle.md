---
title: Maven / Gradle
tags: [sneakernet, maven, gradle]
---

# Maven / Gradle 라이브러리 반입

[← 소개](00-소개.md) · 준비가 안 됐다면 [준비](01-준비.md) 부터

맨 위 종류 탭에서 **Maven / Gradle** 을 고릅니다. Step 1 → Step 2 → (Step 3) 순서로 진행합니다.
다른 종류(npm, Python, Ubuntu, Docker)도 흐름은 같으므로 이 문서를 먼저 읽어 두면 좋습니다.

## Step 1: Download — 인터넷 PC 에서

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

### transfer zip 만들기

`Create transfer zip...` 을 누르면 두 가지를 묻습니다.

1. **Include Python in the zip?** — 폐쇄망 PC 에 Python 3 이 설치돼 있는 것을 **확실히 알 때만 No**.
   모르면 **Yes** (zip 이 약 20MB 커지고, 폐쇄망 PC 가 Windows 64비트여야 합니다).
2. **저장 위치** — USB 드라이브 등을 고릅니다. 다음에는 마지막으로 고른 위치에서 시작합니다.

다 만들어지면 그 폴더가 탐색기로 열리고 zip 이 선택되어 있습니다. 이 **zip 파일 하나만** 폐쇄망으로 가져가면 됩니다.

| 무엇 | 어디에 |
|---|---|
| 받은 라이브러리 | "다운로드" 폴더의 `sneakernet-<날짜_시각>\` (매번 새 폴더) |
| Maven / Gradle 로그 | "다운로드" 폴더의 `sneakernet-<날짜_시각>-work\` |
| **transfer zip** | 직접 고른 곳의 `sneakernet-<날짜_시각>-transfer.zip` |

> [!TIP]
> 프로그램을 껐다 켠 뒤에 `Create transfer zip...` 을 누르면, 이전에 받아 둔 `sneakernet-<날짜_시각>` 폴더를 먼저 고르게 합니다
> (`-work` 로 끝나는 폴더가 아닙니다). 반입이 끝나면 "다운로드" 폴더의 `sneakernet-...` 폴더들은 지워도 됩니다.

### 고급 옵션 (보통은 건드리지 않음)

`Show advanced options` 를 누르면 나옵니다.

![고급 옵션](images/11-maven-step1-advanced.svg)

| 옵션 | 언제 쓰나 |
|---|---|
| Faster but less complete: resolve with one build tool only | Maven 과 Gradle 중 한쪽만 Nexus 를 쓸 때. 보통은 양쪽으로 해석해 둘 다 되게 합니다 |
| Do not download older versions that lost a version conflict | 쓰지 않음 (빌드가 깨질 수 있습니다) |
| Keep the Maven / Gradle logs | 기본 켬. 실패 원인 분석용 `-work` 폴더 |
| JDK / Maven / Gradle version | **폐쇄망 빌드의 Maven 버전과 맞추고 싶을 때** 적습니다 (예: `3.8.8`). 비우면 설치된 것, 없으면 기본 버전 |
| Extra Maven goals | 폐쇄망 오프라인 빌드에서 테스트 라이브러리(surefire provider 등)가 빠질 때 `verify` 를 적습니다 |
| Download folder | 받을 폴더를 직접 정할 때 |

## Step 2: Upload to Nexus — 폐쇄망 PC 에서

1. transfer zip 을 폐쇄망 PC 로 옮겨 **압축을 풀고** `Start sneakernet.bat` 을 더블클릭합니다.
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

## Step 3: Check (선택) — 폐쇄망 PC 에서

Nexus **하나만** 바라보고 **빈 캐시**에서 원래 프로젝트가 해석되는지 확인합니다. 이 PC 에 JDK 와 `mvn` 또는 `gradle` 이
있어야 합니다 (Step 3 은 도구를 자동으로 받지 않습니다).

![Maven / Gradle Step 3](images/13-maven-step3.svg)

1. **`Sample projects folder`** — Step 2 에서 폴더를 고르면 `bundle\_samples` 로 자동으로 채워집니다.
2. **`Maven program` / `Gradle program`** — PATH 에 없어도 흔한 설치 위치에서 찾아 채워집니다.
   비어 있으면 `Choose...` 로 설치 폴더의 `bin\mvn.cmd`, `bin\gradle.bat` 을 고릅니다.
3. **`Check with`** — 설치되지 않은 도구는 체크를 풉니다.
4. 비밀번호를 넣고 **`Start check`**. `Check passed: builds can get everything they need from Nexus.` 가 나오면 성공입니다.

## 폐쇄망 빌드에서 쓰기

빌드의 `settings.xml`(Maven) 이나 `repositories { }`(Gradle) 가 Nexus 를 가리키게 합니다.
group 저장소를 쓴다면 올린 hosted 저장소가 그 group 의 멤버여야 합니다 ([준비](01-준비.md) 참고).
그래도 실패하면 [문제 해결](07-문제-해결.md) 의 "업로드는 됐는데 빌드가 실패할 때" 를 봅니다.

다음: [npm](03-npm.md)
