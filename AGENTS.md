# IPC Filter Farm 작업 지침

## 프로젝트 범위

이미지 필터 서버에서 IPC 방식별 성능을 측정한다. 제출 대상인 C 구현은 비교 연구용 Rust 도구 없이도 빌드·검증할 수 있어야 한다.

## 작업별 참고 문서

<!-- doc-standard:start — check_docs.py --sync로 동기화한다. 이 구간은 직접 고치지 않는다. -->
작업 전 [요구사항](docs/features/01-requirements.md)과 [기술 구조](docs/architecture/01-architecture.md)를 순서대로 읽는다. 두 문서가 충돌하면 요구사항을 우선한다.

[문서 목차](docs/README.md)에서 작업에 필요한 자료를 찾고, 문서를 수정할 때는 [작성·관리 기준](docs/development/documentation.md)을 따른다.
<!-- doc-standard:end -->

통신은 [IPC 계약](docs/api/01-protocol.md), 실험은 [측정 지침](docs/development/experiment-guide.md), 제출은 [패키지 절차](docs/operations/README.md)를 확인한다.

## 변경 규칙

- 동작을 바꿀 때는 관련 명세를 먼저 갱신하고 테스트를 함께 수정한다.
- 별도 작업 현황 파일은 읽거나 갱신하지 않는다. 실측·예측 시점을 추정하거나 소급하지 않는다. 실험 지침·보고서 서식의 빈 표·제출 조건을 보존한다.

## 실행과 검증

루트에서 `mise tasks`로 [작업 목록](mise.toml)을 확인하고 `mise run check`로 기본 검사를 실행한다.

[시작하기](README.md#시작하기)와 [테스트](README.md#테스트)를 기준으로 변경 범위에 맞게 검증한다.

Ubuntu에서 GNU `timeout`을 준비하고 루트에서 `make check-headers`와 `make test`를 실행한다. 팀별 IPC 검사는 1·2팀 자원이 없는 환경에서 [순차 실행](docs/development/running.md#회귀-테스트)한다.

문서 변경 후 루트에서 `mise run docs`로 링크·제목·등록 여부를 확인한다.

## 완료 기준

회귀 검사 결과와 실제 측정값은 [검증 기준](docs/development/01-verification.md)에 따라 구분한다. 실행한 검사와 결과, 확인하지 못한 항목을 보고한다.
