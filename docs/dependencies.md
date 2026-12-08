# Dependencies: the warnings the audit lets stand

`cargo audit` runs on `Cargo.lock` before a release is built (`.github/workflows/release.yml`, the job `audit`). It ends with an error for a vulnerability, for a yanked version, and for every warning that `.cargo/audit.toml` does not name. So a release is built only when nothing is found beyond the warnings in this table.

Each row is one advisory that `.cargo/audit.toml` names, with the reason it may stand. An advisory that reports a vulnerability never goes on the list.

| Advisory | Package | Why it may stand |
| --- | --- | --- |
| [RUSTSEC-2026-0543](https://rustsec.org/advisories/RUSTSEC-2026-0543) | `chrono` 0.4.45 | The advisory is of the kind "unmaintained" and names no vulnerability. `chrono` is compiled into the client through `rmcp` 3.11.0, on every release target, and is not in the hub. No version of `chrono` clears the advisory, so it goes only with a release of `rmcp` that no longer names `chrono`. It is looked at again when `rmcp` is upgraded. Upgrading `rmcp` is its own change, because section 10 must be checked against the new release. |
| [RUSTSEC-2026-0173](https://rustsec.org/advisories/RUSTSEC-2026-0173) | `proc-macro-error2` 2.0.1 | The advisory is of the kind "unmaintained" and names no vulnerability. The package is in the lockfile and in no release build: it comes with libsignal, through `hax-lib-macros`, which asks for it only under `cfg(hax)`, and no build of ours sets that. It is looked at again when libsignal is upgraded, which is its own pull request. |
| [RUSTSEC-2026-0370](https://rustsec.org/advisories/RUSTSEC-2026-0370) | `zvariant` 5.15.1 | The advisory is of the kind "unmaintained" and names no vulnerability. The package is in the lockfile and in no release build: it belongs to the Linux backend of `keyring`, and the client asks for `keyring` on macOS and Windows only. It is looked at again when `keyring` is upgraded. |
| [RUSTSEC-2026-0371](https://rustsec.org/advisories/RUSTSEC-2026-0371) | `zbus_names` 4.3.5 | As for `zvariant`: "unmaintained", no vulnerability named, part of the Linux backend of `keyring`, and in no release build. It is looked at again when `keyring` is upgraded. |
| [RUSTSEC-2026-0372](https://rustsec.org/advisories/RUSTSEC-2026-0372) | `zvariant_derive` 5.15.1 | As for `zvariant`: "unmaintained", no vulnerability named, part of the Linux backend of `keyring`, and in no release build. It is looked at again when `keyring` is upgraded. |
