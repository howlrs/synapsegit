# Native localhost application

v0.11.0で導入された生成メモと、v0.8.0で導入された判断ピン・派生セッション・公開用文章フォームは、v1.5.0でも利用できます。[Creator操作ガイド](../../docs/creator_workflow.md)に操作手順と公開v1の制限を説明しています。

`synapse serve` is the first creator-facing SynapseGit application. It runs as
one native process on the user's machine and serves a browser UI only on IPv4
loopback (`127.0.0.1`). It is not a GitHub-like hosted service, a Cloud Run
deployment, or a Docker workload.

## Current implementation boundary

The tagged v1.5.0 implementation provides:

- a startup-owned catalog of local repositories;
- project status, current Refs, and bounded reflog pages;
- creator-session discovery, report/timeline/evidence display, and bounded
  `original` / `current` / `ai-output` image reads;
- a complete-session **Save private record (JSON)** control that refetches the existing
  authenticated session detail on click and saves the fresh native
  `{ "state": "complete", "report": { ... } }` response; and
- a bounded three-file import that publishes a caller-supplied proposal and
  retains its exact review authority in the running process;
- Human `adopt` / `reject` / `defer` through that retained same-process
  authority;
- an optional bounded script-output Inbox and fresh review sessions based on
  verified interrupted or deferred sessions;
- a bounded project overview and read-only image overlay comparison;
- an exact-name session locator for sessions outside the dashboard's 200
  unverified summaries; and
- dedicated read-only incomplete-session diagnostics showing the current creator
  Ref/head shape and a safe recommended action without recovery or mutation;
- an exact-project-confirmed, server-bounded background `fsck` with process-local
  polling and last-result display; and
- server-rendered HTML with same-origin CSS and JavaScript compiled into the
  Rust binary.

The import, review, diagnostics, and browser `fsck` slices were introduced as
the v0.3.0 localhost milestone and remain the same image-specific application
surface in the tagged v1.5.0 binary. The generic-artifact workflow included in
the v1.5.0 tagged source is not connected to this service or UI. The release archive
contains one `synapse` executable and the relative `synapse-local` and
`synapse-present` compatibility symlinks. The localhost command is `synapse serve`;
this release adds no generic-artifact HTTP/CLI/UI or remote publish path.

Each imported file is limited to 64 MiB and the three files to 192 MiB in
aggregate. At most two uploads stage concurrently, eight pending reviews are
retained per project, and 64 per process. The browser must finish a review in
the same running process: restart cannot reconstruct the admitted capability
from stored Ref/head identifiers and leaves the proposal explicitly incomplete.
The third file is caller-supplied; the application does not invoke an AI model.
Creator begin and decision mutations are serialized per catalog project inside
that process. Do not run another service instance, the CLI, or a direct
Repository writer against the same repository while this service owns it.

The tagged v0.6.0 UI added a bounded, read-only archive listing view
(`GET /archives` plus a dashboard section) behind an optional
`--archive-root PATH` startup flag; the path must already exist and be a
directory. Without `--archive-root`, the UI behaves as before and does not
provide archive listing. The tagged v1.5.0 binary also enables
authenticated `POST /api/v1/projects/{projectKey}/archive-exports` when this
root is configured. The request accepts only an exact project confirmation and
a logical archive slug; the server uses its fixed Core-equivalent limits and
atomic no-replace publication. It also enables authenticated `POST
/api/v1/projects/{projectKey}/archive-restores`, which requires the logical
archive slug, exact target-project confirmation, and explicit empty-target
confirmation, then runs Core's server-fixed bounded exact-subset restore.
v0.8.0 also provides browser controls for both operations. Restore has no dynamic path or
target selector: it acts only on the open registered project, and its form is
rendered only when that dashboard snapshot has neither Refs nor reflog entries.
It requires a logical archive slug, exact target-project key, an explicit
empty-target checkbox serialized as `true`, and browser confirmation, then uses
the existing queued/polled operation API.
The dedicated diagnostics route and server-rendered view are read-only: displayed
Ref/head values are never accepted back as review authority and history is not
rewritten. The tagged v1.5.0 project page also runs read-only `fsck` only after
the user types the exact project key. It returns `202 Accepted`, polls a random
process-local operation ID, and displays clean/dirty aggregate counts. A dirty
repository is a completed result with `clean=false`, not a failed job.

The maintenance profile is fixed at 100,000 Refs, 100,000 CAS objects, 1 TiB raw
bytes, 1,000,000 cumulative closure nodes, 10,000,000 cumulative closure edges,
and 100,000 Records / 1 GiB for Tombstone discovery. The process retains at most
256 job entries and 64 active jobs. It evicts only the oldest terminal result at
capacity; unknown, evicted, or post-restart IDs return `operation_state_lost`.
A browser disconnect does not cancel or retry the job, and `last_fsck` is also
process-local.

Archive export uses the same fixed Ref, object, byte, closure, and Tombstone
ceilings, plus at most 100,000 reflog entries and 64 MiB of Ref/reflog variable
text. It returns the shared process-local operation poll path. A failed or lost
job is never retried automatically; inspect the archive listing before choosing
a new logical name.

Archive restore uses the same fixed inventory, byte, Ref/reflog, closure, and
Tombstone ceilings. It accepts no target path: the project must already be in
the startup catalog, have no Ref/reflog history, and contain either no objects
or only the exact subset left by an earlier attempt with the same archive.
Objects are restored before Refs, and Refs/reflog are published last in one
transaction. Poll a failed job before deciding whether to retry; never select a
different archive for a partial target. Starting restore also clears that
project's process-local `last_fsck`, including when the restore later fails.

The tagged v0.6.0 binary includes the diagnostics and browser `fsck` additions
(introduced in v0.3.0 and unchanged since) alongside three-file import/same-process
review. JavaScript is
required for write and maintenance POST actions because unsafe API requests
require the process-local custom token header; server-rendered read and
diagnostics views remain available without it.

Send JSON objects for Human Decision, session reuse, staged Inbox review,
`fsck`, archive export and restore, and presentation sidecar requests. The
localhost API rejects positional arrays with HTTP 400 `local_request_denied`,
the same error returned for malformed request JSON.

![SynapseGit Localのproject dashboard。creator sessions、Refs、最近のreflogを表示](../../docs/assets/synapse-local/project-dashboard.png)

*Project dashboard — one localhost processで、creator session、現在のRefs、最近のreflogを確認する画面です。Public serviceやGCP CLI smokeの画面ではありません。*

セッション一覧は未検証の概要として、Ref更新順で最大200件を表示します。各表示行はCommit、Tree、actor、Subject、import Activity、decision feedbackまで最大6個の構造化CAS readで補足し、full fsckやprojectionは行いません。別途、概要カードの件数集計は探索対象の各セッションで最大1個のheadを読み、派生先リンクは最大3個を読みます。探索上限は既存の50,000セッションで、壊れたheadは他の概要行を妨げません。状態または判断で絞り込め、Subject、判断、time basis、派生元を一覧で確認できます。日時はfeedbackの`recorded_at`を優先し、無い場合だけCommitの`authored_at`をfallbackとして明示します。取得できない概要は推測で補わず「取得できません」と表示します。レビュー待ちのセッションには判断と記録日時がまだ無いため、状態だけを示し、記録日時は「—」と表示します。詳細画面は通常の検証済みreportを再構築します。派生元のセッション画面には、表示上限にかかわらず未検証の全派生先リンクがあります。JavaScriptが無効でも一覧とメンテナンス説明は読めますが、取り込みと保守操作には同一processのtokenを付けるJavaScriptが必要です。

一覧の上限外にあるsessionは、**名前でセッションを開く**へ完全一致の名前を入力して開けます。名前は大文字小文字を区別し、小文字で始まる1〜64文字の小文字英数字とハイフンだけを使います。これは検索や一覧の拡張ではありません。存在しない名前は既存のsession-not-found errorになります。JavaScriptを無効にすると一覧は読めますが、この操作は使えません。

v1.5.0より後のリリースでは、セッション画面から`/projects/{projectKey}/creator-sessions/{session}/candidates`の候補比較ページを開けます。開いたセッションのheadのTreeが記録するOriginal／CurrentのBlob OIDと同じ値を記録したセッションを、未検証の概要としてまとめ、共通のOriginal／Currentと各候補のAI outputを並べます。比べるのはセッション一覧と同じ最大200件の表示行だけで、各行はCommitとTreeの最大2個の構造化CAS readで比べます。表示する候補は開いたセッションを先頭に最大6件で、それらだけに一覧と同じ最大6個のreadで概要を加えます。共通のOriginal／Currentは候補と同じ一覧に同じ大きさで並べ、6件を超えた一致は追加のreadなしで名前とリンクだけを示します。開いたセッションが200件の外にあっても先頭に表示し、200件を超えるprojectではその旨を表示します。画像は既存の認証付き画像endpointで各セッションの検証済みの記録から読み、表示位置に近づいたときだけ要求します（共通の2枚と最大6枚）。各要求はproject単位の同時2件の上限に従い、失敗はその画像の欄に表示し、どの画像かを添えて支援技術へ通知します（成功した読み込みは通知しません）。このページは記録を変更せず、候補を自動で選ばず、判断は各セッション画面で行います。新しい`/api/v1` endpointはありません。project名はstartup catalogから取り、project全体の集計は読みません。CommitとTreeを読む前にOIDの種類を確かめ、Blobなど別の種類を指すものは読まずに対象外とします。開いたセッションのOriginal／Currentを読み取れない場合は候補をまとめず、画像も要求せずに警告だけを表示します。セッション画面の比較リンクの件数は同じ比較だけで数え（候補の概要は読みません。セッション画面を開くたびに、比べる最大200行のCommitとTreeと開いたセッションの2個、合わせて最大402個のobjectを追加で読みます）、6件を超える場合は「N件中6件を表示」と示し、読み取りに失敗した場合はリンクを出さずに検証済みの詳細だけを表示します。

既知の制限: 各画像の要求は、セッション画面と同じくrepository全体の検証済みreadを行います。そのため、repository内のどこかに損傷があると、この画面の画像はすべて表示できません（セッション画面も同様に開けません）。復旧には`synapse repair`を使います。検証をセッション単位の範囲に絞るかどうかは別の設計課題です。

## Build and start

Linux x86_64とmacOS arm64では、tag workflow後の[`v1.5.0` release](../../docs/releases/v1.5.0.md)に
`synapse serve`を含む検証済みbinary archiveが公開される。downloadとchecksum検証は
[Installation guide](../../docs/install.md#install-the-linux-x86-64-release)を参照する。その他のplatformでは、
下記のsource buildを使用する。v1.5.0の配布binaryには、三file import／same-process
Human reviewに加え、dedicated read-only diagnostics、bounded browser `fsck`
（いずれもv0.3.0で導入し、v1.5.0でも変更なし）、任意の`--archive-root`起動flag指定時のみ
有効なbounded read-only archive listing（v0.6.0で追加）、および認証付きbounded archive
export／empty-target restore API（v0.7.0で追加）と、v0.8.0のproject-page browser controlが含まれる。
complete Creator sessionの**非公開の記録を保存（JSON）**は、操作時に既存の認証付きdetail endpointを
改めて読み、`{"state":"complete","report":{...}}`を保存する。pending／incompleteでは表示せず、
再取得した記録の検証に失敗した場合はdownloadしない。理由、`generation_note`、annotation／pin、internal ID、
source lineageを含み得る非公開の記録であり、public bundle、repository backup、CLI JSON documentとは別である。

Use a Rust toolchain compatible with the workspace MSRV, then run these
commands from the repository root:

```bash
cargo +1.88.0 build --release --locked -p synapse-cli

./target/release/synapse init "$HOME/SynapseGit/demo"
./target/release/synapse serve \
  --project "demo=$HOME/SynapseGit/demo" \
  --label "demo=Demo project"
```

binary versionは`./target/release/synapse serve --version`で確認できる。

The repository directory must exist before startup. It may contain a valid
SynapseGit repository or be empty; `synapse serve` initializes an existing
empty directory. A nonempty nonrepository, missing path, or nondirectory is
rejected without writing repository files. The tagged v0.6.0 binary and a current source build can
create a session from the project page. The CLI can use the same repository
path before starting the application or after stopping it; run
[`creator-run`](../../docs/usage_guide.md#手書きjsonなしのlocal-creator-pilot)
only while `synapse serve` is not running for that project.

The process prints an origin such as `http://127.0.0.1:8787`. Open that exact
URL in a browser. Press Ctrl-C in the terminal to stop it. The browser session
token is generated in memory and injected into the served application; it is
not printed in the URL or accepted as a query parameter.

On Linux and macOS, closing the terminal (SIGHUP) or SIGTERM, which
`kill PID`, service managers, and test harnesses send, stops it the same way
as Ctrl-C. It stops accepting connections and waits up to 10 seconds for open
requests. A second Ctrl-C, SIGTERM, or SIGHUP ends that wait, but repository
work that has already started always finishes first; the server prints a line
while it waits for either. A review still waiting for a decision stays
incomplete with its proposal saved, as on any restart, and the server prints
how many there were: after restarting, open each such session and choose
**この提案を新しいセッションでレビューする** (Review this proposal in a new
session). The repository is closed, so no `refs.sqlite3-wal` or
`refs.sqlite3-shm` remains. A stop
requested while the server is starting takes effect once it has started.

SIGHUP is a stop request even when the server was started with `nohup`, so
closing the terminal also stops a server started as `nohup synapse serve … &`.
To keep it running after the terminal closes, run it inside `tmux` or
`screen`, start it with `setsid` on Linux, or run it under a service manager.

`kill -9` (SIGKILL), a crash, or a power loss cannot close the repository, and
`synapse present export` then refuses it with `read_only_source_busy`. Do not
delete those files: they can hold committed Ref updates, such as a review's
proposal. When they were left by this repository's own process, keep every
program that uses the repository's database stopped (SynapseGit processes, any
SQLite tool, and a service manager that could restart the server) through the
copy, the `fsck`, and any undo. Copy `refs.sqlite3` with every
`refs.sqlite3-*` file to a safe place, then follow
[If export says the repository is busy](../../docs/creator_workflow.en.md#if-export-says-the-repository-is-busy)
to run `synapse fsck <repo>` and check its result. If they came from copying
or restoring files by hand, do not run `fsck`; the same section says what to
do instead.

`--project KEY=PATH` may be repeated. Keys must match
`[a-z][a-z0-9-]{0,63}`; duplicate keys and duplicate canonical paths are
rejected. `--label KEY=LABEL` is optional. The default port is `8787`; select a
different loopback port with `--port PORT`, or use `--port 0` for an
OS-selected development port.

```bash
./target/release/synapse serve \
  --project "mural=$HOME/SynapseGit/mural" \
  --project "restoration=$HOME/SynapseGit/restoration" \
  --port 8788
```

In builds newer than v1.5.0, `--open` opens the printed origin in the default
browser once the server is listening. The process looks for `open` on macOS or
`xdg-open` on Linux only in the absolute directories listed in `PATH`; empty
and relative entries, which would mean the folder the server was started from,
are skipped. It starts the opener directly, without a shell, with the origin as
its only argument; the session token is never passed. The opener runs in its
own process group, so Ctrl-C in the terminal stops the server without
interrupting a browser that the opener started, and the server does not wait
for the opener before serving. If the opener is missing or exits with an error,
the process prints `Could not open a browser; open <origin> yourself.` and
keeps serving. On other platforms `--open` always prints that line.

Starting with no `--project`, `--label`, or `--import-root` (for example, just
`synapse serve` or `synapse-local`) starts no server. In builds newer than
v1.5.0 it prints, on stderr, what the application is for, that the project
folder must exist and that an empty folder becomes a new project, an example
command with `$HOME` left unexpanded that also sets `--archive-root` and
`--open`, that `--archive-root` (an existing folder outside the project folder)
turns on backup export and restore on the Maintenance (管理) tab, that the
same command is needed on every start, how to add `--label`, and `--help` for
all options. The exit status stays 1, so scripts and AI agents can
still tell that no server started. A `--label` or `--import-root` without its
`--project` keeps the one-line error
`at least one --project key=path registration is required`.

### Record and revisit a Human Decision (v0.8.0)

![Decision form with rationale byte count and described Adopt, Reject, and Defer choices](../../docs/assets/synapse-local/decision-review.png)

After creating a Proposal, inspect the three inputs and the byte-identity
limitations on its session page. The decision area explains each choice:

| Choice | Recorded outcome |
|---|---|
| Adopt | Select the supplied AI output unchanged |
| Reject | Record that the AI output is not adopted |
| Defer | Record that adoption is deferred; the AI output is not selected |

Write an optional rationale. The counter uses UTF-8 bytes, so Japanese text can
reach the 5000-byte limit before the 5000-character HTML limit. Oversized text
is marked invalid before confirmation or a request. Choosing a disposition
opens a confirmation with the project key, session, and outcome. Canceling
sends no decision and retains the rationale. While submitting, the form holds
its inputs fixed; a failed request restores the controls and preserves the
text. It does not automatically retry.

After a successful decision, **記録した判断** shows the outcome and the recorded
rationale. Newlines are preserved, markup is escaped, and an empty rationale
has an explicit empty state. This is the text returned by the verified local
report, which can include a CLI-supplied default; displaying it does not verify
its claims or establish who authored the text. The completed summary is also
available without JavaScript. It is a localhost read view, not a new public
publication of source-private rationale.

All three choices complete the single decision flow. **Defer does not allow
changing or reopening that session's decision in this Pilot.** Pending review
still requires the same server process, and restart recovery is unchanged.
These review and rationale display improvements are included in tagged v1.5.0.

### Check selected files before import (v0.8.0)

![Selected files with local previews, sizes, and clear controls in the actual import form](../../docs/assets/synapse-local/import-preview.png)

In **Creator session を開始**, choose the Original, Current, and caller-supplied
AI output files. Each card shows the selected name and exact byte size. A
local preview and decoded pixel dimensions appear for displayable rasters.
**選択を解除** clears just that role and returns focus to its file chooser.
The summary shows how many of the three files are selected and their total
size. File selection and previewing do not send an API request or save data.

Creator name and Subject label show their UTF-8 byte counts as you type. For
example, 100 copies of `あ` occupy 300 bytes; 101 copies exceed the Creator
name limit. Oversized text or a file larger than 64 MiB gets immediate inline
feedback and blocks submission until corrected. The existing server and
multipart limits still apply independently. In a current source build, while
a selected file's location metadata is being checked, the create button is
disabled and a note beside it says so; it is enabled again when every selected
file has been checked, and nothing is submitted automatically. A message from
an earlier submission stays in place meanwhile.

Preview eligibility uses a short PNG/JPEG/GIF/WebP signature check followed
by browser decoding, not the filename or browser-supplied MIME type. SVG,
other opaque data, empty files, and damaged rasters are never forced into an
inline preview; a preview failure does not reject their import. These are
local viewing hints, not server-verified evidence. The actual upload still
submits unchanged bytes through the existing authenticated multipart route.

Select **Proposalを作成** to start the import. Inputs and file-clear buttons
are disabled while the request is pending. A failed request restores those
controls and preserves the selection; it is not retried automatically. In a
current source build, a request that gets no response at all, for example
because the server stopped, says in the page language that SynapseGit Local
cannot be reached, instead of the browser's own error text. After a change
such as this import or a decision, it asks you to check whether the change
took effect before trying again, and the input stays on the page; after a
read, such as loading an image, it asks you to reload.
Replacing or clearing a file, resetting the form, or leaving the page releases
its preview URL. This preflight UI requires JavaScript and is included in the
tagged v1.5.0 binary.

### Suggested session and archive names

In releases after v1.5.0, the Import form's session name and the Archive
export form's archive name start with a suggested name that you can change.
The session name is `session-YYYY-MM-DD-N` with the smallest `N` from 1 that
no creator-session Ref in the project uses. The archive name is
`<project key>-YYYY-MM-DD`, then `-2`, `-3`, and so on while an entry with that
name exists directly under the archive root. A long project key is shortened,
without a trailing hyphen, so the name fits 64 characters.

The date is this device's date. The server never reads a date from the
browser. It prepares one suggestion for each of yesterday, today, and tomorrow
in UTC, which covers every time zone, and the page uses the one for the
device's date while the field still holds the server's suggestion. If the
device's date is none of those three, the field keeps the suggestion for
today's UTC date. Session suggestions come from the Ref snapshot the page
already reads. Archive suggestions only check whether each name exists, trying
up to 100 names per date (300 in all). If every name for the device's date
is taken, or the archive root cannot be checked, the field is empty and the
hint is hidden.

A suggestion is computed when the page loads and reserves nothing. If you type
the name of a session in the project's session list (up to 200), the form says
so and does not send it. The server still refuses a session or archive name
that is already in use when you submit, and a taken archive name is reported
as such in the form. The restore form's archive name stays empty; copy it from
the Archives list. The derive and re-review forms and the Inbox session field
are unchanged.

### Inspect image details before deciding (v0.8.1)

![Current and AI output in the actual localhost image comparison dialog](../../docs/assets/synapse-local/image-comparison.png)

On a pending or completed creator session, select **画像を拡大して比較** after
at least two images finish loading. The dialog starts with Current and AI
output when both are displayable. Each pane can select Original, Current, or
AI output; unavailable roles remain disabled. Panes sit side by side on wide
screens and stack on narrow screens.

Choose **全体を表示**, **100%**, or **200%**. Fit shows each image in its own
pane without distorting its aspect ratio; it does not imply a shared physical
scale. At 100%, one browser-decoded image pixel occupies one CSS pixel. At
200%, that size doubles. Scroll each enlarged image independently with the
mouse, touch, or arrow keys after focusing its image region. **閉じる** or
Escape returns focus to the comparison button. Closing and reopening resets
to fit view. No decision is submitted by these controls.

When the selected decoded images have the same width and height, select
**重ねて表示** to put A below B in one shared scroll area. **画像 B の不透明度**
accepts every integer from 0% through 100% and starts at 50%; it multiplies B's
existing alpha, so transparent pixels remain transparent. The view uses the
common top-left origin only. A dimension mismatch leaves side-by-side viewing
available and explains why overlay is unavailable.

This is manual visual inspection, not registration, difference analysis, or
proof of physical change. The viewer reuses the same authenticated, revocable
Blob URLs as the image cards and performs no additional API request. Only
successfully decoded inline PNG/JPEG/GIF/WebP responses enter it. Other media
retain their download-only behavior; corrupt or unsupported raster data shows
an error on its card. Comparison is unavailable without JavaScript and does
not add evidence access or recovery to incomplete sessions. The comparison
dialog is included in the v1.5.0 tagged binary.

### Review an interrupted or deferred proposal again

After a restart, an incomplete session whose recorded proposal can be verified shows its three images and the generation note recorded with the proposal read-only, and offers **この提案を新しいセッションでレビューする**. A complete `Defer` instead offers **保留した提案を改めて判断する**. Both routes open a confirmation page with the fixed source heads and make a fresh session from the recorded images; neither resumes or changes the source decision. A changed source is rejected at creation time. The private relationship survives archive export and restore, but public profile v1 export and the sidecar form refuse these sessions.

### Enable a project import inbox

`--import-root KEY=PATH` may be repeated for registered project keys. The
server canonicalizes each existing directory at startup and rejects overlap
with any repository, archive root, or other inbox root. A producer writes
`PATH/<slug>/original`, `current`, and `ai-output`, then writes strict
`manifest.json` last using the versioned schema at
[`spec/application/import-inbox/v1`](../../spec/application/import-inbox/v1/manifest.schema.json).
The browser supplies only the logical slug. It can preview and edit metadata
after the service has opened the root, candidate, and leaf names without following links and copied verified bounded regular files into private
process staging; proposal creation reads those staged bytes and never rereads
the inbox. Returning to the list discards that staging immediately. Inbox contents and metadata are caller-supplied, not execution
evidence, and no decision is made until the browser records an explicit Human
Decision.

`synapse inbox put INBOX SLUG ORIGINAL CURRENT AI_OUTPUT --subject LABEL --creator NAME`
writes such a candidate from the command line or an AI agent. It copies the
files under the fixed names above, records their sizes and SHA-256 digests,
and publishes the candidate directory without replacing an existing slug. It
opens no repository and records no decision, so it can run while this service
is running. See the [CLI reference (Japanese)](../../docs/cli_reference.md).

```bash
mkdir -p "$HOME/SynapseGit/inbox"
./target/release/synapse serve \
  --project "demo=$HOME/SynapseGit/demo" \
  --import-root "demo=$HOME/SynapseGit/inbox"
```

### Enable archive maintenance

`--archive-root PATH` is optional and may be given at most once. It enables
the tagged v0.6.0 read-only archive listing view
(`GET /archives` plus a dashboard section), which bounded-scans the
directories directly under `PATH` and reports each as `valid`, `invalid`, or
`staging_or_unknown`. `PATH` must already exist and be a directory at
startup; a missing or non-directory path fails startup rather than starting
with an empty listing. Without `--archive-root`, archive listing always
returns an empty list — this is the same as a configured-but-empty root, so
the response alone cannot distinguish "not configured" from "configured but
empty".

On the tagged v1.5.0 binary, the same option also enables the archive export
and empty-target restore APIs and sets `archive_export=true` and
`archive_restore=true` in each project capability response. Without it, export
and restore requests fail before job reservation with `service_unavailable`.
v0.8.0 also renders project-page archive controls when that capability is
enabled. Its restore form is only shown for the open project while its displayed
Refs and reflog are empty. The browser cannot select a path or another target:
it submits the typed slug, exact target key, and explicit empty-target boolean
to the existing API, asks for confirmation, and polls its operation. On success
the page remains in place to show the creator-report equivalence reminder and a
link that explicitly reloads project history.

```bash
mkdir -p "$HOME/SynapseGit/archives"
./target/release/synapse serve \
  --project "demo=$HOME/SynapseGit/demo" \
  --archive-root "$HOME/SynapseGit/archives"
```

## Browser archive round trip

Use separate registered repositories for the source and restore target. Stop
any process that owns either repository before initializing it, then create the
empty target with the documented CLI spelling:

```bash
synapse init "$HOME/SynapseGit/restore-target"
mkdir -p "$HOME/SynapseGit/archives"
./target/release/synapse serve \
  --project "source=$HOME/SynapseGit/demo" \
  --project "restore=$HOME/SynapseGit/restore-target" \
  --archive-root "$HOME/SynapseGit/archives"
```

Open the source project and export a new archive through its Archive export
card. At the dashboard archive listing, manually copy the slug of an archive
whose state badge reads 目録は正常 in the Japanese interface or `valid` in the
English one (`valid` is the state value in the archive API); the restore page
does not populate or choose it for you. Open the `restore`
project. If it shows Refs or reflog entries, do not use it: initialize and
register another empty target. Otherwise enter that slug, type `restore` as the
target key, check the empty-target confirmation, accept the browser prompt, and
wait for the queued restore job to reach terminal `archive_restore` / `restored`
with `report_equivalence_required=true`.

The successful form disables its inputs and submit button to prevent a repeated
restore from replacing the result with an error. The success panel stays
visible. Follow its explicit history reload link. Then
stop `synapse serve` before opening either repository with the CLI, and write
the text reports to separate files before comparing them:

```bash
session="session-1" # Replace with the creator session recorded in the source.
synapse creator-report "$HOME/SynapseGit/demo" "$session" > source-report.txt
synapse creator-report "$HOME/SynapseGit/restore-target" "$session" > restored-report.txt
cmp source-report.txt restored-report.txt
```

Use the same session name. `creator-report` emits key/value text, so `cmp`
checks the documented report output directly. A failed restore
may have copied the same archive's exact object subset. Core remains the
authority for target emptiness, inventory, and source checks; only retry that
same archive when its documented exact-subset condition holds. The browser does
not resume, clean up, or recover a failed, unknown, or review operation.

There is deliberately no `--host` option. The executable always binds to
`127.0.0.1` and rejects foreign Host/Origin/forwarding headers. Do not expose it
through a reverse proxy or treat its process-local browser token as multi-user
authentication. The local OS user and filesystem permissions remain trusted.

## Local versus cloud deployment

This native application is the preferred UI delivery path for the current
single-user milestone. Its localhost API is not the public cloud API contract.

The separate [GCP CLI smoke deployment](../gcp/README.md) runs a private,
one-shot CLI job against disposable files and has no UI or HTTP endpoint. It
only verifies OCI/cloud packaging and does not deploy this localhost server.
Likewise, the public multi-tenant architecture remains an unimplemented
production target.

See the [localhost application architecture](../../docs/localhost_application_architecture.md)
for the trust boundary and remaining maintenance slices.
