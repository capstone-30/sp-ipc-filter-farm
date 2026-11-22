# 검증 기준 — IPC Filter Farm

완료 기준: [요구사항](../features/requirements.md) · 구조·남은 작업: [기술 구조](../architecture/overview.md) · 실행: [루트 README](../../README.md#테스트)

## 검증 전략

CI는 Ubuntu Linux에서 `cargo fmt --check`, `cargo clippy --locked --all-targets -- -D warnings`, 릴리스 빌드, `cargo test --locked --all-targets`(단위·IPC·단일 바이너리 CLI 통합 회귀)와 `bench/run_bench.sh smoke`를 수행하도록 구성한다. 정식 성능 측정은 [README](../../README.md#테스트) 절차와 구분한다. CI 설정의 추가를 실제 실행 통과로 인정하지 않는다.

### 현재 검증 판정

Rust 단일화 이후 macOS ARM64에서 `cargo fmt --check`, `cargo clippy --locked --all-targets -- -D warnings`, `cargo test --locked --all-targets`(단위 8건, IPC 5건, CLI/응용 통합 7건 = 20건), `bench/run_bench.sh`·`bench/demo.sh` 문법 검사, `python3 .github/scripts/check_docs.py`가 통과했다. Linux 전용 백엔드(`sysv_mq`, `posix_shm`), `sysv_shm` 커널 세그먼트 통합, `/proc` 기반 자원 CSV와 `bench/run_bench.sh smoke`는 Ubuntu Linux 환경에서 별도 검증이 필요하다.

아래 표는 Rust 단일화 이전(C 구현 및 C/Rust 비교 연구 당시)에 확보해 보존한 과거 검증 기록이다.

| 환경 (보존 기록) | 판정 | 범위 |
| --- | --- | --- |
| macOS 공통·도구 | 통과 | 당시 C 공통 모듈·헤더·GRAY 동등성·IPC 유틸·옵션·집계·문서를 확인했다([로그](../../tests/logs/macos-verification-contract.log)). |
| macOS 수정본 | 통과 | 당시 메타/FIFO 파일 보호·실패 회수·장애·취소·재시작을 확인했다([로그](../../tests/logs/macos-risk-fixes.log)). |
| Ubuntu ARM64 비교 검증 | 통과 | 당시 C·Rust 필터 출력 대조, 교차 실행 및 종료·자원 회수를 확인했다([로그](../../tests/logs/linux-comparison.log)). |
| Linux 전체 회귀 (2026-11-19) | 통과 | Ubuntu 24.04·Linux `6.8.0-149-generic`·gcc 13.3에서 24단계 전건을 통과했고 본인 IPC·프로세스 잔존은 없었다([로그](../../tests/logs/linux-remeasure-20261119.log)). |
| 기초 산출물 (2026-11-19 재측정) | 검증 통과 | [360회·135만 표본과 빌드 로그·바이너리 해시 검증](basic-measurement.md#검증-판정과-남은-확인)을 따른다. |
| 응용·개선·S5 산출물 (2026-11-19/20 재측정) | 검증 통과 | [응용 156회·개선 18회 재측정 결과](app-measurement.md#검증-판정과-남은-확인)와 [별도 S5 3쌍 비교(2026-11-13)](app-measurement.md#s5-mq-큐-용량)를 따른다. |
| 데모·R3 (2026-11-13) | 정합성·정정 범위 통과 | [이미지 대조·9개 CPU 구간·제어 I/O·R3 측정 후 정정](diagnostics-measurement.md)을 따른다. |

과거 검증 로그는 `tests/logs/`([linux-remeasure-20261119.log](../../tests/logs/linux-remeasure-20261119.log), [linux-risk-fixes.log](../../tests/logs/linux-risk-fixes.log), [macos-risk-fixes.log](../../tests/logs/macos-risk-fixes.log))에 보존한다.

### 검증 항목과 판정 기준

| 항목 | 방법·판정 |
| --- | --- |
| 빌드·계약 | `cargo fmt --check`, `cargo clippy --locked --all-targets -- -D warnings` 0경고, 정적 assert(`MsgHdr` 48B, `mq_msgsz` 8,020B, 링 정렬) |
| 팀 식별 | 범위·중복 옵션, 팀 불일치 시 ID 미소비, 동일 팀 타 경로 충돌 시 기존 서버 보호, 2팀 동시 왕복·정리 |
| 단위(`tests/unit.rs`) | `BoundedQueue`(4P×4C 10만 건)·`PermitPool`, `proto`(FNV-1a), `ppm`(왕복·오류 거절·첫 바이트 보존), `filter`(3×3 수기 배열·`--inplace-gray`), `metrics`(nearest-rank 백분위·처리량), `options`(경계·중복·역할·페이로드), `MqAssembler`(역순·교차 seq·불량 청크 11종·30초 정체), `aggregate` |
| IPC(`tests/ipc.rs`) | 파일 소유·하드링크 거절·`pio`·`nap`, `meta` 잠금·준비 핸드셰이크, `pipe` 부분 헤더 EOF·ID 사칭 격리·`EPIPE`·취소, `fifo` 왕복·팀 격리, Linux `sysv_shm` 역순 응답·충돌 보존, Linux `sysv_mq`/`posix_shm` 왕복·팀 격리 |
| CLI·응용(`tests/app.rs`) | 서브커맨드 `--help`·오류 1줄 stderr, `pipe-run`(다중 필터·`--inplace-gray` 동등성·`--basic`), `server`/`client`/`inspect` 왕복·PPM 대조, 불량 요청 8종 `MSG_ERR`·불량 `BYE` 서버 오류, 클라이언트 역순 허용·중복/미송신/시각 변조 거절, `clean-ipc` 활성 거절·`SIGKILL` 회수·타 파일 보존, `SIGINT` 정상 종료, Linux `sysv_mq`/`sysv_shm`/`posix_shm` 및 CSV+`aggregate` 통합 |

| 공정성 규칙 | 확인 방법 |
| --- | --- |
| R1/R2 | `MsgHdr` 48B 정적 assert, 불량 체크섬 거절 및 전 수신 경로 체크섬 검증 |
| R3 | 확장 `TRACE=io`에서 프로세스별 `getrusage` 경계 사이 일반 파일 I/O를 확인한다(`pread64/pwrite64`, FD 경로·스레드 소속 포함). 이미지·CSV, 제어 메타데이터와 경계 `VmRSS` 읽기를 구분하며 일부 부재로 전체 통과를 대신하지 않는다. |
| R4/R5 | `run_bench.sh`의 `--no-save` 적용 및 `CLOCK_REALTIME`의 `sem_timedwait` 전용 사용 확인 |
| R6/R7 | 집계 CSV 백분위 열 확인; 응용 내 백엔드 분기를 `src/ipc/mod.rs` 디스패치 테이블에 한정 |
