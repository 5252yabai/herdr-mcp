[Herdr MCP](../README.md) / 원격 연결

# OAuth로 외부 클라이언트 연결하기

```mermaid
flowchart LR
    C["외부 클라이언트"] -->|HTTPS| F["Tailscale Funnel"]
    F --> O["OAuth · 8042/mcp"]
    O --> H["Herdr"]
```

원격 연결은 **OAuth만** 지원합니다. 클라이언트는 PKCE S256과 `resource`를 지원해야 합니다. 아래는 [Tailscale Funnel](https://tailscale.com/kb/1223/funnel)로 맥 한 대를 연결하는 예시입니다.

## 1. 공개 범위 확인

[공유할 대화와 전송 권한](permissions.md)을 먼저 확인하세요. 인터넷에는 **8042만** 연결합니다. 로컬 전용 포트 8040과 8041은 프록시나 터널로 공개하지 마세요.

```sh
tailscale serve status
tailscale funnel status
```

443 포트에 기존 구성이 있으면 덮어쓰지 마세요. 이전 버전에서 8040을 공개했다면 [로컬 설정 전환](setup.md#기존-설정-전환)을 먼저 진행하세요.

## 2. 서버 등록

두 URL을 클라이언트가 제공한 **메타데이터 URL**과 **정확한 콜백 URL**로 바꿉니다.

```sh
host=$(tailscale status --json | plutil -extract Self.DNSName raw - | sed 's/[.]$//')
CLIENT_ID_URL='https://client.example.org/client.json'
CALLBACK_URL='https://client.example.org/callback'
herdr-mcp remote install "$host" "$CLIENT_ID_URL" "$CALLBACK_URL" &&
  tailscale funnel --bg --https=443 http://127.0.0.1:8042 &&
  echo "https://$host/mcp"
```

클라이언트 → **Streamable HTTP** → 출력된 주소 등록 → **OAuth** → 콜백과 요청 권한 확인

## 3. 연결 승인

| 허용할 권한 | 해당 맥에서 실행 |
| --- | --- |
| 읽기 · `overview`, `status`, `read` | `herdr-mcp remote pair \| pbcopy` |
| 전송과 결과 조회 추가 · `send`, `result` | `herdr-mcp remote pair --send \| pbcopy` |

직접 연 승인 페이지에 **5분 안에** 코드를 붙여넣으세요. 요청 범위를 생략하면 코드로 권한을 정합니다. 새로 승인하면 이전 연결은 끊깁니다.

| 토큰 | 만료 기준 |
| --- | --- |
| 액세스 | 발급 후 15분 |
| 갱신 | 발급 후 90일 · 갱신 성공 시 새 토큰으로 교체하고 90일을 다시 계산 |

90일간 갱신하지 않으면 재승인이 필요합니다. 기존 30일 토큰은 원래 기한 안에 갱신하면 90일 정책이 적용됩니다.

## 접근 차단

| 목적 | 실행 |
| --- | --- |
| OAuth 승인과 토큰 폐기 | `herdr-mcp remote revoke` |
| 이 서비스 전용 [Funnel 중단](https://tailscale.com/docs/reference/tailscale-cli/funnel) | `tailscale funnel --https=443 off` |
