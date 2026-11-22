# 빌드와 IPC 실험 실행 — IPC Filter Farm

저장소 루트에서 실행합니다. [구현 제약](../api/protocol.md#구현-제약)과 [서버 환경](server-environment.md)을 먼저 확인합니다.

## 실행 환경

빌드와 기본 테스트에는 Rust 1.88 이상과 Cargo가 필요합니다. 전체 5종 IPC(`sysv_mq`, `sysv_shm`, `posix_shm` 포함) 실행과 정식 벤치마크 측정은 Ubuntu Linux에서 수행하며 `bash`, GNU coreutils(`timeout`), `util-linux`, `strace`가 필요합니다. 과거 보고서에 사용한 측정 환경은 아래와 같다(원본 기록은 `bench/results/{basic-run,app-run,improvement-run}/environment.txt` 참조).

| 항목 | 측정 서버 사양 |
| --- | --- |
| OS / 커널 | Ubuntu 24.04.5 LTS / Linux `6.8.0-149-generic` (`x86_64`, 베어메탈 `systemd-detect-virt: none`) |
| CPU | Intel Xeon Bronze 3106 @ 1.70GHz (2소켓 × 8코어 × 1스레드 = 16코어, NUMA 2노드, governor `powersave`, affinity `0–15`) |
| 메모리 / Swap | 약 62.4GiB RAM / 2.0GiB Swap |
| 커널 IPC 제한 | SysV MQ `msgmax=8192` B · `msgmnb=16384` B · `msgmni=32000`, SysV SHM `shmmni=4096`, `/dev/shm` 32GiB |

## 빌드 방법

```bash
cargo build --release --locked
```

`target/release/ipc-filter-farm` 단일 바이너리가 생성되며 `server`, `client`, `pipe-run`, `clean-ipc`, `inspect`, `aggregate` 서브커맨드를 제공한다.

실험을 마친 뒤 `cargo clean`으로 빌드 산출물을 삭제할 수 있다.

## 기초 벤치 실행 (1단계)

1단계 필터 없는 바이트 왕복 벤치마크는 `--basic`과 `--bytes=64..1048576`으로 실행한다.

```bash
target/release/ipc-filter-farm pipe-run --basic --clients=1 --bytes=1024 --depth=1 \
  --warmup=100 --count=1000 --quiet --output=basic-pipe-demo
```

`sysv_mq`·`sysv_shm`은 서버와 클라이언트를 별도 터미널에서 실행한다.

```bash
target/release/ipc-filter-farm server --basic --ipc=sysv_shm --team=1 --bytes=1024 --depth=1 --clients=1 --workers=2 --warmup=100 --count=1000
target/release/ipc-filter-farm client --basic --ipc=sysv_shm --team=1 --bytes=1024 --depth=1 --id=1 --warmup=100 --count=1000 --csv=basic-shm.csv
```

## 이미지 필터 실행 (2단계)

필터는 `gray|blur|edge`다([연산 정의](../api/protocol.md#데이터와-정합성)).

익명 `pipe`는 부모가 FD를 상속해야 하므로 `pipe-run`으로 실행한다(`--output`은 새 경로 지정).

```bash
target/release/ipc-filter-farm pipe-run --clients=2 --filter=gray,edge --size=256 --depth=4 \
  --warmup=10 --count=100 --output=pipe-demo
```

`sysv_mq`·`sysv_shm`·`fifo`·`posix_shm`은 서버와 클라이언트를 별도 터미널에서 실행한다.

```bash
target/release/ipc-filter-farm server --ipc=sysv_shm --team=1 --size=256 --clients=1 --count=100
target/release/ipc-filter-farm client --ipc=sysv_shm --team=1 --size=256 --id=1 --filter=gray --count=100 --csv=gray.csv
```

완료 시 입력·결과 이미지 1쌍을 저장한다(`--no-save`로 생략, `--quiet`로 진행률 출력 억제). `--csv`는 측정 seq별 RTT와 `<csv>.cpu.csv`를 저장한다(Linux 전용). 워밍업·팀 번호·식별자·저장 조건은 [실행 인터페이스](../features/requirements.md#실행-인터페이스)를 따른다. 같은 팀의 MQ/SHM 테스트는 순차 실행한다.

## 기초 측정 → 예측 작성 → 응용 측정

Linux에서 릴리스 바이너리를 빌드한 뒤 아래 순서로 1단계 기초 측정, 2단계 응용 측정(S1–S5), 설계 개선 전후 비교(`--inplace-gray`)를 재현한다. 과거 C 기준 실측 원자료는 `bench/results/s5-comparison-run/`과 로컬 보존 경로에 유지한다.

```bash
cargo build --release --locked
RESULTS=bench/results/basic-repro bash bench/run_bench.sh basic
RESULTS=bench/results/app-repro bash bench/run_bench.sh app
RESULTS=bench/results/improvement-repro bash bench/run_bench.sh improve
```

실측 결과에 맞춰 가설을 바꾸는 일을 막기 위해 [실험 순서](analysis-plan.md#필수-수행-순서)를 따른다.

측정 기본값·시나리오는 [벤치 설계](../architecture/overview.md#벤치-설계)를 따른다. `COUNT/WARMUP/REPEATS/WORKERS/TEAM/BENCH_TIMEOUT/RESULTS` 변경은 환경 파일에 기록된다. `BASIC_SIZES/APP_SIZES` 부분 실행은 최종 측정으로 쓰지 않는다. governor·affinity는 자동 변경하지 않는다.

S5만 실행하려면 다음 명령을 쓴다. 기본 용량 측정 후 sudo 권한으로 확대하고 종료·실패 시 원복한다.

```bash
S5_MSGMNB=65536 RESULTS=bench/results/s5-repro bash bench/run_bench.sh s5
```

기존 원자료의 보존 위치·해시는 [기초](basic-measurement.md#측정-조건과-근거)·[응용](app-measurement.md#측정-조건과-근거) 문서를 따른다.

## 회귀 테스트

루트에서 실행한다(상세는 [검증 전략](verification.md#검증-전략)).

```bash
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked --all-targets
```

Linux에서는 `tests/unit.rs`, `tests/ipc.rs`, `tests/app.rs`의 전체 5종 백엔드(`pipe`, `fifo`, `sysv_mq`, `sysv_shm`, `posix_shm`)와 `aggregate` 통합 검사가 모두 실행되며, 아래 명령으로 벤치 smoke도 확인할 수 있다.

```bash
cargo build --release --locked
bash bench/run_bench.sh smoke
```
