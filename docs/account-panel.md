# Account panel 1.7

## Implementation and verification plan

1. Reproduce a revoked session, a deactivation and a network failure using the offline Codex fixture. Keep temporary failures eligible for retries. Never infer a ban from a failed refresh.
2. Keep the limits table compact. Put shortcuts on the table, make the full key guide available on demand, preserve selection by home and give every action a way back.
3. Reuse the CLI's sign-in and lease checks for the interactive panel. Test a stalled login, cancellation, a missing browser, a busy profile and a second window changing the list.
4. Keep the last known address and the last successful limits check separate from live availability. Test offline fallback, privacy, a changed identity and copying to a fake clipboard.
5. Preview an archive by profile, confirm it once and guard the entire selection. Check old archives, unfinished sign-ins, occupied destinations, symbolic links and restoration of real files in temporary homes.
6. Count only observed handoffs. Use confirmed quota windows and show how many profiles contributed to the summary. Leave unknown values blank.
7. Review narrow terminals, input safety, temporary failures, concurrency and old clients. Run the full offline suite, formatter, linter and an installed build smoke test before handing over.

## Review

| Finding | Change and evidence |
| --- | --- |
| The two Codex replies can disagree, arrive in reverse order or stop after a single error. | Explicit revocation and deactivation take precedence over an accompanying transport failure. A short wait allows the paired response to supply more detail. The fixture tests both a missing response and a stalled response. |
| A profile number may point to a different person after archiving. | The cursor follows the stable home. The panel rechecks its snapshot under the selection lock before mutating profiles. Two-window tests change the list and occupy one marked home during confirmation. |
| Another program may replace a folder while a probe or sign-in is pending. | The locked directory and current path must still have the same device and inode before writing the card or restarting Codex. Replacement tests preserve the new owner's file. |
| A group move can fail after the first rename. | Every selected home passes validation before the first move. Renames exclude existing destinations. A test creates an empty destination during the second move and verifies that the first home and both chat files survive. |
| An unfinished sign-in and an older numbered archive can look like current accounts. | Incomplete entries are read-only in the archive. Legacy numbers are marked `Key`. Restore revalidates the bucket and its home. |
| A hidden prompt or pasted text can trigger the wrong action. | The panel ignores bracketed paste, suppresses management keys at very small sizes and defaults to cancellation on Enter. Details put the reason immediately under the status. |
| A saved address, a short-lived quota hint and a live availability check serve different purposes. | Only fresh Codex results contribute to readiness. A separate private card carries the address, plan and last successful check. Changing the identity clears the previous success time. |
| Reconnection attempts can overstate the number of switches. | A handoff counts only after a new home records the matching continuation. The counter stores timestamps and discards old ones at the next write. |

### Verification

Relay 1.7.0 passed 402 tests in both debug and release builds on macOS arm64. Formatting, Clippy with warnings denied, the installed file manifest and the macOS signature check passed. A separate run through the installed executable used a temporary home with sequential list numbers, gaps in folder names, legacy archives and unfinished sign-ins. It verified copying an address, archiving and restoring the same conversation, signing in again, adding a profile and opening the summary.

Run `cargo fmt --all -- --check`, `cargo clippy --offline --locked --all-targets -- -D warnings` and `cargo test --offline --locked` on macOS with the locked dependencies available. The daemon tests inspect their own temporary processes. A sandbox that blocks `ps` can prevent those checks.

The pseudo-terminal tests in [account_panel.rs](../tests/cli/account_panel.rs) run with isolated homes, a local Codex fixture, a fake Chrome opener and a test clipboard. They exercise both tabs, details, group confirmation, the archive, sign-in cancellation, summary calculations and alternate account directories. The [numbering tests](../tests/cli/numbering.rs) cover existing gaps and clients that keep stable keys.

### Limits

- A local archive preserves sign-in files and chats. Restoring the folder cannot reactivate an online account.
- An unexpected process or machine shutdown can interrupt a group move. Each completed move leaves a separate recoverable bucket. If another process occupies an original path during rollback, the archive retains that home.
- Relay can classify only the replies it receives from Codex. A message visible exclusively in the browser stays there.
- A card requires a prior response containing the address. The paid-until date comes from the optional local calendar. A quota reset never substitutes for a renewal date.
- Totals compare relative balances across known windows. Plans can have different allowances. The rolling count has no records from versions before 1.7.
