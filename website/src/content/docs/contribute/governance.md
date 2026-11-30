---
title: Governance
description: SystemCircuit's license, dependency policy, security reporting, code of conduct, release process, and decision records.
---

This page collects the rules that govern the project: what license it uses, what it may depend on, how to report security problems, how releases are made, and where design decisions are recorded.

## License

SystemCircuit is licensed under the [Apache License, Version 2.0](https://github.com/Manish0Jha/SystemCircuit/blob/main/LICENSE). Attribution notices are in [`NOTICE`](https://github.com/Manish0Jha/SystemCircuit/blob/main/NOTICE). Both files ship in every release archive. By contributing, you agree that your contributions are licensed under Apache-2.0.

## Third-party reuse

[`upstream/AUDIT.md`](https://github.com/Manish0Jha/SystemCircuit/blob/main/upstream/AUDIT.md) lists the upstream projects that were considered, their verified licenses, and how each may be used:

- **adopt**: a direct dependency with a verified permissive license.
- **external-tool**: used only out of process or over a standard protocol such as OTLP, never linked or bundled.
- **reference-only**: studied for ideas; no code or runtime dependency.
- **defer-license-review**: on hold until a license review, for example AGPL-3.0 projects.
- **reject**: not approved.

The policy behind it is [ADR-0006](https://github.com/Manish0Jha/SystemCircuit/blob/main/docs/adr/ADR-0006-license-and-oss-reuse.md).

## Dependency policy

[`deny.toml`](https://github.com/Manish0Jha/SystemCircuit/blob/main/deny.toml) is enforced by `cargo deny` in CI, with all features enabled. It sets these rules:

- **Allowed licenses:** Apache-2.0, MIT, BSD-2-Clause, BSD-3-Clause, ISC, Zlib, Unicode-3.0, Unlicense, MIT-0, BSL-1.0, CC0-1.0, and CDLA-Permissive-2.0 (the last only because `webpki-roots`, pulled in by optional TLS features, uses it). Copyleft licenses fail the check.
- **Banned AI and ML crates:** `async-openai`, `ort`, `candle-core`, and `tch`. The project has a zero AI, LLM, and ML runtime dependency rule; the list catches known crates, and reviewers check for others.
- **HTTP client:** `reqwest` may only enter through `systemcircuit-server`'s opt-in features (event buses, OIDC) and through `object_store` for cloud storage.
- **Sources:** crates must come from crates.io. Unknown registries and git sources are denied.
- **Advisories:** any known vulnerability fails the check. "Unmaintained" notices fail only for direct dependencies.

CI also checks that the default `sc` build contains no network, cloud, or TLS crates. See [testing](/SystemCircuit/contribute/testing/) for the exact commands.

## Security reporting

Do not open a public issue for a vulnerability. Follow [`SECURITY.md`](https://github.com/Manish0Jha/SystemCircuit/blob/main/SECURITY.md): use GitHub private vulnerability reporting from the repository's Security tab and include the affected component, reproduction steps, and impact.

The policy states these response targets:

- Acknowledgement within 3 business days.
- Triage and severity assessment within 7 business days.
- Coordinated disclosure once a fix is ready.

Only `0.1.0-alpha.0` on `main` is supported. For the threat model and limits, see [security](/SystemCircuit/operate/security/).

## Code of conduct

The project follows the [Code of Conduct](https://github.com/Manish0Jha/SystemCircuit/blob/main/CODE_OF_CONDUCT.md), adapted from the Contributor Covenant 2.1. It applies in all project spaces. Report unacceptable behaviour to the maintainers through GitHub; reports are reviewed promptly and kept private.

## Versioning

SystemCircuit uses semantic versioning. The current version is `0.1.0-alpha.0`. Until `1.0.0`, the public JSON and HTTP v1 schemas and the plugin (SPI) traits may change between releases. Changes to shared contracts need a decision record (see below).

## Release process

Releases are built by [`.github/workflows/release.yml`](https://github.com/Manish0Jha/SystemCircuit/blob/main/.github/workflows/release.yml) when a tag matching `v*` is pushed.

1. **CLI binaries.** `sc` is built with `--release --locked` for:
   - `sc-linux-x86_64` (default offline features)
   - `sc-linux-x86_64-cloud` (`cloud-storage`, `oidc`, and `event-buses` features)
   - `sc-macos-arm64` and `sc-macos-x86_64`
   - `sc-windows-x86_64` (zip)

   Each archive contains the binary, `LICENSE`, and `NOTICE`.
2. **UI bundle and SBOM.** The web explorer is built into `systemcircuit-ui.tar.gz`, and a CycloneDX SBOM is generated as `systemcircuit-sbom.cdx.json`.
3. **Checksums.** `SHA256SUMS.txt` covers every release asset.
4. **GitHub Release.** The release is created with generated release notes. Tags containing `-alpha`, `-beta`, or `-rc` are marked as prereleases.
5. **Container image.** A `linux/amd64` image is built from the `Dockerfile` and pushed to GitHub Container Registry as `ghcr.io/manish0jha/systemcircuit`, tagged with the version (for example `0.1.0-alpha.0`) and the commit SHA, plus `major.minor` for non-prerelease versions. The image is pushed only for tags.

To verify a download:

```bash
sha256sum -c SHA256SUMS.txt --ignore-missing
```

See [installation](/SystemCircuit/start/installation/) and [Docker](/SystemCircuit/guides/docker/).

## Decision records

Architecture decisions are recorded in [`docs/adr/`](https://github.com/Manish0Jha/SystemCircuit/tree/main/docs/adr):

| Record | Topic |
| :--- | :--- |
| ADR-0001 | Monorepo layout and Rust-first core architecture |
| ADR-0002 | Execution graph semantics, edge taxonomy, and critical-path model |
| ADR-0003 | Clock synchronization quality, completeness semantics, and safe degradation |
| ADR-0004 | Cross-version and cross-language alignment strategy |
| ADR-0005 | Local-first storage and content-addressed evidence strategy |
| ADR-0006 | License, OSS reuse, copyleft isolation, and zero-AI policy |

A pull request that changes `schemas/`, `crates/contracts`, graph semantics, clock or completeness rules, alignment contracts, or the public CLI or HTTP v1 API must add or update a record.
