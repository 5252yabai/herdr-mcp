# Herdr MCP

Herdr에서 실행 중인 에이전트의 상태와 화면을 MCP 클라이언트에서 확인한다. 메시지 전송은 별도로 허용한다.

![하나의 MCP 클라이언트가 각각의 Herdr MCP 서버에 같은 status 도구로 상태를 요청한다.](docs/connection.svg)

| 도구 | 결과 |
| --- | --- |
| `status()` | 머신 이름 · 에이전트 별칭과 상태 |
| `read(agent)` | 화면 끝 2,000자 |
| `send(agent, message, request_id)` | 전송 상태 · 쓰기 허용 시에만 표시 |

> “연결된 맥마다 에이전트가 무슨 작업을 하는지 한 줄씩 요약해 줘.”

## 1. 맥마다 설치

macOS · Python 3.12+ · [Herdr](https://herdr.dev/) · GitHub CLI

```sh
cd ~
gh repo clone 5252yabai/herdr-mcp
cd herdr-mcp
python3 -m venv .venv
.venv/bin/python -m pip install -r requirements.txt
```

**처음 설치할 때 한 가지 선택**

| 머신 이름 | 명령 | 상태 조회 |
| --- | --- | --- |
| 호스트명 첫 부분 | `.venv/bin/python mac.py init` | `status` |
| 별칭 | `.venv/bin/python mac.py init 작업실` | `status` |
| 별칭 + 도구 접두사 | `.venv/bin/python mac.py init 작업실 --prefix lab` | `lab_status` |

<details>
<summary><strong>여러 맥에서 도구 이름이 겹치거나 기존 설정을 바꿀 때</strong></summary>

`~/.config/herdr-mcp/config.json`

| 설정 | 예시 | 효과 |
| --- | --- | --- |
| `machine` | `"작업실"` | 서버 이름과 상태 응답에 표시 |
| `tool_prefix` | `""` | `status` · `read` · `send` |
| `tool_prefix` | `"lab"` | `lab_status` · `lab_read` · `lab_send` |

클라이언트가 같은 이름의 도구를 구별하지 못하면 맥마다 다른 접두사를 지정한다. 영문·숫자·`_`·`-` 최대 57자.

기존 설정에 `tool_prefix`가 없으면 이전처럼 `machine`을 접두사로 쓴다. 별칭만 변경할 때는 기존 접두사를 먼저 명시한다.

설정 저장 → `.venv/bin/python mac.py install` → 클라이언트 도구 새로고침

</details>

## 2. MCP 클라이언트 연결

```sh
.venv/bin/python mac.py install
.venv/bin/python mac.py url --local | pbcopy
```

**같은 맥에서 실행하는 클라이언트** → MCP 서버 추가 → **Streamable HTTP** → URL 붙여넣기

맥마다 URL을 등록한다.

`status` 또는 `lab_status` → `{"machine":"작업실","agents":{}}`

> [!WARNING]
> **URL 자체가 인증 키**다. 저장소·채팅·로그에 남기지 않는다.

<details>
<summary><strong>외부 클라이언트 연결 · HTTPS</strong></summary>

아래는 [Tailscale Funnel](https://tailscale.com/kb/1223/funnel) 예시다.

```sh
tailscale status --json | python3 -c '
import json, sys
host = json.load(sys.stdin)["Self"]["DNSName"]
print(host.rstrip("."))
'
tailscale serve status
tailscale funnel status
```

`~/.config/herdr-mcp/config.json` → `public_host`에 첫 줄의 호스트명 입력

**Funnel을 켜면 인터넷에서 접근할 수 있다.** 443 포트에 기존 구성이 없는지 확인한다. 외부 전송이 허용된 맥에서만 사용한다.

```sh
.venv/bin/python mac.py install
tailscale funnel --bg 8040
.venv/bin/python mac.py url | pbcopy
```

클라이언트의 원격 MCP 설정에 복사한 HTTPS URL을 붙여넣는다.

</details>

## 3. 공유 범위 선택

`~/.config/herdr-mcp/config.json` → `discovery`

| 설정 | 상태 조회 | 화면 읽기 |
| --- | --- | --- |
| `off` · 기본 | 직접 등록한 세션 | 직접 등록한 세션 |
| `status` | 전체 | 직접 등록한 세션 |
| `read` | 전체 | 전체 |

> [!IMPORTANT]
> 기존 `read` 설정은 업데이트 후 다른 종류의 에이전트 화면까지 공유한다. 지정한 세션만 공유하려면 업데이트 전에 `off`로 바꾸고 설정을 반영한다. 화면에 표시되는 비밀값도 URL 보유자가 읽을 수 있다.

**전체**는 아래 검사를 통과한 기존·신규 세션이다.

`herdr agent list` → 전경 프로세스 1개 확인 → Herdr의 에이전트 판별 규칙과 대조 → 화면 읽기

셸과 판별할 수 없는 실행기는 제외한다. 읽기 전후 프로세스가 다르면 결과를 폐기한다.

Herdr 0.7.1과 0.9.0에서 `herdr agent explain --file /dev/null --agent 이름 --json`의 `agent`·`manifest_source` 필드를 확인했다.

**로그인 시 자동 실행 · 설정 변경 반영** → `.venv/bin/python mac.py install`

<details>
<summary><strong>세션 하나만 공유하기</strong></summary>

`herdr agent list` → `terminal_id` 복사 → 설정 파일에서 아래 세 항목만 변경

```json
{
  "discovery": "off",
  "agents": { "wiki": "term_REPLACE_ME" },
  "writable": []
}
```

이름 있는 서버는 `herdr --session 이름 agent list`로 조회한다.

</details>

<details>
<summary><strong>메시지 전송 허용 · 기본 꺼짐</strong></summary>

**URL 보유자 모두가 전송할 수 있다.** 전용 에이전트의 파일·네트워크 권한을 작업에 맞게 제한한다.

Herdr 0.7.1에서는 프로젝트 폴더에서 전용 세션을 시작한다. `codex`는 사용할 실행 파일로 바꿀 수 있다.

```sh
herdr agent start mcp-wiki --cwd "$PWD" --no-focus -- codex
```

Herdr 0.9.0에서는 빈 전용 탭에서 `exec codex`로 셸을 교체한다. 두 버전 모두 에이전트가 탭의 시작 프로세스여야 한다. 세션을 새로 만들면 ID를 다시 등록한다.

`herdr agent list`의 `terminal_id`를 `wiki`로 등록 → `"writable": ["wiki"]` → 설정 반영 → 클라이언트 도구 새로고침

| `send` 입력 | 조건 |
| --- | --- |
| `agent` | 직접 등록한 전용 세션 · `idle` 또는 `done` 후 입력 대기 확인 |
| `message` | 한 줄 1,000자 이내 · Enter 자동 입력 |
| `request_id` | 영문·숫자·`_`·`-` 1~64자 · 재시도 시 같은 ID |

`submitted` → 입력 전달 후 `read`로 결과 확인<br>
`uncertain` → 재전송 전에 실제 화면 확인

같은 터미널에 같은 문장을 5분 안에 다시 보내면 최초 영수증을 반환한다. 클라이언트가 화면 속 지시를 자동 실행하지 않도록 설정한다.

</details>

<details>
<summary><strong>기존 Codex 대화에 후속 메시지 예약 · 로컬 전용</strong></summary>

`로컬 클라이언트` → `127.0.0.1:8041` → `codex queue` → `등록한 대화`

`codex queue --help`로 지원 여부 확인 → `~/.config/herdr-mcp/local-threads.json`에 별칭과 실제 대화 UUID 등록

```json
{ "wiki": "00000000-0000-0000-0000-000000000001" }
```

```sh
.venv/bin/python local_queue.py install
.venv/bin/python local_queue.py url | pbcopy
```

같은 맥의 MCP 클라이언트에 별도 URL 등록 → `codex_threads()` → `codex_queue(agent, message, request_id)`

- `queued`는 예약 접수다. 닫힌 대화를 자동으로 재개하지 않는다. 전송 규칙과 중복 방지는 위와 같다.
- 기존 대화의 실행 권한이 적용된다. 별도 키를 사용하며 8041 포트는 외부에 공개하지 않는다.
- 등록 변경 후 `local_queue.py install`을 다시 실행한다. 중지하려면 `launchctl bootout "gui/$(id -u)/local.herdr-mcp.codex-queue"`를 실행한다.

</details>

<details>
<summary><strong>실행 상태 확인 · 공개 중단 · 키 교체</strong></summary>

| 작업 | 명령 |
| --- | --- |
| 로컬에서만 실행 | `.venv/bin/python mac.py serve` · `127.0.0.1:8040` |
| 자동 실행 확인 | `launchctl print "gui/$(id -u)/local.herdr-mcp"` |
| 로그 확인 | `tail ~/.config/herdr-mcp/server.log` |
| 전용 Funnel 중단 | `tailscale funnel --https=443 off` |

키 유출 시 **Funnel 중단 → 클라이언트에서 연결 삭제 → 서버 중지 → 키 교체**

```sh
launchctl bootout "gui/$(id -u)/local.herdr-mcp"
.venv/bin/python mac.py rotate
```

[연결 단계](#2-mcp-클라이언트-연결)에서 새 URL을 등록한다.

</details>
