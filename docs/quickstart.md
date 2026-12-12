# SynapseGit Core Quickstart

この手順では、Stage 0 fixture を使って local repository を作り、Commit を Ref へ公開し、
`fsck`、directory export、別 repository への restoreまでを実行する。後半ではcreator historyから
read-onlyなlocal publication bundleも生成する。

Status: **実装済みの local CLI を対象**<br>
Audience: 利用を試す人、実装へ参加する人<br>
所要時間: 初回 dependency build を除いて1分以内

> 画像と実際のlocalhost画面を使って利用者flowを試したい場合は、先に
> [15分 壁画チュートリアル](./tutorial/README.ja.md)を利用してください。このQuickstartは
> protocol fixture、archive、restoreまでを開発者向けに確認する低水準flowです。

## 前提

- Rust 1.88 以降
- Bash などの POSIX-compatible shell
- repository root で command を実行すること
- Node.js 18 以降は fixture verifier を実行するときだけ必要

network service、database server、SurrealDB は不要である。SQLite は bundled build を使用する。
workspaceにはprocess-local authenticated Creative AI route、そこから成功したproposalに限定した
narrow Human Decision application route、disposable SQLite ProjectionStore libraryも含まれるが、
下記のfixture demoはそれらを起動しない。後半の`creator-run`だけがAI／Human routeをfixed local
orchestrationとして内部利用する。

## 1. build する

```bash
cargo +1.88.0 build --release -p synapse-cli --locked
```

統一CLIは`target/release/synapse`に生成される。`synapse serve`は以前の
`synapse-local` optionsを受け、`synapse present export`／`preview`は以前の
`synapse-present` optionsを受ける。
protocol fixture 自体も検証する場合は次を実行する。

```bash
node scripts/verify_core_fixtures.mjs
```

## 2. end-to-end demo を実行する

以下は repository root から Bash でそのまま実行できる。

```bash
SG=target/release/synapse
# macOSのmktemp -dはsymlinkの/var配下を返す。後のpresent exportが拒否されないよう実体pathを使う。
DEMO="$(mktemp -d)" && DEMO="$(cd -P -- "$DEMO" && pwd)"
REPO="$DEMO/repository"
ARCHIVE="$DEMO/archive"
RESTORED="$DEMO/restored"
FIX=spec/core/v0.1/fixtures

"$SG" init "$REPO"

for name in \
  actor-ai actor-creator-a policy delegation-grant \
  context-pack ai-activity
do
  "$SG" put-record "$REPO" "$FIX/$name.json"
done

"$SG" put-blob "$REPO" "$FIX/proposal.txt"
"$SG" build-tree "$REPO" "$FIX/base-tree-a.json"
"$SG" commit "$REPO" "$FIX/base-commit.json"
"$SG" build-tree "$REPO" "$FIX/proposal-tree.json"
HEAD="$("$SG" commit "$REPO" "$FIX/proposal-commit.json")"

"$SG" update-ref \
  "$REPO" \
  proposal/agent/demo \
  - \
  "$HEAD" \
  --actor demo-user \
  --message "Quickstart proposal"

"$SG" fsck "$REPO"
"$SG" export "$REPO" "$ARCHIVE"
"$SG" restore "$ARCHIVE" "$RESTORED"
"$SG" refs "$RESTORED"
"$SG" fsck "$RESTORED"

echo "demo data: $DEMO"
```

主な期待出力は次のとおりである。OID は省略表示している。

```text
objects=11 verified=11 closures=1 issues=0
proposal/agent/demo  commit:sg-oid-v1:sha256:21f1e5...
```

`ARCHIVE` は単一 file ではなく、manifest、checksum、objects、Refs、reflog を含む **directory archive** である。

## 3. creator Pilotとbyte identity reportを試す

画像形式はdecodeされないため、最小確認には任意の3 fileを使える。

```bash
CREATOR_REPO="$DEMO/creator-repository"
printf 'original bytes\n' > "$DEMO/original.bin"
printf 'current bytes\n' > "$DEMO/current.bin"
printf 'caller supplied proposal bytes\n' > "$DEMO/proposal.bin"

"$SG" init "$CREATOR_REPO"
"$SG" creator-run "$CREATOR_REPO" wall-1 \
  "$DEMO/original.bin" "$DEMO/current.bin" "$DEMO/proposal.bin" \
  --subject "North wall" --creator "Aki" --decision adopt
"$SG" creator-report "$CREATOR_REPO" wall-1
"$SG" creator-report "$CREATOR_REPO" wall-1 --format json
```

`--format json`はこの検証済みreportを、プライベートなローカル専用JSON contract
（`"format": "synapsegit-cli-creator-report-v1"`、`"scope": "private_local"`）として一つのdocumentへ
出力する。共有可能なbundleではないため、他者へ渡す場合は既存の`synapse present export ... --public`を
使う。詳細は[CLI reference](cli_reference.md#--format-json)を参照する。

`creator-run`はimported／reference-only CaptureProfile、original／current Observation、専用
`software_tool` Actor、byte-identity AnalysisResult、AI proposal、Human Decisionを手書きJSONなしで作る。
期待する比較出力は`comparison_status=succeeded`、`comparison_comparability=partial`、
`byte_identity=different`、`byte_identity_only`を含むreason codesである。同じbytesを二つの入力へ渡せば
`byte_identity=identical`になるが、これは物理的対象が不変だったという意味ではない。異なるbytesも
視覚・物理変化を証明しない。adapterはpixel、EXIF、media formatをdecodeせず、registrationを行わない。

v0.8.0のlocalhost UIでは、生成メモ、画像上の判断ピン、完了記録からの派生セッションも利用できます。
[Creator操作ガイド](creator_workflow.md)に操作手順・保存範囲・上限をまとめています。

## 4. 作者外へ説明するlocal bundleを生成する

公開形式v1は派生セッションに未対応です。completeな派生を含む全件exportは拒否されるため、
通常の3画像取り込みで作成したセッションを`--session`で指定してください。
公開用文章は[localhostフォーム](presentation_sidecar.md)からも準備できます。

sourceのprivate rationaleを公開へ昇格させず、別途author-suppliedな公開文をsidecarへ記述する。

```bash
PRESENTATION="$DEMO/presentation.toml"
PUBLIC_VIEW="$DEMO/public-view"

printf '%s\n' \
  'title = "North wall history"' \
  'summary = "A reviewable account of the proposal and Human decision."' \
  '' \
  '[sessions.wall-1]' \
  'public_decision_note = "This proposal was selected for the recorded next state."' \
  > "$PRESENTATION"

"$SG" present export "$CREATOR_REPO" "$PUBLIC_VIEW" \
  --session wall-1 \
  --presentation "$PRESENTATION" \
  --public \
  --github

"$SG" present preview "$PUBLIC_VIEW"
```

`--github`はGitHub-readyな`target/README.md`等をlocal生成するだけで、upload、Git operation、
network requestを行わない。rootの`projection.json`、`story.md`、JavaScriptなし`index.html`は同じ
provider-neutral semanticsから生成される。`manifest.json`と`checksums.json`はtarget、visibility、
source fingerprint、fixed inventoryを検証可能にする。existing CASはread-onlyで、raw assets、private
rationale、internal Actor ID、repository pathをbundleへcopyせず、raw asset renderingも行わない。
実案件では先に`synapse serve`と同repositoryのwriterを全て停止する。source SQLiteは直接openせず、
checkpoint済みで最大512 MiBのmain fileをSHA-256付きでprivate temporary fileへcopyし、copy後のsource
SHA-256との一致を確認してtemporary copyだけをopenする。`-wal`／`-shm`／`-journal` sidecarまたはdigest不一致は
`read_only_source_busy`となり、512 MiB超過は拒否する。exportは最大100 creator sessionsを扱う。
output parentは既存のreal directory、destinationは不存在でなければならない。

## この demo で起きること

```mermaid
sequenceDiagram
    participant CLI
    participant Core
    participant CAS as Filesystem ObjectStore
    participant Ref as SQLite RefStore

    CLI->>Core: put Blob / Record / Tree / Commit
    Core->>Core: strict parse + schema + semantic validation
    Core->>CAS: canonical bytes + recalculated OID
    CLI->>Core: update-ref(expected = absent, new Commit)
    Core->>CAS: verify typed closure
    CAS-->>Core: complete
    Core->>Ref: compare-and-swap + append reflog
    Ref-->>CLI: new head
```

- 同じ canonical object または Blob の再投入は同じ OID を返す。
- Ref 作成時の `-` は「現在 head が存在しないこと」を expected value にする。
- 既存 Ref の更新では、`-` の代わりに current Commit OID を渡す。
- expected value が stale なら `ref_conflict` となり、Ref と reflog は変更されない。
- Ref 更新前に、新しい Commit から必要 object へ到達できるかを検証する。
- restore は checksum、OID、schema、closure を再検証し、Ref を最後に復元する。

## 重要な現在の境界

> **CLI は authentication / authorization を実装していない。**

`--actor` は reflog metadata であり、本人性を検証しない。現 CLI は呼出者が
`decision/*` や `release/*` を更新することも技術的には防がない。
一方、Rust libraryの`synapse-application`はAI requestをcredential、project selector、opaque handle／permitへ
限定し、injected Authenticator、exact project map／process ACL、Core preflight、exclusive-TTL one-shot permit、
single trusted Executor、実行後reauth／project FIFO fenceを実装する。`synapse-core::CreativeAiRuntime`は
AI proposal admission、exact capability／snapshot-output binding、checkpoint／single-base-parent、
base non-Tree preservation、decision/release拒否、transaction-time expiry／atomic `stale_base`をfull revalidationする。
AI成功時の`AiPublicationReceipt`はsame-instance/project/proposal-boundな`AdmittedProposalHandle`を返す。
同じapplicationのHuman control planeはそのhandleをborrowし、reusable Human profileとserver-fixed candidateを
one-time registrationへ束縛する。Human requestはcredential、exact project、opaque registration／permitだけを渡し、
application TTL、live ACL／profile、FIFO fenceを通って`HumanDecisionRuntime`のfull validation／CASへ進む。
handleはdenial後の修正版registrationへ再利用できるが、registrationとpermitはone-shotである。
`HumanDecisionRuntime`はtrusted authenticated single human、Policy、proposal／baseを固定し、supported
dispositionだけをcanonical `decision/*`へatomicに記録する。
前半のlow-level fixture demoはどのadmission routeも使わず、`update-ref`をlocal trusted operator primitiveとして
実行する。後半の`creator-run`だけは、AI／Human routeをfixed local Pilot orchestrationとして内部利用する。
applicationはHTTP／JWT serverではなく、Projection routeを持たない。concrete credential／persistent human
membership、restartを越えるACL／permit、multi-process fence、organization／quorum、release／modified／partial
workflow、ExecutorのOS sandbox／egress、Grant revocationは未実装である。

library routeのtestだけを実行する場合は次を使う。

```bash
cargo test -p synapse-application --locked
```

`synapse-projection::SqliteProjectionStore`はRust libraryとして実装済みだが、CLI commandと
automatic refreshは未実装である。caller-suppliedなconsistent Ref snapshotから明示的にrebuildする
派生indexであり、Subject timeline、Observation dependency、Analysis lineage等をqueryできる。
`RefScope`はACLではなく、authorization、RefStore、archive、recoveryの代わりにはならない。
`synapse present`の`PublicProjection`は作者外への表示用contractであり、この内部query indexとは別物である。
詳細は [Security model](./security_model.md) を参照する。

## command 一覧

```text
synapse init <repo>
synapse put-blob <repo> <file> [--claimed <oid>]
synapse put-record <repo> <file> [--claimed <oid>]
synapse build-tree <repo> <file> [--claimed <oid>]
synapse commit <repo> <file> [--claimed <oid>]
synapse put-object <repo> <file> [--claimed <oid>]
synapse update-ref <repo> <ref> <expected-oid|-> <new-oid> [--actor <id>] [--message <text>]
synapse refs <repo>
synapse fsck <repo>
synapse export <repo> <archive-dir>
synapse restore <archive-dir> <repo>
synapse creator-run <repo> <session> <original> <current> <ai-output> --subject <label> --creator <name> --decision <adopt|reject|defer> [--rationale <text>]
synapse creator-report <repo> <session> [--format text|json]

synapse serve --project KEY=PATH [--label KEY=LABEL] [--archive-root PATH] [--import-root KEY=PATH] [--port PORT] [--open]
synapse present export <repo> <output-dir> [--session <id>] [--presentation <presentation.toml>] [--public] [--target <synapse|github> | --synapse | --github]
synapse present preview <bundle-dir>
```

`synapse serve`の`--project`は1つ以上必要で、繰り返し指定できる。`--open`はv1.5.0より新しいbuildだけが受け付ける。

`cargo run` を使う場合は Cargo と CLI 引数の間に `--` が必要である。

```bash
cargo run -p synapse-cli -- --help
```

## よくあるエラー

| code | 主な原因 | 対応 |
|---|---|---|
| `usage_error` | 引数不足、structured input size 超過 | `synapse --help` と file size を確認する |
| `schema_invalid` | concrete schema または semantic rule 不一致 | `record_type`、required field、set order を確認する |
| `oid_mismatch` | `--claimed` と再計算 OID が不一致 | body と object family を確認する |
| `closure_missing` | Commit から必要 object へ到達できない | Ref 更新前に依存 Blob / Record / Tree / parent を投入する |
| `ref_conflict` | expected head が current head と異なる | `refs` で current head を読み、branch または明示 merge を選ぶ |
| `resource_limit` | input、graph、archive object件数／bytes／manifest等が実装上限を超えた | input またはrepositoryを分割し、既定上限を [Security model](./security_model.md) で確認する |
| `unsafe_path` | 安全のためpathが拒否された。例: `present export`の出力先や`--presentation`のparentまでのpathにsymlinkがある（macOSの`/tmp`・`/var`など） | messageが上位folderのsymlinkを示す場合は、示された解決後のpathが意図した場所ならそれを渡すか、home directory配下に置く |
| `archive_invalid` | checksum、manifest、OID、closure の不一致 | archive を変更せず export 元から作り直す |
| `archive_not_empty` | restore 先に object または Ref が存在する | 新しい空 repository path を使う |
| `fsck_failed` | integrity issue が見つかった | 元 data を保全し、手編集しない。正しい写しがあれば `synapse repair` で戻す（[手順](./creator_workflow.md#記録が壊れたときに元へ戻す)） |
| `read_only_source_busy` | `synapse serve` などが source repository を使っている、または突然止まった process が `refs.sqlite3-wal` 等を残した | process を止めて再実行する。残った file は削除せず [手順](./creator_workflow.md#exportがrepositoryを使用中と報告したとき) に従う |
| `creator_session_exists` / `creator_session_incomplete` | create-only session名がcomplete／partial stateですでに存在する | current creator Refsを診断し、completeなら`creator-report`、新規runなら別session名を使う |
| `creator_report_invalid` | current creator Refs、lineage、既知byte-identity evidenceがsession contractと一致しない | Ref／CASを保全し、手編集せず不一致を調査する |
| `creator_implementation_unrecognized` | sessionを作ったbuildのbyte-identity implementationを、このbuildが認識しない（新しいreleaseや未リリースのsource build） | データ破損ではない。作成したbuild、またはそれ以降のreleaseで開く |

## 次に読む

- object graph と Record の役割: [Core データモデル](./core_model.md)
- Pilot で利用者へ返す価値: [使用ガイド](./usage_guide.md)
- 書込み・保存 backend の境界: [Runtime architecture](./runtime_architecture.md)
- CLI 開発と test: [Contributing](../CONTRIBUTING.md)
