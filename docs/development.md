[Herdr MCP](../README.md) / 개발과 테스트

# 변경한 코드 검증하기

| 변경한 부분 | 구현 | 검증 |
| --- | --- | --- |
| 도구와 화면 조회 | [MCP](../src/mcp.rs) · [미리보기](../src/herdr/overview.rs) | [도구 테스트](../tests/contracts.rs) |
| 세션 판별과 입력 | [Herdr CLI](../src/herdr/cli.rs) · [세션](../src/herdr.rs) · [전송·결과 조회](../src/herdr/delivery.rs) | [격리 세션](../tests/contracts/sessions.rs) |
| Codex 요청 추적 | [Codex](../src/herdr/delivery/codex.rs) · [전송 기록](../src/herdr/delivery/receipts.rs) | [요청별 상태](../tests/contracts/tracking.rs) |
| 원격 권한 | [OAuth](../src/oauth.rs) · [토큰](../src/oauth/grants.rs) | [승인과 갱신](../tests/contracts/auth.rs) |

## Rust

[설치 환경](setup.md)과 C 컴파일러가 필요합니다. 세션 테스트는 별도 Herdr 서버에서 실행합니다.

```sh
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
```

## Python MCP 클라이언트 호환성

Python 3.12 이상으로 [클라이언트 테스트](../tests/test_interop.py)를 실행합니다.

```sh
cargo build --locked
python3 -m venv .venv
.venv/bin/python -m pip install -r requirements-dev.txt
.venv/bin/pytest -q tests
```

## 전송 입력 규칙

| 필드 | 조건 |
| --- | --- |
| `agent` | 현재 전송이 허용된 별칭 |
| `message` | 한 줄 1~1,000자 · 앞 공백을 제외한 첫 글자에 `/`, `!`, `-` 금지 |
| `request_id` | 영문·숫자·`_`·`-` 1~64자 · 재시도 시 같은 ID |

같은 대상과 문장은 5분간 중복 전송을 막습니다. [결과 조회](usage.md)는 기본·OAuth·로컬 예약 경로별로 구분합니다.
