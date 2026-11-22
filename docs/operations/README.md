# 실행 환경과 운영 — IPC Filter Farm

[서버 환경](../development/server-environment.md)에서 실행 조건을 확인한다. 실험이 끝나면 [자원 정리](#자원-정리) 절차를 따른다.

## 자원 정리

비정상 종료 후 key 경로를 지정해 회수한다(실행 중인 프로세스가 있으면 거절).

```bash
target/release/ipc-filter-farm clean-ipc /tmp/ipcff.key
target/release/ipc-filter-farm clean-ipc --basic /tmp/ipcff.key
```

## 데모와 진단

Linux에서 릴리스 바이너리를 먼저 빌드한 뒤 실행한다.

```bash
cargo build --release --locked
bash bench/demo.sh sysv_shm
TRACE=summary bash bench/demo.sh pipe
TRACE=summary bash bench/demo.sh sysv_mq
TRACE=summary bash bench/demo.sh sysv_shm
TRACE=io bash bench/demo.sh sysv_shm
```

데모는 GRAY/EDGE 2클라의 전후 이미지·CSV·통계·종료 후 `ipcs`를 저장한다. `strace` 진단(`TRACE=summary|io`)은 정식 성능 측정과 분리한다([판정 기준](../development/verification.md#검증-항목과-판정-기준)).

과거 제출용으로 작성한 최종보고서 원고([final-report.md](../../submission/final-report.md))와 논문([ipc-filter-farm-paper.pdf](../../submission/paper/ipc-filter-farm-paper.pdf))은 `submission/`에 보관한다.
