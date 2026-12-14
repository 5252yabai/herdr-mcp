[Herdr MCP](../README.md) / 공유와 전송 권한

# 어떤 대화를 허용할까요?

`~/.config/herdr-mcp/config.json`에서 아래 **해당 항목만** 바꿉니다. 기본 서버와 원격 OAuth 서버에 같은 공유 설정이 적용됩니다.

## 읽기 범위

| `discovery` | 등록한 탭 | 기타 에이전트 |
| --- | --- | --- |
| `"off"` 기본 | 상태와 화면 | 접근 불가 |
| `"status"` | 상태와 화면 | 상태만 |
| `"read"` | 상태와 화면 | 상태와 화면 |

**탭 하나만 공유**하려면 `herdr agent list`에서 `terminal_id`를 복사해 아래 예시의 값을 바꿉니다.

```json
{
  "discovery": "off",
  "agents": { "docs": "term_REPLACE_ME" },
  "writable": [],
  "session_send": []
}
```

Herdr와 전경 프로세스가 같은 에이전트를 가리켜야 합니다. 셸은 제외합니다.

## 전송 범위

> [!WARNING]
> 공유한 화면에 코드와 비밀값이 보일 수 있습니다. 전송을 허용하면 연결한 클라이언트가 해당 에이전트의 권한으로 작업을 지시할 수 있습니다.

**기존·신규 대화 자동 연결** · `"discovery": "read"`와 `"writable": []`를 설정합니다. 이때 다른 에이전트의 화면도 공유됩니다.

| `session_send` | 전송 대상 |
| --- | --- |
| `[]` | 없음 |
| `["codex"]` | Codex · 작업 중에도 예약 |
| `["codex", "claude"]` | Codex와 입력 대기 중인 Claude Code · 로컬 또는 OAuth |

`herdr integration status`로 대화 ID 연동을 확인하세요. Codex는 `codex queue`, Claude는 `herdr agent prompt` 지원이 필요합니다. ID가 없거나 여러 탭에 같은 대화가 열리면 자동 전송할 수 없습니다.

**전용 탭만** · 위 JSON 예시에서 `"writable": ["docs"]`로 바꿉니다. `exec codex`처럼 셸을 교체한 에이전트가 입력 대기 중이어야 합니다.

**기본·OAuth 전송 끄기** · `session_send`와 `writable`을 모두 `[]`로 비웁니다.

## 변경 반영

| 사용 중인 서비스 | 저장 후 실행 |
| --- | --- |
| 기본 | `herdr-mcp install` |
| 원격 OAuth | `herdr-mcp remote install` |

사용하는 서비스를 모두 갱신한 뒤 클라이언트 도구 새로고침 → `overview()` → 대상의 `sendable` 확인

## 로컬 전용 Codex 예약

`~/.config/herdr-mcp/local-threads.json`에 `{"docs":"실제 대화 UUID"}`를 저장합니다. 별도 키로 기존 대화에 지시할 수 있습니다. 외부에 공개하지 마세요.

```sh
herdr-mcp queue install
herdr-mcp queue url | pbcopy
```

같은 맥에서 별도 URL 등록 → `codex_threads()` → `codex_queue(agent, message, request_id)` → `codex_result(request_id)`

| 작업 | 명령 |
| --- | --- |
| 목록 갱신 | `herdr-mcp queue install` |
| 예약 서버 중지 | `launchctl bootout "gui/$(id -u)/local.herdr-mcp.codex-queue"` |
