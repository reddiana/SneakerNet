---
title: Ubuntu (apt)
tags: [sneakernet, ubuntu, apt]
---

# Ubuntu 패키지(.deb) 반입

[← 소개](00-소개.md) · 전체 흐름은 [Maven / Gradle](02-Maven-Gradle.md) 과 같습니다

Windows PC 에서도 받을 수 있고 apt 나 Ubuntu 가 필요 없습니다.

## Step 1: Download — 인터넷 PC 에서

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

## Nexus 준비 (처음 한 번)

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

## Step 2: Upload to Nexus — 폐쇄망 PC 에서

![Ubuntu Step 2](images/41-ubuntu-step2.svg)

저장소 칸이 **`APT repository`**(예: `apt-jammy`) 인 것 말고는 Maven 과 같습니다 ①.
저장소의 Distribution 이 Step 1 에서 고른 Ubuntu 버전과 다르면 **올리기 전에 멈춥니다.**
업로드가 끝나면 로그에 Ubuntu 에 넣을 `deb ...` 줄이 Nexus 주소와 함께 나옵니다.

## 폐쇄망 Ubuntu 에서 쓰기 (PC 마다 한 번)

`nexus-apt-public.asc`(공개키) 를 Ubuntu PC 로 옮긴 뒤:

```bash
sudo gpg --dearmor -o /usr/share/keyrings/nexus-apt.gpg nexus-apt-public.asc
echo "deb [signed-by=/usr/share/keyrings/nexus-apt.gpg] http://nexus.mycompany.local:8081/repository/apt-jammy/ jammy main" | sudo tee /etc/apt/sources.list.d/nexus.list
sudo apt update
sudo apt install zip
```

> [!TIP]
> 닿지 않는 기본 Ubuntu 저장소 때문에 `apt update` 가 느리거나 오류를 내면 `/etc/apt/sources.list` 의 그 줄들을 `#` 으로 주석 처리합니다.

다음: [Docker 이미지](06-Docker.md)
