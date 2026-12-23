# Security

## Reporting

Please don't open a public issue. Report it privately through GitHub:
<https://github.com/take-back-control/typst-mcp/security/advisories/new>

Include what the issue is, a minimal reproduction, and the version or image
tag you tested. Reports are read and answered as time allows; this is a small
project without a fixed response time.

Design, limits and threat controls are in [`docs/security.md`](docs/security.md).

## Out of scope

- Anything that requires Microsoft Entra or your secret store to be
  compromised already.
- Bugs in upstream dependencies (`typst`, `rmcp`). Report those upstream, and
  tell us too if typst-mcp makes them worse.
