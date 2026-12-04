---
title: Python (pip)
tags: [sneakernet, python, pypi]
---

# Python 패키지 반입

[← 소개](00-소개.md) · 전체 흐름은 [Maven / Gradle](02-Maven-Gradle.md) 과 같습니다

## Step 1: Download — 인터넷 PC 에서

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
- 이 PC 에 pip 이 있어야 합니다 (dist zip 의 Python 에는 들어 있습니다).

> [!WARNING]
> wheel 이 없고 소스 배포본(`.tar.gz`)만 있는 패키지는 받지 못하고 오류로 알려 줍니다.

## Step 2: Upload to Nexus — 폐쇄망 PC 에서

![Python Step 2](images/31-python-step2.svg)

저장소 칸이 **`PyPI repository`**(pypi hosted 저장소 이름, 예: `pypi-hosted`) 인 것 말고는 Maven 과 같습니다 ①.

## 폐쇄망에서 쓰기

```bash
pip install -r requirements.txt --index-url http://nexus.mycompany.local:8081/repository/pypi-hosted/simple --trusted-host nexus.mycompany.local
```

Nexus 가 HTTP 이면 `--trusted-host` 가 필요합니다. 매번 적기 번거로우면 `pip.ini`(Windows) / `pip.conf`(Linux) 의
`[global]` 에 `index-url`, `trusted-host` 를 적어 둡니다.

다음: [Ubuntu (apt)](05-Ubuntu-apt.md)
