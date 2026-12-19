# Security Policy

`vpn-geo` discovers proxy settings, benchmarks mirrors, and automatically updates proxy and mirror configuration for installed package managers.

## Privilege model

- The user daemon performs proxy discovery, GeoIP requests, mirror benchmarking, and user-level configuration updates.
- System configuration updates are sent as a fixed JSON request to `vpn-geo helper`, a root service listening on `/run/vpn-geo/helper.sock`. The socket is owned by root and restricted to the `wheel`, `sudo`, or `adm` group (mode `0660`; `0600` when no suitable group exists).
- The helper accepts only structured apply/restore requests and never executes shell commands supplied by clients.

## Files and credentials

- Every modified file is backed up before the first write and restored by `vpn-geo restore --yes`.
- Runtime proxy variables are stored in `/run/vpn-geo/proxy.env` with mode `0640` when a privileged group is available (`0600` otherwise), so credentials are not world-readable.
- User-level proxy files are created with mode `0600`.
- State files store the egress country and a SHA-256 prefix of the exit IP; raw public IPs are not stored.
- Logs redact proxy credentials. GeoIP services necessarily observe the requester's public IP.
- Responses from GeoIP services are limited to 1 MiB and must contain a valid two-letter country code and coordinates.

## Repository scope

The program only modifies official distribution repositories and managed package-manager proxy/registry settings. Third-party repositories, apt security repositories, and `ubuntu-ports` are left unchanged. AUR has no independent mirror list; only proxy support and pacman mirrors are managed.

Please do not open a public issue for a security-sensitive report. Use GitHub's private security advisory feature for this repository when available, or contact the maintainer through the address published in `PKGBUILD`. Include impact, reproduction steps, affected version/environment, and any suggested mitigation. Do not include real proxy credentials, tokens, or public-IP history.
