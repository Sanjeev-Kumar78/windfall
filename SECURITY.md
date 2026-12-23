# Security Policy

## Supported versions

| Version | Supported |
|---|---|
| `main` / latest release | Yes |
| Older releases | No |

## Safety design

Windfall follows these security rules:

- **Emergency stop:** Press `Esc` twice within 1000 ms, press `Esc` three times within 1800 ms, or press `Pause` to stop immediately.
- **Safety gate:** Every command is classified as `allow`, `confirm`, or `deny` before execution.
- **Private surfaces:** Windfall never reads password values, never clicks capture-excluded overlays, and never targets its own window.
- **Secrets:** API keys are stored in Windows Credential Manager. Audit logs redact typed text, URL credentials, and token query parameters.
- **Loopback MCP HTTP mode:** Requires a bearer token (`WINDFALL_MCP_TOKEN`, 16+ characters), binds to loopback only, and checks `Host` and `Origin` headers.

## Report a vulnerability

Do not open a public issue for a security vulnerability.

Open a private security advisory on GitHub at:
`https://github.com/Sanjeev-Kumar78/windfall/security/advisories/new`

Include these details:

- A short description of the issue.
- Steps to reproduce the issue.
- Affected Windfall version or commit.
- Potential impact.
