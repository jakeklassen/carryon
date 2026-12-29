# Carryon: design

Carryon is a desktop app that saves Claude Code and Codex sessions to a place you choose
and lets you continue them on any of your machines. Think Steam Cloud saves,
for sessions.

**First goal:** take a session from a WSL distro, continue it on a Mac, then
bring it back.

## Words used here

- **Host**: somewhere Claude or Codex runs. One of: this machine, a WSL distro, or a
  machine reached over SSH.
- **Vault**: the save location. A folder on a machine at first, S3 later.
- **Push / pull**: copy a session from a host to the vault / from the vault to
  a host.
- **Root**: a named folder that means the same thing on every host, such as
  `code`.

## How it fits together

```
 Windows                            Vault                     Mac
 Carryon app                  (folder on a machine)           Carryon app
  ├─ this machine                                              └─ this machine
  ├─ WSL: a distro      ── push ──►  sessions  ── pull ──►
  └─ WSL: another       ◄── pull ──  + history ◄── push ──
```

Every copy goes through the vault; hosts never sync directly with each other.
That gives one place to compare against, it doubles as the backup, and the
machines never need to be on at the same time.

Each app manages the hosts it can reach. The Windows app handles its own WSL
distros, so nothing needs installing in WSL by hand.

## What we tested

With Claude Code 2.1.358 and a throwaway session:

| Question | Result |
|---|---|
| Can a WSL session resume on Windows, under a different path, unmodified? | Yes. It remembered the earlier conversation. |
| Can it go back to WSL and carry on? | Yes. It remembered both sides. |
| Does resuming only add to the end of the file? | Yes, both times. |
| Does a copy resume under a new session ID, contents unmodified? | Yes, so "keep both" needs no editing. |
| Does it compress? | A 60 MB transcript became 12 MB with `zstd -3`, in 0.1 s. |

Not tested yet: the interactive `/resume` list, sessions that have been
compacted, very large sessions, and different Claude versions on each side.

**The main outside risk:** Claude's docs call the transcript format
[internal and subject to change](https://code.claude.com/docs/en/sessions.md),
and say nothing about moving sessions between machines. So Carryon treats
transcripts as plain bytes wherever it can, reads only a few fields (path,
title, dates), and warns when the destination has an older Claude version.

## Knowing which copy is newer

Transcripts grow by adding to the end, so Carryon compares content, not
timestamps. Clocks that disagree can't cause a wrong answer.

| State | Meaning | Action offered |
|---|---|---|
| Up to date | Identical | None |
| Changes to push | This host's copy is the vault's plus more | Push |
| Update available | The vault's copy is this host's plus more | Pull |
| Only here / only in vault | The other side doesn't have it | Push / pull |
| Diverged | Both continued from the same point | You choose |

If Claude ever rewrites a transcript instead of adding to it, the session shows
as diverged. The failure is a question, not an overwrite.

Claude adds a few lines to a transcript just for opening a session: costs,
settings, the title again. Only the conversation decides the state, so those
alone are not something to push or a conflict. Lines Carryon doesn't recognize
count as conversation. When a pull replaces such lines, they are saved in the
vault first. A renamed session therefore travels with its next message.

### When a session has diverged

This should be rare: it means continuing on one machine without pulling first.
Carryon never merges. It shows when something was last said in each copy, how
large it is and which is the newest, then offers:

1. **Keep both** (default): the second copy becomes a new session with its own
   ID.
2. **Use this** or **use the vault's**: the other copy stays in the vault.
   Choosing an older copy over a newer one takes a second click.
3. **Set aside** (Codex, for an older copy): it is kept in the vault and stays
   where it is, but Carryon stops asking about it.

A copy that went its own way isn't a conflict once the vault has all of it and
the current one is newer. The dates come from the lines inside: a file's own
date changes when it is copied.

## Safety rules

1. Nothing is overwritten unless the new copy contains all of the old one, or
   you chose it in the diverged dialog.
2. Anything a pull would lose is saved in the vault first.
3. Files are written under a temporary name, checked by hash, then renamed.
4. **No pull into an open session.** Claude would keep adding to a copy it no
   longer matches. Claude records running sessions in `~/.claude/sessions`,
   which Carryon can check. Pushing an open session is fine, up to the last
   complete line.
5. Deletions never travel. Claude deletes transcripts older than 30 days by
   default (`cleanupPeriodDays`), and a cleaned or dead machine must not empty
   the vault. Checking a host shows its setting. Deleting a session in Carryon
   deletes it from the one machine you chose, and never from the vault. It is
   refused while the session is open, or if it changed since it was listed.
6. If two machines push at once, the second is told to look again.

## Matching folders between machines

Claude names a session's folder after the full path, so the same project is
`-home-you-code-app` on WSL and `-Users-you-code-app` on the Mac. Mirrored
folders aren't enough alone, but named roots solve it:

| Host | Root `code` |
|---|---|
| WSL | `/home/you/code` |
| Mac | `/Users/you/code` |
| Windows | `D:\code` |

The vault stores `code` + `my-shop`, and each host turns that into its own
path. **Windows needs nothing special**: its root is `D:\code`, with no `~`
involved. Sessions always go in Claude's normal location on each host, so
`claude --resume` works as usual.

- Setup suggests `~/code`, except on Windows, where few people keep code in their
  user folder: there it starts empty and asks. This machine's folder can be picked
  with **Browse**. You can add more roots later.
- One project can be pointed somewhere else on one host.
- A project outside every root is listed but can't sync until it's mapped.
- The real path is read from inside the transcript. The folder name is
  ambiguous, because `a-b` and `a/b` produce the same one.
- Hosts that move Claude's folder with `CLAUDE_CONFIG_DIR` are supported, and
  paths over 200 characters are refused for now: Claude shortens those with a
  hash it doesn't document.
- If the project folder is missing on the destination, Carryon says so before
  pulling.

**Transcripts are never edited.** The test shows they don't need to be, and
byte-identical copies are what make the comparison above reliable. The catch is
that the conversation still mentions old paths, so Claude may try one before
noticing. If that's a nuisance, we can add a short note when a session resumes.

## What gets synced

| Item | Synced | Why |
|---|---|---|
| Transcript | Yes | The session itself |
| Subagent logs, tool results | Yes, can be turned off per project | The transcript refers to them. Subagent logs can be most of the size |
| Project memory | Yes | Some sessions rely on it |
| Credentials, settings, plugins | Never | Secrets, or specific to one machine |
| Prompt history, file checkpoints | Not at first | Not needed to resume |
| Your code | No | That's git's job |

Memory belongs to the git repository, while transcripts belong to the exact
folder, so worktrees share one memory. Carryon tracks the two separately.
Memory files are edited in place, so they're compared with the last synced
version. If both sides changed one, you choose.

Carryon warns when the project is on another branch than a saved session was
last on, in the list and after a pull. Later: when the commit differs, or when
the source has uncommitted work.

Projects are opt-in. Nothing is pushed until you select it.

## Vault format

```
vault.json                      format version
projects/<root>/<path>/
  memory/...
  sessions/<session id>/
    revisions/00000001.json     one per push; the highest is current
    saved/<hash>.json           copies kept before being replaced
    pieces/<hash>.zst           compressed, never modified
```

Project paths are stored as one encoded folder name. A revision lists each file
as a run of pieces with sizes and hashes. Each push adds pieces holding only the
new bytes, then the next numbered revision. Nothing is ever overwritten, and two
machines can't create the same revision, so the second to push is told.
A small update to a large session stays small, earlier versions remain
restorable, and the same layout works on S3.

At first, the vault is protected only by file permissions, readable by your user
alone. Transcripts can contain secrets, so S3 will require encryption before
upload.

## Hosts

All three types do two things: run a command, and stream bytes in and out.

| Type | How it connects |
|---|---|
| This machine | Directly |
| WSL distro | `wsl.exe -d <distro>`, no SSH server needed. Distros are found automatically; `docker-desktop` is hidden. |
| SSH | The system's `ssh`, so your keys, `~/.ssh/config` and Tailscale names work |

Later: reaching a WSL distro from another machine by SSHing to Windows first.
The vault makes this unnecessary for the first goal.

**Adding a host** runs a checklist and shows each result: connects, system
type, Claude installed and its version, sessions found, roots exist, enough disk
space. A vault host is also checked by writing and reading back a test file.
Carryon never answers password prompts or accepts an unknown host key silently;
it shows the problem and the command that fixes it.

**The helper.** Hashing gigabytes through a remote shell would be slow and
fragile, so WSL and SSH hosts need a small program, `~/.carryon/bin/carryon-helper`.

- Checking a host shows whether it is there. It is copied only when the user
  clicks **Install helper**, over the connection the app already has, without
  admin rights or downloads. **Uninstall helper** removes it.
- It runs only while the app is talking to it over its input and output, with no
  service and no open port.
- The app and the helper share a protocol number, which goes up when their
  messages change. A helper with a lower one can't be used until the user clicks
  **Update helper**; with a higher one, the app is what needs updating.
- With the same number, the app compares the helper's build number (`BUILD`), and
  offers the update only when the host's is older. Most releases of Carryon don't
  change the helper, so they don't ask for anything. A test fails when the
  helper's source changes, as a reminder to raise the number.
- Session data between two hosts goes through the app: the helper with the
  sessions asks for what it needs from the vault, and the app passes that to the
  helper on the vault's host. Only pieces the vault doesn't have are sent.
- While copying, the helper says how many bytes are done, if the app asked for
  that. Older apps don't ask and older helpers don't say, so both keep working.
- Linux helpers are static, so one file works on any distro. There is one for
  Macs with Apple silicon too. `mise run helpers` builds them all on any OS. The
  app needs none for the machine it runs on.

## The app

- **Sessions** (main view): every machine's sessions in one searchable list, one
  row each, latest work first, with where it is, its size and whether it is in
  the vault. **Send to** saves the newest copy to the vault, then brings it to
  the chosen machine; **Continue here** does that for this one. **Save to
  vault** saves the sessions that are picked, one after the other. A session
  continued in two places offers the choices that settle it. The machines are
  only a filter. (The first version showed one host at a time, which made moving
  a session a matter of switching hosts.)
- **Hosts**: add, verify, edit roots.
- **Vault**: location, space used, history and restore.

State refreshes when the app opens, when the window gets focus after half a
minute or more, and on demand. Getting focus never starts a WSL distro. Syncing is
manual at first.

On Windows, GPUI's platform layer is patched so what is behind the window
doesn't show through while resizing. See
[CARRYON.md](../vendor/gpui_platform_windows/CARRYON.md).

## Code and releases

Rust and GPUI Kit, with tools pinned by mise, following Shuttercrab's setup.

| Crate | Job |
|---|---|
| `carryon-core` | Comparing, paths, vault format. No UI or network. |
| `carryon-hosts` | This machine, WSL, SSH |
| `carryon-helper` | The program that runs on hosts |
| `carryon` | The desktop app |

A Release PR from Conventional Commits, then installers and update packages on
GitHub Releases, which installed copies update from through Velopack. A release
is published only once installing and updating it has worked on a Mac and on
Windows. The builds aren't signed by a known developer. There is no Linux app
yet, only the Linux helpers, which are built once and go in every app.

## Next

- History and restore, and project memory.
- **Automatic push** after each turn, using a Claude Code hook. The transcript can
  lag slightly behind the hook, so the push waits for the file to settle. Pull
  stays manual.
- A Linux app, and S3 with encryption.
- **Codex forks and subagents**: see [Codex](#codex).

## Codex

Tested with Codex 0.180, made-up sessions and a fake model. Everything above
holds for Codex too, except:

- **Where a session is.** One file in `~/.codex/sessions`, filed by the day it
  started: `2026/01/02/rollout-<time>-<id>.jsonl`. The vault notes that place,
  and a pull uses it again. Codex finds the file by itself, so its databases
  aren't copied.
- **Which project it is for.** Only the lines inside say, and the folder can
  change along the way, so the last one counts. It may be another host's: once a
  session is in the vault, the project it was saved for decides.
- **Compression.** Codex compresses a session's file after a week. Carryon
  compares the content, and a pull puts a plain file in its place.
- **Whether it is open.** Codex holds a lock on
  `~/.codex/thread-writer-locks/<id>.lock`.
- **Resuming.** Codex refuses the folder of another kind of host, so the command
  says which to use: `codex resume -C <folder> <id>`.
- **Conflicts.** Codex keeps an index of each session that it only adds to. A
  copy replaced by one with other work shows a mix of both, so Carryon never
  does that: there is no "Use vault's", and "Keep both" adds the vault's copy as
  a new session, with a new ID inside the file as well. Replacing a copy that
  was only opened is fine.

Left out for now: a fork, whose start stays in the session it was forked from,
can't be saved. Subagents, which are sessions of their own, aren't listed or
copied. Codex keeps a session's name in its own database,
which Carryon doesn't touch, so Codex doesn't show it on another machine. The
vault has it, and Carryon shows it from there. Codex notes the Git branch
only when a session starts, so there is no branch warning.
