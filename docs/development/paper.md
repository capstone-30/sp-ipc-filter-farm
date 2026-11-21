# 논문과 측정 결과 — IPC Filter Farm

[512×512 GRAY 실험](app-measurement.md#s4-파이프라인-깊이)에서 클라이언트 하나가 요청을 한 건씩 보낼 때는 파이프가 가장 빨랐다. 동시에 네 건까지 보내자 공유 메모리가 초당 408장으로 파이프의 347장을 앞섰다. 공유 메모리에서 동시 요청을 16건으로 늘리면 처리량은 14.5% 증가했지만 p99 응답 시간은 11.9ms에서 43.0ms로 늘었다.

## 논문 초안

[이미지 필터 서버에서 동시 요청 수에 따른 프로세스 간 통신 방식별 성능 비교](../../submission/paper/ipc-filter-farm-paper.pdf)는 동시 요청 수에 따른 IPC 방식별 처리량과 응답 시간을 분석한다.

<p align="center">
  <img src="assets/ipc-filter-farm-paper-1.jpg" alt="IPC Filter Farm 논문 1페이지" width="49%"/>
  <img src="assets/ipc-filter-farm-paper-2.jpg" alt="IPC Filter Farm 논문 2페이지" width="49%"/>
</p>

## 논문 빌드

한글은 Tectonic에서 제공하는 은바탕을, 영문은 Times New Roman을 사용한다. macOS 이외의 환경에서는 아래 경로를 Times New Roman 글꼴이 설치된 폴더로 바꾼다.

```bash
tectonic -Z search-path="/System/Library/Fonts/Supplemental" submission/paper/ipc-filter-farm-paper.tex
```

[LaTeX 원고](../../submission/paper/ipc-filter-farm-paper.tex)
