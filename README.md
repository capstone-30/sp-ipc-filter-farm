# IPC Filter Farm

## 소개

Linux IPC 기초 성능을 측정하고, 이미지 필터 응용에 적합한 IPC를 예측·검증·개선하는 프로젝트다.

[지원 범위](docs/01-func/01-requirements.md#범위) · [검증 판정](docs/04-test/01-verification.md#현재-검증-판정)

![IPC Filter Farm 핵심 기능](docs/assets/key-features.svg)

## 기술 스택

C11·POSIX, pthread, Make, Bash를 사용하며 그래프 생성에만 Python 3·matplotlib을 쓴다. 최종보고서 docx 변환에는 pandoc을 쓴다. 실행·측정은 Linux에서 수행한다([구현 제약](docs/03-tech/03-protocol.md#구현-제약)).

![IPC Filter Farm 시스템 아키텍처](docs/assets/architecture.svg)

## 시작하기

### 실행 환경

실행과 측정은 Ubuntu Linux에서 수행하며 `gcc`, `make`, `bash`, GNU coreutils(`timeout`), `util-linux`, `strace`, Python 3·`matplotlib`이 필요하다. 과제 제출 수치의 실제 측정 환경은 아래와 같다(원본 기록은 `bench/results/{basic-run,app-run,improvement-run}/environment.txt` 참조).

| 항목 | 측정 서버 사양 |
| --- | --- |
| OS / 커널 | Ubuntu 24.04.5 LTS / Linux `6.8.0-149-generic` (`x86_64`, 베어메탈 `systemd-detect-virt: none`) |
| CPU | Intel Xeon Bronze 3106 @ 1.70GHz (2소켓 × 8코어 × 1스레드 = 16코어, NUMA 2노드, governor `powersave`, affinity `0–15`) |
| 메모리 / Swap | 약 62.4GiB RAM / 2.0GiB Swap |
| 컴파일러 | GCC `13.3.0` (`-std=c11 -D_POSIX_C_SOURCE=200809L -Wall -Wextra -Werror -O2`) |
| 커널 IPC 제한 | SysV MQ `msgmax=8192` B · `msgmnb=16384` B · `msgmni=32000`, SysV SHM `shmmni=4096`, `/dev/shm` 32GiB |

### 컴파일 방법

```bash
make
make phase1-pipe phase1-sysv_mq phase1-sysv_shm
make phase2-pipe phase2-sysv_mq phase2-sysv_shm
make clean
```

`make`는 전체 바이너리(`server`, `client`, `pipe_run`, `basic_server`, `basic_client`, `clean_ipc`, `basic_clean_ipc`), 측정 도구(`bench/aggregate`, `bench/inspect`), 테스트 바이너리를 한 번에 빌드한다. 개별 타깃은 `build/phase1/<IPC>/basic_server,basic_client` 또는 `build/phase2/<IPC>/server,client`와 `pipe_run`을 생성하며 해당 IPC 소스만 링크한다. 새 meta 형식은 구버전과 호환되지 않으므로 업데이트 전 기존 바이너리로 잔존 자원을 정리한다.

## 사용 방법

### 기초 벤치 실행 (1단계)

1단계 필터 없는 바이트 왕복 벤치마크는 `--bytes=64..1048576`으로 실행하며, 개별 빌드(`build/phase1/<IPC>/`) 바이너리도 같은 인자를 받는다.

```bash
./pipe_run --basic --clients=1 --bytes=1024 --depth=1 --warmup=100 --count=1000 --quiet --output=basic-pipe-demo
```

`sysv_mq`·`sysv_shm`은 서버와 클라이언트를 별도 터미널에서 실행한다.

```bash
./basic_server --ipc=sysv_shm --team=1 --bytes=1024 --depth=1 --clients=1 --workers=2 --warmup=100 --count=1000
./basic_client --ipc=sysv_shm --team=1 --bytes=1024 --depth=1 --id=1 --warmup=100 --count=1000 --csv=basic-shm.csv
```

### 이미지 필터 실행 (2단계)

필터는 `gray|blur|edge`다([연산 정의](docs/03-tech/03-protocol.md#데이터와-정합성)). 개별 빌드(`build/phase2/<IPC>/`) 바이너리도 같은 인자를 받는다.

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

완료 시 입력·결과 이미지 1쌍을 저장한다(`--no-save`로 생략, `--quiet`로 진행률 출력 억제). `--csv`는 측정 seq별 RTT와 `<csv>.cpu.csv`를 저장한다. 워밍업·팀 번호·식별자·저장 조건은 [실행 인터페이스](docs/01-func/01-requirements.md#실행-인터페이스)를 따른다. 같은 팀의 MQ/SHM 테스트는 순차 실행한다.

### 자원 정리

비정상 종료 후 key 경로를 지정해 회수한다(실행 중인 프로세스가 있으면 거절).

```bash
make clean-ipc KEY=/tmp/ipcff.key
./basic_clean_ipc /tmp/ipcff.key
```

### 기초 측정 → 예측 작성 → 응용 측정

측정 스크립트는 아래 순서로 1단계 기초 측정, 2단계 응용 측정(S1–S5), 설계 개선 전후 비교(`--inplace-gray`), 그래프 생성을 재현한다. 기존 측정 원자료는 `bench/results/{basic-run,app-run,improvement-run,s5-comparison-run,diagnostics-20261113}/`에 보존돼 있으며, 무결성은 `bash bench/check_results.sh bench/results/basic-run bench/results/app-run bench/results/improvement-run`으로 확인한다.

```bash
RESULTS=bench/results/basic-repro bash bench/run_bench.sh basic
python3 bench/plot.py bench/results/basic-repro
RESULTS=bench/results/app-repro bash bench/run_bench.sh app
python3 bench/plot.py bench/results/app-repro
RESULTS=bench/results/improvement-repro bash bench/run_bench.sh improve
python3 bench/plot.py bench/results/improvement-repro
```

구현 전 예측 작성·원문 보존은 [원본 과제 조건](docs/assignment.md#필수-수행-순서)을 따른다. `bench/freeze_prediction.sh`와 `PREDICTION`을 통한 보관본 첨부는 선택 사항이다.

측정 기본값·시나리오는 [벤치 설계](docs/03-tech/01-architecture.md#벤치-설계)를 따른다. `COUNT/WARMUP/REPEATS/WORKERS/TEAM/BENCH_TIMEOUT/RESULTS` 변경은 환경 파일에 기록된다. `BASIC_SIZES/APP_SIZES` 부분 실행은 최종 측정으로 쓰지 않는다. governor·affinity는 자동 변경하지 않는다.

S5만 실행하려면 다음 명령을 쓴다. 기본 용량 측정 후 sudo 권한으로 확대하고 종료·실패 시 원복한다.

```bash
S5_MSGMNB=65536 RESULTS=bench/results/s5-repro bash bench/run_bench.sh s5
```

기존 원자료의 보존 위치·해시는 [기초](docs/basic-measurement.md#측정-조건과-근거)·[응용](docs/app-measurement.md#측정-조건과-근거) 문서를 따른다. Git 제외 자료는 별도 보존본을 복원해 체크섬을 확인한다.

### 데모·진단·제출 패키지

```bash
bash bench/demo.sh sysv_shm
TRACE=summary bash bench/demo.sh pipe
TRACE=summary bash bench/demo.sh sysv_mq
TRACE=summary bash bench/demo.sh sysv_shm
TRACE=io bash bench/demo.sh sysv_shm
make package-draft
```

데모는 GRAY/EDGE 2클라의 전후 이미지·CSV·통계·종료 후 `ipcs`를 저장한다. `strace` 진단(`TRACE=summary|io`)은 정식 성능 측정과 분리한다([판정 기준](docs/04-test/01-verification.md#검증-항목과-판정-기준)).

소스 미리보기는 `submission/osproject_1-draft.tar`를 생성한다. 정식 패키지는 모든 근거가 준비된 뒤 생성하며, 새 디렉터리에 풀어 Ubuntu+gcc 빌드·테스트를 재확인한다([남은 작업](docs/03-tech/01-architecture.md#남은-작업과-리스크)).

```bash
BASIC_RESULTS=bench/results/basic-run APP_RESULTS=bench/results/app-run \
IMPROVEMENT_RESULTS=bench/results/improvement-run \
FINAL_REPORT=submission/final-report.docx PRESENTATION=path/to/presentation.pptx VIDEO=path/to/presentation.mp4 \
make package
```

제출용 최종보고서는 원본 [final-report.md](submission/final-report.md)를 pandoc으로 변환해 만든다. 생성된 `submission/final-report.docx`는 저장소에 커밋하지 않는다.

```bash
make report
```

## 테스트

루트에서 실행한다(GNU `timeout` 필요, 상세는 [검증 전략](docs/04-test/01-verification.md#검증-전략)).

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
python3 tests/test_check_results.py
python3 tests/test_package.py
```

`IPC`는 `fifo`, `sysv_mq`, `sysv_shm`, `posix_shm`을 지원하며, 개별 loopback은 `./tests/test_ipc_loopback <backend>`로 실행한다. 팀 검사는 1·2팀 자원이 없는 Linux 환경에서 순차 실행한다.

## 관련 문서

- [작업 지침](AGENTS.md)
- [과제 요약](docs/assignment.md)
- [과제 안내문 원문](docs/assignment-guide.md)
- [최종보고서 서식 원문](docs/final-report-template.md)
- [기초 측정 결과](docs/basic-measurement.md)
- [응용 측정과 개선 비교](docs/app-measurement.md)
- [데모·시스템 콜·공정성 분석](docs/diagnostics-measurement.md)
- [IPC 구현·성능 예측](docs/ipc-prediction.md)
- [AI 오류 검증 기록](docs/ai-record.md)
- [최종보고서 제출본](submission/final-report.md)

### 문서 분류 기준

<!-- doc-standard:start — doc-standard에서 동기화한다. 이 구간은 직접 고치지 않는다. -->
| 위치 | 담는 내용 |
| --- | --- |
| [`docs/01-func/`](docs/01-func/01-requirements.md) | 범위, 역할별 기능, 업무 정책, 완료 기준 |
| [`docs/03-tech/`](docs/03-tech/README.md) | 아키텍처, 소스 구조, 데이터 모델, REST/IPC 계약 |
| [`docs/04-test/`](docs/04-test/README.md) | 검증 방법, 판정 기준, 최신 판정과 증거 |
| `docs/` 루트·주제 폴더 | 비명세 자료(과제 안내, 보고서, 발표, 협업 규칙, 자료 수집 기록) |
| 코드 저장소 루트 README | 로컬 설치·실행·테스트 명령 |

API 상세 원본은 OpenAPI·라우터·DTO이며 명세에는 원본 위치와 한계만 적는다. 배포 절차는 `05-ops/`(없으면 기술 명세)에 두고 로컬 실행 명령은 README를 링크한다.
<!-- doc-standard:end -->
