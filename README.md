# IPC Filter Farm

## 소개

IPC Filter Farm은 이미지 필터 서버에서 프로세스 간 통신 방식과 동시 요청 수에 따라 처리량과 응답 시간이 어떻게 달라지는지 비교합니다.

[시작하기](#시작하기) · [사용 방법](#사용-방법) · [테스트](#테스트) · [관련 문서](#관련-문서)

### 핵심 기능

- 파이프, FIFO, 메시지 큐, 두 종류의 공유 메모리로 필터 없는 왕복 성능을 비교합니다.
- 여러 클라이언트가 PPM 이미지를 보내면 서버가 흑백 변환, 흐림 또는 윤곽선 필터를 적용합니다.
- 응답 체크섬을 검증하고 왕복 시간, 처리량, CPU와 메모리 사용량을 비교합니다.

[상세 요구사항](docs/features/requirements.md)

## 기술 스택

Rust(edition 2024, Rust 1.88 이상)와 Cargo, `libc` 크레이트만 사용합니다. Linux 벤치마크·진단 자동화 스크립트에는 Bash를 사용합니다.

### 아키텍처

Rust 바이너리 하나에서 클라이언트와 서버를 실행하며, 공통 인터페이스로 다섯 가지 IPC 방식을 교체합니다. [기술 구조](docs/architecture/overview.md)

## 시작하기

저장소 루트에서 `cargo build --release --locked`로 단일 실행 파일을 빌드합니다. [작업 목록](mise.toml)은 `mise tasks`로 확인하고 기본 검사는 `mise run check`로 실행합니다.

### 사전 요구사항

Rust 1.88 이상과 Cargo가 필요합니다. 전체 5종 IPC(`sysv_mq`, `sysv_shm`, `posix_shm` 포함) 및 정식 벤치마크 측정은 Ubuntu Linux에서 실행합니다. 기존 버전의 잔존 자원이 남아 있다면 [자원 정리](docs/operations/README.md#자원-정리)를 먼저 수행합니다.

### 설치 및 실행

저장소 루트에서 릴리스 바이너리를 빌드합니다.

```sh
cargo build --release --locked
```

`target/release/ipc-filter-farm` 단일 바이너리가 생성됩니다. [실행 환경과 측정 순서](docs/development/running.md)

## 사용 방법

두 클라이언트에서 회색조와 윤곽선 필터를 실행합니다. `pipe-demo`는 아직 존재하지 않는 출력 경로여야 합니다.

```sh
cargo run --release --locked -- pipe-run --clients=2 --filter=gray,edge --size=256 --depth=4 --warmup=10 --count=100 --output=pipe-demo
```

실행이 끝나면 입력 이미지와 필터 결과를 비교합니다. [다른 IPC 실행 방법](docs/development/running.md) · [측정 순서](docs/development/running.md#기초-측정--예측-작성--응용-측정)

## 테스트

저장소 루트에서 형식·린트·단위·통합 테스트를 실행합니다.

```sh
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked --all-targets
```

[회귀 테스트](docs/development/running.md#회귀-테스트) · [검증 판정](docs/development/verification.md#현재-검증-판정)

## 관련 문서

<!-- doc-standard:start — check_docs.py --sync로 동기화한다. 이 구간은 직접 고치지 않는다. -->
[프로젝트 문서 목차](docs/README.md)에서 설계, 개발과 검증, 기능, API, 설계 결정, 운영 자료를 찾을 수 있다.
<!-- doc-standard:end -->

[작업 지침](AGENTS.md) · [운영과 진단](docs/operations/README.md) · [실험 결과와 논문](docs/development/paper.md)
