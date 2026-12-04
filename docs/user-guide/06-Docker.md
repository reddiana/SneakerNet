---
title: Docker 이미지
tags: [sneakernet, docker]
---

# Docker 이미지 반입

[← 소개](00-소개.md) · 전체 흐름은 [Maven / Gradle](02-Maven-Gradle.md) 과 같습니다

**Docker 프로그램은 어디에도 필요 없습니다.** 이미지는 레지스트리에서 직접 받습니다.

## Step 1: Download — 인터넷 PC 에서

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

## 가져가는 방법 두 가지

### A. Docker 가 있는 PC 에 바로 넣기 (Nexus 없이)

`.tar` 파일만 가져가서 읽습니다. **zip 을 만들 필요가 없습니다.**

```bash
docker load -i nginx_1.27_linux-amd64.tar     # Loaded image: nginx:1.27
```

### B. Nexus 에 올리기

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

다음: [문제 해결](07-문제-해결.md)
