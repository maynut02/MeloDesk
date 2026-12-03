# 보안 정책 (Security Policy)

## 지원 버전

| 버전 | 보안 업데이트 지원 |
| --- | --- |
| `0.2.x` | 지원 |
| `< 0.2.0` | 미지원 (최신 버전으로 업데이트 권장) |

## 취약점 제보 방법

보안 취약점(인증 쿠키 노출, 로컬 파일/경로 탈출, AirPlay/네트워크 파서 취약점, WebView2 권한 우회 등)을 발견하신 경우 **공개 이슈로 등록하지 마시고**, GitHub의 비공개 보안 권고 기능을 통해 제보해 주세요.

- 비공개 제보: [GitHub Security Advisories](https://github.com/maynut02/MeloDesk/security/advisories/new)

제보 시 아래 정보를 포함해 주시면 신속히 확인하는 데 도움이 됩니다.
- 영향받는 버전 및 Windows 버전
- 재현 단계 또는 개념 증명(PoC)
- 예상 영향 범위

## 로그·증거 첨부 시 주의사항

- `%APPDATA%\MeloDesk\account_cookies.dat` 및 브라우저/Google 계정 쿠키는 **절대 공유하지 마세요**.
- `%LOCALAPPDATA%\MeloDesk\airplay.log`에는 로컬 네트워크(LAN) IP 주소, 포트, 기기 이름이 포함될 수 있으므로 첨부 전 민감한 정보를 마스킹해 주세요.
