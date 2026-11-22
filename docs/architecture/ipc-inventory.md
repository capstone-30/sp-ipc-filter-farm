# 사용한 IPC 목록 — IPC Filter Farm

필수·선택 범위는 [요구사항](../features/requirements.md#범위), 선택 테이블은 [ipc/mod.rs](../../src/ipc/mod.rs)를 따른다.

## 데이터 통신 백엔드

| IPC | 전달 방식 | 구현 |
| --- | --- | --- |
| pipe | `pipe-run` 실행기가 클라별 요청·응답 FD를 상속한다. | [실행기](../../src/pipe_run.rs) · [백엔드](../../src/ipc/pipe.rs) |
| sysv_mq | 요청·응답 큐를 분리하고 최대 8,000B 청크를 재조립한다. | [백엔드](../../src/ipc/sysv_mq.rs) |
| sysv_shm | 클라별 요청·응답 링을 SysV SEM으로 동기화한다. | [백엔드](../../src/ipc/sysv_shm.rs) |
| fifo | `<key>.req.<id>`·`<key>.resp.<id>`로 송수신한다. | [백엔드](../../src/ipc/fifo.rs) |
| posix_shm | POSIX SHM 링을 프로세스 공유 `sem_t`로 동기화한다(Linux 전용). | [백엔드](../../src/ipc/posix_shm.rs) |

두 SHM은 [공용 링](../../src/ipc/shm_ring.rs)을 사용한다. API·레이아웃 원본은 [프로토콜](../api/protocol.md#데이터와-정합성)에 연결한다.

## 동기화와 제어

- [meta의 fcntl 잠금](../../src/ipc/meta.rs)은 서버·ID 점유와 [수명](overview.md#채널-수명)을 관리한다.
- [큐의 Mutex·Condvar](../../src/bqueue.rs)는 `jobs`/`done`과 동시 작업·`inflight` 허용량을 제어한다.
- [시그널 처리](../../src/options.rs)는 [유한 대기·종료 계약](overview.md#종료와-유한-대기)을 따른다.
