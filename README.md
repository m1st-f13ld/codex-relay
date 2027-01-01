# Codex Relay

[Quick start](#quick-start) · [Commands](#commands) · [Conversations](#find-a-conversation) · [Limits](#read-the-limits-view) · [Configuration](#configuration) · [Update](#update-or-uninstall)

**Codex Relay** is a standalone launcher for [Codex CLI](https://github.com/openai/codex) on macOS. It selects an available profile and helps you find conversations across accounts.

| Start here | What opens |
| --- | --- |
| `codex` | The original CLI with your usual profile |
| `codex-relay` | The same CLI with a profile selected by Relay |
| `codex-relay resume` | A local conversation picker across profiles |
| `codex-relay account list` | Usage limits and open windows |

We recommend **[Ghostty](https://ghostty.org/)** for the Sky White animation. Relay colors only the Unicode Braille dots and the caption. Your terminal's background and transparency show through the gaps. No extra font or plugin is required.

<p>
<picture>
  <source media="(prefers-reduced-motion: reduce)" srcset="docs/ghostty/status.png">
  <img src="docs/ghostty/status.gif" alt="A disk of white dots rotates around a black hole and fades away as Relay switches from account 2 to 3.">
</picture>
</p>

If a profile hits a usage limit, Relay can open a **new chat** on another profile with the saved conversation. The demo shows **Cinder · Sky White** during a switch from **2** to **3**.

**History sharing is off by default.** Enable [`share_history`](#configuration) only for profiles allowed to access the same project and conversation.

## Quick start

You need macOS, zsh, Git, [Rust 1.90 or later](https://rust-lang.org/tools/install/) with Cargo, and the Codex CLI. Rust is only needed to build and update Relay.

```sh
git clone https://github.com/m1st-f13ld/codex-relay.git
cd codex-relay
./install.sh
```

The installer links `codex-relay` into `~/.local/bin` and leaves `codex` and your shell settings alone. If that folder is missing from your `PATH`, run `export PATH="$HOME/.local/bin:$PATH"` and add the same line to `~/.zshrc` for future tabs.

For your first sign-in, run `codex login`. If you already use Codex, run `codex-relay account list` to check your profiles, then `codex-relay` to start a chat. You can try `codex-relay demo` before signing in.

**Upgrading from 1.4 or earlier?** [Remove the old shell function](#update-or-uninstall) to keep `codex` independent.

<details>
<summary><strong>Preview startup, switching and the queue</strong></summary>

Run `codex-relay demo` for the switch shown above. All three demos run offline with sample profiles. They leave your accounts and sleep settings untouched. The previews replay terminal output recorded in Ghostty against a neutral dark background.

**`codex-relay demo start`** shows Relay checking profiles and selecting account 12. The disk appears while the checks run and fades when the profile is ready.

<p>
<picture>
  <source media="(prefers-reduced-motion: reduce)" srcset="docs/ghostty/start.png">
  <img src="docs/ghostty/start.gif" alt="Checking accounts changes to Account 12 selected beneath the rotating disk.">
</picture>
</p>

**`codex-relay demo queue`** shows the next reset in local time and the profile expected to become available. The disk slows down and stays visible until Relay finds an account.

<p>
<picture>
  <source media="(prefers-reduced-motion: reduce)" srcset="docs/ghostty/queue.png">
  <img src="docs/ghostty/queue.gif" alt="The disk keeps rotating above a countdown to the next reset, then collapses as Relay switches to account 3.">
</picture>
</p>

</details>

## Commands

Run `codex` or `codex resume` for your usual profile. Run `codex-relay` for automatic selection and switching. Each program lists its own commands with `--help`.

| Work across profiles | Command |
| --- | --- |
| Start in this folder with an available profile | `codex-relay` |
| Start with a specific profile | `codex-relay --account 2` |
| Start with a prompt | `codex-relay "Review the latest changes"` |
| Open a project from its parent folder | `codex-relay -C website` |
| Open a project and send a prompt | `codex-relay -C website "Run the tests"` |
| Browse conversations for this folder and its subfolders | `codex-relay resume` |
| Continue the most recent one | `codex-relay resume --last` |
| Browse conversations in every folder | `codex-relay resume --all` |
| Open the latest chat in a chain | `codex-relay resume "Night Train"` |
| Open a particular part by ID or numbered title | `codex-relay resume "Night Train #2"` |
| Reconnect chats after moving a project | `codex-relay --relocate ~/Projects/website ~/Projects/studio` |

| Manage Relay | Command |
| --- | --- |
| Preview startup, a switch or the queue | `codex-relay demo start`, `codex-relay demo`, `codex-relay demo queue` |
| See limits and open windows | `codex-relay account list` |
| Create a local profile and sign in through Chrome Incognito | `codex-relay account add work` |
| Sign in to a profile again through Chrome Incognito | `codex-relay account login work` |
| Check sign-in without restarting the server | `codex-relay account login work status` |
| Archive an idle profile and its local history | `codex-relay account archive work` |
| Check sleep protection or change it manually | `codex-relay nosleep`, `codex-relay nosleep on`, `codex-relay nosleep off` |
| See commands or check the Relay version | `codex-relay --help`, `codex-relay --version` |
| See help for a specific topic | `codex-relay account --help`, `codex-relay demo --help`, `codex-relay nosleep --help` |

Use `codex-relay help account add` or `codex-relay account add --help` for the same sign-in options. Relay can show help and run the demos without loading your profiles.

Use `-C` or `--cd` to choose a folder. From `~/Projects`, `codex-relay -C website` starts in `~/Projects/website`. Your shell stays in `~/Projects` when Codex exits. Bare project names, profile names and numbers are prompts, even when they match a folder or account.

### Add a profile

**Profile 1 belongs to the regular Codex installation.** Relay reserves that number for `~/.codex`, even when you hide it. You can use Relay with just the other profiles.

**Numbered profiles follow the current list.** If you archive 3 in a list of 5, the former 4 becomes 3 and the former 5 becomes 4. Relay also closes gaps from previous archives. The new numbers apply to `--account`, `account login`, `account archive` and the conversation picker. Open chats keep their original profiles. Named profiles such as `work` keep their names.

For a group, open `codex-relay account list`, mark profiles with `Space` and press `D` to review them together. If you use individual CLI commands, check the current numbers between operations. Press `A` to add the next number or specify it directly, for example `codex-relay account add 18` after 17.

- To hide profile 1, set `"exclude_default": true` in `~/.config/codex-relay/config.json`. Its sign-in and local chats stay in place.
- To bring it back, set `"exclude_default": false` and run `codex-relay account list`. Check the saved sign-in with `codex-relay account login 1 status`. You can find existing chats in `codex-relay resume --all`.
- Use `codex-relay account add` for new profiles. Relay never archives `~/.codex`.

`codex-relay account add work` creates a local profile. Use `codex-relay account login work` to sign in again to an existing profile. Both commands open a new Chrome Incognito window by default. For an existing OpenAI account, choose **Log in**. Press `Ctrl+C` in the terminal to cancel. Cancelling a repeat sign-in keeps the existing profile and its local chats.

Chrome shares one session across [all open Incognito windows](https://support.google.com/chrome/answer/95464?hl=en). Close them all to start a fresh session. If Chrome is unavailable, Relay will stop without opening a regular browser window. Append `--device-auth` to either command to use a device code. The `status` check opens no browser.

To archive an additional profile, close its windows and run `codex-relay account archive work`. After confirmation, Relay stops the profile's background Codex server and moves the folder to `~/.codex-accounts/.archive`. **The sign-in files and chat history remain on this Mac.** The operation only moves local files.

Press `Z` in the list to open the archive, even if you have no active profiles. `Enter` shows the date, recorded reason and original folder. `U` restores the selected home and chats in one step. Numbers update according to folder order. A busy profile, an occupied destination or a changed archive blocks restoration. For older numbered entries, `Key` identifies the original folder. The previous list number may be unknown. Unfinished sign-ins are listed separately and cannot be restored as complete profiles.

### Find a conversation

Run `codex-relay resume` in a project folder or its parent. It searches all enabled profiles in that folder and its subfolders. Add `--all` to include every folder. The original `codex resume --all` does the same for your current Codex profile.

From a parent folder, the picker shows the project beside each chat and opens its working directory. To search only one directory, use `codex-relay -C ~/Projects/website resume`. With `-C`, the picker, `--last`, titles and IDs all use that exact directory.

If multiple profiles contain the same chat ID, `codex-relay --account 2 resume <ID>` prefers the copy on profile 2. Without a profile selection, Relay uses the most recently modified matching copy.

The picker and `codex-relay resume --last` skip `exec` jobs by default, even with `--all`. Add `--include-non-interactive` to include those jobs. You can still open a specific job by ID or unique title.

<p>
<picture>
  <source media="(prefers-reduced-motion: reduce)" srcset="docs/resume.svg">
  <img src="docs/resume.gif" alt="Searching for Night Train reveals three parts on profiles 2, 4 and 3. The picker shows the part number, account and chat ID as the selection moves.">
</picture>
</p>

1. Press `/`, type part of a title, ID, project folder or profile name and press `Enter` to apply the filter.
2. Use `↑` and `↓` to inspect each part. A `↳` marks a continuation. `OPEN` means the chat is already open in another window. `MISSING` means the saved folder is unavailable. Press `r` to refresh after restoring the folder.
3. Press `Enter` to resume. If you know the name, use `codex-relay resume "Night Train"` for the latest part or `codex-relay resume "Night Train #2"` for the chat on profile 4.

Each chain starts at `#1`. Reopening the same chat keeps its number. The detail area shows the sequence of accounts. A missing account appears as `…` when its place is known. An account filter still shows the original part numbers.

Original Codex titles and local names saved by earlier Relay versions remain searchable. A name shared by separate chains requires a choice in the menu.

The picker reads local history. Relay checks availability only after you choose a conversation. If every eligible profile is busy or at its limit, press `y` to wait or `Enter` to leave. `Ctrl+C` cancels a queued launch.

<details>
<summary><strong>Name new chats in English automatically</strong></summary>

For automatic naming, set `"english_titles": true` in [Configuration](#configuration). Codex gets one hint to name a new interactive chat in English without changing the language of replies. This depends on the model and its title tool. Relay carries a known name to the next profile and increments the number. If the topic is still unknown, the continuation prompt asks Codex to name the chat from its history.

Relay skips the hint if you pass `--profile` or already have `developer_instructions`. When it adds the hint, Relay also passes `--no-daemon`. This selects the embedded mode required for per-chat instructions and avoids a startup warning in Codex CLI 0.179.0.

</details>

### Rename or move a project

If you rename the open project folder on the same volume, Relay checks its identity at the next account switch or when the client exits. It follows the same directory to its new location. An already running Codex client may still use the old path until you reopen it.

If you moved the project while Relay was closed, or an older version stopped during a switch, run these commands with your previous and current paths.

```sh
codex-relay --relocate ~/Projects/website ~/Projects/studio
codex-relay -C ~/Projects/studio resume
```

The old path must be absent. Check that the destination is the same project before running `--relocate`. Relay reconnects existing conversations across enabled profiles, including those in matching subfolders. It skips missing subfolders and links to other directories. The command works offline and leaves project files, Codex logs, saved transcripts and titles unchanged.

Relay records the affected chat IDs and the destination directory's identity in a private local index. New chats at a reused old path stay separate. After another move, use the most recent pair of paths. Workspace reservations for `--bound` clients are separate. [Release the reservation](#reserve-an-account-for-a-workspace) before moving a bound workspace.

### What happens during a switch

With `share_history` enabled, Relay can switch profiles after a usage limit. An independent `exec` job in the same folder cannot trigger a switch in your interactive chat. The new chat gets messages Codex recorded before the switch, including follow-ups rejected by the limit. Unsent drafts stay out of the transcript.

Once the wait ends, Relay checks profiles and prepares the transcript. A spinner and a title such as `⠹ codex-relay · 2 → 3 · web` show the transfer. The disk collapses only when the next chat is ready to launch. Relay restores the previous title and leaves subsequent updates to Codex.

**If the connection drops, leave the terminal open.** Relay shows a countdown and retries automatically. Press `Ctrl+C` to cancel.

<details>
<summary><strong>When does Relay reconnect?</strong></summary>

For a local interactive chat or `resume`, Relay retries after 2, 5, 10 and 20 seconds. During an automatic switch after a usage limit, it keeps retrying every 30 seconds after that. Each delay starts when the previous check or launch fails.

- While choosing a profile, Relay checks again if no account is ready and a network error or timeout left a candidate unverified. A queued transfer keeps its place.
- If Codex exits during startup with a recognized network error from `account/read`, Relay reopens the same profile with the same arguments, attachments and transcript. This includes both `workspace routing discovery failed` and `workspace routing discovery timed out`. Relay keeps the account reserved and checks for changes to the profile and conversation logs before each retry.

An internal error code such as `-32603` alone does not trigger a retry. Relay stops if it sees new activity or a change to the original log. The retry applies only to the initial account check, before a conversation starts. It never repeats commands within a chat, `exec`, `review`, remote sessions or workspace jobs.

</details>

**The command countdown shows the maximum wait before Relay looks for another profile.** A running command can be interrupted. Check its result before repeating it.

<details>
<summary><strong>How long does Relay wait for a command?</strong></summary>

With no outstanding work, Relay gives Codex one second to finish writing events. Otherwise the window title explains the wait.

- `limit · 5:00 max · waiting for commands` — Relay sees a command in progress. It also checks for a local shell job on macOS when a script has yet to report its result.
- `limit · 0:30 max · awaiting confirmation` — only unconfirmed script or polling results remain. Relay keeps the warning in the transcript if confirmation never arrives.

Both timers start at the **first limit**. They run in parallel and stop early when work finishes or the client exits. A new message pauses the switch while Codex handles it. Another rejection uses the time left. If work resumes or you change chats, the old countdown no longer applies.

At the deadline Relay closes the old client. It records known outcomes and unconfirmed work in `conversation.md` without including command text or output. For a long build, `CODEX_RELAY_MAX_DRAIN_SEC=1800 codex-relay` allows up to 30 minutes. This overall limit also caps the confirmation wait (`CODEX_RELAY_CONFIRM_SEC`) and the initial pause (`CODEX_RELAY_DRAIN_SEC`).

</details>

<details>
<summary><strong>Which profile gets the conversation?</strong></summary>

1. Among profiles with at least 25% of the five-hour quota and 5% of the weekly quota left, Relay chooses the earliest five-hour reset.
2. If none qualify, Relay favors the largest remaining five-hour balance in the 6–24% range. Profiles with less than 5% of the weekly quota left are a fallback.
3. Relay uses profiles with 5% or less of the five-hour quota left only as a last resort for short conversations. For a transcript of 15 parts or more, Relay waits for a reset or another profile to become available. Wide panes show `need >5% (5h)` while waiting.

The same rules apply when `resume` automatically transfers a conversation because its owner is unavailable. Fresh launches and native resumes keep their usual behavior. The part count measures the transcript the new chat will read and excludes command output.

</details>

<details>
<summary><strong>What do the startup animation and queue show?</strong></summary>

Relay checks profiles while the disk appears. A quick launch takes about 1.6 seconds, including the confirmation. After a usage limit, Relay uses the existing two-second transition for the checks, transcript and animation. Slower checks can take longer.

In the queue, the disk rotates at two thirds of its usual speed. The caption shows the expected reset time for your place in line and a countdown. Without a confirmed reset, `Waiting for an account` shows elapsed time. Relay checks availability again before launching because a different profile may become available sooner. Narrow panes show shorter captions.

</details>

<details>
<summary><strong>What does a continuation share?</strong></summary>

A normal resume opens the original conversation on its own profile with the same ID. With `share_history` enabled, Relay can start a **new chat** on a different available profile if the original profile is busy or unavailable. During a running chat, a switch requires an explicit usage-limit event from Codex. Relay never replays `exec` or `review`.

Relay collects user messages, replies and progress updates from linked sessions in the same working directory. It merges duplicate records of each message and saves available images alongside the transcript. If a previous log is unavailable, Relay checks the linked local snapshot for a matching session ID and working directory. The note flags gaps in the history.

Relay saves each log's ID, byte offset and checksum in `sources-v1.json`. A continuation inherits the conversation as it stood at handoff. Later messages stay in the original thread. Until the next turn begins, Relay can still pick up results for commands already in progress. If the index is missing or the recorded prefix has changed, Relay links to the matching saved transcript.

Native Codex forks use the recorded fork point. When a fork has only a parent ID, Relay keeps the messages stored in the fork and warns that earlier history may be incomplete. A verified Relay snapshot can still supply earlier messages.

On subsequent transfers, Relay uses the image embedded in the message or the saved copy. If both are missing, Relay marks the attachment unavailable. It never substitutes a new file at the old clipboard path.

`codex-relay resume "Fix the build" -i before.png after.png` attaches both files. To add a request, separate the paths from the prompt with `--`, as in `codex-relay resume "Fix the build" -i before.png after.png -- "Compare these screenshots"`.

`conversation.md` holds up to 180,000 bytes. For long conversations, Relay also saves the entire recovered transcript in order in `part-0001.md`, `part-0002.md` and so on, each up to 12,000 bytes. When the transcript exceeds the main file's limit, the overview prioritizes the original request and the latest corrections.

The Russian continuation prompt asks the new chat to read every part, follow the latest instructions and verify the current state of the work. Running processes and tool state do not transfer. The prompt includes a path to the original log for checking missing details.

**Enable this only for profiles allowed to share the project and its history.** The receiving client can read that material and send it to the model.

</details>

### Read the limits view

Run `codex-relay account list`. Here profile 1 is working on `web` and profile 2 has 18 minutes until its five-hour limit resets. `Next → 3` marks the current candidate for a new chat. Relay checks availability again at launch.

<p>
<picture>
  <source media="(prefers-reduced-motion: reduce)" srcset="docs/accounts.svg">
  <img src="docs/accounts.gif" alt="Four sample profiles. Profile 1 is busy, 2 is at its limit, and 3 and 4 are ready. The demo shows reset dates, profile details and both tabs.">
</picture>
</p>

| Key | Action |
| --- | --- |
| `Tab` | Switch between limits and accounts |
| `↑` `↓` · `Enter` | Select a profile and inspect its details. Use `PgUp` and `PgDn` in short panes |
| `L` · `A` | Sign in again to the selected profile or add the next number in Chrome Incognito |
| `E` | Copy the selected email to the macOS clipboard |
| `Space` · `D` | Mark profiles, then preview the archive. With no marks, review the current profile |
| `Y` · `Enter` | In the archive preview, confirm with `Y` or cancel with `Enter` |
| `Z` · `U` | Open the archive and restore the selected profile |
| `S` · `?` | Show the usage summary or keyboard guide |
| `Esc` | Back, clear marks, cancel a pending sign-in or close the list |
| `w` | On Limits, switch between countdowns and local reset times. On Accounts, switch between paid dates and days left |
| `b` | Toggle bars beside the percentages when the countdown view has room |
| `r` · `R` · `q` | Retry unresolved checks or refresh, force a full refresh, quit |

Management keys work on both tabs and in the profile details. Close other Incognito windows before signing in to a different account. Relay checks for busy profiles and reservations and verifies the identity of each selected folder before moving any of them. If another window has changed the list, review the selection again.

`SIGN IN` means Codex requires authentication, including after a revoked session. Details show the reason when available. `DEACTIVATED` requires an explicit `account_deactivated` code from Codex. Relay cannot see messages shown only in a browser. A generic authorization failure never establishes deactivation.

If a connection drops, the interactive list shows `RETRYING` and checks only unresolved profiles. The delay starts at 2 seconds and grows to 5, 10 and 20 seconds when no new results arrive. Each pass that resolves a profile resets the delay to 2 seconds. After four consecutive retries without progress, the list shows `NETWORK`, `TIMEOUT` or `UNVERIFIED`. Press `r` to retry those profiles immediately. When all checks are complete, `r` refreshes the whole list. You can always press `R` to refresh everything or `q` to quit.

A dim percentage such as `~80%` comes from a recent check. The footer shows when the snapshot was saved. Relay hides these estimates after two minutes or when a reset is due. Only a fresh response can mark a profile `READY`.

The Accounts tab and profile details can show an email. A leading `~` marks saved information. `E` copies the address without the marker. The card shows the home creation date where available and the last successful check of a quota window. Piping `codex-relay account list` produces a plain limits table with a shorter retry schedule.

#### Usage summary

Press `S` to see how many profiles are available, their combined five-hour and weekly balances, and the next known reset across all profiles. Two profiles with 80% and 60% left contribute 1.40 of 2 full windows, averaging 70%. Plans can differ, so this describes relative balances. Busy, reserved and unverified profiles, expired windows and cached percentages do not contribute to the totals.

The 24-hour handoff count starts with Relay 1.7. It advances when a different profile records the continuation of a conversation. Reconnecting to the same profile, waiting in the queue or opening the panel leaves the count unchanged.

#### Subscription dates

The Accounts tab shows the plan, email and **Paid until**. Codex CLI's account and limits responses do not provide the subscription end date. To track known dates locally, save a JSON object in `~/.config/codex-relay/paid-until.json` with one entry per email address.

```json
{
  "demo@example.org": "2027-01-15"
}
```

Use `YYYY-MM-DD` and update the entry after renewal. Relay counts local calendar days and highlights dates within three days or already past. A dash means there is no valid date for that signed-in email. These dates stay out of the limits cache and have no effect on profile selection.

### Model and reasoning effort

Relay keeps the model and reasoning effort for each chat across profile switches and `resume`. For example, start on Low and switch to Medium with `/model` while Codex is answering. The current answer can finish on Low. Once Codex records the new chat settings, Relay passes Medium to the next profile, even if the next request hits a limit immediately. Older logs without chat settings use the last recorded turn. Relay passes the choices on the command line and leaves `config.toml` unchanged.

When a continuation closes or hits another limit, Relay checks the first recorded turn against the model and effort it requested. If they differ, Relay reports the mismatch without replaying the request. If the receiving client recorded only an unexpected default or no settings at all, Relay keeps the requested choice for the next switch and saves a recovery entry under `~/.config/codex-relay/restore/`. The entry applies only to that exact, unchanged conversation log. A later in-chat selection takes precedence.

<details>
<summary><strong>Override the model or effort for one chat</strong></summary>

Explicit `-m` and `-c model_reasoning_effort=low` options take precedence for their respective fields when opening a chat. Relay checks these overrides together with any settings restored from the conversation. A later in-chat selection applies to subsequent transfers. Codex chooses the initial settings for an explicit config profile or `--ignore-user-config`. Explicit providers and `--oss` keep their original flags.

To set effort for one chat’s next resume, create `~/.config/codex-relay/next/<thread-id>.json` containing `{"turn_id":"<last-turn-id>","effort":"low"}`. The file stops applying after the next recorded turn. An open window finishes its current response with the existing settings.

</details>

### Reserve an account for a workspace

A non-interactive client can reserve a profile across `exec` turns. Give each conversation its own folder. A reservation survives client exits and keeps that profile out of normal rotation.

Use `codex-relay account bind` to reserve a profile and `codex-relay account bindings` to list reservations. Before deleting a folder, run `codex-relay account unbind` inside it. This releases the idle profile and preserves the conversation and files.

The JSON fields `account` and `previous` are stable identifiers. Pass them back unchanged to `account bind` and `--bound`. An identifier can differ from the current number shown by `account list` after an archive.

<details>
<summary><strong>Start a conversation and resume it from a client</strong></summary>

In a script, call `codex-relay` directly from the conversation’s folder. Make sure `~/.local/bin` is on your `PATH`. **Check the JSON status after every bind.** The command can exit successfully even when the profile is busy.

1. Run `codex-relay account bind`. Read the JSON response. Continue only when `status` is `ready` and save `account`.
2. Run `codex-relay --bound "$account" -- exec --json -` and supply the prompt on stdin. Check for `relay.ready`, then save the thread ID from `thread.started`.
3. Before the next turn, run `codex-relay account bind "$account"`. If the same account is ready, use `codex-relay --bound "$account" -- exec --json resume "$id" -`.
4. If the profile changes, verify that `previous` matches the expected account. Start a new session with only that conversation’s visible history. The client keeps the transcript and checks unfinished work.

</details>

<details>
<summary><strong>Handle limits and missing reservations</strong></summary>

A busy or unverified profile keeps its reservation. Wait if no profile is available. Automatic transfer requires both a confirmed usage limit and `share_history`. On `relay.usage_limit`, check the binding again. Investigate other errors before resubmitting a request.

Record explicit releases in the client journal. On the next request after a release, use `codex-relay account bind --released "$account"`. With `share_history` disabled, only the original account is eligible. If a reservation disappears unexpectedly, `codex-relay account bind "$account"` reports `unbound`. Check what happened before continuing.

Reservations live in `~/.codex-accounts/.relay-locks/.workspace-bindings.json`.

</details>

## Configuration

To enable automatic English chat titles, create `~/.config/codex-relay/config.json`.

```json
{
  "english_titles": true
}
```

Relay ignores the retired `projects` setting. Folder names come from the working directory. To continue on another profile, enable `share_history` separately.

All switches in the [example configuration](examples/config.example.json) start off.

| Setting | What it enables |
| --- | --- |
| `share_history` | Continue a conversation in a new chat on another profile |
| `english_titles` | Ask for an English topic on a new chat and name continuations automatically |
| `exclude_default` | Keep account 1 (`~/.codex`) outside Relay. Other IDs stay the same. Check an account with `codex-relay account login 2 status`. Help, version checks and `codex-relay update` still work without a profile. |
| `share_config` | Link `~/.codex/config.toml` for additional profiles without a config. Changes saved to that file apply to every linked profile, including your usual Codex profile. |
| `auto_no_sleep` | Manage sleep protection while Relay is running |
| `preauthorize_sleep_restore` | With `auto_no_sleep`, prepare a single return to normal sleep at startup |
| `clean_exit` | Clear the visible screen when a local full-screen chat exits successfully |
| `sandbox`, `approval` | Optional defaults for `--sandbox` and `--ask-for-approval` |

Explicit CLI options take priority. A fresh installation leaves permission settings to Codex. Relay accepts `on-request` or `never` for `approval`. Omit it to use the CLI default.

### Pasting images and leaving a chat

In Ghostty, use **⌘V** for text and **Ctrl+V** in the Codex composer to attach a clipboard image. Relay leaves keyboard shortcuts and the clipboard to Ghostty and Codex.

With `clean_exit` enabled, `/exit` returns to a clean shell prompt. Relay leaves scrollback intact and keeps errors, redirected output and `--no-alt-screen` transcripts visible. Use `codex-relay resume` to find the chat again.

### Workspace Write and Approve for me

For one Relay chat, run `codex-relay --approve-for-me` from the project folder. Workspace Write limits where Codex can edit files. [Approve for me](https://developers.openai.com/codex/agent-approvals-security/#automatic-approval-reviews) sends eligible requests to a separate reviewer that can approve or deny them.

To use both by default, set these top-level keys in the active profile’s `config.toml`. If profiles share `~/.codex/config.toml`, edit that file once.

```toml
sandbox_mode = "workspace-write"
approval_policy = "on-request"
approvals_reviewer = "auto_review"
```

If Relay’s `config.json` already sets `sandbox` or `approval`, remove those overrides or set them to `workspace-write` and `on-request` respectively.

<details>
<summary><strong>Sleep protection and manual window placement</strong></summary>

`codex-relay nosleep` shows the current state. On a MacBook it also shows the power source, charge, battery limit and restore authorization. Use `codex-relay nosleep on` for manual protection and `codex-relay nosleep off` to restore normal sleep.

Only sessions launched with `codex-relay` count toward automatic sleep protection. Relay tries to restore normal sleep as the last protected tab closes. Each tab remembers its `auto_no_sleep` setting at launch. Tabs opened after you disable it do not extend protection.

Sleep protection covers AC and battery power. For unattended use, enable both `auto_no_sleep` and `preauthorize_sleep_restore`. Check for `sleep restore: preauthorized` before leaving the Mac unattended. If an older session lacks authorization, run `codex-relay nosleep ensure-daemons` in Terminal while protection is active. The system-wide `pmset` change may prompt for your Mac password.

At **10% or less on battery**, Relay leaves normal sleep enabled for new chats. A shared watcher checks the charge about every ten seconds and when the lid closes. At the limit it releases Relay's automatic or manual protection even with chats open. If the lid is still closed, it also requests immediate system sleep. With the lid open, macOS uses its usual idle timer. Other apps can still prevent idle sleep. Sleep pauses local work and can interrupt network connections. After reaching the limit, start another protected Relay session or use `codex-relay nosleep on` once power is connected or charge exceeds 10%.

The watcher gives macOS time to turn off the display. If the built-in panel stays awake with the lid closed and no external monitor is online, Relay requests display sleep once. It leaves brightness and auto-brightness settings untouched.

Manual protection and automatic protection with `preauthorize_sleep_restore` use a single background `lockf` command. When the watcher releases its lock or exits, that command runs `/usr/bin/pmset -a disablesleep 0`. Relay stores no password and makes no sudoers changes. If the watcher dies early, normal sleep may return early. Without preauthorization, unattended restoration depends on macOS allowing the command without a password. If it fails, use `codex-relay nosleep off` in Terminal.

Relay leaves window positions and Spaces alone. The installer removes the legacy window helper link. Relay ignores the old `auto_tile` setting.

</details>

### Ghostty

Run `codex-relay demo` in a large window to preview Cinder. Resize the window to change the size of the drawing. The animation uses a temporary screen and leaves your scrollback intact. The disk turns more slowly in the queue, and the caption and spinner disappear with the last light.

To hide the folder icon in the native macOS title bar, add the following line to your [Ghostty configuration](https://ghostty.org/docs/config/reference#macos-titlebar-proxy-icon).

```ini
macos-titlebar-proxy-icon = hidden
```

Reload the configuration and open a new window or change directories. This setting applies to all Ghostty windows. The Relay installer leaves the configuration alone.

<details>
<summary><strong>Display options and compatibility</strong></summary>

Terminals with true color show the full Sky White glow. On a 256-color terminal, Relay can use shades of gray. If your shell sets `NO_COLOR`, the disk uses plain Braille. To preview the colors for one run, use `(unset NO_COLOR && codex-relay demo)`.

With `--no-alt-screen`, Relay updates one line in place. Inside tmux and GNU Screen it skips the startup animation and temporary preview title. Redirected demos print plain text.

Automatic sleep protection runs in the background. Relay reports errors. To check the current state, run `codex-relay nosleep status`.

</details>

<details>
<summary><strong>Where does my data live?</strong></summary>

Profile `1` uses `~/.codex`. Additional profiles live in `~/.codex-accounts`. Their folder names stay fixed when list numbers change. Named profiles such as `work` use the corresponding folder name. Relay keeps reservations in `.relay-locks`, local usage hints in `.relay-cache`, continuation notes in `.relay-history`, project moves in `.relay-folders`, names and part numbers in `.relay-titles` and archived profiles in `.archive`. Keep these directories private.

Codex handles sign-in and usage checks. Relay stores no email addresses in the usage cache. Each home can contain a private `.relay-card.json` (mode `0600`) with the last known email, plan and time of the last confirmed quota check. It moves with the home. Successful sign-in through Relay clears the old card before a new check. New archive folders include a `.relay-archive.json` receipt recording the displayed number or name and the reason. The local `.relay-locks/.handoffs` file contains timestamps only. Each new handoff drops records older than 24 hours.

Turning off `share_config` stops new links from being created. Existing links stay in place.

</details>

## Update or uninstall

**Moving from 1.5** — use `codex-relay account list` to check limits and `codex-relay account archive <name>` to archive a profile. Run `codex-relay demo` for the preview. If a script enables sleep protection manually, update it to call `codex-relay nosleep on`. Without an argument, the command now reports status.

**Moving from 1.4 or earlier** — remove the line that sources `codex-relay.zsh` or the Relay-specific `codex()` function from `~/.zshrc`. The installer retires the old Relay links and leaves your startup files untouched. Open a new tab after updating. In zsh, `whence -v codex` should show the original executable.

Use `codex-relay account list` and `codex-relay nosleep status` for Relay commands. Words after `codex` go to the original CLI, which can interpret them as a prompt. In scripts, use `codex-relay resume` for the multi-profile picker. A leading `codex-relay --` is reserved for older tabs and forwards directly to Codex.

Run these commands from the checkout to update and verify the installed files.

```sh
git pull --ff-only
./install.sh
./install.sh check
```

New launches use the update immediately. Running sessions keep the previous version. Check with `codex-relay --version` in another tab. Run `codex update` to update the original CLI separately.

The installer keeps your terminal settings and fonts. Older configurations with the retired image-paste option still load. Relay ignores that option.

To uninstall, turn off any manual protection with `codex-relay nosleep off`, then run `./install.sh uninstall`. Profiles and conversations remain on disk.

## Development

Scripts can run diagnostics and [reserve a profile](#reserve-an-account-for-a-workspace) through `codex-relay`. For a native command on a specific profile, put `--account` first, as in `codex-relay --account 2 mcp list`. Existing scripts can keep the optional `--` after the account name. Workspace reservations with `--bound` still require the separator.

```sh
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked --all-targets
```

The tests use temporary homes, a fake client, pseudo-terminals and simulated power settings. They require no sign-in.

The [offline gallery](examples/relay_gallery/main.rs) shares its Cinder renderer with Relay. Run `cargo run --locked --release --example relay_gallery -- --cinder` to keep the disk turning. Press **Enter** to simulate account selection and again to replay the transition. **Esc** exits.

Independent project for macOS. Relay depends on the local Codex conversation format and `codex app-server` responses.
