# SynapseGit Core 使用ガイド

Status: **Core v0.1 implemented; formats frozen for v1.x**

このガイドは、SynapseGit Coreの想定利用者、Pilotでの使い方、現在このリポジトリで実行できる範囲をまとめる。現時点ではproduction向け制作アプリやcapture clientを提供していないが、3画像から手書きJSONなしで一sessionを記録するboundedなlocal single-creator Pilotと、v0.3.0で導入されv0.4.0にも収録されるimport／review／diagnostics／bounded `fsck`のloopback-only UI、作者外の人とAIへ履歴を説明するread-only local publication bundleまで実装されている。利用フローの図は実装済み境界に加えて構想とPilot仮説を含む。

対象はSynapseGit Coreのみであり、Chrono-Engine、歴史的人物の思考再現、自動利益分配はこのガイドとCore v0.1の対象外である。

## 関連資料

- [Documentation index](./README.md)
- [15分 壁画チュートリアル](./tutorial/README.ja.md)
- [15-minute mural tutorial (English)](./tutorial/README.md)
- [実制作事例: 星月夜の上塗り](./examples/starry-night/README.ja.md)
- [v0.11.1 release notes](./releases/v0.11.1.md)
- [5分Quickstart](./quickstart.md)
- [Native localhost application起動手順](../deploy/local/README.md)
- [想定利用者別シナリオ（PPTX・日本語）](./presentations/synapsegit_user_scenarios_ja.pptx)
- [PPTXの利用・再生成手順](./presentations/README.md)
- [Core構想](./core_concept.md)
- [Coreデータモデル](./core_model.md)
- [Core Protocol v0.1](../spec/core/v0.1/README.md)

## Localhost applicationを起動する

現在の`SynapseGit Local`は、CloudやDockerへ配置するserviceではなく、利用者のmachine上でnativeに動く
single-user applicationである。repository directoryを先に作り、binaryへtrustedなproject mappingを渡す。

```bash
cargo +1.88.0 build --release --locked -p synapse-cli

./target/release/synapse init "$HOME/SynapseGit/demo"
./target/release/synapse serve \
  --project "demo=$HOME/SynapseGit/demo" \
  --label "demo=Demo project"
```

terminalに表示された`http://127.0.0.1:8787`をbrowserで開き、終了時はCtrl-Cを押す。LinuxとmacOSでは、
terminalを閉じたときや、`kill`やservice managerが送るSIGTERMでも同じく、処理中のrequestを最大10秒待って
repositoryを閉じてから終了する。2回目のCtrl-C、SIGTERM、SIGHUP（terminalを閉じる）でrequestの待ちは終わるが、すでに始まった
repositoryの処理は必ず最後まで終える。`nohup`で起動した場合もSIGHUPは停止の要求として扱うため、terminalを
閉じると停止する。terminalを閉じた後も動かし続けるには、`tmux`や`screen`の中で起動するか、Linuxでは
`setsid`で起動するか、service managerで動かす。hostは
`127.0.0.1`固定で、network共有用のoverrideはない。複数projectは`--project KEY=PATH`を繰り返して登録する。
この例では`init`でrepositoryを明示的に作る。`synapse serve`は既存の空directoryも初期化できるが、存在しないpathと非空の非repositoryを拒否する。v0.8.0はproject画面からsessionを作成でき、
後述の`creator-run`で同じpathへ作成したsessionも表示できる。

UIで現在読めるのはproject status、Refs／reflog、creator sessionのreport／timeline／evidence／画像である。
v0.8.0ではoriginal／current／caller-supplied AI outputの三fileをbounded stagingへuploadし、proposalを
同じprocess内でHuman `adopt`／`reject`／`defer`できる。review前にprocessを終了するとauthorityは復元できず、
sessionはincompleteになる。read-only incomplete diagnosticsと、exact project確認付きの
server-bounded background `fsck`／poll UIもtagged v0.8.0の`SynapseGit Local`機能に含まれる。
tagged v0.8.0は`--archive-root`指定時のexact confirmation付きarchive export／empty-target restore APIも提供する。
v0.8.0はproject画面にarchive UIを追加した。restoreは空の表示中登録projectに固定され、一覧slug、exact target key、
empty-target checkbox、browser確認、queued/polled jobを必要とする。成功後はreport一致確認とhistory再読込linkを表示する。
automatic recoveryのUIは未実装である。詳しいoption、limit、
localhost security boundary、GCP CLI smokeとの違いは[native localhost runbook](../deploy/local/README.md)を参照する。

![SynapseGit Localの完了creator sessionにあるOriginal、Current、AI outputの三つの画像role](./assets/synapse-local/creator-session.png)

*完了sessionの画像sectionです。Original／Current／AI outputを確認できます。
同じsessionの他のsectionにHuman Decision、AI outputの選択状態、byte-identity evidenceがあります。*

v0.8.0では、privateな生成メモ・判断ピンを記録し、完了記録のOriginal／Currentを再利用して
別の候補を試せます。[Creator操作ガイド](creator_workflow.md)に手順をまとめています。
通常取り込みの完了セッションには公開用文章フォームもありますが、派生セッションの公開v1出力は未対応です。

## 将来の想定利用者とv0.1で返せる価値

次の「将来価値」は導入構想であり、v0.1の実装状態を表さない。現在のpreviewを直接扱えるのは、
local CLIを利用できるtechnical creator、researcher、tool builder、developerである。

| 将来の利用者 | 想定する最初の場面 | 将来価値 | v0.1で実際に返せるもの |
|---|---|---|---|
| 画家・壁画家 | 制作session前後を同じ視点から記録する | 前後比較、差分候補、制作process pack | callerが用意した3 file、byte identity、Human Decisionのlocal report。visual diffなし |
| 建築家 | Plan、直前現況、現在現況を照合する | 設計変更理由、採用・是正・保留の判断card | opaque fileと提案の採否履歴。BIM／CAD連携と適合判定なし |
| 施工・修復担当 | Hold Pointや不可逆な処置の前後を残す | 進捗・処置報告、EvidenceGap、引き渡し資料 | checksum付きlocal archiveとreport。field capture workflowなし |
| デザイナー | 複数tool・参考資料・AI案の採否をつなぐ | Proposalの比較、却下理由、可搬なContextPack | caller-supplied candidateの帰属、`adopt`／`reject`／`defer`記録。model実行なし |
| 制作チーム・後任 | DecisionまたはReleaseから重要変更を辿る | 根拠、制約、未解決事項、未採用案への到達 | local viewerとexport／restore。multi-user認証・共同作業なし |

Coreは既存の制作ソフト、BIM/CAD、ペイントツールを置き換えない。それらを横断して、物理対象、成果物、観測、判断を接続する。

## Pilotでの基本的な使い方

最短で実装済みflowを体験する場合は、次のsynthetic fixtureを使う
[15分 壁画チュートリアル](./tutorial/README.ja.md)から始める。

| Original | Current | AI-attributed proposal |
|---|---|---|
| ![synthetic original mural](./tutorial/assets/mural-original.png) | ![synthetic current mural](./tutorial/assets/mural-current.png) | ![synthetic AI-attributed proposal](./tutorial/assets/mural-ai-proposal.png) |

このsampleは実在作品や実処置のevidenceではない。実際の`creator-run`、Human Decision、
`creator-report`、localhost UI、`synapse present`を一つの再現可能なflowとして示す。

現物の写真にOriginal／Currentを割り当てる例は、[星月夜の上塗り](./examples/starry-night/README.ja.md)で
確認できる。v1.0.0での開発者本人の制作であり、参照した2026-10-09の記録には5件のHuman `adopt`判断と公開bundleがある。
採用は提案bytesを選んだ記録で、物理的な制作が地図どおりに進んだことは示さない。工程3では途中写真がなくCurrentを近似しており、その限界も明記している。

tutorialの後に自分の実制作を数週間試す場合は、[実制作 Pilot 開始前チェックリスト](./creator-pilot/start-checklist.ja.md)で
対象、保存先、復元確認、privateな記録、停止条件を先に決める。終了時は同じdirectoryの
[振り返り・継続判断テンプレート](./creator-pilot/retrospective-template.ja.md)へ観測値と判断を分けて残す。

### 1. 一つの対象を選ぶ

最初から建物全体や制作活動全体を対象にしない。キャンバス、壁画、小規模な壁面、内装の一区画など、時間を通して追跡する一つの`Subject`を選ぶ。

### 2. 記録する節目を決める

常時監視ではなく、次のような意味のある節目を選ぶ。

- 制作sessionの開始・終了
- 案の承認、設計変更、検査
- 解体、被覆、防水、封止、ワニス等のHold Point
- 修復処置の前後
- 公開、引き渡し、基準版の固定

緊急対応や記録不能な範囲は、作業を止める理由にせず、後追い記録と`EvidenceGap`を許す。

### 3. Capture Profileを選ぶ

| Profile | 最低限残す条件 | 利用できる比較 |
|---|---|---|
| `Imported` | 画像と取得経路 | 参考記録、限定的な外観比較 |
| `Repeatable` | station、viewpoint、許容位置誤差 | 同一視点系列の候補差分 |
| `Calibrated` | marker、scale、色・照明等の校正 | 定義された精度内の寸法・色比較 |

精密な主張が不要な通常Captureへ、校正作業を一律に要求しない。一方、条件が不足するObservationから精密な色・寸法変化を確定表示しない。

### 4. 撮る・取り込む

通常Captureでは長文を要求せず、画像、対象、時刻、状態chip、任意の一言または音声を基本にする。Pilot UX目標は能動入力中央値20秒以内であり、現時点の実績値ではない。

現在の`creator-run`は撮影機能ではなく、利用者が用意したoriginal／current fileを`Imported` Observationとして
取り込む。fileから信頼できる撮影時刻を得たとは扱わず、Observationの`capture_time`とActivityの
`valid_time`は`unknown`にする。画像bytes、EXIF、filenameから外部時刻や物理状態を捏造しない。

### 5. 三者を比較する

```mermaid
flowchart LR
    P["Plan<br/>実現したかった状態"] <-->|計画との適合| C["Current Observation<br/>現在観測した状態"]
    O["Previous Observation<br/>直前に観測した状態"] <-->|時間変化| C
```

画像差分は`Analysis`であり、物理変化の確定事実ではない。registration失敗、遮蔽、blur、露出不良、欠測を「変化なし」へ置き換えない。
現在のcreator Pilotが行うのは、callerがoriginal／current roleを与えた二つのObservationについて、verified primary
Blob OIDが同じか異なるかを記録する保守的なbyte-identity比較だけである。pixel／EXIFをdecodeせず、画像registration、
visual change、physical changeを判定しない。`identical`でも物理対象の不変を、`different`でも外観または物理変化を
確定しないため、結果のcomparabilityは`partial`である。

### 6. 人が意味を確定する

差分候補を、実変化、照明、影、遮蔽物、濡れ・乾燥、不明などへ分類する。採用理由、未解決事項、次に守る制約を必要最小限だけ確認し、Decision Commitとして節目を残す。Pilot UX目標は通常Commitの能動入力中央値30秒以内である。

現在の`creator-run`は`adopt`、`reject`、`defer`の三つを受け付ける。`adopt`はAI proposalを
`adopted_unchanged`としてdecision snapshotへ選び、`reject`／`defer`はbase snapshotを維持する。
どの場合もAI outputとproposal Refは削除しない。reportはagentへの記録上の帰属を
`proposal_attributed_to_agent`、入力bytesの由来を`ai_output_source=caller_supplied`、reviewerを
`reviewed_by_human`として分離する。attributionはcommandやmodelが第三fileを生成した証明ではない。
このPilotが作るDecisionFeedbackはreason `unspecified`、`visibility=private`、
`training_use_policy=prohibited`を既定にする。

### 7. 報告・引き継ぎ・archiveへ返す

選択した履歴から、進捗、制作process、処置記録、As-recorded、引き継ぎ資料を構成する。現在のlocal Coreはchecksum付きdirectory archiveをexportし、空repository、または同じarchiveの失敗restoreが残したexact object subsetへrestoreできる。localhost UIは既存sessionのreport／timeline／evidence／画像、boundedな三file upload／same-process review、archive export／固定empty-target restoreを統合する。restoreはpathやdynamic targetを選ばず、失敗時に自動resume、cleanup、review recoveryを行わない。capture、画像registration・visual比較、restart後のreview再開は未実装である。具体的なbrowser round tripは[native localhost runbook](../deploy/local/README.md#browser-archive-round-trip)を参照する。

`creator-report`はUIではないが、一つのconsistent Ref snapshotからcurrent proposal／decisionを解決し、
同じsnapshotで一時SQLite Projectionをrebuildする。Subject extensionのsession manifestからEntityIdを復元し、
DecisionFeedbackを含むlineageとbase／proposal／decision snapshotを再検証して、SubjectのObservation／Activity
timeline、3画像OID、decision、reviewerをtext表示する。`selected=true`になるのは`adopt`だけで、
`reject`／`defer`は`selected=false`である。timelineは`original_observation`、`current_observation`、
`image_import`、`ai_proposal`の各stageについて、run内で単調増加するrecording timestampと
`*_recorded_at_fallback` basisを表示する。撮影時刻、AI execution time、外部eventの物理順序ではない。
新しいsessionでは、byte-identity AnalysisResultも検証し、
`comparison_analysis`、`comparison_adapter`、`comparison_status`、`comparison_comparability`、
`byte_identity`、`comparison_reason_codes`、`comparison_replay_ready`、`comparison_warning`を表示する。
`comparison_replay_ready=true`はordered inputとadapter implementation／configuration等のprerequisite objectが
利用可能というsummaryであり、runtime互換性やexact replayを保証しない。base Treeにcomparison evidenceを持たない
legacy-shaped sessionは`comparison=unavailable`と表示する。このshapeは作成時期を証明せず、byte同一性や
「変化なし」を推測しない。
reportは`fsck`がcleanでなければ拒否する。別commandの`export`／`restore`後にも同じOIDとreportを
再構築できることをprocess testで検証している。

v0.3.0で導入されv0.4.0にも収録される`synapse-present export`は、existing CASを変更せず、Ref SQLiteのdigest検証付きprivate
stable copyからcanonical `projection.json`、`story.md`、JavaScriptなし`index.html`、manifest、checksum、
target layoutへ翻訳する。
Original／Current／AI-attributed proposal／Human Decision、adopt／reject／defer、未採用proposalを保持する
便益、byte-identity-onlyの限界をHuman／Machine viewで一致させる。private rationale、internal Actor ID、
repository path、raw assetは出力せず、公開説明は別の`presentation.toml`から`author_supplied`として加える。
これはCore archiveではなく、正本でもauthorization入力でもない。GitHub targetもlocal fileを作るだけである。

## Creative AIを使う場合

```mermaid
flowchart LR
    Q["credential + project + opaque handle"] --> B["Application preflight<br/>one-shot permit"]
    C[ContextPack + Policy + DelegationGrant] --> B
    B --> A["trusted Executor<br/>AI run"]
    A --> Z["reauth + FIFO fence<br/>live ACL/profile"]
    Z --> P["Core full revalidation<br/>proposal/*"]
    P --> H["AiPublicationReceipt<br/>admitted proposal handle"]
    H --> HC["Human profile + server-fixed candidate<br/>registration"]
    HC --> HP["human credential + exact project<br/>one-shot application permit"]
    HP --> G["HumanDecisionRuntime<br/>full validation / CAS"]
    G -->|adopt unchanged| D["decision/*"]
    G -->|reject / defer / experiment| F[DecisionFeedback]
    P -. unimplemented release gate .-> R["release/*"]
    F --> N[Next ContextPack]

    A -. protocol forbids .-> D
    A -. protocol forbids .-> R
```

> **実装境界:** `synapse-application`は、injected Authenticator、exact project map／process ACL、
> candidate-independent Core preflight、exclusive-TTL one-shot permit、single trusted Executor、実行後
> reauthentication／FIFO fenceを持つlocal AI routeを実装する。`synapse-core::CreativeAiRuntime`は
> preflightと生成済みAI proposalのfull publication時に
> Actor × Grant × Policy × runtime capability、object／project binding、proposal-only、
> exact capability照合、snapshot/output binding、decision/release拒否、transaction-time expiry／
> atomic `stale_base`照合を実装する。同じapplicationのnarrow Human routeはAI成功時の
> same-instance admitted proposal handle、reusable Human profile、server-fixed candidate、one-shot
> registration／permitを束縛して`HumanDecisionRuntime`のfull `decision/*` admissionへ接続する。
> HTTP／JWT、durable／distributed ACL・permit、release／modified／quorum approval、OS sandbox／egress、
> Grant revocation、general Projection application routeは未実装である。CLIの`creator-run`はfixed local
> Pilot identity／profile／prepared Executorを組み立ててAI／Human routeを内部利用するが、一般的な
> publish routeや実利用者authenticationを公開しない。

- AI requestはcredential、project selector、opaque execution handle／permitだけを送る。applicationは認証後に
  exact server mapとACLでprojectを選び、reusable profileとone-time registrationからauthority／targetを構築する。
  malformed／unknown／forbidden projectは同じpublic semantic resultで、requestからactor、OID、Ref、capability、
  repository path、Clock、Executorを選べない。
- Core preflightはcandidateなしでauthorityとlive base／target expectationをread-checkするが、Refを予約しない。
  permitはExecutor前にburnされる。Executor完了後は再認証してからFIFO fenceへ入り、live ACL／profileを再確認し、
  Coreがauthority／candidate／output／Grant／base／target CASをすべて再検証する。
- AI成功時の`AiPublicationReceipt`はCore decisionと、application instance／project／proposal Ref/headへ
  束縛されたnon-Clone `AdmittedProposalHandle`を返す。Human control planeはこのhandleをborrowして
  reusable profileとserver-fixed Decision Commit／Feedback／messageをone-time registrationへ束縛する。
  denial後は同じhandleで修正版を再登録できるが、registrationとpermitは再利用できない。
- Human requestはcredential、exact project selector、opaque registration／permitだけを渡す。prepareは
  live ACL／profileを検査してapplication TTLだけのpermitを発行し、publishは認証後にburnしてから
  同じFIFO fence内で再検査し、Core full validation／proposal precondition／decision CASまで保持する。
  Human routeに追加ExecutorやCore preflight、publish中のreauthはない。Authenticator callbackはfence／state／
  Repository lockの外で動くpoint-in-time decisionである。fenceはprocess-local ACL／profile mutationを
  線形化するが、外部credential storeの即時revocation fencingは保証しない。permit TTLがwindowをboundedにし、
  production adapter／lease semanticsはdeployment責任である。
- AI routeはGrantの期限、data class、resource、writable Ref prefix、output上限と、
  Activity／ContextPack／Policy／Commit cross-linkを検査する。
- candidateはcheckpointかつContextPack baseだけをparentに持つ。base snapshotの全non-Tree objectを
  保持し、current base snapshotとの差分でoutputを束縛する。新規Recordはagent assertedなAnalysisResult／Claimだけを許す。
- Coreはopaque Blobの用途からcapabilityを推論しないため、embedding serviceがmodel／tool実行前に
  exact setを分類・認可する。GrantはSQLite transaction開始直後にも時刻を再検査する。
- AI routeは`proposal/*`だけを作り、`decision/*`と`release/*`を
  `human_gate_required`で拒否する。別のHuman Decision routeはsingle human、Policy、proposal／baseを固定し、
  `adopted_unchanged`、`rejected`、`deferred`、`experiment_only`だけをcanonical `decision/*`へ記録する。
- Human reviewerはAI responsible principal／ContextPack・Grant asserter／Grant direct principalと同一で、
  proposalはexactly one AI Activity、decisionはexactly one DecisionFeedback transitionに限定される。
- Human Decision routeは同じproposalのcanonical再決定を拒否し、Context baseをtrusted decision Ref/headへ
  一致させたうえでproposal Ref preconditionとdecision/base target CASを一transactionで検査する。
  modified／partialとreleaseは未実装である。
- 新しいTreeだけによる既存snapshot objectの再配置は、baseのnon-Tree objectを保持する限りproposalとして許可される。
- 採用、公開、引き渡し、Policy変更、削除、外部送信、物理作用は人の承認を必要とする。
- `proposal attributed to agent`, `caller-supplied output`, `selected by human`, `modified by human`,
  `approved by human`を分離する。
- creator PilotのDecisionFeedbackはreason `unspecified`、private visibility、training use prohibitedを既定にする。
- AIの採用率だけを成功指標にしない。却下、保留、探索、批評も履歴として価値を持つ。

## 現在このリポジトリで実行できること

実行可能なend-to-end手順は[Quickstart](./quickstart.md)、全commandの契約は[CLI reference](./cli_reference.md)を参照する。基本検証はリポジトリrootで次を実行する。

```bash
node scripts/verify_core_fixtures.mjs
cargo test --workspace --locked
```

### v0.8.0 tagged sourceのgeneric-artifact library

v0.8.0 tagのworkspace sourceには、bounded regular-file mapper、固定generic-artifact v1 contract、
sequential Proposal／Decision、host-authenticated approval、別SQLite journalを使うexplicit restart
reconciliation、bounded checkout、versioned local public projectionが含まれる。これはembedding application向けの
Rust library境界である。利用時は[generic-artifact v1 contract](../spec/application/generic-artifact/v1/README.md)と
[runtime architecture](./runtime_architecture.md#generic-artifact-application-boundary)を正本として、workspace testsと
ともに固定tagから組み込む。

v0.8.0 release archiveは`synapse`、`synapse-local`、`synapse-present`の三binaryだけである。このlibraryに対する
HTTP／CLI／browser UI、新binary、model invocation、automatic worker、remote publishは提供しない。以下の
creator Pilot／publication commandもgeneric-artifact transportではなく、v0.3.0から継続する三画像向けsurfaceである。

### 手書きJSONなしのlocal creator Pilot

original、current、AI outputの3 fileを用意し、一意なsession名で実行する。AI outputはこのcommandがmodelを
起動して生成するものではなく、trusted local integrationが事前に用意した入力である。

```bash
cargo run -p synapse-cli -- init .synapse-creator
cargo run -p synapse-cli -- creator-run .synapse-creator mural-1 \
  path/to/original.png path/to/current.png path/to/ai-output.png \
  --subject "North wall mural" \
  --creator "Aki" \
  --decision adopt \
  --rationale "The proposal fits the intended palette."

cargo run -p synapse-cli -- creator-report .synapse-creator mural-1
cargo run -p synapse-cli -- creator-report .synapse-creator mural-1 --format json
cargo run -p synapse-cli -- export .synapse-creator creator-archive
cargo run -p synapse-cli -- restore creator-archive restored.synapse
cargo run -p synapse-cli -- creator-report restored.synapse mural-1
```

`creator-report --format json`は同じ検証済みsessionを、CLI-owned・versioned JSON contract
（`"format": "synapsegit-cli-creator-report-v1"`、`"scope": "private_local"`）として一つのdocumentへ
出力する。これはrationale、生成note、decision pinsなどを含み得る**プライベートなローカルreport**であり、
公開bundleとは別contractである。共有したい場合はこのJSONではなく既存の`synapse present export ... --public`
を使う。詳細と完全なfield一覧は[CLI reference](cli_reference.md#--format-json)を参照する。

`creator-run`は新規repositoryを作成することもでき、Subject、imported CaptureProfile、original／current Observation、
byte-identity AnalysisResult、import／AI Activity、human／AI／comparison software-tool Actor、Policy、DelegationGrant、
ContextPack、proposal、DecisionFeedback、Human Decisionを自動構成する。
proposalとdecisionのpublicationは`Application`のAI／Human routeを通る。commandは完了時に`fsck`を実行し、
receiptに続けてreportも表示する。EntityIdはOSの暗号学的乱数からrunごとに新規生成され、Subject extensionの
session manifestへcore IDを保存する。comparison tool／analysis IDは保存されたseries IDから決定的に再導出する。
archive restore後の再発見には使うが、同じ人をsession横断で識別するIDではない。
`--creator`はself-declaredな表示名でありcredential確認ではない。両Observationが参照するCaptureProfileは
`imported`／`reference_only`で、station、viewpoint、calibration、lighting、capture timeを検証したとは扱わない。
comparisonはprimary Blob OIDだけを比較し、pixel／EXIFのdecode、画像registration、visual／physical changeの推論を
行わない。CLIは結果とともに`partial` comparability、reason codes、conservative warningを表示する。

sessionはcreate-onlyである。両Refを持つcomplete sessionの再実行は`creator_session_exists`になる。base Ref公開後かつ
Human Decision前にfailureしたpartial sessionは`creator_session_incomplete`になる。Decision publication後のfailureは
complete sessionを残し得る。このPilotはどちらも自動resume／cleanupや上書きを行わないため、callerはcurrent Refsを
診断する。`reject`／`defer`でもAI outputとproposalは履歴に残り、reportの
`reviewed_by_human`はreviewer、`selected`はproposalがdecision snapshotへ選ばれたかを示す。

このCLI Pilotは、候補の取り込みとHuman Decisionを別のCLI実行へ分けない。`creator-run`の`--decision`は必須で、
`adopt`、`reject`、`defer`のいずれもその実行中に一回だけ記録する。これはHuman Decisionのauthorityを同じprocess内の
admitted proposal handleとone-shot permitへ束縛する設計であり、`--creator`は後のCLI実行でauthorityを再構築するcredentialではない。
GUIのない環境では、実行前に別のviewerで3画像を確認し、この一回の`creator-run`実行で判断する。
AI outputを先にbrowserで確認してから判断したい場合は、`synapse serve --import-root KEY=PATH`のInboxで候補を取り込み、
同じlocal processで明示的に判断する。すでに`defer`したproposalまたは中断sessionを改めて検討する場合も、localhostの
[再レビュー](../deploy/local/README.md#review-an-interrupted-or-deferred-proposal-again)で3画像から新しいsessionを作る。元proposalの
authorityやdecisionはresume・変更しない。CLIと`synapse serve`は同じrepositoryへ同時に書き込めないため、CLI実行前にserverを停止する。

### 作者外へ説明するread-only publication bundle

```bash
cargo run -p synapse-cli -- present export .synapse-creator public-view \
  --session mural-1 \
  --presentation presentation.toml \
  --public \
  --github

cargo run -p synapse-cli -- present preview public-view
```

target省略時は`synapse`、`--synapse`／`--github`は`--target`のaliasで、重複指定は拒否する。
`--public`を省略すると`private_review` bundleになり、外部copy前のreviewが必要な状態をmanifestへ残す。
いずれもnetwork operationsは0であり、uploadやremote publishを行わない。生成済みdestinationを上書きせず、
source repository内への出力も拒否する。export前に`synapse serve`と全writerを停止する。checkpoint済みで
最大512 MiBのsource SQLite main fileをprivate temporary fileへcopyしながらSHA-256を計算し、copy後に
再読したsource SHA-256との一致を確認する。source SQLiteは直接openせず、temporary copyだけをopenする。
`-wal`／`-shm`／`-journal` sidecarまたはdigest不一致は`read_only_source_busy`となり、512 MiB超過は拒否する。
sidecarは手で削除しない。このrepository自身のprocessが突然止まって残った場合だけ、`refs.sqlite3`とすべての
`refs.sqlite3-*`をコピーしてから`synapse fsck <repo>`を一度実行し、結果を確かめる。手作業のコピーや復元で残った場合は
archiveから復元する（[手順](./creator_workflow.md#exportがrepositoryを使用中と報告したとき)）。exportが発見するcomplete／incomplete creator sessionは合計最大100件である。output parentは既存のreal
directory、destinationは不存在を要求する。raw asset renderingとremote uploadは対象外である。exact
sidecar形式とbundle inventoryは[CLI reference](./cli_reference.md#synapse-present-cli)を参照する。

現在のRust実装は、strict JSONとOIDだけでなく、具象schema／local semantic validation、filesystem ObjectStore、Commit／Tree／Record closure、Tombstone availability、SQLite Ref CAS／reflog、process-local authenticated AI executionとadmitted-proposal-bound Human Decision application route、両Core admission、local creator orchestration、fsck、checksum付きdirectory export／restoreまでを実行できる。加えて`SqliteProjectionStore` libraryは、caller-suppliedな一貫したRef snapshotからcurrent reachable closureをatomic rebuildし、Ref-scoped Subject timeline、Observation dependency、typed AnalysisResult lineage、missing closure issue、tombstoned availability／countをqueryできる。外向けの別crate `synapse-publication`はstable private Ref SQLite copyから得た一つのbounded Ref snapshotでprovider-neutralなPublicProjectionとlocal bundleを生成する。Analysis replay readinessはinput／adapter implementation／configuration／transformのavailabilityだけを表し、exact replayを保証しない。production経路はschema検証後にcanonical bytesだけをObjectStoreへ渡す。低水準APIは検証前であることを示すため`*_unchecked`の名前を維持する。

最小CLI経路は次のとおりである。

```bash
cargo run -p synapse-cli -- init .synapse
cargo run -p synapse-cli -- put-blob .synapse path/to/file
cargo run -p synapse-cli -- put-record .synapse path/to/record.json
cargo run -p synapse-cli -- build-tree .synapse path/to/tree.json
cargo run -p synapse-cli -- commit .synapse path/to/commit.json
cargo run -p synapse-cli -- update-ref .synapse proposal/agent/run-1 - COMMIT_OID_HERE
cargo run -p synapse-cli -- fsck .synapse
cargo run -p synapse-cli -- export .synapse archive-dir
cargo run -p synapse-cli -- restore archive-dir restored.synapse
cargo run -p synapse-cli -- refs restored.synapse
```

Ref作成時の`-`は「現在headが存在しないこと」を表す。更新時は`-`の代わりに現在のCommit OIDを指定する。staleなOIDならRefとreflogを一切変更せず`ref_conflict`を返す。`put-record`、`build-tree`、`commit`はobject familyも検査し、`put-object`は三つのstructured familyを自動dispatchする。

このlow-level CLI例の`update-ref`はlocal trusted operator primitiveであり、`synapse-application`／`CreativeAiRuntime`／`HumanDecisionRuntime`の認証・trusted authority・Policy検査を通らない。`creator-run`は別で、fixed local Pilotとしてprocess-local application routeを内部利用する。どちらもuntrusted callerへ公開するproduction APIではない。

ProjectionStoreの一般queryは現在もRust APIだけで、CLIには`creator-report`のboundedなsession report以外の
rebuild／query commandや自動refreshはない。query結果は派生cacheであり、
authorization、Ref更新、archive、recovery判断に使わない。fresh resultが必要なcallerは一貫した
Ref snapshotを取得し、明示的にrebuildしてからqueryする。rebuild中はObjectStoreをcooperative
append-onlyとして扱い、GC／removalを並行させない。serviceはfailed rebuildとfingerprint／freshnessを
監視するが、projectionの古さを認可判断に使わない。
`RefScope`はACLではなくquery filterである。serviceはauthoritative access checkをqueryより先に行い、
Analysisのnot-indexed／not-reachable error差を認可済みcallerだけへ返す。

exportはdirectory archiveを新規作成し、object bytes、Ref snapshot、完全なreflog、各object checksum、manifest checksumを含める。公開前にcurrent Refとreflogの全 distinct `new_head` のclosureを検証する。restoreはRef／reflogが空で、CASが空または同じarchive OID集合のexact subsetであるrepositoryを受け付ける。pathnameを信用せず全OIDを再計算し、closureを再検証してからRefを復元する。formatは[Local directory archive profile](../spec/core/v0.1/archive-profile.md)を参照する。

## まだ実行できないこと

Stage 0のcreator／Observation Pilotとして残るもの:

- 実際のcapture client、画像registration、compare UI
- 実model／connector／paint toolとのintegration、継続session編集、creator-facing GUI
- 実データによる便益・画像比較評価

公開・複数利用者向けserviceに必要だが、local trusted Pilotとは分離するもの:

- concrete HTTP／JWT／MFA、credential database、durable／distributed ACL・permit、multi-process fence
- creator-report以外のgeneral Projection authenticated application route
- GitHub／Synapseへのremote publication adapter、credential、publication receipt
- multi-project CAS membership／classification resolver
- organization／quorum／MFA、release approval、modified／partial adoption workflow
- AI ExecutorのOS sandbox／connector／egress制御、Grant revocation

追加integration／technology decisionとして残るもの:

- general ProjectionStore CLI／自動refresh、SurrealDB adapter、SQLiteとの全8-query／性能比較

優先順位と利用目標ごとの必須範囲は[Project status](./project_status.md)と
[Stage 0 execution plan](./stage0_execution_plan.md)を参照する。

## 表示・評価でしないこと

- 「作者を証明」「現実を完全記録」「契約適合を自動証明」と表示しない。
- 差分量、Capture数、Commit数、夜間活動から創造性、努力、勤務時間、生産性を評価しない。
- hidden screen recording、keystroke、常時音声・映像、顔識別を利用しない。
- 「改ざん不能」「永久保存」と販売しない。hashで確認できるのは、含まれる記録のbyte同一性である。
- 写真中心の記録を無条件に`As-built`と呼ばず、`As-recorded`または確認範囲付きの表現を使う。

## リンク運用

repository内のMarkdownはfork、review branch、offline checkoutでも辿れる相対linkを使う。生成済みPPTX内の配布導線は現在GitHubの`main` URLを使用する。release資料として固定配布する場合は、`main`よりrelease tagまたはcommit permalinkへ更新する。

repositoryはpublicである。公開説明でversionを固定する場合は、`main`ではなくrelease tagまたは
commit permalinkを使い、配布物と説明の境界が後から変わらないようにする。
