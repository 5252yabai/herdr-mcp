# Herdr MCP

Herdr에서 실행 중인 에이전트의 상태와 화면을 MCP 클라이언트에서 확인한다. 메시지 전송은 별도로 허용한다.

![연결 예시. MCP 클라이언트가 개인 맥에는 home_status, 회사 맥에는 work_status를 각각 요청한다.](docs/connection.svg)

| 개인 맥 | 회사 맥 | 결과 |
| --- | --- | --- |
| `home_status` | `work_status` | 별칭·상태 |
| `home_read` | `work_read` | 화면 끝 2,000자 |
| `home_send` | `work_send` | 전송 상태 |

> “개인 맥에서 작업 중인 에이전트를 찾아서, 각각 무엇을 하고 있는지 한 줄씩 요약해 줘.”

## 1. 맥마다 설치

macOS · Python 3.12+ · [Herdr](https://herdr.dev/) · GitHub CLI

```sh
cd ~
gh repo clone 5252yabai/herdr-mcp
cd herdr-mcp
python3 -m venv .venv
.venv/bin/python -m pip install -r requirements.txt
```

| 최초 한 번 | 명령 |
| --- | --- |
| 개인 맥 | `.venv/bin/python mac.py init home` |
| 회사 맥 | `.venv/bin/python mac.py init work` |

## 2. MCP 클라이언트 연결

```sh
.venv/bin/python mac.py install
.venv/bin/python mac.py url --local | pbcopy
```

**같은 맥에서 실행하는 클라이언트** → MCP 서버 추가 → **Streamable HTTP** → URL 붙여넣기

| 요청 | 초기 응답 |
| --- | --- |
| `home_status` | `{"machine":"home","agents":{}}` |
| `work_status` | `{"machine":"work","agents":{}}` |

> [!WARNING]
> **URL 자체가 인증 키**다. 저장소·채팅·로그에 남기지 않는다.

<details>
<summary><strong>외부 클라이언트 연결 · HTTPS</strong></summary>

맥마다 별도 URL을 등록한다. 아래는 [Tailscale Funnel](https://tailscale.com/kb/1223/funnel) 예시다.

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

**Funnel을 켜면 인터넷에서 접근할 수 있다.** 443 포트에 기존 구성이 없는지 확인한다. 회사 맥은 외부 전송이 허용된 경우에만 공개한다.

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

`herdr agent list` → `terminal_id` 복사 → 아래 `agents`에 별칭과 함께 등록

```json
{
  "machine": "home",
  "session": "default",
  "public_host": "your-mac.example.com",
  "discovery": "off",
  "agents": { "wiki": "term_REPLACE_ME" },
  "writable": []
}
```

`machine`, `session`, `public_host`는 기존 값을 유지한다. 이름 있는 서버는 `herdr --session 이름 agent list`로 조회한다.

</details>

<details>
<summary><strong>메시지 전송 허용 · 기본 꺼짐</strong></summary>

프로젝트 폴더에서 전용 세션을 시작한다. 아래 `codex`는 실행할 에이전트 명령으로 바꿀 수 있다.

```sh
herdr agent start mcp-wiki --cwd "$PWD" --no-focus -- codex
```

반환된 ID를 `wiki`로 등록 → `"writable": ["wiki"]` → 설정 반영 → 클라이언트 도구 새로고침

| `home_send` 입력 | 조건 |
| --- | --- |
| `agent` | 직접 등록한 전용 세션 · `idle` |
| `message` | 한 줄 1,000자 이내 · Enter 자동 입력 |
| `request_id` | 영문·숫자·`_`·`-` 1~64자 · 재시도 시 같은 ID |

`submitted` → 입력 전달 후 `home_read`로 결과 확인<br>
`uncertain` → 재전송 전에 실제 화면 확인

같은 터미널에 같은 문장을 5분 안에 다시 보내면 최초 영수증을 반환한다. 클라이언트가 화면 속 지시를 자동 실행하지 않도록 설정한다.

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
