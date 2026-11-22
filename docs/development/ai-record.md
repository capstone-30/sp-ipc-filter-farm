# AI 활용·오류 검증 기록 — IPC Filter Farm

[문서 목차](../README.md) · [AI 검증 기준](experiment-guide.md#7-생성형-ai-활용-규정) · [최종보고서 서식 8.2절](final-report-template.md#82-생성형-ai-활용-내용)

[최종보고서 서식 8.2절](final-report-template.md#82-생성형-ai-활용-내용)에 따라 AI 활용 범위, 오류 검증 사례, 코드 수정 내용과 부록 첨부 항목을 정리한다. 성능 수치와 검증 결과는 Ubuntu Linux 서버에서 직접 측정하고 실행 로그로 확인했다.

## 활용 단계와 방법

개발·검증·문서화 전 과정에서 **ChatGPT Codex**, **Claude Code**, **Gemini Antigravity**를 보조 도구로 활용했다.

| 단계 | 사용 AI 도구 | 활용 내용 | 대표 프롬프트 예시 |
| --- | --- | --- | --- |
| 설계·명세 정리 | Claude Code, Gemini Antigravity | 요구사항·프로토콜·공정성 규칙(R1~R7) 문서 구조화 및 체크리스트 정리 | `"48B 고정 헤더·FNV-1a 체크섬·R1~R7 측정 공정성 규칙을 기준으로 pipe·sysv_mq·sysv_shm 공통 6함수 인터페이스(ipc_backend_t)와 종료 시퀀스 명세를 정리해줘."` |
| 구현·디버깅 | ChatGPT Codex, Claude Code | 공용 모듈(`bqueue`, `filter`, `resource`), IPC 백엔드 구현 및 오류·자원 정리 분기 검토 | `"src/ipc/ipc_sysv_mq.c의 8,000B 청크 분할·재조립과 fcntl 레코드 잠금 기반 사망 판정에서 경쟁 상태·자원 누수 가능성을 점검하고, SIGINT 시 100ms 유한 대기로 종료되도록 보완해줘."` |
| 측정·집계·패키징 | ChatGPT Codex, Gemini Antigravity | `run_bench.sh`, `aggregate.c`, `plot.py`, `check_results.sh`, `package.sh` 작성 보조 | `"워밍업 100회·측정 1,000회·3반복 결과에서 nearest-rank p50/p95/p99·max·mean과 getrusage/VmRSS 중앙값을 집계하는 aggregate.c와 로그 축 비교 그래프(plot.py)를 작성해줘."` |
| 분석·보고서·발표 | Claude Code, Gemini Antigravity | 실측 CSV·`strace`·`ipcs` 원자료 교차 검증, 최종보고서·발표자료 정리 및 DOCX 변환 구성 | `"2026-11-19~20 정식 재측정 CSV와 2026-11-13 S5·strace 원자료를 대조해 예측 대비 실측 표와 --inplace-gray 전후 비교를 정리하고, 서식에 맞는 최종보고서 DOCX 레이아웃을 완성해줘."` |

## AI가 틀렸던 사례 (최소 2건)

| 사례 | AI의 제안·설명 | 실제로 확인한 내용 | 확인 방법과 조치 |
| --- | --- | --- | --- |
| 1 | `src/server.c`의 `respond()`에서 응답 송신 후 `if (rc == 0 && 측정 응답) ... else if (errno != EPIPE) fail(...)` 구조로 작성했다. | `rc == 0`으로 정상 송신한 워밍업 응답(`job.hdr.seq < opt.warmup`)도 첫 번째 `if` 조건을 만족하지 못해 `else if` 분기로 진입하며, 이전에 남아 있던 `errno`에 따라 정상 응답을 실패로 오판할 수 있었다. | 정적 코드 검토로 결함을 확인하고 송신 실패 검사(`if (rc != 0)`)와 측정 응답 카운트(`else if (job.hdr.seq >= opt.warmup && job.hdr.type == MSG_RESP)`)를 분리했다(당시 C 구현 `c/src/server.c`, 현재 [app.rs](../../src/app.rs)). 수정 후 2026-11-19 Linux 24단계 회귀와 2026-11-19~20 정식 재측정(534회 전건 워밍업 100회 포함, [linux-remeasure-20261119.log](../../tests/logs/linux-remeasure-20261119.log))을 통과했다. |
| 2 | `src/common/resource.c`에서 컨텍스트 스위치 계측을 위해 플랫폼 분기 없이 `rusage.ru_nvcsw`·`ru_nivcsw` 필드를 무조건 참조하도록 작성했다. | macOS(Darwin)의 `_POSIX_C_SOURCE=200809L` 조건에서 해당 필드가 노출되지 않아 컴파일 오류 4건이 발생했다. | macOS 컴파일·구문 검사로 오류 4건을 확인하고 `#ifdef __linux__`로 Linux 전용 `resource_save()` 경로를 분리했으며, 비Linux 환경에서는 `ENOTSUP`를 반환하도록 수정했다(당시 C 구현 `c/src/common/resource.c`, 현재 [metrics.rs](../../src/metrics.rs)). 수정 후 macOS 컴파일 재검사([macos-verification-contract.log](../../tests/logs/macos-verification-contract.log))와 2026-11-19~20 Linux 회귀·정식 재측정([linux-remeasure-20261119.log](../../tests/logs/linux-remeasure-20261119.log))을 통과했다. |

- **실측 불일치 사례(성능 통념 검증)**: 생성형 AI의 일반론적 설명은 "SHM이 항상 pipe보다 빠르다"는 전제를 두었으나, 실제 Linux 정식 재측정에서는 `W=1`(`64²`~`1024²`) 구간에서 `pipe`가 우세했고 `2048²`(+8.8%)·`W=4`(+17.8%)·4클라(+17.2%) 조건에서만 `sysv_shm`이 역전했다([응용 측정 결과](app-measurement.md)).

## AI 생성 코드 결함 및 추가 검증 사항

- **오류 처리 분기 결합 결함(사례 1)**: `respond()`에서 송신 성공 여부(`rc != 0`)와 워밍업 이후 측정 응답 집계를 하나의 `if / else if`로 묶어 워밍업 정상 경로가 오류 처리로 흐르는 문제가 있었다. 송신 직후 `int e = errno;`로 오류 번호를 보존하고 `free(job.payload)`와 `release()` 이후 실패 분기와 측정 카운트 분기를 완전히 분리해 해결했다.
- **이식성 가드 누락(사례 2)**: Linux 전용 `getrusage` 확장 필드와 `/proc/self/status` 의존 경로에 조건부 컴파일 가드가 빠져 로컬 macOS 구문·단위 검사가 실패했다. `#ifdef __linux__` 분기와 `ENOTSUP` 반환으로 로컬 도구 검증과 Linux 실측 경로를 안전하게 구분했다.
- **회귀 테스트로 보강한 IPC 경계 방어**: 별도의 코드 점검·회귀 과정에서 메타/FIFO 심볼릭·하드링크·비정규 파일 거절, 초기화 실패 시 생성 자원만 롤백, 빈 `MSG_BYE` 체크섬 검증 누락 보강을 추가로 확인하고 수정했다([macos-risk-fixes.log](../../tests/logs/macos-risk-fixes.log), [linux-risk-fixes.log](../../tests/logs/linux-risk-fixes.log)). 이는 회귀 검증으로 보강한 품질 개선 사항이며 AI 단독 오류 사례 2건과 구분해 기록한다.

## 부록 첨부 체크리스트 (주요 AI 대화 기록)

[실험 지침 7절](experiment-guide.md#7-생성형-ai-활용-규정)에 따라 최종보고서 부록에 주요 AI 대화 기록을 첨부해야 한다.

- [ ] 설계·구현·디버깅 단계의 주요 AI 대화 내보내기 파일(`.md` / `.pdf` / `.html`) 또는 화면 캡처 확보
- [x] 활용 단계와 방법 표의 사용 AI 도구명과 대표 프롬프트 원문 기입
- [ ] 사례 1·2의 수정 전후 검토 대화 캡처 확보
- [ ] 최종보고서 9장 별첨 부록에 실제 대화 내보내기 파일·캡처 첨부 확인

전체 코드·측정 검증 판정은 [검증 기준](verification.md#현재-검증-판정)을 따른다.
