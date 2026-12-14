[Herdr MCP](../README.md) / 원격 연결

# 외부 클라이언트 연결하기

```mermaid
flowchart LR
    C["외부 클라이언트"] -->|HTTPS| F["이 맥의 Funnel"]
    F -->|OAuth| O["8042 · /mcp"]
    F -.->|비밀 URL| S["8040 · 기본 서버"]
    O --> H["Herdr"]
    S --> H
```

**맥마다 한 경로만 선택합니다.** OAuth는 읽기와 전송을 따로 승인할 수 있습니다. 비밀 URL은 주소를 아는 사람이 서버에서 허용한 권한을 모두 사용합니다.

## 공개 전 확인

[Tailscale Funnel](https://tailscale.com/kb/1223/funnel)을 켜면 인터넷에서 접근할 수 있습니다. [공유 범위](permissions.md)를 먼저 확인하고, 443 포트를 이미 사용 중이면 여기서 멈추세요.

```sh
tailscale serve status
tailscale funnel status
host=$(tailscale status --json | plutil -extract Self.DNSName raw - | sed 's/[.]$//')
echo "$host"
```

### A. OAuth

`config.json`의 `public_host`는 `null`로 둡니다. 클라이언트가 PKCE S256과 `resource`를 지원해야 합니다.

아래 예시의 **메타데이터 URL**과 **콜백 URL**을 클라이언트가 제공한 값으로 바꾸세요.

```sh
CLIENT_ID_URL='https://client.example.org/client.json'
CALLBACK_URL='https://client.example.org/callback'
herdr-mcp remote install "$host" "$CLIENT_ID_URL" "$CALLBACK_URL" &&
  tailscale funnel --bg --https=443 http://127.0.0.1:8042
echo "https://$host/mcp"
```

마지막 주소로 OAuth 연결 시작 → 콜백과 요청 권한 확인 → 아래 코드 하나를 발급해 **5분 안에** 승인 페이지에 붙여넣기

| 승인할 권한 | 이 맥에서 실행 |
| --- | --- |
| 읽기 | `herdr-mcp remote pair \| pbcopy` |
| 읽기와 전송 | `herdr-mcp remote pair --send \| pbcopy` |

요청 범위를 생략하면 코드로 권한을 정합니다. 새로 승인하면 이전 연결은 끊깁니다.

| 토큰 | 만료 기준 |
| --- | --- |
| 액세스 | 발급 후 15분 |
| 갱신 | 발급 후 90일 · 갱신에 성공할 때마다 새 토큰으로 교체하고 90일을 다시 계산 |

90일 동안 갱신하지 않으면 다시 승인해야 합니다. 일반 도구 호출이나 서버 재시작으로는 기한이 늘어나지 않습니다.

기존 30일 토큰은 원래 기한 안에 처음 갱신할 때 90일 정책이 적용됩니다.

### B. 비밀 URL

Claude 전송을 허용했다면 **A만** 사용하세요. `~/.config/herdr-mcp/config.json`의 `public_host`에 위에서 출력한 호스트명을 넣습니다.

```sh
herdr-mcp install &&
  tailscale funnel --bg --https=443 http://127.0.0.1:8040 &&
  herdr-mcp url | pbcopy
```

클라이언트 → Streamable HTTP → 복사한 비밀 URL 붙여넣기

## 접근 차단

| 목적 | 실행 순서 |
| --- | --- |
| 이 서비스 전용 [Funnel 중단](https://tailscale.com/docs/reference/tailscale-cli/funnel) | `tailscale funnel --https=443 off` |
| OAuth 승인과 토큰 폐기 | `herdr-mcp remote revoke` |
| 기본 URL 유출 | Funnel 중단 → `herdr-mcp rotate` → `herdr-mcp install` → 새 URL 등록 |
