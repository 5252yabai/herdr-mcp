[Herdr MCP](../README.md) / 사용법

# 열린 대화 이어가기

| 이렇게 물어보세요 | 도구 |
| --- | --- |
| “지금 뭐 하고 있어?” | `overview` |
| “wiki 폴더 작업만 보여줘.” | `overview` · `project="wiki"` |
| “어떤 대화가 대기 중이야?” | `status` |
| “문서 탭의 마지막 출력 읽어줘.” | `read` |
| “그 대화에 설치 예시도 추가해 달라고 해줘.” | `send` |
| “방금 부탁한 작업 끝났어?” | `result` |

**폴더명**으로 찾기 → 이름이 겹치면 **탭 제목**으로 구분 → **별칭**으로 읽거나 전송

`overview`는 공유된 화면 끝 400자씩 최대 16개를 보여줍니다. 한 대화를 더 자세히 보려면 `read`로 마지막 2,000자를 확인하세요.

## 보낸 작업은 끝났나요?

`result(request_id="edit-1")`은 지정한 요청을, `result()`는 같은 연결 경로에서 가장 최근에 새로 접수한 요청을 찾습니다.

**Codex 요청의 실행 상태** · `execution`

```mermaid
flowchart LR
    Q["대기<br/>queued"] --> W["진행<br/>working"]
    W --> C["응답 종료<br/>completed"]
    W --> F["실패<br/>failed"]
    W --> I["중단<br/>interrupted"]
```

| 응답 | 해석과 다음 행동 |
| --- | --- |
| `delivery` | `queued` 예약 접수 · `submitted` 입력 전달 · `uncertain`이면 다시 보내기 전에 화면 확인 |
| `execution` | `completed`이면 실제 변경 내용을 확인 · `unknown`이면 잠시 뒤 재조회 |
| `agent_state` | 다른 작업까지 포함한 세션 상태 |

Claude, 전용 단말 입력, Codex CLI 전송은 메시지 ID를 추적할 수 없어 `read`로 결과를 확인합니다.

[전송 권한 설정](permissions.md) · [도구 입력 규칙](development.md)
