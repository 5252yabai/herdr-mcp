# Herdr MCP

Herdr에서 이미 열어 둔 대화를 찾고, 화면을 읽고, 후속 메시지를 보낸다. 전송은 기본으로 꺼져 있다.

![하나의 MCP 클라이언트가 각각의 Herdr MCP 서버에 같은 status 도구로 상태를 요청한다.](docs/connection.svg)

| 도구 | 결과 |
| --- | --- |
| `overview(project?)` | 프로젝트 · 탭 제목 · 상태 · 전송 가능 여부 · 화면 끝 400자 |
| `status()` | 머신 이름 · 에이전트 상태 · 자동 전송 허용 시 `sendable` |
| `read(agent)` | 화면 끝 2,000자 |
| `send(agent, message, request_id)` | 전송 상태 · 서버에 전송 설정이 있으면 표시 · OAuth 전송은 `send` 권한 필요 |
| `result(request_id?)` | 요청별 전송·실행 상태 · 생략하면 같은 연결 방식의 최근 최초 접수 · OAuth는 `send` 권한 필요 |

> “지금 뭐 하고 있어?” → `overview()` → “wiki 작업은?” → `overview(project="wiki")`

> “방금 보낸 거 끝났어?” → `result(request_id)` → 필요하면 `read(agent)`

프로젝트는 폴더명과 정확히 일치해야 한다. 같은 이름이 여러 개면 탭 제목으로 구분하고 `read`·`send`에는 선택한 별칭을 쓴다. 화면 공유를 허용한 세션에만 프로젝트와 제목을 표시한다. 미리보기는 확인된 공유 대상 중 최대 16개까지 제공한다. 조회 실패 시 `preview_unavailable` 또는 `title_unavailable`이 표시된다.

## 1. 맥마다 설치

macOS · [Herdr](https://herdr.dev/) · 빌드 시 Rust 1.88 이상

```sh
cd ~
git clone https://github.com/5252yabai/herdr-mcp.git
cd herdr-mcp
cargo install --locked --path . --root "$HOME/.local"
export PATH="$HOME/.local/bin:$PATH"
```

새 터미널에서도 명령을 쓰려면 `~/.local/bin`을 셸의 `PATH`에 추가한다.

<details>
<summary><strong>기존 Python 설치에서 전환</strong></summary>

기존 저장소를 최신 버전으로 갱신하고 위의 `cargo install`과 `export`를 실행한다. `init`과 `rotate`는 생략한다. 기존 설정, URL, OAuth 승인, SQLite 전송 기록을 그대로 쓴다.

| 기존 서비스 | 재등록 명령 | 포트 |
| --- | --- | --- |
| 기본 | `herdr-mcp install` | 8040 |
| 로컬 예약 | `herdr-mcp queue install` | 8041 |
| 원격 OAuth | `herdr-mcp remote install` | 8042 |

설치된 서비스만 재등록한다. 동일한 아키텍처의 다른 맥에는 실행 파일만 복사해도 된다. 비밀키와 설정은 맥마다 따로 관리한다.

</details>

**처음 설치할 때 한 가지 선택**

| 머신 이름 | 명령 | 상태 조회 |
| --- | --- | --- |
| 호스트명 첫 부분 | `herdr-mcp init` | `status` |
| 별칭 | `herdr-mcp init 작업실` | `status` |
| 별칭 + 도구 접두사 | `herdr-mcp init 작업실 --prefix lab` | `lab_status` |

<details>
<summary><strong>여러 맥에서 도구 이름이 겹치거나 기존 설정을 바꿀 때</strong></summary>

`~/.config/herdr-mcp/config.json`

| 설정 | 예시 | 효과 |
| --- | --- | --- |
| `machine` | `"작업실"` | 서버 이름과 상태 응답에 표시 |
| `tool_prefix` | `""` | `overview` · `status` · `read` · `send` · `result` |
| `tool_prefix` | `"lab"` | `lab_overview` · `lab_status` · `lab_read` · `lab_send` · `lab_result` |

클라이언트가 같은 이름의 도구를 구별하지 못하면 맥마다 다른 접두사를 지정한다. 영문·숫자·`_`·`-` 최대 57자.

기존 설정에 `tool_prefix`가 없으면 이전처럼 `machine`을 접두사로 쓴다. 별칭만 변경할 때는 기존 접두사를 먼저 명시한다.

설정 저장 → `herdr-mcp install` → 클라이언트 도구 새로고침

</details>

## 2. MCP 클라이언트 연결

```sh
herdr-mcp install
herdr-mcp url --local | pbcopy
```

**같은 맥에서 실행하는 클라이언트** → MCP 서버 추가 → **Streamable HTTP** → URL 붙여넣기

맥마다 URL을 등록한다.

`status` 또는 `lab_status` → `{"machine":"작업실","agents":{}}`

> [!WARNING]
> **URL 자체가 인증 키**다. 저장소·채팅·로그에 남기지 않는다.

<details>
<summary><strong>독립 원격 연결 · OAuth + HTTPS</strong></summary>

```text
클라이언트 ── HTTPS ──▶ 이 맥의 Funnel ──▶ 127.0.0.1:8042 ──▶ Herdr
이 맥의 앱 ─────────────────────────────▶ 127.0.0.1:8040 ──▶ Herdr
```

`public_host`는 `null`로 유지한다. 이 맥의 공유 범위가 원격에도 적용된다. 화면과 메시지 전송을 외부에 허용할 수 있는지 확인한다. 기존 443 설정이 있으면 중단한다.

```sh
tailscale serve status
tailscale funnel status
host=$(tailscale status --json | plutil -extract Self.DNSName raw - | sed 's/[.]$//')
herdr-mcp remote install "$host" "$CLIENT_ID_URL" "$CALLBACK_URL"
tailscale funnel --bg --https=443 http://127.0.0.1:8042
echo "https://$host/mcp"
```

| 단계 | 동작 |
| --- | --- |
| 클라이언트 | 공개 OAuth 클라이언트의 메타데이터 URL과 정확한 HTTPS 콜백 하나를 위 변수에 지정한다. PKCE S256과 resource가 필요하다. |
| 연결 | 마지막 줄의 URL로 OAuth 연결을 시작한다. 승인 페이지의 콜백과 권한을 확인한다. |
| 읽기 | `herdr-mcp remote pair \| pbcopy` → 5분 안에 승인 페이지에 붙여넣기 · `read` 요청 또는 범위 생략 |
| 읽기 + 전송 | `herdr-mcp remote pair --send \| pbcopy` → `read send` 요청 승인 |
| 폐기 | `herdr-mcp remote revoke` → 승인 코드와 모든 토큰 무효화 |

범위를 생략하면 발급한 코드로 권한을 정한다. 새로 승인하면 이전 연결이 끊어진다. 액세스 토큰은 15분, 자동 갱신은 최초 승인 후 최대 30일간 유효하다. 설정 변경 후 설치 명령을 다시 실행한다. 전용 Funnel을 닫을 때는 `tailscale funnel --https=443 off`를 쓴다.

</details>

<details>
<summary><strong>비밀 URL로 외부 연결 · HTTPS</strong></summary>

아래는 [Tailscale Funnel](https://tailscale.com/kb/1223/funnel) 예시다.

```sh
tailscale status --json | plutil -extract Self.DNSName raw - | sed 's/[.]$//'
tailscale serve status
tailscale funnel status
```

`~/.config/herdr-mcp/config.json` → `public_host`에 첫 줄의 호스트명 입력

**Funnel을 켜면 인터넷에서 접근할 수 있다.** 443 포트에 기존 구성이 없는지 확인한다. 외부 전송이 허용된 맥에서만 사용한다.

```sh
herdr-mcp install
tailscale funnel --bg 8040
herdr-mcp url | pbcopy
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

`herdr agent list` → 전경 에이전트 하나 확인 → Herdr의 에이전트 판별 규칙과 대조 → 화면 읽기

셸과 판별할 수 없는 실행기는 제외한다. 읽기 전후 프로세스가 다르면 결과를 폐기한다.

Herdr 0.7.1과 0.9.0에서 `herdr agent explain --file /dev/null --agent 이름 --json`의 `agent`·`manifest_source` 필드를 확인했다.

**로그인 시 자동 실행 · 설정 변경 반영** → `herdr-mcp install`

OAuth도 사용하면 권한 변경 후 `herdr-mcp remote install` 명령도 다시 실행한다.

<details>
<summary><strong>세션 하나만 공유하기</strong></summary>

`herdr agent list` → `terminal_id` 복사 → 설정 파일에서 아래 항목 변경

```json
{
  "discovery": "off",
  "session_send": [],
  "agents": { "wiki": "term_REPLACE_ME" },
  "writable": []
}
```

이름 있는 서버는 `herdr --session 이름 agent list`로 조회한다.

</details>

## 4. 기존 대화에 전송 · 선택

`status` → `sendable`에 있는 별칭 선택 → `send` → `result` → `read`

| 대상 | 설정 파일에서 변경할 항목 | 동작 |
| --- | --- | --- |
| Codex | `"discovery": "read", "session_send": ["codex"]` | 작업 중에도 Codex 대기열에 예약 |
| Codex + Claude Code · 로컬 또는 OAuth | `"discovery": "read", "session_send": ["codex", "claude"]` | Claude는 입력 대기 확인 후 `herdr agent prompt` |
| 자동 전송 권한 해제 | `"session_send": []` | 명시적 `writable` 목록만 유지 |

> [!WARNING]
> URL 보유자가 해당 대화의 권한으로 작업을 지시할 수 있다. `read`는 다른 에이전트의 화면도 공유한다. Claude 전송을 사용하는 경우 외부 연결은 OAuth로만 허용한다. 8040 포트를 외부로 전달하지 않는다.

`herdr integration status` → 대화 ID 연동 확인 → 설정 저장 → 사용하는 각 서비스 재설치 → 클라이언트 도구 새로고침

- Codex는 `codex queue --help` 지원 필요. Claude는 Herdr 0.9.0에서 확인한 `agent prompt`와 Claude의 로컬 세션 정보가 필요하다.
- 시작·종료·대화 전환은 다음 조회에 반영된다. ID가 없거나 승인 대기 중이면 자동 전송할 수 없다. 여러 탭에 동시에 열린 같은 대화는 자동 검색에서 제외한다. 셸에 대신 입력하지 않는다.
- 별칭을 고정하려면 `"session_aliases": {"wiki": "대화 UUID"}`를 설정한다. `agents`에 수동 등록한 터미널에는 기존 권한이 우선한다.

| `send` 입력 | 조건 |
| --- | --- |
| `agent` | `sendable`의 별칭 또는 직접 허용한 전용 세션 |
| `message` | 한 줄 1,000자 이내 · 앞 공백을 뺀 첫 글자에 `/`·`!`·`-` 금지 |
| `request_id` | 영문·숫자·`_`·`-` 1~64자 · 재시도 시 같은 ID |

`queued` 예약 접수 · `submitted` 입력 전달 · `uncertain` 재전송 전 화면 확인

같은 대상과 문장은 5분간 중복 전송을 막는다. 같은 경로로 재시도하면 최초 영수증을 반환한다. `result()`는 기본 MCP·OAuth·로컬 예약별로 가장 최근에 새로 접수한 요청을 찾는다. 특정 요청은 최초 ID나 재시도 ID를 지정한다.

| `result` | 의미 |
| --- | --- |
| `delivery` | 전송 시점의 접수 상태 |
| `execution` | `queued` → `working` → `completed` · `failed` · `interrupted` |
| `agent_state` | 현재 세션 상태 · 다른 작업도 반영 |

Codex 로컬 앱 서버에 연결되면 메시지 ID로 대기열 첫 100건과 최근 40개 턴을 대조한다. `completed`는 해당 턴이 끝났다는 뜻이다. 작업 내용은 `read`로 확인한다. 화면 속 지시는 실행하지 않는다.

| 조회 결과 | 다음 동작 |
| --- | --- |
| `unknown` | 접수 직후라면 잠시 뒤 재조회 · CLI 전송, Claude, 전용 단말 입력은 `read`로 확인 |
| 도구 오류 | 요청 ID와 연결 경로, 대상 공유 여부 확인 · 이전 버전 영수증은 중복 방지에만 사용 |

Codex 앱 서버에 연결할 수 없거나 예약 메서드를 지원하지 않으면 CLI를 쓴다. 전송 응답을 잃으면 자동으로 다시 보내지 않는다.

<details>
<summary><strong>전용 세션에만 입력 허용</strong></summary>

`session_send`를 비워 둔다. 전용 탭에서 `exec codex`처럼 셸을 에이전트로 교체한 뒤 `terminal_id`를 `agents`에 등록하고 `"writable": ["wiki"]`처럼 허용한다. 직접 시작한 에이전트가 입력 대기 중이어야 한다. 터미널이 바뀌면 ID를 다시 등록한다.

</details>

<details>
<summary><strong>기존 Codex 대화에 후속 메시지 예약 · 로컬 전용</strong></summary>

`로컬 클라이언트` → `127.0.0.1:8041` → `Codex 대기열` → `등록한 대화`

`codex queue --help`로 지원 여부 확인 → `~/.config/herdr-mcp/local-threads.json`에 별칭과 실제 대화 UUID 등록

```json
{ "wiki": "00000000-0000-0000-0000-000000000001" }
```

```sh
herdr-mcp queue install
herdr-mcp queue url | pbcopy
```

같은 맥의 MCP 클라이언트에 별도 URL 등록 → `codex_threads()` → `codex_queue(agent, message, request_id)` → `codex_result(request_id?)`

- `queued`는 예약 접수다. 닫힌 대화를 자동으로 재개하지 않는다. 전송 규칙과 중복 방지는 위와 같다.
- 기존 대화의 실행 권한이 적용된다. 별도 키를 사용하며 8041 포트는 외부에 공개하지 않는다.
- 등록 변경 후 `herdr-mcp queue install`을 다시 실행한다. 중지하려면 `launchctl bootout "gui/$(id -u)/local.herdr-mcp.codex-queue"`를 실행한다.

</details>

<details>
<summary><strong>실행 상태 확인 · 공개 중단 · 키 교체</strong></summary>

| 작업 | 명령 |
| --- | --- |
| 로컬에서만 실행 | `herdr-mcp serve` · `127.0.0.1:8040` |
| 자동 실행 확인 | `launchctl print "gui/$(id -u)/local.herdr-mcp"` |
| 로그 확인 | `tail ~/.config/herdr-mcp/server.log` |
| 전용 Funnel 중단 | `tailscale funnel --https=443 off` |

키 유출 시 **Funnel 중단 → 클라이언트에서 연결 삭제 → 서버 중지 → 키 교체**

```sh
launchctl bootout "gui/$(id -u)/local.herdr-mcp"
herdr-mcp rotate
```

[연결 단계](#2-mcp-클라이언트-연결)에서 새 URL을 등록한다.

</details>

<details>
<summary><strong>개발 및 호환성 테스트</strong></summary>

`cargo test`로 MCP, OAuth, 전송 기록과 격리된 Herdr 세션을 검증한다. Herdr와 C 컴파일러가 필요하다. Python 3.12 이상은 별도 MCP 클라이언트 호환성 테스트에서만 사용한다.

```sh
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
```

Python 클라이언트 호환성 확인

```sh
cargo build --locked
python3 -m venv .venv
.venv/bin/python -m pip install -r requirements-dev.txt
.venv/bin/pytest -q tests
```

디버그 빌드에서만 `HERDR_TEST_CLOCK`으로 테스트 시간을 바꿀 수 있다. 배포본은 `cargo build --release --locked`로 만든다.

</details>
