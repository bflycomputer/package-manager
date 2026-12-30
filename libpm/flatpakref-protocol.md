# `pm flatpakref` protocol

Installs a downloaded `.flatpakref` for the current user. Refuses to run as root and never asks for privileges.

```
pm flatpakref inspect <file>
pm flatpakref install <file> --sha256 <hex> [--confirm-timeout <seconds>]
pm flatpakref launch <app-id> [--branch <branch>]
```

Standard output carries one JSON object per line, each with an `event` field. Ignore unknown events and fields.
Standard output carries nothing else: what libflatpak or GLib print goes to standard error, so drain it.
Standard error is for humans. The last line is `inspected`, `done` or `error`; the exit status is 0 for the first
two and 1 for `error`.

## inspect

Reads the file and installed apps without installing an app or adding a remote. Reading a system installation may initialize its Flatpak repository.

```json
{"event":"inspected","sha256":"…","app_id":"org.example.App","branch":"stable","arch":"x86_64",
 "url":"https://example.org/repo/","key_fingerprint":"…","publisher_verified":false,
 "installed":false,"in_catalog":false}
```

`publisher_verified` is always false: the signature only shows that content matches the key in the same file.
`in_catalog` means the app ID belongs to a Pond catalog app, so warn the user.

## install

Pass the `sha256` from `inspect`. Commands go to standard input, one JSON object per line, and every command
except `cancel` must repeat that `sha256`.

| Event | Fields | Answer |
|---|---|---|
| `leftovers` | `refs`, `remotes`, `message` | |
| `resolving` | | |
| `flathub_consent_required` | `sha256`, `name`, `url`, `timeout_seconds` | `allow_flathub` or `deny_flathub` |
| `plan` | `sha256`, `operations`, `permissions`, `cancel_keeps_completed_operations`, `timeout_seconds` | `confirm` |
| `progress` | `fraction` (0 to 1), `ref` | |
| `done` | `result` (`installed` or `already_installed`), `app_id`, `branch` | |

```json
{"command":"allow_flathub","sha256":"…"}
{"command":"confirm","sha256":"…"}
{"command":"cancel"}
```

- `flathub_consent_required` appears only when the runtime needs Flathub. It is its own question: the user
  must see the name and URL. Neither opening the file nor confirming the plan implies it.
- The Flathub key comes from the system `flathub` remote. If the system has none yet, it comes from
  `remotes.d/flathub.flatpakrepo`, and only with the pinned URL and fingerprint. A remote that was removed on
  purpose is not brought back, and nothing is written to the system.
- Each item in `operations` has `ref`, `kind` (`install` or `update`), `remote`, `download_size` and
  `installed_size` (bytes). Show every item, including runtime updates, before the user confirms, and say that
  Cancel cannot undo completed operations: what is already
  installed stays, as listed under Leftovers.
- `partial` is true when only parts of the ref are fetched, as for language packs. `download_size` and
  `installed_size` then count the whole ref, so show them as upper limits.
- Each item in `operations` also has `extra_data`, often empty: the files Flatpak downloads from elsewhere
  while installing that item. Each has `name`, `url`, `size`, `installed_size` (bytes, 0 if not stated) and
  `sha256`. Show them before the user confirms; `download_size` does not include them. They come from the
  signed commit that will be installed. None is requested before `confirm`. Flatpak follows redirects, so the
  server at `url` chooses where the bytes finally come from; `size` and `sha256` still have to match.
- `permissions` maps metadata groups such as `Context` and `Session Bus Policy` to their keys and raw values.
- Send an answer only after reading the question. Anything sent earlier is discarded, except `cancel`.
- One run reads at most 64 KiB of input. More than that before `confirm` ends with `usage`; after it, the
  rest is not read.
- The remote added for the reviewed file keeps its URL: a redirect the repository publishes is not followed.
- A repository that publishes an additional signing key is refused (`untrusted_dependency`), because its remote
  no longer has exactly the reviewed key.
- `cancel` works at any time. Anything already installed or updated remains.
  On Linux, the installer also wakes stalled network transfers during cancellation. This is best effort
  when /proc is unavailable. Cleanup still runs before the final result.
- Closing standard input cancels until `confirm` is sent. After that the install finishes, even if nothing
  reads the output.
- An unanswered question ends with `timeout` after 600 seconds, or `--confirm-timeout`.

## Leftovers

`pm` never uninstalls a ref, not after a failure, a cancel or a run that died. Another Flatpak process can
remove a runtime and install an identical one at any moment, and Flatpak offers no lock that covers both
checking who installed a ref and removing it. So a run that does not finish can leave runtimes and extensions
installed. `leftovers` lists the ones that the run planned to install and that are installed now:

```json
{"event":"leftovers","refs":["runtime/org.example.Platform/x86_64/1"],"remotes":["flathub"],"changed":[],
 "message":"an install did not finish. … flatpak uninstall --user --no-related runtime/org.example.Platform/x86_64/1"}
```

- `refs` have the origin and commit that the run planned. `changed` have been updated or replaced since, and
  `message` names each with the origin it has now, outside the command. Nothing listed is known to be unused,
  or to have been installed by `pm`.
- A failed or cancelled run sends `leftovers` just before `error`. After a run that died, the next `install`
  sends it before `resolving`. The record is kept until the event has been written, so a run whose output
  cannot be written leaves it for the next one (that run ends with `cleanup_failed`). Once written it is not
  sent again, so show it then.
- A run counts as finished, and reports nothing, only if the app is installed from the remote it used.
- `remotes` are the origins of `refs`. Refs that the run updated stay updated and are not listed.

### Remotes

- A remote that the run added is removed only if it still has the run's marker, URL and key, nothing installed
  has it as origin, and nothing downloaded from it waits to be installed (removing a remote deletes that).
- A `pond-` remote that stays is hidden from software centers, and Flatpak removes it with its last ref.
  Flathub, if the run added it and it stays, becomes an ordinary remote.
- Other remotes are never changed or removed.

libflatpak and OSTree cannot make a check and the following write of a remote one step. `pm` reads the remote
again immediately before each write or removal, but another process that changes it between that read and the
write is not excluded:

- hiding or unhiding can overwrite its change, or write back part of a remote it has just deleted;
- releasing the marker, or pinning the comment and URL, can apply to the remote it has just put there;
- removing can delete the remote it has just put there, or something it has just downloaded from the remote;
- adding can overwrite a remote of the same name that appeared in that instant.

### Disk

Repeating a failed or cancelled install of the same commit does not add data: what arrived is reused. With a
new commit each time, `pm` moves what OSTree staged into the repository and prunes what no ref needs. That is
best effort: pruning is skipped while another process uses the repository. Since OSTree does not record which
process staged a download, this can also discard the partial download of another interrupted command in the
same user installation, which then downloads it again. Installed and downloaded refs are never deleted. Small
bookkeeping files (`repo/state/*.commitpartial`, empty) can remain.

## Metadata

An unknown group, key or condition refuses the install (`untrusted_dependency`). Keys are free-form, because
the app chooses the names, only in `Environment` (variable names), `Session Bus Policy` and `System Bus Policy`
(bus names), and `Policy <subsystem>` (policy names). Every other group has a fixed set of keys.
`[Extra Data]` takes complete `name`, `checksum`, `size`, `uri` sets, unnumbered, numbered, or suffixed `_1`,
plus `installed-size` and `NoRuntime`. Its sources must equal the signed list in the commit, or the install
ends with `dependency_check_failed`, as it does when a commit cannot be fetched or verified.

Known limitation: `installed-size1` and a source without a `name` are refused, although Flatpak's build tools accept
both. No current x86_64 Flathub app is affected.

## launch

Starts an installed app and prints `{"event":"done","result":"launched","app_id":"…"}`.

## Errors

```json
{"event":"error","code":"untrusted_dependency","message":"…","refusals":["…"]}
```

`code` is stable; `message` is not. `refusals` is non-empty for `untrusted_dependency` and
`dependency_check_failed`.

| Code | Meaning |
|---|---|
| `usage` | Wrong arguments, or a command that is not valid JSON or not expected here |
| `root_refused` | Run as root |
| `file_unreadable` | Missing, not a regular file, or unreadable |
| `file_too_large` | Larger than 64 KiB |
| `malformed` | Not a valid `.flatpakref` |
| `duplicate_key` | A key appears twice |
| `unsigned` | No `GPGKey` |
| `bad_key` | `GPGKey` is not exactly one public key |
| `unsupported_version` | `Version` is present and is not `1` |
| `runtime_unsupported` | The file describes a runtime |
| `insecure_url` | Not HTTPS, or the URL has user information or unusual characters |
| `file_changed` | The file or a command does not match the reviewed SHA-256 |
| `busy` | Another install is running |
| `timeout` | A question was not answered in time |
| `cancelled` | Cancelled |
| `source_unreachable` | A source cannot be reached |
| `signature` | A signature did not verify |
| `resolve_failed` | The source does not provide the app |
| `untrusted_dependency` | A dependency does not come from a trusted source |
| `dependency_check_failed` | The dependencies could not be checked, for example an unreadable installation |
| `flathub_consent_denied` | The runtime needs Flathub, which was not allowed |
| `flathub_unavailable` | The runtime needs Flathub, and the system definition is missing or not the pinned one |
| `remote_conflict` | A remote with the name to be used points elsewhere; it is not modified |
| `install_failed` | Flatpak failed while installing |
| `cleanup_failed` | An earlier unfinished install could not be cleaned up, or its record was unreadable and has been set aside |
| `launch_failed` | `flatpak run` failed at once |
| `not_installed` | `launch` of an app that is not installed |
| `internal` | Anything else |
