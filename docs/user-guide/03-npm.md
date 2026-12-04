---
title: npm
tags: [sneakernet, npm]
---

# npm 패키지 반입

[← 소개](00-소개.md) · 전체 흐름은 [Maven / Gradle](02-Maven-Gradle.md) 과 같습니다

## Step 1: Download — 인터넷 PC 에서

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
`Start download` → `Create transfer zip...` 은 [Maven / Gradle](02-Maven-Gradle.md) 과 같습니다.

## Step 2: Upload to Nexus — 폐쇄망 PC 에서

![npm Step 2](images/21-npm-step2.svg)

입력은 Maven 과 같고, 저장소 칸만 **`npm repository`**(npm hosted 저장소 이름, 예: `npm-hosted`) 입니다 ①.
`Trial run` 으로 먼저 확인한 뒤 올립니다.

- `npm publish` 와 같은 방식으로 올리므로 Nexus 에서 따로 작업할 필요가 없습니다.
- 이미 있는 버전은 건너뜁니다. 이미 있는 더 높은 버전이 `latest` 에서 밀려나지 않도록, 낮은 버전은 `sneakernet-older` 태그로 올립니다.

## 폐쇄망에서 쓰기

```bash
npm install --registry http://nexus.mycompany.local:8081/repository/npm-hosted/
```

`package-lock.json` 의 `resolved` 가 `registry.npmjs.org` 를 가리키고 있어도 npm 은 `--registry` 로 준 주소에서 받습니다.
매번 적기 번거로우면 프로젝트의 `.npmrc` 에 `registry=...` 를 적어 둡니다.

> [!WARNING]
> git 주소나 파일 경로로 적은 의존성은 받지 않습니다 (경고로 알려 줍니다).

다음: [Python](04-Python.md)
