# Releasing Supraman

## Build a release

```powershell
scripts\release.ps1                 # -> <target dir>\dist\Supraman + <target dir>\dist\Supraman-<version>.zip
scripts\release.ps1 -OutDir D:\out\Supraman
scripts\release.ps1 -Version 0.1.0  # what the release workflow runs: Supraman-0.1.0.zip
```

`<target dir>` is `CARGO_TARGET_DIR` if set, else `<repo>\target`. The script runs
`cargo build --release --workspace`, assembles the folder below, runs `sm plugin install` into it, writes `VERSION`
and `SOURCE.txt`, zips the folder (the zip's root is the folder, `Supraman\`) and runs `sm release manifest`, which
writes `supraman-update.json` and `SHA256SUMS` beside the zip. It replaces an existing `-OutDir` only if that holds a
`VERSION` (an earlier release). Without `-Version`, `<version>` is `<crate version>-<yyyyMMdd>-<git sha>`, with
`-dirty` if the tree had changes. With `-Version <semver>` it is that semver, which must equal the crates' version
(`crates\supraman-app\Cargo.toml`), and a dirty tree is refused. A local build is never signed.

No installer: the zip is extracted anywhere (`C:\Tools\supraman` here) and `supraman.exe` started from there. The exes
are not code-signed and may get a SmartScreen prompt on first start from a downloaded zip (unblock the zip before
extracting).

## Publish a release

1. Set the crates' `version` to the release's semver (every `crates\*\Cargo.toml`), commit, pass the gate below,
   and push master.
2. Start the release on master: `gh workflow run release.yml -f version=0.1.3` (or Actions → release → Run workflow).
3. `.github/workflows/release.yml` refuses a ref other than master, a version other than the crates', and a tag
   `v<version>` that names another commit. It builds (`windows-latest`, compiled dependencies cached by
   `Swatinem/rust-cache` under master, the one ref every run can restore from; no tests: the commit passed the gate,
   and `.github/workflows/test.yml` runs `cargo test` on GitHub when started by hand) with `release.ps1 -Version
   <version>`, signs with `sm release sign` and the repository secret `UPDATE_SIGNING_KEY`, runs `sm release verify`,
   pushes the tag `v<version>` on that commit, then `gh release create v<version> --draft` with the zip,
   `SHA256SUMS`, `supraman-update.json` and `supraman-update.json.sig`. Its notes name the tag and link the source at
   it (GPL-3.0 §6). It stops before the build while `update.pub` is the placeholder. A failed run is started again
   the same way; a tag it already pushed on the same commit is kept.
4. René installs from the draft, checks it, and publishes it on GitHub. The workflow never publishes.

## Signing

`supraman-update.json` is `{ version, commit, zip, sha256, size, published, notes_url }`; the bytes of the file as
written are what is signed (ed25519), and `supraman-update.json.sig` is the base64 of the 64-byte signature
(`supraman_core::update`). The app verifies with the public keys compiled in from
`crates\supraman-core\src\update.pub` (one base64 key per line, `#` lines ignored), then checks the zip's size and
sha256 against the manifest.

- **The key pair:** René runs `scripts\new-signing-key.ps1` once. It pipes `sm release keygen --public-out
  crates\supraman-core\src\update.pub` into `gh secret set UPDATE_SIGNING_KEY`: the secret key exists only in that
  pipe and in the secret (`keygen` refuses a console stdout), and `update.pub` gets the public key, to be committed.
- `sm release sign <manifest>` reads `UPDATE_SIGNING_KEY` and refuses when it is unset or its public half is not in
  `update.pub`; it never prints the key. `sm release verify <manifest> [--public-key <file>]` checks the signature and
  the zip beside the manifest.
- **Rotation:** a new key needs a release whose app already carries both keys. Run the script (the secret becomes the
  new key), add the old key's line back to `update.pub` under the new one, and release; drop the old line in a later
  release, once installs have updated past the one that carries both.

## Layout

```
Supraman\
  supraman.exe
  supraman.pdb                 symbols and line tables: file:line of each frame of a panic's backtrace in supraman.log
  sm.exe                       the CLI sessions and users run
  smw.exe                      sm with no console window: a schedule's task runs `smw.exe schedule fire …`
  VERSION                      version, commit, build time (UTC), claude tested / minimum
  SOURCE.txt                   where this build's source is: the tag's (or commit's) tree on GitHub
  THIRD_PARTY.md               the bundled assets and every shipped crate with its licence and source
  licenses\                    supraman.LICENSE (GPL-3.0), rust-crates.txt (every crate's licence and notices), the assets' licences
  plugins\supraman\
    hooks\hooks.json           the exec-form hooks, run from ${CLAUDE_PLUGIN_ROOT}\bin\sm.exe
    roles\*.md                 role templates
    skills\**
    bin\sm.exe                 the hooks' copy (sm plugin install; the app refreshes it at start)
```

The folder is self-contained: it runs from any path, no junction to a repo. Supraman's state stays in
`%APPDATA%\Supraman` (or `SUPRAMAN_HOME`), not in this folder.

## How the exes find the plugin

`supraman_core::find_plugin_dir`, shared by `supraman.exe` (start, the `--plugin-dir` of every session it launches)
and `sm.exe` (the repo role template when the app has not written one), looks in this order:

1. `<exe dir>\plugins\supraman` — the release layout;
2. the plugin the exe is inside — `sm.exe` run as `<plugin>\bin\sm.exe` by a hook;
3. `plugins\supraman` in every folder above the exe — a dev build at `<repo>\target\<profile>\` (also with
   `CARGO_TARGET_DIR` elsewhere only if a `plugins\supraman` is above it).

A plugin is a folder with `hooks\hooks.json` and `roles\`. If none is found the app shows
`No Supraman plugin for <exe>: looked next to it at <exe dir>\plugins\supraman (a release) and for plugins\supraman in
every folder above it (a dev build): sessions cannot be started from this build.`

## claude CLI version policy

`supraman_claude::{MIN_VERSION, TESTED_VERSION}` in `crates/supraman-claude/src/cli.rs`; `check_version` applies it.

| claude CLI                   | Supraman                                                       |
|------------------------------|----------------------------------------------------------------|
| below `MIN_VERSION` (2.1.308) | refuses, naming the minimum and why: "update claude"          |
| 2.1.308 … `TESTED_VERSION` (2.1.310) | runs                                                    |
| a newer patch of the tested minor (2.1.311) | runs, says nothing                                     |
| a newer minor or major (2.2.0, 3.0.0) | runs; the toolbar ⚠ (its tooltip says why), `sm` stderr, selftest line; no Inbox notice |

Never block a newer claude (decision 2026-10-26): the CLI auto-updates, and blocking would stop every user on the
day of a release. The minimum is the oldest version every CLI fact Supraman relies on was measured on
(docs/LEARNINGS.md):

- `claude --bg` (`--name`, `--permission-mode`, `--mcp-config`, `--plugin-dir`, `--add-dir`, `--resume`) — m0/2, m2;
- the fields of `claude agents --json --all` — m0/2, m1;
- `--plugin-dir` loading the hooks and skills — m0/3;
- the peer registry's `<pid>.json` fields (`name`, `sessionId`, `messagingSocketPath`, `procStart`) for live names and
  SendMessage names — m5/4.

When a release passes the gate on a newer claude, raise `TESTED_VERSION` in the same commit. Raise `MIN_VERSION`
only when Supraman starts depending on something an older CLI lacks, and say what in its doc comment.

## Release gate

From the release folder **outside the repo** (e.g. copied to `C:\…\Supraman`): `supraman.exe --selftest` PASSes,
and `cargo test --workspace` passes in the repo.
`cargo deny check licenses` passes (`deny.toml`: only licences that allow shipping the whole as GPL-3.0-or-later)
and `pwsh -File scripts/third-party.ps1 -Check` says `THIRD_PARTY.md is current`; `release.ps1` runs that check
itself and stops on a stale file. After a dependency change, `pwsh -File scripts/third-party.ps1` regenerates it.
`third-party.ps1` needs PowerShell 7 (`pwsh`). Supraman itself does not: its tabs, `.ps1` schedule scripts and
selftests run `pwsh` when a `PATH` folder holds it and Windows PowerShell (`%SystemRoot%\System32\WindowsPowerShell\v1.0\powershell.exe`)
otherwise, each by its absolute path, so the gate passes on a machine with either. Supraman looks once, at start: a
`pwsh` installed while it runs is used after a restart.
The selftests run on a hidden desktop of their own (their first line names it, their last says no selftest window
had the focus), so typing at the machine meanwhile is fine. `--visible` (or `SUPRAMAN_SELFTEST_VISIBLE=1`) runs one
on your desktop to watch it; it can then take your focus and read your held keys.

## Release notes

- The release after 0.1.5: the old Foreman names are gone: no `fm.exe`/`fmw.exe`, no `FOREMAN_*` env for sessions (`FOREMAN_HOME` included; they get `SUPRAMAN_*`), and no copy of `%APPDATA%\Foreman`.

## How Supraman updates itself

A newer release is readied as soon as a check finds it, and the banner's **Update**
(`crate::updates::install_update`) only installs it; a build with no `VERSION` beside `supraman.exe` (a dev build) or
a release without its zip opens the release page instead.

1. **Prepare** (`supraman_workman::updates::prepare_if_on`, off the UI thread, one at a time) after a check offers a
   release newer than this build and not dismissed, in an installed build, while `[updates] check` and `[updates]
   download` (Settings → About, Download updates; on by default) are on; otherwise Update prepares it first.
   `prepare` downloads the release's zip into `<home>\updates\<version>\` as `<zip>.part`, the banner showing
   `Downloading 12 of 48 MB` and Cancel. More bytes than the signed manifest's `size` stop it. The zip is trusted only
   through the verified manifest: `Manifest::check_zip` (size and sha256); a mismatch deletes it and the banner says
   why, and nothing else changes. A zip already there that matches is not downloaded again. It is unpacked
   (`supraman_core::install::unpack`) into `<home>\updates\<version>\Supraman\`; an entry outside `Supraman\`,
   absolute, with a drive, `..` or a symlink refuses the whole zip before anything is written, and its `VERSION` must
   be the manifest's version. The new `sm.exe` is copied to `<home>\updates\<version>\sm-update.exe` (never run from
   the install folder it replaces). Last, `ready.json` is written beside them: the manifest and its `.sig` as
   published, the zip's name, `Supraman`, `sm-update.exe` and the sha256 of every unpacked file. Older versions'
   folders go once a newer one is ready. The banner then says `Update ready: Supraman <version>`.
2. **Ask.** With sessions attached in tabs it asks once: Supraman restarts; the sessions keep running in the background.
3. **Check again** (`supraman_workman::updates::ready`, also what a start reads): the signature, the zip, every
   unpacked file (no more, no fewer) and `sm-update.exe` against `ready.json`. A release that no longer verifies loses
   its `ready.json` and is prepared again (step 1); one that does is used as it is, with no request and no unpack.
4. **Hand over.** `sm-update.exe` is started detached:
   `sm-update.exe update apply --from <unpacked> --to <install> --log <home>\updates\<version>\apply.log --restart <install>\supraman.exe --wait-pid <pid>`.
   Then Supraman quits normally (attached tabs detach; their sessions keep running).
5. **Apply** (`supraman_core::install::apply`): waits up to 60 s for the pid (still running: nothing changes, nothing
   restarts), takes `<install>\.update.lock`, reads the old release's `FILES`, then for each file of the new release
   stages `<name>.new` and moves it over the target with `MoveFileExW`. A target that refuses (a running exe: sessions'
   hooks run `plugins\supraman\bin\sm.exe`, and Claude Code runs it as `sm mcp-header` on every MCP connect, even
   while Supraman is closed) is hard-linked as `<name>.old-<stamp>`, listed in `<install>\.old-files` first, and the
   new one renamed over it in one POSIX rename (`FileRenameInfoEx`; NTFS and ReFS take it), so the path never goes
   missing; `apply.log` says `replaced <name> in one rename`. A volume that refuses the link or that rename (FAT, a
   network share, Windows before 10 1709) logs `one rename refused` and takes the rename-aside path: the target is
   renamed to `<name>.old-<stamp>` and the new one moved in, the path missing for the moment between the two. If even
   that rename fails,
   every move so far is undone from the journal and its backups (`<home>\updates\<version>\backup\`), the old
   Supraman restarts, and the next start's banner says why (the last `failed:` line of `apply.log`). Files the old
   `FILES` named that the new release lacks are removed (renamed aside when locked); nothing it never named is touched,
   and there is never a recursive delete. `FILES` and then `VERSION` go last: a killed apply leaves every file whole,
   old or new, and the old version reported, and running the update again finishes it.
6. **Restart** the new `supraman.exe`.
7. **Cleanup** (`supraman_core::install::cleanup`) at every start of Supraman and of `sm`/`smw` (hooks included):
   the `.old-<stamp>` files `.old-files` lists that are no longer locked are removed; one whose file is missing (a
   kill between the rename aside and the move in) is put back. An undone one-rename puts the linked old file back over
   the new one in one rename. Supraman also removes `<home>\updates\<version>`
   folders older than the running version.

`release.ps1` writes `FILES` (every file of the release, `/`-separated); an install without one gets no removals on its
first update, and the apply writes the new release's list. Tests and the selftest (step 7+u) apply onto temp installs only, never `C:\Tools\supraman` or
`%APPDATA%\Supraman` (C109).
