# IPC 프로토콜과 구현 제약 — IPC Filter Farm

로컬 IPC의 메시지·정합성·구현 계약이다(HTTP/REST 미제공). CLI·목표 범위는 [요구사항](../features/requirements.md), 검증은 [개발과 검증](../development/README.md)을 따른다.

## 데이터와 정합성

| 계약 | 단일 원본 모듈 |
| --- | --- |
| 상수, `MsgHdr`(48B), `IPC_MAGIC/MAX_PAYLOAD/APP_SLOTS/BASIC_SLOTS`, FNV-1a 32bit | [proto.rs](../../src/proto.rs) |
| 백엔드 디스패치(`BackendKind`/`Channel`), `IpcConfig`, 송수신 분리 락, 전역 중지 플래그 | [ipc/mod.rs](../../src/ipc/mod.rs) |
| meta 잠금·`ready`·ID 수명 | [ipc/meta.rs](../../src/ipc/meta.rs) |
| 유계 큐·허용량 풀·작업 소유권 | [bqueue.rs](../../src/bqueue.rs) |
| PPM/합성, 필터, 타이머/통계·자원 계측 | [ppm.rs](../../src/ppm.rs) · [filter.rs](../../src/filter.rs) · [metrics.rs](../../src/metrics.rs) |
| MQ 청크, `CHUNK_PAYLOAD/mq_msgsz`, 재조립 | [ipc/sysv_mq.rs](../../src/ipc/sysv_mq.rs) |
| SHM 링·SEM 인덱스/초기값·정렬 | [ipc/shm_ring.rs](../../src/ipc/shm_ring.rs) · [ipc/sysv_shm.rs](../../src/ipc/sysv_shm.rs) · [ipc/posix_shm.rs](../../src/ipc/posix_shm.rs) |

- 메시지 검증: 응용은 `MSG_REQ/MSG_RESP`의 `width/height/channels/filter/type`, 64bit 곱 `payload_len`, 체크섬을 검증한다. 백엔드는 할당·복사 전 `cap/MAX_PAYLOAD`·ID·헤더 길이를 검사한다.
- 라우팅·오류: 링 인덱스는 `client_id-1`이며 출처(FD, MQ 키, SHM 링)와 대조한다. 라우팅 가능한 응용 오류만 `MSG_ERR`(`payload_len=0`)를 반환하고, 프레이밍·출처 불일치는 무응답 퇴역 처리한다([채널 수명](../architecture/overview.md#채널-수명)). `MSG_BYE`(`payload_len=0`)는 [종료](../architecture/overview.md#종료와-유한-대기) 전용이다.
- 필터 연산: GRAY=`0.299R+0.587G+0.114B`(3채널 복제), BLUR=3×3 평균, EDGE=Sobel magnitude(0~255 clamp), 경계 픽셀은 clamp 복제한다. 기본은 입출력 분리 버퍼이며 `--inplace-gray`에서만 GRAY in-place를 허용한다.

## 구현 제약

- IPC 소유 기록과 메타데이터는 실행 사용자 소유의 일반 파일이며 하드 링크 수가 1이어야 한다. 서버와 정리 도구는 조건이 맞지 않으면 처리를 중단한다.
- 리팩터링·확장 시 기존 프로토콜·필터 결과·측정 경계·자원 소유권·종료 계약을 보존한다.
- 단일 Rust 크레이트([소스 구조](../architecture/overview.md#소스-구조))로 유지하며 외부 의존성은 시스템 콜 바인딩용 `libc` 크레이트만 사용한다. `.gitignore`는 빌드 산출물·데모 이미지·OS 메타데이터만 제외한다(보존 원자료·검증 로그 유지).
- 실행·검증 환경은 [검증 기준](../development/analysis-plan.md#공통-측정구현-조건)과 [서버 환경 기록](../development/server-environment.md)을 따른다(Docker 미사용, macOS 검사는 Linux 실행 증거로 불인정).
- `cargo fmt --check`, `cargo clippy --locked --all-targets -- -D warnings` 경고 0을 유지한다.
- 모든 syscall 반환값 검사·`errno` 보존·오류 전파를 수행하며, 응용 내부에서 `ipcs/ipcrm/strace`를 직접 호출하지 않는다.
