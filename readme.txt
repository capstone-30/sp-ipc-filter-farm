================================================================================
IPC Filter Farm — Linux IPC 성능 분석과 이미지 필터 서버 설계
================================================================================

프로젝트 개요
- 1단계: 필터 없는 바이트 왕복 벤치마크로 pipe, sysv_mq, sysv_shm의 지연(RTT)과
         처리량(MB/s, Messages/s)을 측정·비교한다.
- 2단계: PPM P6 3채널 이미지 필터 서버(GRAY/BLUR/EDGE)를 동일 응용 구조로
         pipe, sysv_mq, sysv_shm(및 선택 확장 fifo, posix_shm)에 구현해
         예측·실측 비교, 원인 실험, 설계 개선(--inplace-gray)을 검증한다.
- 팀 식별자: --team=1 (기본값)
  * System V key: 60010(MQ 요청), 60011(MQ 응답), 60012(SHM), 60013(SEM)
  * POSIX SHM 이름: /osproject_1_shm


--------------------------------------------------------------------------------
1. 실행 환경
--------------------------------------------------------------------------------

[필수 요구 환경]
- OS: Ubuntu Linux (표준 POSIX / System V IPC, /proc/self/status 사용)
- 도구: gcc, make, bash, GNU coreutils(timeout), util-linux(ipcs, taskset),
        strace(진단용), python3 + matplotlib(그래프 생성용)
- 주의: macOS에서는 Linux 전용 IPC/링커 옵션(-lrt 등) 때문에 전체 빌드와
        벤치마크 실행이 불가하므로 Ubuntu Linux에서 빌드·실행한다.

[성능 비교 환경]
(원본 기록: bench/results/{basic-run,app-run,improvement-run}/environment.txt)
- OS / 커널     : Ubuntu 24.04.5 LTS / Linux 6.8.0-149-generic (x86_64)
- 가상화 여부   : 베어메탈 (systemd-detect-virt: none)
- CPU           : Intel(R) Xeon(R) Bronze 3106 CPU @ 1.70GHz
                  2소켓 x 8코어 x 1스레드 = 총 16코어, NUMA 2노드
- CPU 설정      : scaling_governor=powersave, affinity=0-15 (미고정)
- 메모리 / Swap : 약 62.4 GiB RAM / 2.0 GiB Swap
- 컴파일러      : GCC 13.3.0
- 컴파일 플래그 : -std=c11 -D_POSIX_C_SOURCE=200809L -Wall -Wextra -Werror -O2
- 링크 라이브러리: -lpthread -lrt
- 커널 IPC 제한 : kernel.msgmax=8192 B, kernel.msgmnb=16384 B,
                  kernel.msgmni=32000, kernel.shmmni=4096, /dev/shm 32 GiB


--------------------------------------------------------------------------------
2. 컴파일 방법
--------------------------------------------------------------------------------

[전체 한 번에 컴파일]
  make

  생성 바이너리:
  - 2단계 응용 : ./server, ./client, ./pipe_run, ./clean_ipc
  - 1단계 기초 : ./basic_server, ./basic_client, ./basic_clean_ipc
  - 측정 도구  : ./bench/aggregate, ./bench/inspect
  - 테스트     : ./tests/test_*

[1단계 기초 벤치마크 버전별 개별 컴파일]
  make phase1-pipe
  make phase1-sysv_mq
  make phase1-sysv_shm

  생성 경로: build/phase1/<IPC>/{basic_server,basic_client,pipe_run}
  (각 버전은 해당 IPC 백엔드 소스만 링크한다.)

[2단계 이미지 필터 응용 버전별 개별 컴파일]
  make phase2-pipe
  make phase2-sysv_mq
  make phase2-sysv_shm

  생성 경로: build/phase2/<IPC>/{server,client,pipe_run}
  (각 버전은 해당 IPC 백엔드 소스만 링크한다.)

[빌드 산출물 정리]
  make clean


--------------------------------------------------------------------------------
3. 실행 방법
--------------------------------------------------------------------------------

공통 주의사항:
- 양측의 --ipc, --team, --size/--bytes, --depth, --warmup, --key 설정은
  반드시 일치해야 한다.
- 익명 pipe는 부모가 FD를 상속해야 하므로 반드시 pipe_run을 통해 실행한다.
- 같은 팀(--team=1)의 sysv_mq / sysv_shm 실행은 순차적으로 수행한다.
- 개별 빌드 바이너리(build/phase1/<IPC>/..., build/phase2/<IPC>/...)도
  아래와 동일한 옵션으로 실행한다.

[1단계 기초 벤치마크 실행]
- 익명 pipe:
    ./pipe_run --basic --clients=1 --bytes=1024 --depth=1 \
      --warmup=100 --count=1000 --quiet --output=basic-pipe-demo

- sysv_mq / sysv_shm (서버와 클라이언트를 별도 터미널에서 실행):
    ./basic_server --ipc=sysv_shm --team=1 --bytes=1024 --depth=1 \
      --clients=1 --workers=2 --warmup=100 --count=1000
    ./basic_client --ipc=sysv_shm --team=1 --bytes=1024 --depth=1 \
      --id=1 --warmup=100 --count=1000 --csv=basic-shm.csv

  (--ipc=sysv_mq 로 교체하면 Message Queue 버전으로 실행된다.
   --bytes 범위: 64..1048576, --id 범위: 1..8, 지연 W=1 / 처리량 W=4)

[2단계 이미지 필터 응용 실행]
- 지원 필터: gray, blur, edge
- 익명 pipe (2클라이언트 이종 필터 동시 실행 예시):
    ./pipe_run --clients=2 --filter=gray,edge --size=256 --depth=4 \
      --warmup=10 --count=100 --output=pipe-demo

- sysv_mq / sysv_shm (서버와 클라이언트를 별도 터미널에서 실행):
    ./server --ipc=sysv_shm --team=1 --size=256 --depth=4 \
      --clients=2 --workers=2 --warmup=10 --count=100
    ./client --ipc=sysv_shm --team=1 --size=256 --depth=4 \
      --id=1 --filter=gray --warmup=10 --count=100 --csv=c1.csv
    ./client --ipc=sysv_shm --team=1 --size=256 --depth=4 \
      --id=2 --filter=edge --warmup=10 --count=100 --csv=c2.csv

  주요 옵션:
  - --no-save      : 완료 시 입력·결과 PPM 이미지 파일 저장 생략(벤치 필수)
  - --quiet        : 진행률 출력 억제(측정 간섭 방지)
  - --csv=path     : seq별 RTT CSV와 <path>.cpu.csv 자원 기록 저장
  - --cpu-csv=path : 서버 CPU/컨텍스트 스위치/RSS 기록(--clients/count/warmup>=1)
  - --inplace-gray : GRAY 필터 입력 버퍼 재사용 개선 옵션(서버 전용)

[종료 후 IPC 자원 정리 및 확인]
- 정상 종료 시 서버가 생성한 MQ/SHM/SEM 자원을 자동 해제한다.
- 비정상 종료 후 잔존 자원 회수:
    make clean-ipc KEY=/tmp/ipcff.key
    ./basic_clean_ipc /tmp/ipcff.key
- 시스템 잔존 자원 확인:
    ipcs -q -m -s


--------------------------------------------------------------------------------
4. 측정 재현 방법 및 원자료 구성
--------------------------------------------------------------------------------

[자동 측정 및 그래프 생성 재현]
사전에 `make`로 전체 바이너리와 `bench/aggregate`, `bench/inspect`를 빌드한다.
결과 디렉터리는 매번 새 경로를 지정해야 한다.

  # 1단계 기초 측정 (64B~1MiB x 클라 1/2/4/8 x 지연 W=1 / 처리량 W=4 x 3반복)
  RESULTS=bench/results/basic-repro bash bench/run_bench.sh basic
  python3 bench/plot.py bench/results/basic-repro

  # 2단계 응용 측정 (S1~S5 기본 용량 x 3반복)
  RESULTS=bench/results/app-repro bash bench/run_bench.sh app
  python3 bench/plot.py bench/results/app-repro

  # 설계 개선 전후 비교 (--inplace-gray, 512^2 x 클라 2 x W=4 x 3반복)
  RESULTS=bench/results/improvement-repro bash bench/run_bench.sh improve
  python3 bench/plot.py bench/results/improvement-repro

  # S5 MQ 큐 용량 확대 비교 (sudo 권한 필요, 종료·실패 시 원복)
  S5_MSGMNB=65536 RESULTS=bench/results/s5-repro bash bench/run_bench.sh s5

  # 2클라이언트 데모 및 strace 시스템 콜·I/O 진단
  bash bench/demo.sh sysv_shm
  TRACE=summary bash bench/demo.sh pipe
  TRACE=summary bash bench/demo.sh sysv_mq
  TRACE=summary bash bench/demo.sh sysv_shm
  TRACE=io bash bench/demo.sh sysv_shm

  환경 변수로 조건 조정 가능: COUNT(기본 1000), WARMUP(기본 100),
  REPEATS(기본 3), WORKERS(기본 2), TEAM(기본 1), BENCH_TIMEOUT(기본 86400).
  (기본값 변경 내용은 <RESULTS>/environment.txt에 자동 기록된다.)

[포함된 측정 원자료 및 무결성 확인]
- bench/results/basic-run/           : 1단계 정식 측정 원자료(basic.csv, median.csv,
                                       raw/, graphs/, environment.txt, SHA256SUMS)
- bench/results/app-run/             : 2단계 정식 측정 원자료(s1.csv~s5.csv, median.csv,
                                       raw/, graphs/, environment.txt, SHA256SUMS)
- bench/results/improvement-run/     : 개선 전후 비교 원자료(improvement.csv, median.csv,
                                       raw/, graphs/, environment.txt, SHA256SUMS)
- bench/results/s5-comparison-run/   : S5 kernel.msgmnb 확대 비교 원자료(s5.csv 등)
- bench/results/diagnostics-20261113/: 데모 및 strace 진단 원자료(syscalls.csv,
                                       io-boundaries.csv, demo-* 디렉터리)
- bench/results/remeasure-20261119/  : 정식 재측정 클린 빌드 로그 및 바이너리 해시

원자료 해시·실험 조합·그래프 무결성 검증:
  bash bench/check_results.sh \
    bench/results/basic-run \
    bench/results/app-run \
    bench/results/improvement-run
  (cd bench/results/s5-comparison-run && sha256sum -c SHA256SUMS)


--------------------------------------------------------------------------------
5. 단위·통합·장애 테스트
--------------------------------------------------------------------------------

  make check-headers
  make test
  make test-mq
  make test-shm
  make test-app IPC=sysv_shm
  make test-app IPC=sysv_mq
  make test-pipe
  make test-bench
  python3 tests/test_check_results.py


--------------------------------------------------------------------------------
6. 아카이브 구성
--------------------------------------------------------------------------------

- Makefile        : 전체 및 1·2단계 IPC별 개별 빌드·테스트 규칙
- readme.txt      : 본 안내 문서 (실행 환경, 컴파일, 실행, 측정 재현 방법)
- c/src/            : 서버·클라이언트·pipe_run·clean_ipc 및 common/, ipc/ C 소스·헤더
- c/tests/        : C 테스트 소스
- tests/          : 테스트 실행 파일과 통합·장애 스크립트
- bench/          : 측정·집계·그래프·검증 스크립트, aggregate.c, inspect.c, results/
