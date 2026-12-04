# 실행 환경과 운영

[서버 환경](../development/02-server-environment.md)에서 실행 조건을 확인한다. 실험이 끝나면 [자원 정리](#자원-정리) 절차를 따른다.

## 자원 정리

비정상 종료 후 key 경로를 지정해 회수한다(실행 중인 프로세스가 있으면 거절).

```bash
make clean-ipc KEY=/tmp/ipcff.key
./basic_clean_ipc /tmp/ipcff.key
```

## 데모·진단·제출 패키지

```bash
bash bench/demo.sh sysv_shm
TRACE=summary bash bench/demo.sh pipe
TRACE=summary bash bench/demo.sh sysv_mq
TRACE=summary bash bench/demo.sh sysv_shm
TRACE=io bash bench/demo.sh sysv_shm
make package-draft
```

데모는 GRAY/EDGE 2클라의 전후 이미지·CSV·통계·종료 후 `ipcs`를 저장한다. `strace` 진단(`TRACE=summary|io`)은 정식 성능 측정과 분리한다([판정 기준](../development/01-verification.md#검증-항목과-판정-기준)).

제출용 `readme.txt`에는 루트 README와 [빌드·측정 방법](../development/running.md), 이 문서의 운영 절차, [서버 환경](../development/02-server-environment.md)을 순서대로 포함한다.

소스 미리보기는 `submission/osproject_1-draft.tar`를 생성한다. 정식 패키지는 모든 근거가 준비된 뒤 생성하며, 새 디렉터리에 풀어 Ubuntu+gcc 빌드·테스트를 재확인한다([남은 작업](../architecture/01-architecture.md#남은-작업과-리스크)).

```bash
BASIC_RESULTS=bench/results/basic-run APP_RESULTS=bench/results/app-run \
IMPROVEMENT_RESULTS=bench/results/improvement-run \
FINAL_REPORT=submission/final-report.docx PRESENTATION=path/to/presentation.pptx VIDEO=path/to/presentation.mp4 \
make package
```

제출용 최종보고서는 원본 [final-report.md](../../submission/final-report.md)를 pandoc으로 변환해 만든다. 생성된 `submission/final-report.docx`는 저장소에 커밋하지 않는다.

```bash
make report
```
