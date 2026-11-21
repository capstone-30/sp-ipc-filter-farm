# 빌드와 IPC 실험 실행 — IPC Filter Farm

저장소 루트에서 실행합니다. [구현 제약](../api/protocol.md#구현-제약)과 [서버 환경](server-environment.md)을 먼저 확인합니다.

## 실행 환경

실행과 측정은 Ubuntu Linux에서 수행하며 `gcc`, `make`, `bash`, GNU coreutils(`timeout`), `util-linux`, `strace`, Python 3·`matplotlib`이 필요하다. 보고서에 사용한 측정 환경은 아래와 같다(원본 기록은 `bench/results/{basic-run,app-run,improvement-run}/environment.txt` 참조).

| 항목 | 측정 서버 사양 |
| --- | --- |
| OS / 커널 | Ubuntu 24.04.5 LTS / Linux `6.8.0-149-generic` (`x86_64`, 베어메탈 `systemd-detect-virt: none`) |
| CPU | Intel Xeon Bronze 3106 @ 1.70GHz (2소켓 × 8코어 × 1스레드 = 16코어, NUMA 2노드, governor `powersave`, affinity `0–15`) |
| 메모리 / Swap | 약 62.4GiB RAM / 2.0GiB Swap |
| 컴파일러 | GCC `13.3.0` (`-std=c11 -D_POSIX_C_SOURCE=200809L -Wall -Wextra -Werror -O2`) |
| 커널 IPC 제한 | SysV MQ `msgmax=8192` B · `msgmnb=16384` B · `msgmni=32000`, SysV SHM `shmmni=4096`, `/dev/shm` 32GiB |

## 컴파일 방법

```bash
make
make phase1-pipe phase1-sysv_mq phase1-sysv_shm
make phase2-pipe phase2-sysv_mq phase2-sysv_shm
```

`make`는 전체 바이너리(`server`, `client`, `pipe_run`, `basic_server`, `basic_client`, `clean_ipc`, `basic_clean_ipc`), 측정 도구(`bench/aggregate`, `bench/inspect`), 테스트 바이너리를 한 번에 빌드한다. 개별 타깃은 `build/phase1/<IPC>/basic_server,basic_client` 또는 `build/phase2/<IPC>/server,client`와 `pipe_run`을 생성하며 해당 IPC 소스만 링크한다. 새 meta 형식은 구버전과 호환되지 않으므로 업데이트 전 기존 바이너리로 잔존 자원을 정리한다.

실험을 마친 뒤 `make clean`으로 빌드 산출물을 삭제한다.

## 언어별 빌드와 비교

기본 `make`와 `make test`는 C 전용이다. 비교 도구가 있는 작업 트리에서 `mise run check`는 C와 Rust 필터를 먼저 빌드한다. Rust 빌드와 검사는 `CARGO_TARGET_DIR`을 공유하며 기본 경로는 `rust/target`이다. 저장소 루트에서 다음 명령으로 비교 연구를 실행한다. 제출용 tar에는 Rust와 비교 도구가 포함되지 않는다.

| 명령 | 동작 |
| --- | --- |
| `make build-c`, `make build-rust`, `make build` | 각각 C 전체, Rust 필터, 양쪽을 빌드한다. |
| `make test-c`, `make test-rust`, `make test-all` | 언어별 테스트를 실행한다. 통합 대상은 출력 대조도 수행한다. |
| `make test-compare` | 세 필터의 출력 바이트를 대조한다. |
| `make bench-c`, `make bench-rust` | 해당 언어의 필터 연산만 측정한다. |
| `make compare` | 출력 대조 후 양쪽 필터를 측정한다. IPC 실험은 기존 `make bench`를 사용한다. |
| `make compare-smoke` | 작은 입력으로 통계 계산과 출력 검증을 확인한다. |
| `make test-comparison` | 출력 검증, 단위 테스트와 비교 도구 회귀를 실행한다. |
| `make test-cross` | Linux에서 서버와 클라이언트 네 조합을 검사한다. |
| `make compare-ipc` | 교차 검사 후 Linux에서 네 조합의 S1~S5를 측정한다. |

비교 도구의 개발·검증 기준은 [Python 3.13.18](../../.python-version)이며 최소 호환 버전은 3.9다. `make compare`는 [측정 설계](comparison/performance.md)에 따라 실행한다. 예를 들어 `SIZES="64 512" PAIRS=4 PREHEAT=5 make compare`로 축소하거나 `PHOTO=sample.ppm make compare`로 P6 사진을 추가한다. 사진은 채널당 8비트이며 한 변이 최대 2048이어야 한다.

성능 비교와 별도로 Linux에서 `make test-comparison-sanitize`로 C 필터와 입력 처리 경로에 AddressSanitizer·UndefinedBehaviorSanitizer를 적용한다. Rust 내부와 IPC 전송 계층은 이 검사 범위에서 제외한다.

필터 도구는 `results/{c,rust,comparison}/run.*/`에 원자료 filters.csv, summary.csv와 environment.txt를 저장한다. total_ns는 반복 합계이며 시간 단위는 ns다. Linux 응용은 `results/ipc/`에 조합별 원자료를 보존한다. `COUNT=8 WARMUP=4 REPEATS=1 APP_SIZES=64 make compare-ipc`는 축소 실행이다. 기존 C IPC 원자료는 `bench/results/`에 유지한다.

`make build-cross`는 Linux에서 `build/{c,rust}/{server,client}`를 만든다. Rust 응용은 분리 버퍼만 지원한다. `make compare-ipc`는 기본 4회씩 조합의 실행 위치와 선후 관계를 균등하게 배치한다. 정식 비교는 REPEATS를 4의 배수로 지정한다. plan.txt에는 반복 수·측정 수·예열 수·S1 크기를 순서대로 보존한다. order.csv는 반복·실행 순서·서버-클라이언트 조합을 기록한다. summary.csv의 차이는 target에서 baseline을 뺀 값이다. 30회 미만이면 신뢰구간을 비운다. S5 확대는 기존 [응용 측정](#기초-측정--예측-작성--응용-측정)과 같은 설정을 따른다.

## 기초 벤치 실행 (1단계)

1단계 필터 없는 바이트 왕복 벤치마크는 `--bytes=64..1048576`으로 실행하며, 개별 빌드(`build/phase1/<IPC>/`) 바이너리도 같은 인자를 받는다.

```bash
./pipe_run --basic --clients=1 --bytes=1024 --depth=1 --warmup=100 --count=1000 --quiet --output=basic-pipe-demo
```

`sysv_mq`·`sysv_shm`은 서버와 클라이언트를 별도 터미널에서 실행한다.

```bash
./basic_server --ipc=sysv_shm --team=1 --bytes=1024 --depth=1 --clients=1 --workers=2 --warmup=100 --count=1000
./basic_client --ipc=sysv_shm --team=1 --bytes=1024 --depth=1 --id=1 --warmup=100 --count=1000 --csv=basic-shm.csv
```

## 이미지 필터 실행 (2단계)

필터는 `gray|blur|edge`다([연산 정의](../api/protocol.md#데이터와-정합성)). 개별 빌드(`build/phase2/<IPC>/`) 바이너리도 같은 인자를 받는다.

익명 `pipe`는 부모가 FD를 상속해야 하므로 `pipe_run`으로 실행한다(`--output`은 새 경로 지정).

```bash
./pipe_run --clients=2 --filter=gray,edge --size=256 --depth=4 \
  --warmup=10 --count=100 --output=pipe-demo
```

`sysv_mq`·`sysv_shm`·`fifo`·`posix_shm`은 서버와 클라이언트를 별도 터미널에서 실행한다.

```bash
./server --ipc=sysv_shm --team=1 --size=256 --clients=1 --count=100
./client --ipc=sysv_shm --team=1 --size=256 --id=1 --filter=gray --count=100 --csv=gray.csv
```

완료 시 입력·결과 이미지 1쌍을 저장한다(`--no-save`로 생략, `--quiet`로 진행률 출력 억제). `--csv`는 측정 seq별 RTT와 `<csv>.cpu.csv`를 저장한다. 워밍업·팀 번호·식별자·저장 조건은 [실행 인터페이스](../features/requirements.md#실행-인터페이스)를 따른다. 같은 팀의 MQ/SHM 테스트는 순차 실행한다.

## 기초 측정 → 예측 작성 → 응용 측정

측정 스크립트는 아래 순서로 1단계 기초 측정, 2단계 응용 측정(S1–S5), 설계 개선 전후 비교(`--inplace-gray`), 그래프 생성을 재현한다. 기존 측정 원자료는 `bench/results/{basic-run,app-run,improvement-run,s5-comparison-run,diagnostics-20261113}/`에 보존돼 있으며, 무결성은 `bash bench/check_results.sh bench/results/basic-run bench/results/app-run bench/results/improvement-run`으로 확인한다.

```bash
RESULTS=bench/results/basic-repro bash bench/run_bench.sh basic
uv run --locked --extra plots python bench/plot.py bench/results/basic-repro
RESULTS=bench/results/app-repro bash bench/run_bench.sh app
uv run --locked --extra plots python bench/plot.py bench/results/app-repro
RESULTS=bench/results/improvement-repro bash bench/run_bench.sh improve
uv run --locked --extra plots python bench/plot.py bench/results/improvement-repro
```

실측 결과에 맞춰 가설을 바꾸는 일을 막기 위해 [실험 순서](analysis-plan.md#필수-수행-순서)를 따른다. `bench/freeze_prediction.sh`와 `PREDICTION`을 통한 보관본 첨부는 선택 사항이다.

측정 기본값·시나리오는 [벤치 설계](../architecture/overview.md#벤치-설계)를 따른다. `COUNT/WARMUP/REPEATS/WORKERS/TEAM/BENCH_TIMEOUT/RESULTS` 변경은 환경 파일에 기록된다. `BASIC_SIZES/APP_SIZES` 부분 실행은 최종 측정으로 쓰지 않는다. governor·affinity는 자동 변경하지 않는다.

S5만 실행하려면 다음 명령을 쓴다. 기본 용량 측정 후 sudo 권한으로 확대하고 종료·실패 시 원복한다.

```bash
S5_MSGMNB=65536 RESULTS=bench/results/s5-repro bash bench/run_bench.sh s5
```

기존 원자료의 보존 위치·해시는 [기초](basic-measurement.md#측정-조건과-근거)·[응용](app-measurement.md#측정-조건과-근거) 문서를 따른다. Git 제외 자료는 별도 보존본을 복원해 체크섬을 확인한다.

## 회귀 테스트

루트에서 실행한다(GNU `timeout` 필요, 상세는 [검증 전략](verification.md#검증-전략)).

```bash
make check-headers
make test
make test-mq
make test-shm
make test-app IPC=fifo
DEPTH=1 make test-app IPC=sysv_shm
DEPTH=4 make test-app IPC=sysv_shm
DEPTH=16 make test-app IPC=sysv_shm
make test-pipe
make test-bench
uv run --locked python tests/test_check_results.py
uv run --locked python tests/test_package.py
```

`IPC`는 `fifo`, `sysv_mq`, `sysv_shm`, `posix_shm`을 지원하며, 개별 loopback은 `./tests/test_ipc_loopback <backend>`로 실행한다. 팀 검사는 1·2팀 자원이 없는 Linux 환경에서 순차 실행한다.
