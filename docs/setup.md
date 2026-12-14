[Herdr MCP](../README.md) / 설치와 연결

# 같은 맥에서 시작하기

**맥마다 한 번씩** 설치합니다. macOS · [Herdr](https://herdr.dev/) · Rust 1.88 이상이 필요합니다.

```sh
git clone https://github.com/5252yabai/herdr-mcp.git
cd herdr-mcp
cargo install --locked --path . --root "$HOME/.local"
export PATH="$HOME/.local/bin:$PATH"
```

## 1. 서버 이름 선택

| 원하는 이름 | 하나만 실행 |
| --- | --- |
| 맥 호스트명 | `herdr-mcp init` |
| 작업실 | `herdr-mcp init 작업실` |
| 작업실 · 도구 이름에 `lab_` 추가 | `herdr-mcp init 작업실 --prefix lab` |

여러 맥의 도구 이름이 겹치면 접두사를 씁니다. 예를 들어 `status()`가 `lab_status()`로 바뀝니다.

## 2. 로그인 시 자동 실행

```sh
herdr-mcp install
herdr-mcp url | pbcopy
```

MCP 클라이언트 → **서버 추가** → **Streamable HTTP** → 복사한 URL 붙여넣기

> [!WARNING]
> 이 URL은 같은 맥에서만 씁니다. 주소에 인증 키가 있으니 채팅이나 저장소에 붙여넣지 마세요.

## 3. 연결 확인

| 확인한 내용 | 다음 단계 |
| --- | --- |
| `status()`에 빈 `agents` 표시 | 연결 성공 · [공유할 대화 선택](permissions.md) |
| 에이전트 별칭이 보임 | [작업 조회](usage.md) |
| 명령을 찾지 못함 | 셸의 `PATH`에 `~/.local/bin` 추가 |
| 서버가 응답하지 않음 | `tail ~/.config/herdr-mcp/server.log` |

클라우드에서 실행되는 클라이언트는 [원격 연결](remote.md)을 사용합니다.

## 기존 설정 전환

처음 설치하거나 이미 OAuth를 사용한다면 이 단계는 건너뜁니다.

| 기존 설정 | 할 일 |
| --- | --- |
| `public_host`가 없거나 `null` | 기존 로컬 URL 유지 |
| `public_host`에 호스트명 지정 | 8040으로 연결되는 외부 전달 중단 → `~/.config/herdr-mcp/config.json`에서 `public_host` 삭제 → 아래 명령으로 키 교체 |

```sh
herdr-mcp rotate &&
  herdr-mcp install &&
  herdr-mcp url | pbcopy
```

같은 맥의 클라이언트에는 새 URL을 등록합니다. 외부 클라이언트는 [OAuth로 연결](remote.md)하세요.

전환 전에 기본 서버로 보낸 요청은 같은 맥에서 `result(request_id)`로 확인하세요. OAuth 연결에서는 이전 요청을 조회하거나 같은 ID로 재시도할 수 없습니다.
