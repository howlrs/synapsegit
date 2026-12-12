# SynapseGit CLI reference

`synapse` is a local interface for object ingestion, Ref updates, integrity checks, directory archive round trips,
and one bounded single-creator Pilot. It is not a network client or production authorization boundary. The Rust
workspace provides process-local authenticated AI and admitted-proposal-bound narrow Human routes
in `synapse-application`, plus `synapse-core::CreativeAiRuntime` and `HumanDecisionRuntime`.
`creator-run` uses both routes internally with fixed local Pilot identities, a prepared Executor, and a
caller-supplied AI output; it is not a general proposal／decision publication API or real-user authentication.
The workspace also provides `synapse-projection::SqliteProjectionStore`. `creator-report` uses it for one
bounded session timeline and byte-identity lineage, but the CLI has no general projection rebuild or query command.
`synapse present` reads completed creator history and generates a local, derived publication
bundle. It does not change Core commands or turn `synapse export` into a presentation export.

AIエージェントからCLIを使う場合の規則と手順は、[AIエージェント向けガイド](ai_agent_guide.ja.md)にまとめている。

Status: **implemented at Core v0.1; formats frozen for v1.x**

## Build and help

```bash
cargo build -p synapse-cli --locked
target/debug/synapse --help
target/debug/synapse --version
```

`cargo run` 経由では `--` を挟む。

```bash
cargo run -p synapse-cli -- --help
```

成功は exit code 0、全 error は現在 exit code 1。error は stderr の先頭に `<code>:` を付ける。
usage error の場合は usage 全文も stderr に出す。次の操作がmessageに含まれない主なerror（`creator_session_exists`、
`creator_session_incomplete`、`creator_session_not_found`、`fsck_failed`、入力fileを開けない`storage_error`）では、
2行目に`hint: `で始まる案内を1行出す。1行目のcodeとexit codeは変わらない。
stdoutの読み手が先に閉じた場合（`| head`など）は残りの出力を捨て、commandは本来のexit codeで終了する。
それ以外のstdout書き込み失敗は`storage_error`である。`synapse present`も同じである。

`synapse COMMAND --help`、`synapse COMMAND -h`、`synapse help COMMAND`は、そのcommandのusageと短い説明を
stdoutへ出してexit code 0で終了する。commandは実行しない（`synapse init --help`はrepositoryを作らない）。
`--help`／`-h`はcommandの後ろの引数のどこにあってもよい。例えば`synapse export <repo> --help`はarchiveを
書き出さず、`synapse restore <archive-dir> --help`はrepositoryを復元しない。optionの値の位置にある
`--help`／`-h`（`--rationale -h`など）は従来どおり値として扱う。その名前のpathを指定する場合は
`./--help`のように書く。
`--version`、`-V`、`version` は `synapse <package-version>` を stdout に出して exit code 0 で終了する。

## `synapse present` CLI

Release archives contain one regular `synapse` executable. `synapse-local` and
`synapse-present` are relative compatibility symlinks that preserve their
legacy invocation and version names; use `synapse serve` and `synapse present`
in new commands.

`synapse present`は既存CASをread-onlyで扱い、Ref SQLiteのstable private copyから取得した一つの
bounded Ref snapshotを使って、人向けとmachine向けのlocal publication bundleを同時に生成する。
Coreの`init`、`creator-report`、`export`を含む既存command、stdout／stderr、exit code、archive formatは
変更しない。

```bash
cargo +1.88.0 build --release -p synapse-cli --locked
target/release/synapse present --help
target/release/synapse present --version
```

```text
synapse present export <repo> <output-dir> [--session <id>]
  [--presentation <presentation.toml>] [--public]
  [--target <synapse|github> | --synapse | --github]

synapse present preview <bundle-dir>
```

`synapse present --help`、`-h`、`help`は上のusageをstdoutへ出してexit code 0で終了する。`export`と`preview`も、
後ろの引数のどこかに`--help`または`-h`という引数そのものがあれば、他の引数やoptionにかかわらず同じusageを
stdoutへ出してexit code 0で終了し、repositoryの読み取り、bundleの検証、出力先の作成を行わない
（`synapse present export <repo> --help`は`--help`というdirectoryを作らない）。その名前のdirectoryを
出力先・検証対象にする場合は`./--help`のように指定する。互換名`synapse-present`でも同じである。

`export` accepts `--locale en|ja` once. Omitting it preserves the frozen
English v1 bytes; supplying either value selects the identified localized v2
bundle and renderer profile, while `projection.json` stays the v1 semantic
projection. This container v2 is not the separate semantic projection v2
proposal tracked by #163. `preview` checks the locale/profile pair.

Replacing an existing destination with `--replace` requires Linux or macOS.
When the destination is absent, `--replace` uses ordinary atomic no-replace
creation wherever that export path is supported; if another file, directory,
or symlink appears before publication, it fails without overwriting it. When
the destination exists it must be a strict bundle with no extra files,
directories, `.git`, or symlinks. It stages beside the target and atomically
exchanges directories. After the exchange, the previous bundle is
deleted only if it is still the verified directory with exactly the strict
bundle inventory; files are removed by name and directories non-recursively,
so nothing else is deleted. If that check or a post-commit directory sync
fails, the previous bundle is kept at the printed `replacement_recovery_path`
(a hidden `.<name>.tmp-*` directory beside the bundle, which `git add` would
include) for manual review and cleanup. A sync problem is printed as
`sync_warning` and does not turn the committed exchange into an ordinary failure.

Replacement assumes one cooperative writer for the destination parent. Path
validation, inode rechecks, and atomic exchange narrow races but are not a
filesystem compare-and-swap guarantee against another process running as the
same user. Do not run concurrent exports to the same output directory.

### `export <repo> <output-dir> [options]`

source repositoryを作成せず、CAS、Refs、reflogへ書き込まずにbundleを新規生成する。export前に
`synapse serve`と同repositoryへ書く全CLI／processを停止する。Ref databaseはcheckpoint済みの
`refs.sqlite3` main fileで、最大512 MiBでなければならない。openerはsource SQLite connectionやread lockを
取得せず、source pathをSQLiteへ渡さない。main fileをprivate temporary fileへcopyしながらSHA-256を計算し、
copy後にsourceを再読して計算したSHA-256との一致を確認して、temporary copyだけをSQLiteでopenする。
`refs.sqlite3-wal`／`refs.sqlite3-shm`／`refs.sqlite3-journal`の存在、またはcopy中のsource変更によるdigest不一致は
`read_only_source_busy`でfail closedし、512 MiB超過は拒否する。LinuxとmacOSでは、`synapse serve`は
Ctrl-C、ターミナルを閉じたとき（SIGHUP）、SIGTERMのいずれでもrepositoryを閉じてから終了するため、sidecarは
残らない。処理中のrequestは最大10秒待つ。2回目のCtrl-C、SIGTERM、SIGHUPでrequestの待ちは終わるが、すでに始まったrepositoryの
処理は必ず最後まで終える。sidecarはcommit済みのRef更新を含むことがあるため、手で削除しない。このrepository
自身のprocessがSIGKILL、crash、停電で止まって残った場合だけ、`refs.sqlite3`とすべての`refs.sqlite3-*`を
先に安全な場所へコピーしてから`synapse fsck <repo>`を一度実行し、`issues=0`と`synapse creator-list <repo>`の
session一覧を確かめる。`fsck`はrepositoryを作成しない。手作業のコピーや復元で残ったsidecarなら実行せず、
archiveから`synapse restore`する。結果が違う場合の戻し方を含む手順は
[Creator操作ガイド](./creator_workflow.md#exportがrepositoryを使用中と報告したとき)を参照する。SQLiteがread用sidecarを
必要とする場合もtemporary copyの隣だけに作り、source repositoryには作らない。destinationはsource
repository自身またはその子directoryにできず、parentは既存のreal directory、destination自身は不存在で
なければならない。生成fileを同じparent内のstaging directoryへ書込み・syncした後、対応platformでは
atomic no-replaceで公開する。

destinationと`--presentation`のfileは、parentまでのpathにsymlinkを一つも含められない。macOSの`/tmp`と
`/var`（`mktemp -d`の作成先）もsymlinkである。相対pathはcurrent directoryの実体pathに結合して検査し、
検査前に入力pathを解決しない（解決後のpathにはsymlinkが残らず、検査の意味がなくなるため）。拒否時の
`unsafe_path`は、最初に見つけたsymlinkとそのlink先、解決できた場合は解決後のpathを示す。解決後の
pathが意図した場所であればそれを渡し、そうでなければ入出力をhome directory配下に置く。`preview`はparentまでのpathを
検査せず、bundle directory自体とその中のsymlinkだけを拒否する。

- CLIが発見するcomplete／incomplete creator sessionは合計最大100件で、超過は拒否する。
  `--session <id>`を指定しても、このrepository-wide discovery boundは緩和しない。
- `--session <id>`は一sessionだけを選ぶ。省略時はboundedに発見したcomplete sessionを対象にし、
  incomplete sessionはcomplete storyへ昇格させず状態だけを記録する。
- `--session`にincomplete session（例: `synapse serve`の停止時にレビュー待ちだったsession）を指定しても
  exit 0で、`sessions=0`・`incomplete_sessions=1`のbundleを作る。`story.md`の`decision present: true`
  （日本語rendererでは`decisionあり`）は、review開始時に作られるDecision Refが存在することだけを示し、
  人の判断が記録されたことは示さない。この文言はfrozen rendererの一部で変更できない。判断を公開するには、
  先に判断を記録してから再exportする（[Incomplete sessions](./publication_bundle.md#incomplete-sessions)）。
- target省略時は`--target synapse`。`--synapse`はそのaliasである。
- `--github`は`--target github`のaliasで、localの`target/README.md`等を作るだけである。
  GitHubへのupload、Git command、API call、network requestは行わない。
- target selectorは相互排他で、一つでも重複すれば`usage_error`になる。
- `--public`はbundleのvisibilityを`public`として明示選択するだけで、外部へcopyしない。省略時は
  `private_review`で、manifestは外部copy前のreviewが必要であることを保持する。
- `--presentation`はauthor-suppliedなpublic-facing textを追加する。source historyの検証済み事実へ
  昇格せず、`projection.json`では`author_supplied`として区別する。

v0.8.0では[localhostフォーム](presentation_sidecar.md)から同じsidecarを作成できる。
通常の3画像取り込みで作成したcomplete sessionが対象で、フォームはTOMLだけを出力する。
凍結済み公開形式v1は参照画像を再利用した派生sessionを表現できないため、
`export`は対象のcomplete reportに派生元があると`usage_error`で拒否し、bundle出力先を作成しない。
completeな派生を含む全件exportも拒否する。`--session`で通常sessionを選べば出力できる。
`--public`やauthor-supplied captionでこの制限は解除されない。既存v1 bundleの`preview`は継続できる。

最小の`presentation.toml`例:

```toml
title = "North wall conservation history"
summary = "A public explanation of the recorded alternatives and Human decision."
creator_display_name = "Conservation team"
proposal_agent_display_name = "Caller-supplied AI-attributed proposal"

[sessions.wall-1]
title = "First review"
public_decision_note = "We retained this direction for a later material test."
original_caption = "First recorded state"
current_caption = "State at review"
proposal_caption = "Alternative retained in history"
```

sidecarは64 KiB以下のregular UTF-8 fileに限定し、symlinkとunknown fieldを拒否する。stored Human
rationale、internal Actor ID、repository path、raw asset bytesはsidecarや`--public`の有無にかかわらず
出力しない。`public_decision_note`はsource rationaleの公開化ではなく、別途authorが供給した公開文である。

公開bundleにはsession名、disposition、selected role、OID／Refなど相関し得るidentifierが含まれ得る。
記録された`--subject`と`--creator`は自動公開しない。表示したい場合はsidecarに
`title = "Public work title"`と`creator_display_name = "Public creator"`をauthor-supplied textとして書く。
generation note、rationale、decision pinはprivateのままである。

bundle rootは次を含む。

```text
<output-dir>/
├── projection.json   canonical machine-readable semantics
├── story.md          escaped Human story
├── index.html        escaped, JavaScript-free static view
├── manifest.json     schema, target, visibility, source fingerprint
├── checksums.json    fixed inventory and SHA-256 digests
└── target/           target-specific layout; canonical semanticsを持たない
```

両targetのroot `projection.json`、`story.md`、`index.html`は同じ意味を持つ。`synapse` targetは
`target/public-projection.json`、`github` targetは`target/README.md`、`target/index.html`、
`target/projection.json`を追加する。raw imageやthumbnailはM0/M1 profileでは含めない。
machine-readableであることは学習許可を意味せず、training useは`prohibited`である。

成功時はdestination、target、visibility、projection digest、complete／incomplete session件数を
stdoutへ出す。`synapse present --version`は`synapse <package-version>`を出力する。
互換linkの`synapse-present --version`は従来どおり`synapse-present <package-version>`を出力する。

### `preview <bundle-dir>`

既存bundleの固定inventory、checksum、schema、canonical `projection.json`、manifestとのsemantic link、
target-specific copyを検証する。成功時はtarget、visibility、projection digestとlocal `index.html` pathを
表示するだけで、browser起動、source repository access、外部通信は行わない。

```bash
synapse present preview public-view
```

主なcompanion error codeは`usage_error`、`destination_exists`、`unsafe_path`、
`read_only_source_busy`、`repository_error`、`creator_report_error`、`projection_invalid`、
`bundle_invalid`、`storage_error`である。

## `synapse serve` CLI

`synapse serve`（互換linkでは`synapse-local`）はloopback-onlyのlocalhost UIを起動する。repository pathの規則、
複数project、`--archive-root`、`--import-root`、停止方法は[localhost runbook](../deploy/local/README.md#build-and-start)を参照する。

```text
synapse serve --project KEY=PATH [--label KEY=LABEL] [--archive-root PATH] [--import-root KEY=PATH] [--port PORT] [--open]
```

次の2点はv1.5.0より新しいbuildの動作である。

- `--project`、`--label`、`--import-root`をどれも指定しない場合（引数なしの`synapse serve`など）は、serverを起動せず、
  次の操作の案内をstderrへ出す。1行目は`synapse serve: no --project folder was given, so the server did not start.`
  （互換linkでは`synapse-local:`で始まる）。続けて、用途、folderが既に存在する必要があること、空folderが新しいprojectになること、
  `$HOME`を展開しないままの起動例（`--archive-root`と`--open`を含む）、`--label`の使い方、`--archive-root`（project folderの外にある既存folder）で「管理」画面のbackupのexport／restoreが有効になること、全optionを見る`--help`を示す。利用者のpathは表示しない。
  exit codeは従来どおり1で、scriptやAIエージェントはserverが起動しなかったことを判別できる。
  `--label`または`--import-root`だけを指定した場合は、従来の1行error
  `at least one --project key=path registration is required`を出す。
- `--open`は、originの行を表示した後、既定のブラウザでそのorigin（`http://127.0.0.1:PORT`）を開く。macOSでは`open`、
  Linuxでは`xdg-open`を`PATH`の絶対pathのdirectoryからだけ探す。空や相対のentryは起動時のfolderを指すため使わない。
  見つけたopenerをshellを介さず、originだけを引数にして起動する。session tokenや利用者入力は渡さない。
  openerは別process groupで動き、serverはその終了を待たずにrequestを受け付ける。openerが見つからない、または失敗した場合は
  `Could not open a browser; open <origin> yourself.`を1行出し、serverは動き続ける。その他のplatformでは常にこの1行を出す。
  `--open`は1回だけ指定でき、`--open=VALUE`は未知のoptionとして拒否する。

## Repository layout

`init`、または新規作成を仕様とする `creator-run` は、指定 root の下に次を作る。既存repositoryを
前提とする command（`put-*`、`build-tree`、`commit`、`update-ref`、`refs`、`fsck`、`repair`、`export`、
`creator-report`）はlayoutを作成しない。root、`cas/`、または`refs.sqlite3`がない、またはそれらの
種類が違う場合は`repository_not_found`で失敗し、`synapse init PATH`を案内する。CASの内部directoryや
SQLite schema／contentsの破損は既存repositoryのstorage failureとして、それぞれの検証errorで失敗する。
いずれの場合もcommandはlayoutを補完しない。

Finderの`.DS_Store`と`._*`、Explorerの`Thumbs.db`と`desktop.ini`は、OSがフォルダを開いただけで置く通常fileである。
どのOIDもこのpathを指さないため、`cas/objects/`以下にあってもobjectとしても破損としても数えず、archiveにも含めない。
同じ名前でも通常fileでないもの（directoryやsymlink）は不正なpathとして扱う。

```text
<repo>/
├── cas/
│   ├── objects/    immutable objects grouped by family and digest prefix
│   ├── quarantine/ damaged files moved aside by `repair`; created only when needed
│   └── tmp/        publication staging files
└── refs.sqlite3    mutable Refs and append-only reflog
```

layout は local implementation detail である。`cas/objects` や SQLite を直接編集せず、Core API / CLI を使う。
ProjectionStoreはrepository layoutの正本ではなく、callerが別path／connectionへ明示的に構築する
disposable derived indexである。

## Commands

### `init <repo>`

存在しないpathまたは空のdirectoryにrepository directory、filesystem ObjectStore、SQLite RefStoreを作成する。
`.DS_Store`、`._.DS_Store`、`Thumbs.db`、`desktop.ini`だけが入ったdirectoryも空として扱い、そのfileは変更しない。
complete existing repositoryはそのまま開く。非空でrepositoryではないdirectory、top-level partial layout、または
directoryではないpathは変更せず`repository_not_empty`で拒否する。partial layoutやCAS／SQLiteの内部検証failureは
crashまたは手作業の中断を示し得るため、archiveから別の空directoryへ`restore`するか、内容を確認してからoperatorが
明示的に処置する。`init`は自動補完しない。

```text
initialized <repo>
```

既存 repository の data は消去しない。

### `put-blob <repo> <file> [--claimed <oid>]`

file の raw bytes を streaming ingest し、Blob OID を出力する。

```bash
synapse put-blob .synapse image.png
synapse put-blob .synapse image.png \
  --claimed blob:sg-oid-v1:sha256:SHA256_HEX_HERE
```

`--claimed` がある場合は再計算 OID と exact match しなければならない。
media type、filename、EXIF、access policy は Blob OID に追加されない。

### `put-record <repo> <file> [--claimed <oid>]`

JSON を strict parse、concrete Record schema、local semantic rule で検証し、canonical Record を保存する。
body の `object_type` は `record` でなければならない。

### `build-tree <repo> <file> [--claimed <oid>]`

既成 JSON body を ManifestTree family として validate + put する。

> この command は directory を走査して Tree JSON を自動生成しない。

### `commit <repo> <file> [--claimed <oid>]`

既成 JSON body を Commit family として validate + put する。

> この command は parent、author、timestamp、snapshot を自動生成しない。

### `put-object <repo> <file> [--claimed <oid>]`

body の `object_type` に従い、Record、ManifestTree、Commit を自動 dispatch する。
Blob は JSON ではないため `put-blob` を使う。

全 put command は成功時に OID だけを stdout へ出す。同じ object の再投入は同じ OID を返すが、
CLI は `Created` / `AlreadyPresent` の disposition を表示しない。

全 put command の `<file>` と `creator-run`／`inbox put` の `--generation-note-file` は、non-blocking open した
descriptor が regular file であることを確認してから読む。directory、FIFO、socket、device などは読まずに
`storage_error: open blob input file <file>: not a regular file`（JSON 入力では `open structured input file`）で
拒否し、hint を付ける。repository は変更しない。v1.3.0 までは読めた pipe（`/dev/stdin` や `<(...)` として渡したもの）と
`/dev/null` も拒否するため、標準入力などの内容は一度 file に書き出してから渡す。

### `update-ref <repo> <ref> <expected-oid|-> <new-oid> [options]`

candidate Commit の typed closure を確認し、Ref と reflog を compare-and-swap 更新する。

```bash
synapse update-ref .synapse proposal/agent/run-1 - "$NEW_HEAD" \
  --actor actor:local-user \
  --message "first proposal"

synapse update-ref .synapse proposal/agent/run-1 "$OLD_HEAD" "$NEW_HEAD"
```

- `-` は current Ref が存在しないことを期待する create operation。
- update は current head の exact Commit OID を expected value にする。
- `--actor` と `--message` は各一回、順不同で指定できる。
- 成功時は `<ref><TAB><new-oid>` を stdout へ出す。
- closure failure または `ref_conflict` では Ref と reflog を変更しない。

allowed top-level namespace:

- `proposal/*`
- `decision/*`
- `release/*`
- `observed/*`
- `material-events/*`

これはRef nameのsyntax validationでありauthorizationではない。`--actor`の本人性も検証しない。
`update-ref`はlocal trusted operator向けの低水準`Repository::update_ref` primitiveであり、
Actor／Grant／Policy／runtime capability、project binding、Human Gate、ContextPack baseを検査しない。
AI用のcheckpoint／single-base-parent、snapshot output delta、transaction-time Grant expiryも強制しない。
AI callerには公開せず、`synapse-application`のone-shot routeを使用する。applicationは認証後のexact
project map／ACL、trusted profile／one-time current-head registration、Core `preflight_proposal`、opaque permit、
trusted Executor、実行後reauth／FIFO fenceを経て`publish_preflighted`を呼ぶ。
一般的なHuman Decision publicationもlow-level CLIではなくapplicationを使用する。成功したAI receiptのsame-instance admitted handle、
reusable Human profile、server-fixed candidateからone-time registration／permitを作り、authentication／exact
project ACL／FIFO fenceを通して`HumanDecisionRuntime::publish_decision`を呼ぶ。handleはCore denial後の修正版へ
再利用できるが、registrationとpermitはone-shotである。以下の`creator-run`はこのrouteをfixed local Pilotとして
内部利用する限定commandである。

### `creator-run <repo> <session> <original> <current> <ai-output> --subject <label> --creator <name> --decision <adopt|reject|defer> [--rationale <text>] [--generation-note-file <path>] [--format text|json]`

一つのlocal single-creator sessionをcreateする。生成メモを付ける場合だけ、手書きしたJSON objectをfileから渡す。

`creator-run`は候補の取り込みとHuman Decisionを別のCLI実行へ分けない。`--decision`は必須で、
`adopt`、`reject`、`defer`のいずれもこの実行中に一回だけ記録する。これは、Human Decisionのauthorityを
同じprocess内のadmitted proposal handleとone-shot permitへ束縛するPilotの境界である。`--creator`は表示名であり、
後のCLI実行でauthorityを再構築するcredentialではない。old handle、OID、Refを渡して判断をresumeするcommandは提供しない。
GUIのない環境では、実行前に別のviewerで3画像を確認し、この一回の`creator-run`実行で判断する。

ブラウザで判断前の候補を確認する用途は`creator-run`ではなく、`synapse serve --import-root KEY=PATH`のmanifest-last inboxを使う。browser requestはpathを送らずlogical slugだけを送り、一覧へ戻る操作はprivate stagingを破棄する。すでに`defer`したproposalまたは中断sessionを改めて検討する場合は、localhostの再レビューが3画像から新しいsessionを作る。元proposalのauthorityやdecisionはresume・変更しない。CLIと`synapse serve`は同じrepositoryへ同時に書き込めないため、CLI実行前にserverを停止する。
AIエージェントやscriptから判断前の候補を置く場合は、判断を記録しない`synapse inbox put`を使う。

```bash
synapse creator-run .synapse-creator mural-1 \
  original.png current.png ai-output.png \
  --subject "North wall mural" \
  --creator "Aki" \
  --decision adopt \
  --rationale "The proposal fits the intended palette." \
  --generation-note-file generation-note.json
```

- repositoryは開くか新規作成する。
- `session`は`[a-z][a-z0-9-]{0,63}`。session固有の
  `proposal/creator-agent/<session>`と`decision/creator/<session>`がどちらも存在しない場合だけcreateする。
  両Refがありdecision headがcompleteなDecision Commitなら再実行は`creator_session_exists`、片方だけ、または
  decision Refがまだbase Commitを指すpartial stateなら`creator_session_incomplete`で、既存履歴を上書きしない。
- `original`、`current`、`ai-output`はraw bytesのopaque Blobとしてstreaming ingestする。original／currentという
  roleはcaller-suppliedである。originalとcurrentのprimary Blob OIDは後述のbyte-identity adapterで比較するが、
  media type、EXIF、pixel、画像内容をdecodeせず、画像registrationやvisual／physical changeを判定しない。
- 3つの入力は、repositoryの作成・変更前にnon-blocking openした同じdescriptorからregular fileかと64 MiB上限を確認し、
  private stagingへ保持する。directoryやFIFOは`storage_error: inspect creator input ...`で直ちに拒否し、
  socketなどopenできない入力は`storage_error: open creator input ...`で拒否する。どちらもhintを付け、repositoryを
  作成・変更しない。
- `ai-output`はtrusted local integrationが事前に用意したfileである。commandはmodel、connector、paint toolを
  起動せず、prepared local ExecutorがそのOIDをAI proposal outputとして返す。
- `--subject`は1〜500 UTF-8 bytes、`--creator`は1〜300 UTF-8 bytes。`--creator`はself-declaredな表示名で、
  OS userや実利用者credentialの本人性を証明しない。
- 各runのcreator、agent、project、Subject等のEntityIdはOSの暗号学的乱数から新規生成するsession-local IDである。
  Subject extension `org.synapsegit.creator-session`のmanifestへ保存し、report／archive restoreで復元するが、
  同じ`--creator`をsession横断で識別するglobal ID、credential、identity registryではない。
- 両Observationは同じCaptureProfileを参照する。初版は`profile_level=imported`、
  `allowed_claims=[reference_only]`、verified required conditionなしであり、repeatable／calibrated captureを主張しない。
- `--rationale`は任意で最大5,000 UTF-8 bytes。省略時はrationaleを記録しない。
  `creator-report`ではtextの`rationale=-`とJSONの`rationale: null`で表す。v1.0.0以前に
  自動記録された3つの英文と完全一致する既存textは`rationale_source=legacy_default_or_creator`
  （JSONも同値）として表示する。旧形式には出所の記録がないため、制作者が偶然同じ文を入力した
  可能性を除外できない。
  DecisionFeedbackの既定は`reason_codes=["unspecified"]`、`visibility=private`、
  `training_use_policy=prohibited`である。
- `--generation-note-file`は、`tool`、`model`、`prompt`、`intent`だけを任意のstring fieldとして持つ
  UTF-8 JSON objectを読む。たとえば`{"tool":"image tool","model":"model-a","prompt":"青い空\\n引用符: \\"ok\\"","intent":"構図の候補"}`である。
  これはprivateなuser-declaredの生成メモで、実行、作者性、権利の証明ではない。`creator-report`とlocalhost UIで
  読め、通常archiveには保存されるがpublic bundleへ自動転記されない。各fieldの上限はtool／modelが300 bytes、
  promptが8,192 bytes、intentが2,048 bytes、serialized note全体が16 KiBである。JSON不正、unknown field、上限超過は
  repositoryを開く前に拒否する。
- fileに外部検証済み時刻がないため、生成するObservationの`capture_time`とActivityの`valid_time`は
  `unknown`である。各stageのRecordにはrun内でstrictly monotonicになるrecording timestampを保存するが、
  `recorded_at`を撮影・生成・実行時刻や外部eventの物理順序の証拠として扱わない。
- Subject、human／AI／comparison software-tool Actor、Policy、DelegationGrant、imported CaptureProfile、
  original／current Observation、byte-identity AnalysisResult、import Activity、ContextPack、AI Activity、
  base／proposal／decision Commit、DecisionFeedback、ManifestTreeを自動生成する。comparison toolはAI Actorとは別Entityで、
  adapter implementation／configuration Blobとorderedなbase／target Observation lineageもbase snapshotへ保存する。
- base session bootstrapはtrusted local orchestrationである。proposalは`Application`のAI preflight／one-shot
  permit／full Core admissionを、decisionは同じinstanceのadmitted proposal handleとHuman one-shot routeを通る。
- `adopt`はprotocolの`adopted_unchanged`でproposal snapshotを選ぶ。`reject`／`defer`はそれぞれ
  `rejected`／`deferred`としてbase snapshotを維持する。どの場合もproposal Ref、AI output、AI Activityを残す。
- completion前にrepository全体を`fsck`し、issueがあれば`fsck_failed`にする。base Ref publication前のfailureでは
  immutable orphanが残り得る。base Ref publication後かつHuman Decision前のfailureはliveなincomplete sessionを
  残し、次回runは`creator_session_incomplete`になる。Decision publication後のfailureはcomplete sessionを
  残し得る。create-only Pilotはどちらも自動resume／cleanupやexisting Refの上書きを行わない。
- archive export／restoreは自動実行しない。完了後に通常の`export`／`restore` commandを使う。

成功時はsession receiptを出力した後、同じsessionの`creator-report`も続けて出力する。receipt部分は次の形式である。

`--format json`はtextの代わりに一つのprivate-local `synapsegit-cli-creator-decision-v1` documentを出力する。`route`、receipt、検証済みの`CreatorReportDocument`、`metadata_warnings`を含む。省略時と`--format text`は既存textを維持する。

```text
session=<session>
subject=<subject-entity-id>
original=<blob-oid>
current=<blob-oid>
ai_output=<blob-oid>
proposal_ref=<ref><TAB><commit-oid>
decision_ref=<ref><TAB><commit-oid>
disposition=<adopt|reject|defer>
```

AI／Human publicationとcompletion `fsck`は、続けて表示するreportの構築より先に完了する。commit済みsessionの
report再構築だけが失敗した場合、`creator-run`は`creator_report_unavailable_after_commit`を返す。このerrorは
rollbackやincomplete sessionを意味しない。receipt／reportはまだstdoutへ出していない場合があるが、同じsessionを
`creator-run`で再実行せず、messageどおり`creator-report <repo> <session>`で状態と原因を再確認する。

このcommandのlocal Authenticator、project ACL、profiles、credentials、Executor、permitは一process内の
fixed Pilot stateである。HTTP／JWT、durable／distributed ACL、OS sandbox／egress、external model execution、
multi-user／organization／quorum／release、modified／partial adoptionを提供しない。

### `creator-report <repo> <session> [--format text|json]`

current `proposal/creator-agent/<session>`と`decision/creator/<session>`からcreator sessionを再構築する。

```bash
synapse creator-report .synapse-creator mural-1
```

reportは一つのconsistent `RefSnapshot`を取得し、そこからcurrent decision／proposal headを両方解決する。
decisionのbase Tree内にあるSubject extension manifestからsession-local EntityIdを復元し、current decisionが
single base parent／single DecisionFeedbackを持つこと、current proposalがそのbaseをparentにしてsingle AI Activityを
持つこと、author／entity／responsible principal／proposal binding、dispositionとdecision snapshot（adoptならproposal、
reject／deferならbase）の対応を再検証する。同じ`RefSnapshot`からin-memory `SqliteProjectionStore`をrebuildし、
sessionのdecision／proposal RefだけにscopeしたSubject timelineとoriginal／current／AI output OIDを得る。
timelineのAI Activityはcurrent proposal transitionと一致しなければならない。新しいcreator sessionでは、同じscopeの
Analysis lineageからordered input、adapter digest、software-tool attribution、両creator Refからの到達性、
prerequisite object availabilityも検証する。
最後にrepository全体を`fsck`し、lineage不一致は`creator_report_invalid`、integrity issueは`fsck_failed`で拒否する。
comparison evidenceが整合していても、implementation OIDが現在のbuildのbundleでも公開済みreleaseのbundleでもない場合は
`creator_implementation_unrecognized`で拒否する。新しいreleaseや未リリースのsource buildで作ったsessionが該当する。
Projectionは一時的なderived query stateで、authorization、archive、recoveryの入力ではない。

主要出力は次の形式である。`selected=true`は`adopt`だけで、`reject`／`defer`ではfalseになる。
`proposal_attributed_to_agent`はPilotが記録したattributionであり、commandやmodelによる生成証明ではない。
`ai_output_source=caller_supplied`が第三fileの入力由来を明示する。`reviewed_by_human`はreviewerを表し、
proposalを選んだという意味ではない。libraryの`CreatorReport`は`selected_ai_output`と
base／proposal／decision snapshotを返し、text CLIは前者を`selected`として表示する。

```text
report_session=<session>
project=<project-entity-id>
subject=<subject-entity-id>
subject_label=<quoted-text>             # present when stored
proposal_attributed_to_agent=<agent-entity-id>
ai_output_source=caller_supplied
reviewed_by_human=<creator-entity-id>
creator_name=<quoted-text>              # present when stored
selected=<true|false>
base_head=<commit-oid>
base_snapshot=<tree-oid>
proposal_snapshot=<tree-oid>
decision_snapshot=<tree-oid>
decision_ref=<ref><TAB><commit-oid>
proposal_ref=<ref><TAB><commit-oid>
disposition=<adopt|reject|defer>
decision_recorded_at=<timestamp>        # present when stored
rationale=<quoted-text|->                # - when no rationale was stored
rationale_source=<creator|legacy_default_or_creator> # present with rationale
original=<blob-oid>
current=<blob-oid>
ai_output=<blob-oid>
comparison_analysis=<analysis-result-oid>
comparison_adapter=synapsegit.observation.byte-identity@1
comparison_status=succeeded
comparison_comparability=partial
byte_identity=<identical|different>
comparison_reason_codes=byte_identity_only,capture_profile_imported,capture_time_unknown
comparison_replay_ready=true
comparison_warning="<conservative-interpretation-warning>"
fsck=clean objects=<count>
timeline=<count>
<ordering-time><TAB><time-basis><TAB><stage><TAB><observation|activity><TAB><entity-id><TAB><record-oid><TAB><reachable-ref-list>
```

`byte_identity=identical`は二つのverified primary Blob OIDが同じ、`different`は異なる、というbyte-levelの結果だけである。
同じbytesでも観測した物理対象が不変とは限らず、異なるbytesでもvisual／physical changeを確定できない。
adapterはpixel／EXIFをdecodeせず、viewpoint registration、外観差分、色・寸法比較を行わない。このため成功時も
`comparison_comparability=partial`とする。`comparison_warning`は`identical`なら
`Identical Blob bytes do not establish that the observed physical subject was unchanged.`、`different`なら
`Different Blob bytes do not establish visual or physical change.`をquoted textとして表示する。
`comparison_replay_ready=true`はinput Observation、adapter implementation／configuration等のprerequisite objectが
Projectionから利用可能と確認できたことだけを表す。adapterを実行できるruntime、environment、determinism、
byte-identical／semanticなexact replayを保証しない。

base Treeにcomparison entryを一つも持たないlegacy-shaped creator sessionは、他のlineage検証を通過した場合に
`comparison=unavailable`を表示する。このshapeはsessionの作成時期を証明せず、`identical`、`different`、
「変化なし」のいずれも意味しない。comparison entryが一部だけあるsessionはlegacy扱いにせずinvalidとして拒否する。

両creator Refがない場合は`creator_session_not_found`。`export`したarchiveをempty repositoryへ`restore`した後も、
同じsessionのreportとOIDを再構築できる。reportのordering timeはRecordに保存されたordering basisであり、
このPilotでは`original_observation`、`current_observation`、`image_import`、`ai_proposal` stageの単調増加する
recording timestampになる。time basisはObservationなら`observation_recorded_at_fallback`、Activityなら
`activity_recorded_at_fallback`であり、unknownなcapture／valid timeを撮影時刻、AI execution time、
外部eventの物理順序へ昇格させない。

`creator-report` prints a private generation note, when a proposal contains one, as four lines: `generation_note_tool`, `generation_note_model`, `generation_note_prompt`, and `generation_note_intent`. Each value is escaped with Rust debug string formatting, and a field the note omitted is shown as `""`. The note remains user-declared and is separate from `rationale`. The localhost import form, `creator-run --generation-note-file`, and trusted `begin_creator_session_with_note` API create these notes. Normal archives include notes; public bundles do not.

`creator-report` prints `decision_pins_private=<count>` when valid private pins exist, followed by one tab-separated line per pin in display order: role (`original`, `current`, or `ai_output`), `x`, `y` (integers in [0, 1000000] across the whole oriented image), and the escaped note. It prints `decision_pins=unavailable` for an unsupported/malformed annotation extension. Annotation display failure is separate from the verified Human Decision lineage.

A derived session prints its fixed source as `reused_reference_source_format`, `_session`, `_proposal_head`, `_decision_head`, `_disposition`, `_original_blob_oid`, and `_current_blob_oid` lines, escaped like the `reused_three_blob_source_*` lines.

v1.4.0以降の行形式です。v1.3.0までは生成メモを
`generation_note_user_declared=`、ピンを`decision_pins_private=`、派生元を`reused_reference_source=`の
各1行に、`CreatorGenerationNote { ... }`のようなRustの内部表記で出力します。JSON出力は変わりません。

v1.4.0以降では、annotation全体や各pinを位置依存のJSON配列で
保存した不正な拡張も`decision_pins=unavailable`になります。保存済みのbyteや判断は書き換えず、
検証済みの判断履歴は引き続き読めます。正しいobject形式と上限は
[判断ピンの契約](../spec/application/creator-decision-pins/v1/README.md)を参照してください。

派生元の固定headsと再利用roleはCreator report APIとlocalhost画面で確認できる。
text CLIの新しい派生元表示や派生作成commandは提供していない。

#### `--format json`

`--format json`はstdoutへ**一つの**プライベート・ローカル専用JSON documentだけを出力し、diagnosticsは
stderrへ出す。`--format`を省略する、または`--format text`を指定すると上記の既存text出力のままである。この
JSON contractはCLI-owned構造体（`crates/synapse-cli/src/report_json.rs`）であり、`CreatorReport`から
field単位で明示的に写像している。`synapse_core`／`synapse_creator`のRust型をDeriveでそのまま晒す
unversioned formatではない。

トップレベルの`"format": "synapsegit-cli-creator-report-v1"`が契約versionを表す。versioning ruleは次の
通りである。`-v1`が指す各fieldの意味は変わらない。追加は`-v1`のまま許すadditive-onlyな変更として文書化する。
field削除・rename・意味変更のような非互換な変更は新しいformat識別子（例：`-v2`）を必要とし、`-v1`を無言で
変えることはない。

`"scope": "private_local"`はこのdocumentが**プライベートなローカルreport**であることを機械可読に示す
固定markerである。rationaleのtext、user宣言のgeneration note、decision pins、内部identifierを含み得るため、
共有・公開を意図しない。これは公開bundle（`projection.json`、`synapse present export ... --public`）とは
別contractである。共有したい場合は既存の公開出力`synapse present export ... --public`を使う。

「記録されなかった（absent）」「記録はあるが読み込めない・非対応形状（unavailable）」「記録されている
（present）」を区別するため、`source`、`reuse_source`、`generation_note`は
`"availability": "absent" | "present"`、`decision_pins`は`"availability": "absent" | "present" | "unavailable"`
を持つobjectである。`comparison`は
`"availability": "absent" | "present"`を持つ（legacy-shaped sessionにcomparison entryが一つも
ないときが`absent`で、それ以外は`present`になる）が、byte-identity analysisそのものの結果である
`status`／`comparability`／`outcome`とはfieldを分けている。`rationale`は記録がなければ`null`である。

**固定key設計**: `CreatorReportDocument`の各objectは`availability`に関わらず同じkey集合を常に出力する。
`availability`が`present`以外のときも、objectの他のscalar fieldは省略されず`null`になり、array fieldは
`[]`になる。つまりreaderは常に同じshapeをparseでき、fieldの有無で分岐する必要はない。

```bash
synapse init .synapse-creator
synapse creator-run .synapse-creator mural-1 \
  original.bin current.bin proposal.bin \
  --subject "North wall mural" --creator "Aki" --decision adopt \
  --rationale "The proposal fits the intended palette."
synapse creator-report .synapse-creator mural-1 --format json
```

以下は上のcommandを実際に実行して得た、完全なdocumentである（OID／UUIDの一部だけを`…`で短縮し、
keyと入れ子構造はすべて保持している）。

```json
{
  "format": "synapsegit-cli-creator-report-v1",
  "scope": "private_local",
  "ai_output_source": "caller_supplied",
  "session": "mural-1",
  "project_id": "urn:uuid:b1a64038-…",
  "subject_id": "urn:uuid:f5ed12fa-…",
  "agent_id": "urn:uuid:53510f60-…",
  "creator_id": "urn:uuid:9b4fccb4-…",
  "selected_ai_output": true,
  "disposition": "adopt",
  "rationale": "The proposal fits the intended palette.",
  "base_head": "commit:sg-oid-v1:sha256:0b66d24e…",
  "base_snapshot": "tree:sg-oid-v1:sha256:0480a70e…",
  "proposal_snapshot": "tree:sg-oid-v1:sha256:b810af3e…",
  "decision_snapshot": "tree:sg-oid-v1:sha256:b810af3e…",
  "proposal_ref": {
    "name": "proposal/creator-agent/mural-1",
    "head": "commit:sg-oid-v1:sha256:c9b26fbe…"
  },
  "decision_ref": {
    "name": "decision/creator/mural-1",
    "head": "commit:sg-oid-v1:sha256:b60eef07…"
  },
  "blobs": {
    "original": "blob:sg-oid-v1:sha256:45c0b761…",
    "current": "blob:sg-oid-v1:sha256:7552a879…",
    "ai_output": "blob:sg-oid-v1:sha256:673fe4d4…"
  },
  "source": {
    "availability": "absent",
    "format": null,
    "session": null,
    "proposal_head": null,
    "decision_head": null,
    "disposition": null,
    "original_blob_oid": null,
    "current_blob_oid": null
  },
  "reuse_source": {
    "availability": "absent",
    "format": null,
    "kind": null,
    "session": null,
    "proposal_head": null,
    "decision_head": null,
    "original_blob_oid": null,
    "current_blob_oid": null,
    "ai_output_blob_oid": null
  },
  "source_depth": 0,
  "generation_note": {
    "availability": "absent",
    "tool": null,
    "model": null,
    "prompt": null,
    "intent": null
  },
  "decision_pins": {
    "availability": "absent",
    "format": null,
    "pins": []
  },
  "comparison": {
    "availability": "present",
    "analysis_oid": "record:sg-oid-v1:sha256:02f2ca6b…",
    "tool_id": "urn:uuid:0781b03f-…",
    "tool_actor_oid": "record:sg-oid-v1:sha256:c886f60b…",
    "adapter_id": "synapsegit.observation.byte-identity",
    "adapter_version": "1",
    "implementation_oid": "blob:sg-oid-v1:sha256:93b9b3f6…",
    "configuration_oid": "blob:sg-oid-v1:sha256:1d06cfee…",
    "status": "succeeded",
    "comparability": "partial",
    "outcome": "different",
    "reason_codes": ["byte_identity_only", "capture_profile_imported", "capture_time_unknown"],
    "warnings": ["Different Blob bytes do not establish visual or physical change."],
    "base_observation_oid": "record:sg-oid-v1:sha256:87e4d5e0…",
    "target_observation_oid": "record:sg-oid-v1:sha256:da733d6d…",
    "base_media_oid": "blob:sg-oid-v1:sha256:45c0b761…",
    "target_media_oid": "blob:sg-oid-v1:sha256:7552a879…",
    "replay_ready": true,
    "reachable_from": ["decision/creator/mural-1", "proposal/creator-agent/mural-1"]
  },
  "fsck": { "clean": true, "objects": 24 },
  "timeline": [
    {
      "oid": "record:sg-oid-v1:sha256:87e4d5e0…",
      "stage": "original_observation",
      "kind": "observation",
      "entity_id": "urn:uuid:c0553a2c-…",
      "ordering_time": "2026-09-26T19:29:50.611433900Z",
      "time_basis": "observation_recorded_at_fallback",
      "reachable_from": ["decision/creator/mural-1", "proposal/creator-agent/mural-1"]
    },
    {
      "oid": "record:sg-oid-v1:sha256:da733d6d…",
      "stage": "current_observation",
      "kind": "observation",
      "entity_id": "urn:uuid:ac07ee6d-…",
      "ordering_time": "2026-09-26T19:29:50.611437900Z",
      "time_basis": "observation_recorded_at_fallback",
      "reachable_from": ["decision/creator/mural-1", "proposal/creator-agent/mural-1"]
    },
    {
      "oid": "record:sg-oid-v1:sha256:d3540d60…",
      "stage": "image_import",
      "kind": "activity",
      "entity_id": "urn:uuid:9d582c0d-…",
      "ordering_time": "2026-09-26T19:29:50.611439000Z",
      "time_basis": "activity_recorded_at_fallback",
      "reachable_from": ["decision/creator/mural-1", "proposal/creator-agent/mural-1"]
    },
    {
      "oid": "record:sg-oid-v1:sha256:d5c61ffd…",
      "stage": "ai_proposal",
      "kind": "activity",
      "entity_id": "urn:uuid:a548f565-…",
      "ordering_time": "2026-09-26T19:29:50.774194100Z",
      "time_basis": "activity_recorded_at_fallback",
      "reachable_from": ["decision/creator/mural-1", "proposal/creator-agent/mural-1"]
    }
  ]
}
```

verification失敗時（例：`creator_session_not_found`、`fsck_failed`、`creator_report_invalid`）はerror
messageをstderrへ出し、成功した出力に見えるような部分的なJSONをstdoutへ書き込まない。session全体を
verifyしてから一つの完全なdocumentへ組み立て、それを丸ごとserializeしてから出力するためである。
日本語、引用符、改行、タブを含む値（rationale、generation note、decision pinのnoteなど）は標準的なJSON
文字列としてround-tripする。

`--format`の不明な値、複数回の`--format`指定、値なしの`--format`は既存の`CliError::Usage`／`usage_error`
経路・exit codeに従う usage errorであり、新しいerror codeを追加していない。

#### field一覧（`synapsegit-cli-creator-report-v1`）

以下は`-v1`が固定する各fieldの型・null許容・意味である。`?`は`null`になり得ることを、`[]`はarrayで
空になり得ることを示す。すべてのobjectはkeyを常に出力し、値の有無を`availability`で表す。

| field | type | 意味 |
| --- | --- | --- |
| `format` | string | 契約識別子。常に`"synapsegit-cli-creator-report-v1"`。 |
| `scope` | string | 常に`"private_local"`。公開bundleではないことを示す固定marker。 |
| `ai_output_source` | string | 常に`"caller_supplied"`。AI outputが第三fileの入力由来であることの明示。 |
| `session` | string | caller指定のsession名。 |
| `project_id` | string | Subject extensionから復元したproject EntityId。 |
| `subject_id` | string | Subject EntityId。 |
| `subject_label` | string? | 検証済みbase TreeのSubjectに記録された`--subject`の表示名。記録がない旧sessionでは`null`で、推測しない。 |
| `agent_id` | string | proposalの記録上のattributed agent EntityId。text出力の`proposal_attributed_to_agent`に対応する。commandやmodelによる生成証明ではない。 |
| `creator_id` | string | reviewerを表すcreator EntityId。text出力の`reviewed_by_human`に対応する。proposalを選んだという意味ではない。 |
| `creator_name` | string? | 検証済みbase Treeのcreator Actorに記録された`--creator`の表示名。self-declaredで、本人性の証明ではない。記録がなければ`null`。 |
| `selected_ai_output` | bool | `disposition`が`adopt`のときだけ`true`。 |
| `disposition` | string | `"adopt"` \| `"reject"` \| `"defer"`。 |
| `decision_recorded_at` | string? | Human DecisionFeedbackの`recorded_at`。記録した時刻であり、人が判断した時刻の証明ではない。記録がなければ`null`。 |
| `rationale` | string? | 記録されたHuman rationale。未記録なら`null`。 |
| `rationale_source` | string? | `creator`は既定文と一致しない保存text。`legacy_default_or_creator`は旧自動既定文と一致するtextであり、旧形式では制作者入力との区別が不可能。未記録なら`null`。 |
| `base_head` | string | base Commit OID。 |
| `base_snapshot` | string | base Tree OID。 |
| `proposal_snapshot` | string | proposal Tree OID。 |
| `decision_snapshot` | string | decision Tree OID（adoptならproposalと同じ、reject／deferならbaseと同じ）。 |
| `proposal_ref` | object | `{ "name": string, "head": commit-oid }`。 |
| `decision_ref` | object | `{ "name": string, "head": commit-oid }`。 |
| `blobs` | object | `{ "original": blob-oid, "current": blob-oid, "ai_output": blob-oid }`。 |
| `source` | object | 派生元の固定binding。下記「`source` / `reuse_source`」参照。 |
| `reuse_source` | object | 3-image再利用元の固定binding。下記参照。 |
| `source_depth` | integer | 派生／再利用元を入れ子で辿った深さ。派生元がなければ`0`。 |
| `generation_note` | object | user宣言のgeneration note。下記参照。 |
| `decision_pins` | object | private decision pins。下記参照。 |
| `comparison` | object | byte-identity comparisonの結果。下記参照。 |
| `fsck` | object | `{ "clean": true, "objects": integer }`。`objects`はreport作成時のfsckが検証したrepository全体のobject数で、session固有の数ではない（同じrepositoryへsessionが増えると変わる）。`clean`は常に`true`である。fsckがcleanでない場合、`creator-report`はdocumentを組み立てず`fsck_failed`で失敗するため、失敗したfsckの結果を表すdocumentは存在しない。 |
| `timeline` | array | rebuild済みTimeline entryの配列。下記参照。 |

`source` / `reuse_source`（availability: `absent` \| `present`）:

| field | type | 意味 |
| --- | --- | --- |
| `availability` | string | 記録がなければ`absent`、あれば`present`。 |
| `format` | string? | binding formatの識別子（例：`synapsegit-creator-source-v1`）。`absent`なら`null`。 |
| `session` | string? | 派生元／再利用元のsession名。`absent`なら`null`。 |
| `proposal_head` / `decision_head` | string? | 派生元／再利用元のRef head。`absent`なら`null`。 |
| `disposition` | string? | `source`のみ。派生元の`"adopt"` \| `"reject"` \| `"defer"`。`reuse_source`にはない。 |
| `kind` | string? | `reuse_source`のみ。`"deferred_rereview"` \| `"interrupted_pending"`。`source`にはない。 |
| `original_blob_oid` / `current_blob_oid` | string? | 派生元／再利用元のBlob OID。`absent`なら`null`。 |
| `ai_output_blob_oid` | string? | `reuse_source`のみ。`source`にはない。 |

`generation_note`（availability: `absent` \| `present`）:

| field | type | 意味 |
| --- | --- | --- |
| `availability` | string | user宣言のnoteが記録されていれば`present`。 |
| `tool` / `model` / `prompt` / `intent` | string? | user宣言のtext。`absent`なら`null`。実行証明ではない。 |

`decision_pins`（availability: `absent` \| `present` \| `unavailable`）:

| field | type | 意味 |
| --- | --- | --- |
| `availability` | string | pinsが未記録なら`absent`、有効なpinsがあれば`present`、annotation拡張が不明・不正な形状で読み込めなければ`unavailable`。 |
| `format` | string? | pin setのformat識別子（例：`synapsegit-creator-decision-pins-v1`）。`present`でなければ`null`。 |
| `pins` | array | `{ "role": "original"\|"current"\|"ai_output", "blob_oid": string, "x": integer, "y": integer, "note": string }`の配列。`present`でなければ`[]`。 |

`comparison`（availability: `absent` \| `present`）:

| field | type | 意味 |
| --- | --- | --- |
| `availability` | string | base Treeにcomparison entryが一つもないlegacy-shaped sessionだけ`absent`。それ以外は`present`。不完全・不正なcomparison entryは`unavailable`として出力せず、report全体を`creator_report_invalid`で拒否する。 |
| `analysis_oid` / `tool_id` / `tool_actor_oid` / `implementation_oid` / `configuration_oid` | string? | comparison recordを構成するOID群。`absent`なら`null`。 |
| `adapter_id` / `adapter_version` | string? | comparison adapterの識別子とversion。presentではそれぞれ`"synapsegit.observation.byte-identity"`と`"1"`、`absent`なら`null`。 |
| `status` | string? | presentでは常に`"succeeded"`。analysis adapter自身の実行結果であり、`comparison.availability`とは別concept。`absent`なら`null`。 |
| `comparability` | string? | presentでは常に`"partial"`。`absent`なら`null`。 |
| `outcome` | string? | presentでは`"identical"` \| `"different"`。`absent`なら`null`。 |
| `reason_codes` | array | presentでは常に`"byte_identity_only"`、`"capture_profile_imported"`、`"capture_time_unknown"`から成る順序付き配列。`absent`なら`[]`。 |
| `warnings` | array | presentではoutcomeに対応する保守的解釈warningを一件持つ。`absent`なら`[]`。 |
| `base_observation_oid` / `target_observation_oid` / `base_media_oid` / `target_media_oid` | string? | 比較対象のOID群。`absent`なら`null`。 |
| `replay_ready` | bool? | presentでは常に`true`。prerequisite objectがProjectionから利用可能と確認できたことを表す。`absent`なら`null`。 |
| `reachable_from` | array | 到達元Ref名の配列。presentでは`decision/creator/<session>`と`proposal/creator-agent/<session>`の昇順二要素、`absent`なら`[]`。 |

`timeline`の各entry:

| field | type | 意味 |
| --- | --- | --- |
| `oid` | string | Record OID。 |
| `stage` | string | `original_observation`\|`current_observation`\|`image_import`\|`ai_proposal`のいずれか。 |
| `kind` | string | `observation`\|`activity`。 |
| `entity_id` | string | 対応するEntityId。 |
| `ordering_time` | string | Recordに保存されたordering basisの時刻。 |
| `time_basis` | string | `observation_recorded_at_fallback`\|`activity_recorded_at_fallback`。撮影時刻や外部eventの物理順序を意味しない。 |
| `reachable_from` | array | このentryに到達するRef名の配列。 |

`timeline`配列そのものは、上記の例が示すように`ordering_time`昇順（同着はOIDをtiebreakerとする）で
並び、stageは`original_observation`／`current_observation`／`image_import`／`ai_proposal`の順に
現れる（各sessionでの記録順）。

### `creator-list <repo> [--format text|json]`

repository内の全creator sessionの**未検証の概要**を出力する。各sessionはcurrent headから最大6回の構造化CAS read
（Commit、Tree、creator Actor、Subject、import Activity、決定済みならDecisionFeedback）で読み、reportの再構築やfsckは
行わない。localhost dashboardの一覧と同じ値であり、判断権限や検証の根拠にしない。1件を検証するには`creator-report`を使う。

```bash
synapse creator-list "$HOME/SynapseGit/demo"
synapse creator-list "$HOME/SynapseGit/demo" --format json
```

- 既存のrepositoryだけを開く。存在しないpathは`repository_not_found`で、作成しない。
- 探索はRef 100,000件、session 50,000件まで。超える場合は`resource_limit`。
- text出力は先頭の`#`行の後、1 sessionを1行で、`session`、`state`（`complete`／`incomplete`）、`disposition`、
  `recorded_at`、`subject_label`、`creator_name`をTABで区切る。表示名は引用符付きでescapeし、値がなければ`-`。
  `synapse serve`で判断待ちのsessionは、Refの形から`incomplete`と表示される。
- `--format json`は`"format": "synapsegit-cli-creator-list-v1"`、`"scope": "private_local"`、`"verified": false`、
  `sessions`配列（`session`、`state`、`disposition`、`recorded_at`、`recorded_time_basis`、`subject_label`、
  `creator_name`、`source_session`。値がなければ`null`）を持つdocumentを1件出力する。fieldの追加は`-v1`のまま行う。
- `recorded_time_basis`は`recorded_at`（DecisionFeedbackの記録時刻）または`authored_at (unverified fallback)`。
  どちらも制作・判断の実時刻を証明しない。

### `inbox put <inbox-dir> <slug> <original> <current> <ai-output> --subject <label> --creator <name> [--generation-note-file <path>] [--format text|json]`

`synapse serve --import-root KEY=PATH`のInboxへ、判断をせずに候補を1件書き出す。repositoryを開かず、
Proposalを作らず、Human Decisionも記録しない。人が`synapse serve`のproject画面で候補を確認し、取り込んで判断する。
AIエージェント経由でCLIを使う場合の既定の経路である（[#166](https://github.com/howlrs/synapsegit/issues/166)）。

```bash
mkdir -p "$HOME/SynapseGit/inbox"
synapse inbox put "$HOME/SynapseGit/inbox" mural-next \
  original.png current.png ai-output.png \
  --subject "North wall mural" \
  --creator "Aki" \
  --generation-note-file generation-note.json
synapse serve \
  --project "mural=$HOME/SynapseGit/mural" \
  --import-root "mural=$HOME/SynapseGit/inbox"
```

- `<inbox-dir>`は既存のdirectoryに限る。存在しない場合は作らずに`usage_error`で終了する。
- `<slug>`は`[a-z][a-z0-9-]{0,63}`。`<inbox-dir>/<slug>`が既に存在する場合は、空directoryでも上書きせず
  `inbox_candidate_exists`で終了する。同じslugへ同時に書いた場合も一方だけが成功する。
- 3つのfileを`original`、`current`、`ai-output`という固定名でcopyし、同じ読み込みでsizeとSHA-256を計算して
  `synapsegit-import-inbox-v1`のmanifestへ記録する。各fileは通常file（symbolic linkは辿る）で最大64 MiB。
  超える場合は`resource_limit`、directoryやFIFOは`usage_error`で、何も公開しない。
- `--subject`は1〜500、`--creator`は1〜300 UTF-8 bytes。`--generation-note-file`は`creator-run`と同じ形式・上限で、
  省略した項目はmanifestへ空文字として書く。
- 書き込みは`<inbox-dir>`直下の`.<slug>.partial-<random>`で行い、manifestまで書いてflushした後、directory全体を
  上書きしないrenameで`<slug>`として公開する。`synapse serve`はslugの形式に合わない名前を無視するため、
  書き込み途中の候補は一覧に出ない。失敗時は一時directoryを削除する。processが強制終了した場合だけ一時directoryが
  残る。残ったものは削除してよく、同じslugでの再試行は妨げないが、Inboxの256項目の上限に数えられる。
- repositoryに触れないため、`synapse serve`の起動中でも実行できる。
- text出力（既定）は`inbox_candidate=`、`path=`、各fileの`<role>_size=`と`<role>_sha256=`、`decision_recorded=false`、
  `next=`の行である。`--format json`は`"format": "synapsegit-cli-inbox-put-v1"`、`slug`、`path`、`manifest`、
  `decision_recorded`（常に`false`）、`metadata_warnings`、`next`を持つJSON documentを1件出力する。fieldの追加は`-v1`のまま行い、
  削除・rename・意味の変更には新しい識別子を使う。
- `synapse inbox --help`と`synapse inbox put --help`は、この説明をstdoutへ出してexit code 0で終了する。

### `inbox decide <inbox-dir> <slug> <repo> --decision adopt|reject|defer [--rationale <text>] [--session <name>] [--creator <name>] [--format text|json]`

人が対象の3画像を確認し、判断を明示的に伝えた場合に限り、既存Inbox候補から通常のCreator
Proposal・Human Decisionを記録する。AIエージェントが判断を選ぶcommandではない。

```bash
synapse inbox decide "$HOME/SynapseGit/inbox" mural-next "$HOME/SynapseGit/mural" \
  --decision adopt --rationale "この候補を次の作業の指針として選ぶ"
```

- manifestと3つの通常fileを保持したdescriptorから読み、size・SHA-256・byte上限を照合する。
  候補やleafのsymlink、不足、差し替え、不一致は記録前に拒否する。検証したbyteのprivate copyを
  Creatorへ渡し、元のInbox pathを開き直して別のbyteを記録しない。Inboxは変更しない。
- Subject、Creator、generation noteはmanifestから引き継ぐ。Creatorだけを変える場合は
  `--creator`で明示する。理由の省略は未記録であり、定型文を作らない。
- session名の既定はlocalhostと同じ。58文字以内のslugなら`inbox-<slug>`、長いslugなら末尾の
  hyphenを除いた先頭49文字と`-`とslugのSHA-256先頭8桁で、64文字以内になる。
  `--session`で別の有効な名前も指定できる。localhostの取り込み済み表示は既定の名前と照合する。
- `synapse serve`を停止し、同じrepositoryへ他のwriterが書いていない状態で実行する。
  process間の排他を自動保証する機能はない。
- 出力は通常の`creator-run`と同じreceipt/report項目を持つ。`--format json`は同じprivate-local decision documentに
  `route="inbox_decide"`と`inbox_candidate`を加えて一件だけ出力し、metadata warningはstderrとdocumentの両方へ出す。
  引数不備や候補の検証失敗ではrepositoryへ記録しない。

### 画像の位置情報警告

`creator-run`、`inbox put`、localhostの画像取り込みは、JPEGのAPP1 Exif/XMPとPNGのeXIf・tEXt・iTXtを
decodeせずに検査する。JPEGのmetadata prefixは先頭256 KiBまでで、その後はentropy-coded scanを実際のEOIまで構造的に辿る。fileは64 MiB、TIFF IFDは16個まで、ネストは深さ4まで。
PNGは`IEND`までchunk headerを辿り、固定長のIHDRとmetadata chunkだけを読み、metadataのCRCを確認する。fileは64 MiB、chunk数は
4,096、metadata payload合計は256 KiBまでであり、IDATなどの画像payloadとそのCRCは検査しない。
検査はbyteを変更せず、GPS座標を出力・公開しない。

JPEGのmetadata segmentは最初のscan（SOS）より前にあり、SOSまでが256 KiB以内に収まる必要がある。
その後はbyte stuffing、restart marker、複数scanを含むentropy-coded scanを実際のEOIまで構造的に辿る。
EOI後にbyteがある場合、またはMPF（APP2）やMotion Photo／container XMPがある場合は、主画像の後ろに
別の画像・動画とそのmetadataが続き得るため`could_not_check`とする。追加videoのmetadataは解析しない。
PNGはtext chunkを画像データの後ろにも置けるため、上記の上限内で`IEND`まで確認する。IHDRの寸法・
bit depth・color type、chunk名、critical chunk、PLTE、連続したIDATを構造として確認するが、pixelや
deflateはdecodeしない。途中切断、構造不正（unknown critical chunkやindexed colorのPLTE不足を含む）、
metadata CRC不一致、上限超過、全ての圧縮text（`zTXt`）、または`IEND`後の未検査dataは`could_not_check`とする。

PNGのeXIfではGPS IFDを確認し、構文を確認できた非圧縮のtEXt／iTXtでは既知のGPS markerを検出する。
keywordがXMP以外でも検出対象とし、圧縮textや不正なtext構文は`could_not_check`とする。
iTXtのlanguage tagは[RFC 5646](https://www.rfc-editor.org/rfc/rfc5646)の字句構文を確認するが、
language registryやXML内容の妥当性は検証しない。

| check | 意味 |
| --- | --- |
| `gps_found` | 位置情報の項目または既知のGPS markerを検出した。記録前に、metadataを除いたcopyを使うか制作者が判断する。 |
| `no_gps_found` | 完了した上限内の検査でGPS項目を見つけなかった。その他のprivate metadataがない保証ではない。 |
| `could_not_check` | 未対応形式、圧縮text（`zTXt`）、ImageMagickのraw profile、MPF／Motion Photo、不正なmetadataやPNG構造、PNGのmetadata CRC不一致・末尾data、file／chunk／metadata／読み取り・IFD・深さの上限等で確認できなかった。GPSなしとは扱わない。 |

CLIの警告はstderrへ出す。`inbox put --format json`とdecision commandの`metadata_warnings`は、警告となる
`gps_found`と`could_not_check`だけをrole、check、messageで含む。完了した確認である`no_gps_found`は
advisory配列とstderrから省くため、上のtableは画像検査自体のcheck値を説明する。stdoutはJSONのまま保つ。
警告だけで成功・失敗やexit codeを変えない。localhostでは
upload時の選択画像と、Inbox候補の確認画面の各画像の横に警告を表示する。自動除去は行わない。

### `refs <repo>`

current Refs を name 順に出力する。

```text
<name><TAB><commit-oid>
```

reflog を表示する CLI command はまだない。

### `fsck <repo>`

stored object の pathname / OID / canonical bytes と、current Ref heads からの closure を検査する。

```text
objects=<seen> verified=<verified> closures=<roots> issues=<count>
```

issue は stderr へ1件1行で出し、問題があれば最後に `fsck_failed` で終了する。各行は、どの検査で見つかったかを
`store path`（store内の不正なpath）、`object`（保存objectの読み取り・digest検証）、`closure`（Ref headからの到達検証）で示す。

```text
issue: object <oid>: corrupt object: OID digest mismatch; content calculates to <oid>
issue: closure <oid>: missing object (referenced by <tree-oid> at entries["current.image"])
```

closure の issue は Ref head ごとに検査するため、複数の Ref から到達する同じ object の問題は Ref の数だけ表示され、
stdout の `issues=<count>` もその件数を数える。行の文言は人向けであり、自動処理には exit code と `fsck_failed` を使う。
壊れた Record や store 内の不明な file があっても検査は打ち切らず、残りの検査を続けてすべてを issue として出す
（v1.4.0 までは、これらの1件目を error として表示してそこで終了した）。
v1.4.0以降の形式で、v1.3.0 までは各 issue を
`Closure(ClosureIssue { ... })` のような Rust の内部表記で出力する。
Ref が0件なら stored Commit 全件を root とする。

`fsck` は全 structured object の concrete JSON Schema を再実行しない。
Core ingest / restore を通った object は投入時に schema 検証済みである。

### `repair <repo> --from <path> [--from <path>]...`

壊れた、または欠けたobjectを、同じbytesの写しから元に戻す。`--from`には次のいずれかを1つ以上指定する。

- `export`で作ったarchive directory。manifest checksumを検証してから読む
- repositoryのコピー（`cas/objects`を持つdirectory）
- 通常file。全体が1つのBlobの内容として照合される（取り込んだ元画像など）

objectはOIDと完全に一致するbytesだけから戻し、structured objectはcanonicalであることも求める。一致しない写しや
読めない写しは使わず、次の`--from`を試す。Ref、reflog、壊れていないobjectは変更せず、新しいobjectも作らない。壊れていたfileは
上書きせず`cas/quarantine/`へ移す。対象には、current Refだけでなくreflogのheadから到達するobjectも含む（`export`が
要求する範囲と同じ）。Treeなどを戻すとその先の破損が見えることがあるので、戻せるものがなくなるまで検査を繰り返す。
Tombstoneが解決するobjectは、削除の記録を尊重して戻さない。そのpathに壊れたfileが残っていれば`cas/quarantine/`へ移す。
Tombstoneは同じ破損で失われ得るので、戻し始める前に`--from`の全Recordを読み、壊れたobjectのTombstoneがどれかの`--from`にあれば、そのobjectを戻さない（`warning:`で示す）。
`--from`のTombstoneは戻すことを止めるだけで、repositoryが名指ししていないRecordを`repair`が追加することはない。その削除が事実なら、Tombstoneのfile（archiveなら`objects/`内のfile）を`put-record`で加える。
壊れたRecordに写しがなければ、それが何のTombstoneであるかを排除できないので、何も戻さない（`warning:`で示す）。reflogからだけ届くRecordでも同じである。Recordは他のobjectより先に戻す。
repositoryから跡形もなく失われ、`--from`にもないTombstoneは検出できず、その対象を戻し得る。

```text
repaired <oid> from <path>
quarantined <path>
repaired=<count> remaining=<count>
```

`remaining`は壊れたまま、または欠けたまま残ったobjectの数で、TombstoneがあるためRef headとして解決できないCommitも含む。stderrには、使えなかった写しと、何も戻せなかった`--from`を
`warning:`で、検査に残った問題を`fsck`と同じ`issue:`で出す。問題が残れば`fsck_failed`で終了する。

他のprocessがrepositoryを使っていない状態で実行する。`refs.sqlite3`の破損は対象外で、`restore`を使う。

### `export <repo> <archive-dir>`

Refs / reflog を snapshot し、ObjectStore 全体を checksum 付き directory archive へ export する。

- destination は存在してはならない。
- reachable object だけでなく、stored orphan object も含む。
- current Ref heads または historical reflog `new_head` の closure が不完全なら拒否する。
- 全headで一つのbounded Tombstone catalogを共有する。既定はRecord 100,000件／累積1 GiB。
- distinct headのclosure validationは`max_head_validation_nodes=1,000,000`／
  `max_head_validation_edges=10,000,000`が既定。異なるheadが共有closureを再走査したworkも再課金し、
  各headには残量とRepository `GraphLimits`の小さい方を使う。
- complete CAS inventoryは既定100,000 object、copied raw object bytesは累積1 TiBまで。
- Ref snapshot／complete reflogは各100,000 entries、保持するRef名／actor／messageは累積64 MiBまで。
- 生成manifestがrestore側と同じ64 MiB上限を超える場合も`resource_limit`で拒否する。
- current CLIはlibraryのarchive export既定値を使い、override optionは提供しない。library callerは
  `ArchiveExportLimits`でobject／byte／head validation work／scan／Ref snapshotのdefaultを小さくも
  大きくも置き換えられる。0または超過は`resource_limit`になる。
- resource limit失敗ではfinal destinationを公開せず、通常のerror returnではstagingを除去する。
- destinationと同じparentにprocess IDと時刻nonceを含むper-export stagingを使う。process crashでは
  orphan stagingが残り得て、startup cleanupはまだない。
- final publicationはLinux、Android、Apple、Redoxでatomic no-replaceを使う。その他target
  （Windowsを含む）は`storage_error`でfail closedする。
- archive は暗号化・署名されない。
- 成功時は `exported <archive-dir>` を出力する。

format detail は [Local directory archive profile](../spec/core/v0.1/archive-profile.md) を参照する。

### `restore <archive-dir> <repo>`

directory archive を検証し、object、reflog、Refs を復元する。

- Ref / reflog が既に存在する repository は拒否する。
- CAS は空、または同じ manifest OID 集合の exact subset なら失敗 restore を再開できる。
- unrelated object が一つでもあれば `archive_not_empty`。
- object、checksum、OID、schema、closure を再検証する。
- Ref / reflog は object phase と closure 検証の後に公開する。
- destination／manifest object inventory、manifest-declared object bytes、Ref／reflog payload、
  Tombstone scan、全distinct archived headの累積検証workにはexportと同じ既定上限を使う。
  current CLIはoverride optionを提供せず、0、overflow、超過は`resource_limit`になる。
- 成功時は `restored <repo>` を出力する。

## Ref name constraints

- 全体は最大500 bytes。
- slash 区切りの各 segment は1〜128 bytes。
- segment は ASCII lowercase letter または digit で始める。
- 以降は ASCII lowercase letter、digit、`.`、`_`、`:`、`-`。
- empty segment、`.`、`..`、上記以外の top-level namespace は拒否する。

## 既定 limit

| resource | default |
|---|---:|
| CLI structured file read | 16 MiB |
| Blob | 512 MiB |
| creator session / subject label / creator name / rationale | 64 ASCII bytes / 500 / 300 / 5,000 UTF-8 bytes |
| creator generation note: tool / model / prompt / intent / serialized total | 300 / 300 / 8,192 / 2,048 UTF-8 bytes / 16 KiB |
| JSON depth | 128 |
| JSON nodes | 100,000 |
| container members / items | 50,000 |
| closure objects / edges / depth | 100,000 / 1,000,000 / 512 |
| closure dynamic reference-role metadata | 64 MiB（hard ceiling） |
| archive distinct-head validation nodes / edges | 1,000,000 / 10,000,000 |

完全な limit と security boundary は [Security model](./security_model.md) を参照する。

## Error code guide

| code | 意味 |
|---|---|
| `usage_error` | CLI argument または CLI-side structured size error |
| `repository_not_found` | existing repositoryを要するcommandのroot、`cas/`、または`refs.sqlite3`がないか種類が違う。`synapse init PATH`で新規repositoryを作成する |
| `repository_not_empty` | `init` targetが非空でcomplete repositoryではない。内容を確認し、空directoryまたはcomplete layoutを指定する |
| `storage_error` | filesystem、SQLite、clock、unsupported local storage state |
| `invalid_utf8` / `bom_forbidden` | structured input encoding rejection |
| `duplicate_key` / `number_token_forbidden` / `unsafe_integer` / `lone_surrogate` | strict JSON rejection |
| `key_not_nfc` / `identifier_not_nfc` | canonical identity rule rejection |
| `set_not_sorted` / `set_duplicate` | schema-marked set rejection |
| `timestamp_invalid` / `interval_invalid` | canonical time rejection |
| `fixed_point_not_normalized` | ScaledInteger normalization rejection |
| `path_segment_invalid` | Manifest path または Ref name rejection |
| `schema_invalid` | concrete schema / local semantic / graph shape rejection |
| `reference_type_mismatch` | object family または known Record target type mismatch |
| `oid_mismatch` | claimed OID、stored byte、archive object の不一致 |
| `closure_missing` | required object が unresolved |
| `authorization_denied` | admission libraryでidentity／binding／capability／Policy／snapshot／disposition／duplicate等を拒否。`creator-run`はAI／Human routeから透過し得る |
| `human_gate_required` | AIのdecision/release直接更新、または現在のtrusted routeが満たさないPolicy gate |
| `stale_base` | Creative AI publicationでContextPack expected baseとlive base Refが不一致。Human Decisionのdecision/base競合は`ref_conflict` |
| `ref_conflict` | current target Ref、またはHuman Decisionのtrusted proposal Ref/headとexpectationが不一致 |
| `resource_limit` | Core parser / graph / Blob、graph dynamic reference metadata、archive inventory / bytes / head-validation work / manifest limit |
| `archive_invalid` | export destination exists、export元head closure invalid、restore manifest／checksum／archive graph invalid、または`repair`の`--from`がarchive、repository、fileのいずれでもない |
| `archive_not_empty` | restore target に unrelated data または existing Ref がある |
| `fsck_failed` | `fsck`、`repair`、`creator-run`、`creator-report`が一件以上のintegrity issueを発見 |
| `creator_session_exists` | `creator-run`のproposal／decision Refがcomplete sessionとして既に存在するcreate-only conflict |
| `creator_session_incomplete` | base Ref公開後等にproposal／decision Refがpartial stateで残ったcreate-only session。自動resume／cleanupしない |
| `creator_session_not_found` | `creator-report`に必要なcurrent proposal／decision Refがない |
| `inbox_candidate_exists` | `inbox put`の`<inbox-dir>/<slug>`が既に存在する。上書きしないため、別のslugを選ぶ |
| `creator_report_unavailable_after_commit` | `creator-run`のsession commit／fsckは完了したが、続くreport構築が失敗。再実行で上書きせず`creator-report`で再確認する |
| `creator_report_invalid` | current proposal／Feedback／decision snapshot／AI Activity、またはcomparison Tree set／Analysis／tool Actor／adapter digest／ordered input／replay prerequisite／両Ref reachabilityがcreator contractと一致しない |
| `creator_implementation_unrecognized` | comparison evidenceは整合しているが、byte-identity implementation OIDが現在のbuildのbundleでも公開済みreleaseのbundleでもない。新しいreleaseや未リリースのsource buildで作ったsession。retry不可、identityへの影響なし |
| `authentication_required` | application routeのcredentialをAuthenticatorが受理しない。`creator-run`のfixed Pilot routeから透過し得る |
| `project_access_denied` | application routeのmalformed／unknown／forbidden project、またはproject-scoped handle/profile不一致。`creator-run`から透過し得る |
| `execution_permit_invalid` | AIまたはHuman application permitがwrong session／instance、consumed、revoked、expired、またはClock backward。`creator-run`から透過し得る |
| `execution_failed` | trusted application Executorがerrorまたはpanic。`creator-run`から透過し得る |
| `configuration_invalid` | trusted application control-plane configurationが不正。`creator-run`から透過し得る |
| `service_unavailable` | applicationのlock／counter等のoperational failure。`creator-run`から透過し得る |

上表のCore admission codeは`CreativeAiRuntime`／`HumanDecisionRuntime` library boundaryで実装されている。
現在のCLI `update-ref`はContextPackやtrusted identity／Policy／proposal authorityを受け取らないため、
admission authorizationや`stale_base`を評価せず、target Ref競合には`ref_conflict`を返す。
これらapplication codeのexact messageは順に`authentication required`、`project access denied`、
`execution permit invalid`、`execution failed`、`application configuration invalid`、
`application service unavailable`である。Core semantic errorはauthorized AI／Human permitをburnしたfinal
publicationからだけ透過される。AI preflight denialは`configuration_invalid`、そのoperational failureは
`service_unavailable`へ正規化され、Humanに別Core preflightはない。low-level commandはこれらを返さないが、
AI／Human routeを内部利用する`creator-run`は返し得る。

## 未実装 command

`read-object`、`log`、`diff`、`checkout`、`merge`、Ref delete、object delete / GC、reflog view、
JSON output、stdin input、`publish-proposal`、`publish-decision`、projection `rebuild`／timeline／
dependency／Analysis lineage／closureのgeneral queryは現在の CLI にない。`creator-report`はcreator session専用の
bounded timelineである。ProjectionのRust APIは実装済みだが、automatic refresh、
SurrealDB adapter、全8-query／benchmark比較は未実装である。
`publish-proposal`／narrow `publish-decision`相当のprocess-local application library routeが実装されたことは、
HTTP／JWT、durable permit service、一般的なHuman workflow、Projection application route、または
general Human Decision／Projection CLI commandを提供したという意味ではない。`creator-run`は3画像・single creator・
create-only sessionへ固定したPilot orchestrationである。
