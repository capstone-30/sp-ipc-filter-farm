# IPC Filter Farm

## 소개

IPC Filter Farm은 이미지 필터 서버에서 프로세스 간 통신 방식과 동시 요청 수에 따라 처리량과 응답 시간이 어떻게 달라지는지 비교합니다.

[시작하기](#시작하기) · [사용 방법](#사용-방법) · [테스트](#테스트) · [관련 문서](#관련-문서)

### 핵심 기능

필터 없는 왕복 실험과 이미지 처리 실험을 분리해 파이프, 메시지 큐, 공유 메모리의 성능을 측정합니다.

![IPC Filter Farm 핵심 기능](docs/features/assets/key-features.svg)

## 기술 스택

C11 · POSIX · pthread · Make · Bash. 그래프에는 [Python 3.13.18](.python-version)과 matplotlib, 보고서 변환에는 pandoc을 사용합니다. 별도 언어 비교에는 Rust 1.88 이상과 Cargo가 필요합니다.

### 아키텍처

C와 Rust 구현은 전송·계측 코드를 공유합니다. 기존 IPC 보고서는 C 구현의 측정 결과를 사용합니다. [설계 문서](docs/architecture/01-architecture.md) · [구조도](docs/architecture/assets/architecture.svg)

## 시작하기

저장소 루트에서 `mise install`과 `mise run setup`을 순서대로 실행합니다. [작업 목록](mise.toml)은 `mise tasks`로 확인하고 기본 검사는 `mise run check`로 실행합니다. Linux에서 C 구현은 `mise run test:linux`로 별도 검사합니다.

### 사전 요구사항

Ubuntu Linux에서 GCC, Make, Bash와 GNU coreutils를 준비합니다. 기존 버전을 사용했다면 업데이트 전에 기존 바이너리로 [잔존 자원을 정리](docs/operations/README.md#자원-정리)합니다.

### 설치 및 실행

저장소 루트에서 기본 C 구현과 테스트 도구를 빌드합니다.

```sh
make
```

`server`, `client`, `pipe_run` 등이 생성됩니다. [실행 환경과 개별 빌드](docs/development/running.md#실행-환경) · [언어별 빌드와 비교](docs/development/running.md#언어별-빌드와-비교)

## 사용 방법

두 클라이언트에서 회색조와 윤곽선 필터를 실행합니다. `pipe-demo`는 아직 존재하지 않는 출력 경로여야 합니다.

```sh
./pipe_run --clients=2 --filter=gray,edge --size=256 --depth=4 --warmup=10 --count=100 --output=pipe-demo
```

실행이 끝나면 입력 이미지와 필터 결과를 비교합니다. [다른 IPC 실행 방법](docs/development/running.md) · [측정 순서](docs/development/running.md#기초-측정--예측-작성--응용-측정)

## 테스트

GNU `timeout`이 필요합니다. 팀별 IPC 검사는 1·2팀 자원이 없는 환경에서 순차 실행합니다.

```sh
make check-headers
make test
```

[전체 회귀 테스트](docs/development/running.md#회귀-테스트) · [검증 판정](docs/development/01-verification.md#현재-검증-판정)

## 관련 문서

<!-- doc-standard:start — check_docs.py --sync로 동기화한다. 이 구간은 직접 고치지 않는다. -->
[프로젝트 문서 목차](docs/README.md)에서 설계, 개발과 검증, 기능, API, 설계 결정, 운영 자료를 찾을 수 있다.
<!-- doc-standard:end -->

[작업 지침](AGENTS.md) · [C 구현](c/README.md) · [Rust 구현](rust/README.md) · [제출 패키지](docs/operations/README.md#데모진단제출-패키지) · [실험 결과와 논문](docs/development/paper.md)
