# PROJECT

## 한 줄 정의

Rust(Dioxus)로 선언형 UI를 쓰고, AOT 컴파일된 Compose Multiplatform이 그리게 하는 네이티브 GUI 스택입니다.

## 배경

- 대상은 데스크톱을 중심으로 상시 켜 두는 애플리케이션입니다. 웹뷰나 JVM을 동반하지 않고도 선언형 UI를 쓸 수 있어야 합니다.
- 웹 기반 데스크톱 앱의 **메모리 사용량과 배포 용량**을 벗어나는 것이 출발점입니다.
- Rust 진영에는 텍스트·IME·위젯 품질까지 성숙한 선언형 UI 프레임워크가 없습니다. 그 부족분을 Compose로 채웁니다.

자세한 근거는 [docs/INTENT.md](docs/INTENT.md)에 있습니다.

## 범위

**포함 (이 저장소)**
- Rust 측 Dioxus 커스텀 렌더러: `dioxus-core` Mutations를 compose-rust의 경계 프로토콜로 씁니다.
- HTML과 CSS로 쓴 Dioxus 화면을 Host에서 배치해 Compose로 그리는 경로(FR-34).

**compose-rust에 있는 것** ([DarkPyonix/compose-rust](https://github.com/DarkPyonix/compose-rust))
- Kotlin 측 위젯 스키마 인터프리터: 프로토콜을 해석해 Compose 트리로 구성합니다.
- 좁은 C ABI 경계와 스키마 코드젠(Rust 단일 소스 → Kotlin 타입).
- 데스크톱과 iOS의 Kotlin/Native 렌더러 빌드.
- JVM 개발 셸: 개발 중 hot reload와 `@Preview`를 쓰기 위한 것입니다.
- Android 타깃. Kotlin 호스트 + 생성된 JNI 심(SPEC PR-5).
- Web(wasmJs) 타깃. Renderer와 Host의 wasm 모듈이 메모리를 공유합니다(SPEC PR-6).

**제외 (현재)**
- Compose API 전체를 Rust로 미러링하는 것. 코어 스키마는 세 디자인 시스템 공통 축에 있는 위젯 29개로 한정하고(FR-15), 특정 시스템 고유 위젯은 FR-11 확장 패키지가 맡습니다.
- 이 스택을 쓰는 애플리케이션의 도메인 로직.

## 개발 방식: Spec Driven Development + Test Driven Development

1. **INTENT**: 왜, 무엇을 선택했고 무엇을 버렸는지 기록합니다. 결정이 바뀌면 여기부터 고칩니다.
2. **SPEC**: 요구사항마다 ID(`FR-*`, `NFR-*`, `PR-*`)와 검증 가능한 수용 기준을 둡니다.
3. **구현**: 커밋과 PR은 관련 SPEC ID를 참조합니다. SPEC에 없는 동작은 먼저 SPEC에 추가합니다.
4. **검증**: 수용 기준을 테스트나 수동 체크리스트로 확인하고, SPEC의 상태 표시를 갱신합니다.

SPEC과 코드가 어긋나면 SPEC이 기준입니다. SPEC이 틀렸다면 SPEC을 먼저 고칩니다.

구현은 TDD로 합니다. 테스트는 SPEC의 수용 기준에서 나오며, 테스트가 없는 요구사항은 완료가 아닙니다.

1. 실패하는 테스트를 먼저 쓰고, 통과시키고, 정리합니다.
2. 테스트 이름은 요구사항 ID를 따릅니다(`fr4_set_prop_does_not_recompose_siblings`).
3. 버그 수정은 그 버그를 재현하는 테스트에서 시작합니다.
4. 테스트와 구현은 같은 커밋에 넣습니다. 모든 커밋에서 트리가 green이어야 합니다.
5. 공개 표면(크레이트 API, C export, 인터프리터, `HostConnection`)을 통해 테스트합니다.
6. §5.1의 성능 예산도 테스트입니다. 벤치마크 수치를 기록하고 할당 상한은 단언으로 검증합니다.

자동화할 수 없는 것은 SPEC에 수동 검증임을 명시합니다. IME(§6)와 접근성(§7)이 여기에 해당하며, 네이티브 이미지 빌드에서 사람이 직접 확인합니다.

## 마일스톤

M2(Dioxus 연결)를 뺀 M0~M8의 대상 코드는 compose-rust에 있습니다.

| # | 이름 | 완료 조건 | 관련 SPEC |
|---|---|---|---|
| M0 | 수직 슬라이스 (JVM) | Rust가 보낸 mutation으로 `Column { Text, TextField, Button }`이 뜨고, 클릭 이벤트가 Rust에 도달하며, Rust 상태 변경이 Text에 반영됨 | FR-1~4, PR-1~4 |
| M1 | 수직 슬라이스 (native-image) | M0를 데스크톱 native-image `--shared` 빌드로 재현하고 **한글 IME 조합 체크리스트를 통과**, 접근성 실험 결과 기록 | NFR-1, NFR-3, NFR-8, FR-5 |
| M2 | Dioxus 연결 | 하드코딩한 mutation 대신 `rsx!` 컴포넌트와 훅으로 M1 화면을 구성 | FR-6 |
| M3 | 스키마 코드젠 | Rust 스키마 정의에서 Kotlin 타입과 코덱을 생성하고, 불일치를 빌드 타임에 검출 | FR-7 |
| M4 | 긴 목록과 증분 텍스트 | LazyColumn 윈도잉, 멀티라인 입력, 스트리밍 텍스트 | FR-8, FR-9 |
| M5 | iOS | 같은 C ABI를 Kotlin/Native `-produce static`으로 구현 | NFR-4 |
| M6 | Android | SPEC PR-5 수용 기준 통과 | PR-5 |
| M7 | Web | PR-6 구현 (메모리 공유 + 생성된 JS forwarder) | PR-6 |
| M8 | 배포 | 렌더러 아티팩트 배포 파이프라인과 체크섬 검증 | NFR-11 |
| M12 | HTML/CSS 렌더러 | 기존 HTML 경로의 요구 사항을 만족한다. FR-34와 그 하위 항목(FR-34.1~FR-34.4)이 수용 기준의 대상이다. compose-rust의 FR-40(measure call)과 FR-41(변환과 애니메이션)은 이 항목의 의존성이다. | FR-34, FR-34.1, FR-34.2, FR-34.3, FR-34.4 |
| M13 | 워크벤치가 쓰는 CSS 기능 지원 | Code-OSS 워크벤치 CSS가 쓰는 HTML/CSS 기능을 blitz-dom 경로에서 범용 능력으로 지원하고, 워크벤치 화면이 FR-34 허용 오차 표를 통과한다. 워크벤치 chrome의 rsx와 Code-OSS CSS 사본은 앱 코드라 Ember 저장소가 만들고, dioxus-compose는 범용 HTML/CSS 능력만 갖는다. 워크벤치는 수용 기준의 대상으로만 쓴다. | FR-34 |

Ember PROJECT.md의 "dioxus-compose M13 workbench"가 가리키는 것이 M13 항목이고, M9~M11은 이 문서에 아직 정의되지 않았습니다.

**M12 현황.** HTML 경로, measure call 기반 텍스트 측정, span, 2D/3D 변환과 모션, 줌(#58), HtmlView와 WidgetView, blitz 패치를 통한 포커스 선택자, `autofocus`와 코드 포커스 요청의 렌더러 전달(#290), 17개 HTML 예제의 macOS/Linux/Windows 창 실행(#181)이 develop에 있습니다. 남은 것은 FR-34 기준 1의 Compose 측정 기반 허용 오차 재측정(#43), native-image 빌드에서의 한글 IME 수동 점검(기준 3, darkpyonix#141), 그리고 3D 변환 키프레임 모션(#46, compose-rust CR-8a 대기)입니다.

**M13 현황.** 갭 분석이 끝났습니다. `:focus`, `:focus-within`, `:focus-visible`은 진행 중이고, `:has()`는 Ember 쪽에서 상태 클래스로 대체됩니다(darkpyonix-ember#142). 남은 것은 hover와 포인터 이벤트, outline, pointer-events, codicon @font-face, mask와 SVG, sticky입니다. 이 항목들은 아직 SPEC 근거가 없고 소유자 질문이 대기 중입니다. 새 예정일은 소유자가 결정한 뒤 약 2주이며, 그 전까지는 없습니다. 기존 예정일은 2026-10-18이었습니다.

**M1이 프로젝트의 생사를 가릅니다.** 여기서 한글 조합이 정상이면 나머지는 분량 문제이고, 실패하면 INTENT를 다시 검토합니다.

**2026-09-21: 통과했습니다.** native-image 빌드에서 한글 조합, 자모 단위 백스페이스, 조합 중 커서 이동, 문장 중간 삽입, 폰트 폴백을 사람이 확인했습니다(SPEC §6). 접근성도 같은 빌드에서 동작합니다. 남은 것은 분량 문제입니다.

## 열린 질문

| ID | 질문 | 상태 |
|---|---|---|
| Q1 | 데스크톱 접근성이 native-image에서 AWT 경로로 유지되는지 | 실험으로 확인 (M1, SPEC §7) |
| Q2 | 서드파티 Compose 컴포넌트를 스키마에 확장하는 방식 | 후보 탐색 중 (SPEC FR-11). **1.0 범위 밖으로 정했습니다(2026-09-22).** 답이 나오지 않아서가 아니라, 없어도 라이브러리가 완결적이기 때문입니다. 어휘는 FR-15가 닫아 두었고 확장은 그 위에 얹는 일이므로, 설계가 덜 된 것을 1.0에 넣어 굳히는 것보다 1.1에서 제대로 하는 편이 낫습니다. |
| Q3 | Web: SpiderMonkey에서 PR-6의 실측 수치를 재확인 | Safari 26.5와 V8에서 확정 (SPEC PR-6) |

경계 호출 모델, 인코딩, 스레드 모델, Android 경계는 결정되었습니다(INTENT D8, D9 / SPEC PR-1~PR-5).
