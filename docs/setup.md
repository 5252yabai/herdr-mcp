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
herdr-mcp url --local | pbcopy
```

MCP 클라이언트 → **서버 추가** → **Streamable HTTP** → 복사한 URL 붙여넣기

> [!WARNING]
> URL 자체가 인증 키입니다. 채팅이나 저장소에 붙여넣지 마세요.

## 3. 연결 확인

| 확인한 내용 | 다음 단계 |
| --- | --- |
| `status()`에 빈 `agents` 표시 | 연결 성공 · [공유할 대화 선택](permissions.md) |
| 에이전트 별칭이 보임 | [작업 조회](usage.md) |
| 명령을 찾지 못함 | 셸의 `PATH`에 `~/.local/bin` 추가 |
| 서버가 응답하지 않음 | `tail ~/.config/herdr-mcp/server.log` |

클라우드에서 실행되는 클라이언트는 [원격 연결](remote.md)을 사용합니다.
