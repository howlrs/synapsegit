# Creator workflow

[日本語](./creator_workflow.md)

[![A creator asks AI to prepare a candidate, compares the images and decides, then revisits the local decision history](./assets/creator-journey.en.png)](./assets/creator-journey.en.png)

_Concept illustration of preparation, human choice and the record. You can
ask an [AI agent](./ai_agent_guide.md) to handle the preparation commands._

This focused guide is for the v1.6.0 release binary. It explains the path
after the [15-minute mural tutorial](./tutorial/README.md): record your own
three images, keep optional private notes, make a Human Decision, and begin a
fresh review when another candidate is needed.

Install the release from the [installation guide](./install.md), then use the
[two commands in the README](../README.md#start-the-browser-yourself) to start
`synapse serve`. The [local application runbook (Japanese)](../deploy/local/README.md)
is an optional detailed reference. The browser interface is single-user and
serves only IPv4 loopback. The security limits are summarized in the
[privacy and trust summary](./security_model.en.md).

## A small first session

Suppose you want to try a warmer sky in an illustration. Set aside the original sketch, the current working image and the AI variation, then ask your agent to prepare the comparison. [Copy a request for your own images](./ai_agent_guide.md#what-you-can-tell-an-agent)

In this illustrated example, the working image is on the left and the warmer candidate is on the right.

![A pencil points to the rider whose orange jacket is close in colour to the sunset in the second print.](./assets/creator-colour-review.png)

Look at the edge of the figure against the sky. If the warmer sky makes the figure hard to see, you can pin that spot, write “The figure disappears into the background” and choose Reject. When you have another colour variation, start a new candidate from this completed record to compare it with the same sketch and working image.

## Record a proposal and optional generation notes

On a project's **Import** page, create a new session with a session name, display name,
and exactly three files: Original, Current, and an AI-attributed output. The
output is a file you supply. SynapseGit does not call a model or verify that a
model generated it. Selecting a file does not upload it.

Since v1.6.0, the session name starts as an unused
`session-YYYY-MM-DD-N` built from this device's date, and you can change it.
If you type the name of a session in the project's session list, the form
tells you before anything is sent. The server still refuses a name that is
already in use when you submit.

You may add a user-declared tool, generation model, prompt, and creative
intent before creating the Proposal. **Tool used** and **Generation model**
are shown side by side without expanding anything; open **Prompt and intent
(optional)** for the other two. A derived session that receives a new AI output
uses the same form.

- **Tool used** is the tool, product, or service you used to make the AI output.
- **Generation model** is the model that generated this AI output. It may
  differ from the model of the AI agent you work with, or from the product name.

Leave anything you do not know blank instead of guessing. You can record only
the tool, and you can still import and decide with both left blank. If several
models were involved and no single one can be named, do not pick one; write
what you know under Generation model or Intent.

These notes are optional and immutable after saving; they do not prove model
execution or authorship, and they do not guarantee reproduction. Limits are
UTF-8 bytes:

| Field | Limit |
|---|---:|
| Tool | 300 |
| Model | 300 |
| Prompt | 8,192 |
| Creative intent | 2,048 |
| Serialized generation note | 16 KiB |
| One image / all three images | 64 MiB / 192 MiB |

The project overview lists at most 200 unverified summaries, with pending
reviews first and then recent Ref updates. Open a session page or run `fsck`
to verify a record; notes and rationales are not shown in the overview.

### How the tool and generation model are recorded

From v1.3.0, following [#237](https://github.com/howlrs/synapsegit/issues/237),
Tool used and Generation model are outside the collapsed section, with an
explanation of how they differ.
Release binaries up to v1.2.0 keep all four fields inside the collapsed
**Proposal generation note (optional)** section. The stored format
(`creator-generation-note-v1`), the field limits, `user_declared` attribution,
the binding to the AI output, CLI, Inbox, and API input, archive and restore,
and public bundles are unchanged. CLI and Inbox JSON use the same meaning for
`tool` and `model`, and both stay optional.

- Neither the generation model nor a "known / unknown" choice is required for
  now. Some tools do not disclose a model ID, and requiring one could invite
  guesses or placeholder values.
- A blank field or a record without a note means "not recorded". It is not
  treated as evidence that the model was unknown.
- Whether this layout changes how often the model is recorded, or how much
  effort entry takes, has not been measured.

These are conditions for later work, not implemented features:

- If model information explicitly supplied by the generating side is offered as
  a suggestion, show its source and that it is unverified external
  information, and apply it only when the person confirms it. Do not infer it
  from the operating agent's own model name or from fixed internal values, and
  do not treat file metadata as evidence that a model ran.
- Generation notes written in an existing Inbox manifest keep the current
  contract. New metadata extraction or automatic suggestions are a separate
  question.
- Making the model required is not the default goal. Reconsider it, together
  with the entry burden, only if cases continue where someone knew the model
  but did not write it down and later could not confirm the source. A blank
  rate alone cannot tell "unknown" apart from "forgot to write".
- Storing an explicit "unknown" state would need a contract that distinguishes
  it from "not recorded", compatibility with older readers and archives, and
  consistent GUI, CLI, Inbox, and API handling, designed separately. Do not add
  a reserved word such as `unknown` to the free-text `model` instead.

## Open an older session by name

The project dashboard keeps its 200-summary limit. To open a session outside
that list, use **Open a session by name** and enter its exact session name.
Names are case-sensitive strict slugs: 1–64 characters, beginning with a
lowercase letter and using only lowercase letters, digits, and hyphens. This
opens one exact session; it does not search or enumerate more sessions. A name
that does not exist follows the usual session-not-found error path. JavaScript
is required for this control. Without it, the dashboard remains readable but
cannot open an older session by name.

The CLI can attach the same private note with a UTF-8 JSON file. For example,
save `{"tool":"image editor","model":"model-a","prompt":"Restore the blue area","intent":"Compare a restrained option"}`
as `generation-note.json`, then run:

```sh
synapse creator-run /path/to/repository session-1 original.png current.png candidate.png \
  --subject "My work" --creator "My display name" --decision defer \
  --generation-note-file generation-note.json
```

The file is parsed and validated before the repository is opened. `--decision`
is still required in this invocation; the CLI does not resume a Human Decision
later. Protect the note file, repository, and ordinary archive as private data.

## Pin an image and make the Human Decision

During a pending review, choose a displayable image and add up to ten private
decision pins. You can position a pin by pointer, keyboard, or integer
coordinates. Each pin permits up to 200 UTF-8 bytes. The overall JSON request,
including pins and rationale, is limited to 8,192 bytes.

Add an optional rationale, read the displayed outcome, and explicitly confirm
one decision:

- `adopt` selects the candidate;
- `reject` keeps the base state; and
- `defer` completes the decision while postponing selection.

Pins and rationale are saved with that one Human Decision. There is no
per-pin adoption, partial adoption, or editing/reopening of the same session.
Pending review authority is process-local: after a restart, do not recreate it
from values displayed in the browser.

From v1.4.0, `annotations` and each element of its `pins`
array must be JSON objects. A malformed pin request is rejected before it
consumes the pending review, so the person can correct the request and decide normally.
Since v1.6.0, the whole decision request must be a JSON object as well.
If an older stored extension has an unsupported or malformed pin shape, its
pins are unavailable, while the verified decision itself stays readable.

The completed page shows the notes, rationale, and pins. Its **Save private
record (JSON)** control fetches the existing authenticated session-detail endpoint again
and downloads the fresh native complete response unchanged:
`{"state":"complete","report":{...}}`. It is shown only for a complete
session; it is absent while a review is pending or incomplete, and it produces
no file if the fresh verification fails. The response can contain private
rationale, `generation_note`, pins or annotations, internal identifiers, and
source lineage when present. Keep it private. It is neither a public bundle nor
a repository backup, and it is not interchangeable with the CLI JSON document.

The CLI report also
shows generation notes and valid pins:

```sh
synapse creator-report /path/to/repository session-1
```

From v1.4.0, each generation note field has its own line,
such as `generation_note_tool="..."`, and `decision_pins_private=<count>` is
followed by one tab-separated line per pin: role, x, y, and the quoted note.
v1.3.0 and earlier print the note as `generation_note_user_declared` and the pins as
`decision_pins_private`, each on one line in Rust's internal notation.

The built-in image comparison is manual viewing only. It can show two images
side by side or overlay equal decoded dimensions, but performs no registration,
pixel difference analysis, EXIF inspection, or visual similarity judgment.

## Try another candidate or review one again

From a completed Adopt, Reject, or Defer session, choose the option to try
another candidate. SynapseGit reuses the verified exact Original and Current
bytes in the same project, takes one new candidate image, and starts a fresh
session with a new identity, Refs, and Human review. It does not copy the old
generation notes or rationale. An adopted AI output does not become Current,
and reuse does not establish a new observation or prove a shared physical
subject.

An interrupted proposal that can be verified, or a completed Defer, can also
start a separate fresh review using its recorded three images. The page of
such an interrupted session also shows the generation note recorded with its
proposal. The old decision stays fixed. Source lineage is private and
survives ordinary archive export and restore. The frozen public v1 format
refuses a reused or re-review session, including a whole-project export
containing one; select a complete, non-derived session with `--session` for a
compatible existing v1 export.

For a Defer re-review, the confirmation and new-review page show the original
generation note, Defer rationale, and decision pins as reference only. They
are not copied into the new decision. In both interrupted and Defer flows, the
service refuses to create the new session if the confirmed source head has
changed. If it cannot read the fixed source record, the UI reports that fact.

### Next stages and several candidates

To continue from an adopted result after further work, capture or export the
new image as Current and create a new session with the normal three-file
import or `synapse inbox put`. In v1.0 the link to the previous session is not
recorded; recording it is planned after v1.0
([#178](https://github.com/howlrs/synapsegit/issues/178)).

When you generate several candidates at once, create one session per
candidate and decide each one: use "try another candidate" when Original and
Current stay the same, or one `synapse inbox put` per candidate from an AI
agent. There is no single review that chooses among several candidates.

### Compare several candidates

![Original, Current, and two AI candidates of the synthetic mural shown at the same size on the comparison page](./assets/synapse-local/candidate-comparison.en.png)

_Captured in v1.6.0 with the synthetic tutorial images. The second candidate is a recoloured copy made for this screenshot._

Since v1.6.0, a session page shows "Compare N candidates with the
same Original and Current" when other sessions record the same Original and
Current. The comparison shows the shared Original and Current in the same grid
and at the same size as each candidate's AI output. Open a candidate by its
session name to record Adopt, Reject, or Defer as usual. The page only
displays: it changes no records, picks no candidate, and performs no
registration or difference analysis. Which sessions appear together comes
from the session list overview and is not verified; each image is loaded after
its own session's record is checked. The opened session is compared with at
most 200 sessions in the session list, and at most six candidates are shown,
the opened session first. When more match, the link says "(6 of N shown)" and
the page names the others below the images.

## Bring in a script-output candidate through Inbox

Start the local service with `--import-root PROJECT=INBOX` only when you have
an appropriate local producer. The producer writes three images to
`INBOX/<slug>` and writes the strict manifest last. The browser sends only the
logical slug, previews the manifest-last candidate, and requires confirmation
before it begins a Proposal from retained bytes. Closing that confirmation
discards the process-private staging. Inbox does not make the producer or its
output trusted, and it does not invoke a model.

From v1.4.0, one Inbox page handles candidate selection,
return to the list, and Proposal creation one request at a time. The relevant
controls stay disabled while a request is pending and become available again
after a request failure. This prevents a later response from replacing the
candidate under review. If the Proposal outcome is uncertain, check the session
history before trying another import.

From the command line or an AI agent, `synapse inbox put` writes such a
candidate without opening a repository or recording a decision. A person still
reviews the candidate and decides in the browser. This is the default path when
an AI agent operates the CLI for you.

For a concrete photo-to-Inbox and completed-decision example, see the
[Starry Night painting case](./examples/starry-night/README.md). At its pinned
v1.0.0 revision, five Human `adopt` decisions and a public bundle are present.
Adopt selects the recorded proposal bytes; it does not claim a physical painting
followed the map.

## Record a physical work with photographs

For a painting or other physical work, use one session per proposed stage:
Original is the before-work reference photo, Current is the photo taken before
that stage, and AI output is the proposed stage map. Never promote a photo of
the creator's result to AI output; after capture, it can be Current for the
next stage. `adopt` selects the supplied proposal bytes unchanged. It does not
certify physical guidance, outcome, a modified output, or a physical change.

Capture the whole work front-on at each stage boundary, with repeatable distance
and lighting. Before recording, apply EXIF orientation and make a separate copy
with GPS metadata removed; keep the original private. Phone correction and
light can change apparent values. SynapseGit checks recorded byte identity, not
visual similarity or physical change. If a boundary photograph is missing, use
the closest earlier Current only with an explicit note in the generation-note
intent. Stage continuity is not yet recorded across sessions ([#178](https://github.com/howlrs/synapsegit/issues/178)).

The [developer-led Starry Night case](./examples/starry-night/README.md) is a
concrete v1.0.0 example, not an independent participant study or customer result.

## Prepare public text separately

[![Private prompts, decision reasons and image notes stay separate from freshly written public title, work description and creator credit](./assets/private-public-notes.en.png)](./assets/private-public-notes.en.png)

_Concept illustration. Writing public text does not copy private notes or
share anything; sharing remains a separate step._

For one complete, non-derived session created with the normal three-file
import, the project page can create a public-text `presentation.toml` from
empty author-supplied fields. It does not copy private notes, pins, prompts,
or rationales. Downloading the file makes no Core or Ref write and does not
create, upload, or share a bundle. Follow the [public-text workflow](./presentation_sidecar.en.md)
for limits and the separate bundle command.

## Put a damaged record back

When `synapse fsck` or the localhost pages report an integrity problem, SynapseGit stops new recording and stops showing the sessions of that repository, so that a record that may be damaged is never shown as correct. A failing disk or a sync tool conflict can cause this.

If you have a good copy of the damaged data, you can put back just that data.

1. Stop whatever uses the repository, including `synapse serve` and any sync tool.
2. Run `synapse fsck REPO`. Its `issue:` lines show what is damaged.
3. Run `synapse repair` with the copy as `--from`. You can give several, in any of these three forms:

    ```bash
    synapse repair REPO --from ./archives/2026-11-01      # an archive from synapse export
    synapse repair REPO --from /Volumes/backup/REPO       # a copy of the repository
    synapse repair REPO --from ./images/original.png      # the file you imported
    ```

4. Read `repaired=<restored> remaining=<left>`. With `remaining=0` and exit code 0, the repository works as before.

Only data whose content hash exactly matches the record is used. An image you edited or exported again is different data, so it is not used. Decisions, reasons, history, and Refs do not change, and no new record is created. The damaged file is not deleted: it moves to `cas/quarantine/`. Data whose deletion is recorded by a Tombstone is not brought back. The copies you give are checked for such records too: if one is found, the data is not restored and a `warning:` says so. If that deletion is real, add its record as the `repair` section of the CLI reference describes. If a damaged Record has no copy, it might be such a deletion record, so nothing is restored; if a `warning:` says so, give a copy of that Record. If a deletion record is gone from the repository with no trace and is not in your copies either, SynapseGit cannot see it and may bring that data back.

Without a good copy, the data cannot be put back. A damaged `refs.sqlite3` is also outside `repair`: use `synapse restore` from an archive into a new repository. To be ready for both, save a `synapse export` archive somewhere else at each milestone.

## If export says the repository is busy

`synapse present export` reads the repository's Ref database, `refs.sqlite3`, only while no SynapseGit process has it open. While one does, SQLite keeps `refs.sqlite3-wal` and `refs.sqlite3-shm`, or `refs.sqlite3-journal`, beside it, and export stops with `read_only_source_busy`. These files can hold committed changes that are not yet in `refs.sqlite3`, such as a review's proposal. Never delete them by hand.

1. Stop every program that uses the repository's database, and run the export again. That means SynapseGit processes, including `synapse serve` and commands that only read the repository, any SQLite tool, and a service manager that could restart the server. On Linux and macOS, Ctrl-C, SIGTERM, or SIGHUP (closing its terminal) closes `synapse serve` cleanly. It waits up to 10 seconds for open requests. A second Ctrl-C, SIGTERM, or SIGHUP ends that wait, but repository work that has already started always finishes first. A review still waiting for a decision is kept as incomplete with its proposal saved, and the server says how many there were. After restarting, open each such session and choose **Review this proposal in a new session** (see [Try another candidate or review one again](#try-another-candidate-or-review-one-again)).
2. If the files are still there while none of those programs runs, check where they came from. Continue only if this repository's own SynapseGit process stopped abruptly: `kill -9`, a crash, or a power loss.
3. Keep every program from step 1 stopped from now until you finish: through this copy, the `fsck`, and any undo in step 5. Copy `refs.sqlite3` together with every `refs.sqlite3-*` file to a safe place.
4. Run `synapse fsck <repo>` once. It opens and closes the repository normally, so SQLite moves the committed changes into `refs.sqlite3`, or undoes an unfinished change kept in `refs.sqlite3-journal`, and removes the files. `fsck` never creates a repository: a mistyped path fails with `repository_not_found`.
5. Check the result, in this order. If `fsck` fails or does not print `issues=0`, stop there and run nothing else on the repository. Only after `issues=0`, run `synapse creator-list <repo>`: it must list the sessions you expect, and a review that was waiting for a decision is listed as incomplete. If it does not, stop there too.

   If either check stopped you, put the saved files back. First remove `refs.sqlite3` and every `refs.sqlite3-*` file now in the repository. Then copy, not move, the saved `refs.sqlite3` and `refs.sqlite3-*` files from step 3 back into it, so the saved copy stays intact and no new file is left beside the old database. Then restore a `synapse export` archive into a new repository with `synapse restore`, or ask for help. The `fsck` hint to run `synapse repair` does not apply here.
6. Run the export again.

If the files came from copying or restoring a repository by hand, for example a `refs.sqlite3-wal` taken from another copy, do not run `fsck`: SQLite would apply that file to this database without an error and replace its Refs. Restore a `synapse export` archive into a new repository with `synapse restore` instead, as for a damaged `refs.sqlite3` in [Put a damaged record back](#put-a-damaged-record-back).

## What stays private

Ordinary Core archives retain generation notes, decision pins, and fixed
private source lineage along with the repository history. A public bundle has
a different boundary: it excludes those private notes and raw assets, but it
can still contain identifiers and author-supplied public text. Read the
[privacy and trust summary](./security_model.en.md) before distributing an
archive or copying a bundle outside your control.

For contract details, use the [generation-note specification](../spec/application/creator-generation-note/v1/README.md),
[decision-pin specification](../spec/application/creator-decision-pins/v1/README.md),
[source-lineage specification](../spec/application/creator-source/v1/README.md),
and [reuse-source specification](../spec/application/creator-reuse-source/v1/README.md).
The [CLI reference (Japanese)](./cli_reference.md) is the command and error
reference.
