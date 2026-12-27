# Security Policy

## Supported Versions

Only the latest release on the `main` branch is actively maintained with security fixes.

## Reporting a Vulnerability

Because **Backtrail** handles backup repository passwords and cloud storage credentials, please **do not** report security vulnerabilities through public GitHub issues.

Instead, report them privately via **GitHub Security Advisories**:
1. Go to the **Security** tab of this repository.
2. Click **Report a vulnerability** to open a private advisory.
3. Include steps to reproduce, affected backend/OS, and any relevant logs (with all secrets redacted).

You can expect an initial acknowledgement within a few days and coordinated disclosure once a fix is ready.

## Credential Storage Overview

- Repository passwords and secret backend options (`application_key`, `secret_access_key`, tokens, passwords) are stored in the OS Credential Manager (`keyring` — Windows Credential Manager, macOS Keychain, Linux Secret Service).
- Non-sensitive repository metadata is stored in `repositories.toml` with `__KEYRING__` placeholders for secret fields.
- The built-in WebDAV server binds strictly to `127.0.0.1` (localhost only) and operates in read-only mode (`403 Forbidden` for all mutating HTTP methods).
