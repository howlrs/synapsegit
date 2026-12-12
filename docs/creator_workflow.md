# 制作メモを残し、次の案を試す

English: [Creator workflow](./creator_workflow.en.md).

[![AIに準備を頼む、画像を見比べて自分で判断する、後から経緯を見返す制作の3ステップ](./assets/creator-journey.ja.png)](./assets/creator-journey.ja.png)

_制作の流れを説明するイラストです。操作を覚える前に、準備・判断・記録の役割を押さえてください。
操作の準備は[AIエージェントに頼む](./ai_agent_guide.ja.md)こともできます。_

対象はv1.6.0です。生成メモはv0.11.0、判断ピン・通常の派生セッション・公開用文章フォームはv0.8.0で導入されました。中断／Deferからの新しい再レビューと任意のInbox取り込みも利用できます。
v1.6.0 release binaryを[install guide](install.md)から導入するか、
[source build](quickstart.md#1-build-する)で作成した`synapse`を
[localhost runbook](../deploy/local/README.md)に従って起動してください。

## 最初は小さな1件から始める

たとえば、夕景の空を暖色にした案を試すとします。元のラフ、現在の作業版、AIで空の色を変えた候補を用意して、エージェントに比較画面の準備を頼みます。[自分の画像で使う依頼文](./ai_agent_guide.ja.md#aiエージェントへの指示の例)

下の作例では、左が現在の作業版、右が暖色の候補です。

![空と自転車の人物を描いた2案。鉛筆の先が、夕空と上着の色が近くなったところを指している。](./assets/creator-colour-review.png)

人物の輪郭と空の境目を見てください。輪郭が見えにくくなったら、その場所にピンを付け、「人物が背景に溶ける」と理由を書いて不採用を選べます。別の配色ができたら、完了した記録から同じラフと作業版を引き継いで、新しい候補を比較できます。

### エージェントが使うInboxの仕組み

`synapse serve --import-root KEY=PATH` を使う場合、producerは`PATH/<slug>`へ3つの画像を書き、strict manifestを最後に書く。ブラウザはpathではなくslugだけを送る。確認を閉じるとprocess-private stagingは直ちに破棄され、Proposal作成は確認した同じstaged bytesだけを使う。
CLIやAIエージェントからは`synapse inbox put`でこの形式の候補を書き出せる。repositoryを開かず、判断も記録しない。判断は人がブラウザで行う。

v1.4.0以降では、同じInbox画面内で、候補の選択、一覧へ戻る操作、Proposal作成を同時には実行できません。いずれかのrequest中は関係するcontrolを無効にし、requestが失敗した場合は再び操作できます。遅れて届いた応答で確認中の候補が入れ替わることを防ぎます。Proposalの作成結果が不明な場合は、別の取り込みを試す前にセッションの履歴を確認してください。

具体的な写真と工程地図の割り当ては、v1.0.0で記録した開発者本人の
[星月夜の上塗り事例](./examples/starry-night/README.ja.md)を参照してください。
参照した2026-10-09の記録には5件のHuman `adopt`判断と公開bundleがあります。採用は提案bytesを選んだ記録であり、制作が地図どおりに進んだことを示すものではありません。

## 1. 画像と生成メモを取り込む

プロジェクトの「取り込む」ページで、新しいセッション名、表示名、Original／Current／AI outputの3画像を指定します。

v1.6.0以降では、セッション名に、この端末の日付から作った未使用の名前（`session-YYYY-MM-DD-N`）が入っています。変更できます。セッション一覧にあるセッションの名前を入力すると、送信する前に知らせます。送信時にもサーバーが改めて確認し、既に使われている名前は拒否します。

プロジェクト画面のセッション一覧は、レビュー待ちを優先し、最近のRef更新順で最大200件を表示します。Subject、Creator、状態／判断、記録されたordering timeとtime basis、派生元で内容を見分けられ、状態または判断で絞り込めます。これは同一Ref snapshotから読み取った未検証の概要です。詳細はセッション画面で通常の検証を行います。理由や生成メモは一覧に出さず、各セッション画面で確認します。派生元の画面には派生先へのリンクも表示します。

## 古いセッションを名前で開く

一覧は最大200件のままです。そこに表示されないセッションは、**名前でセッションを開く**に完全に一致するセッション名を入力して開けます。名前は大文字小文字を区別し、小文字で始まる1〜64文字の小文字英数字とハイフンだけを使います。これは一つの名前を直接開く操作で、検索や追加の一覧表示ではありません。存在しない名前は従来のsession-not-found errorになります。この操作にはJavaScriptが必要です。無効でも一覧は読めますが、名前で古いセッションを開くことはできません。

画像を比較するときは「重ねて表示」を選べます。Aを下、Bを上に置き、同じデコード後寸法の画像だけを共通の左上原点で0〜100%の不透明度として見ます。B自身の透明部分は保たれます。この表示は位置合わせや差分解析を行いません。
必要なら生成メモを入力し、プレビューを確認して提案を作成します。
画像を選択しただけでは送信されません。AI outputは利用者が用意する画像で、SynapseGitはモデルを呼びません。

「使用ツール」と「生成モデル」は、折り畳みを開かずに並べて入力できます。プロンプトと制作意図は「プロンプトと制作意図（任意）」を開いて入力します。
新しいAI outputを渡す派生セッションのフォームも同じ構成です。

- **使用ツール**: AI outputを作るのに使った道具・製品・サービスの名前です。
- **生成モデル**: このAI outputを生成したモデルです。操作しているAIエージェントのモデルや製品名とは異なる場合があります。

分からない項目は推測で埋めず、空欄のままで構いません。モデルだけ分からなければツールだけを記録でき、両方空欄でも従来どおり取り込み・判断へ進めます。
複数のモデルを経て一つに特定できない場合は、一つに絞らず、分かる範囲を生成モデルか制作意図に書きます。

生成メモは任意の利用者申告です。保存後は変更できず、モデル実行・作者性の証明や再現の保証にはなりません。
文字数ではなくUTF-8 bytesで、ツール／モデルは各300、プロンプト8192、制作意図2048までです。

CLIでも`creator-run --generation-note-file <path>`で、同じprivateな生成メモをUTF-8 JSON fileから記録できる。
JSONには任意の`tool`、`model`、`prompt`、`intent` stringだけを指定し、通常archiveとlocal reportには残るがpublic bundleには出力しない。詳しい形式、上限、errorは[CLI reference](./cli_reference.md)を参照する。
CLIとInboxのJSONでも、`tool`と`model`の意味と、どちらも任意であることはフォームと同じである。

### 使用ツールと生成モデルの記録方針

v1.3.0から、[#237](https://github.com/howlrs/synapsegit/issues/237)を受けて使用ツールと生成モデルを折り畳みの外へ並べ、両者の違いを説明しています。v1.2.0までのrelease binaryでは、4項目とも「提案の生成メモ（任意）」の折り畳みの中にあります。
保存形式（`creator-generation-note-v1`）、各項目の上限、`user_declared`の扱い、AI outputとの紐付け、CLI・Inbox・APIの入力、archive／restore、public bundleの扱いは変えていません。

- 生成モデルも、「分かる／不明」の選択も、当面は必須にしません。生成ツールがモデルIDを公開していない出力もあり、必須にすると推測や適当な値が増えるおそれがあるためです。
- 空欄やメモのない記録は「未記録」です。モデルが不明だったとは扱いません。
- この配置変更による記入率や入力負担への効果は、まだ確かめていません。

次は今回実装していない、後続の検討条件です。

- 生成側が明示的に渡したモデル情報を候補として示す場合は、出所と「未検証の外部情報」であることを表示し、利用者の確認・操作で反映します。操作しているエージェント自身のモデル名や、アプリ内部の固定値から推測しません。ファイルのメタデータもモデル実行の証拠として扱いません。
- Inbox manifestに書かれた生成メモの取り込みは現行の契約のままです。新しいメタデータ抽出や自動の候補提示とは分けて検討します。
- 必須化は既定の到達点ではありません。改善後も「知っていたが書かなかった」ために後から確認できない事例が続く場合に、入力負担とあわせて再検討します。空欄率だけでは、不明と書き忘れを区別できません。
- 明示的な「不明」状態を保存する場合は、「未記録」と区別できる契約、旧reader／archiveとの互換性、GUI・CLI・Inbox・APIの整合を別途設計します。自由記述の`model`へ`unknown`などの予約語を加えて代用しません。

## 2. 画像上のメモと判断を記録する

pending画面の「画像上の判断メモ」で表示可能な画像を選び、最大10個のピンを追加できます。
マウス／タッチ、キーボード、整数座標入力で位置を調整します。各メモは200 UTF-8 bytesまでです。
表示倍率を変えても画像全体に対する位置を保持します。表示・decodeできない画像にはピンを追加できません。

必要なら判断全体の理由も入力し、Adopt／Reject／Deferの説明を読んで確認します。
ピンと理由は一度のHuman Decisionで保存されます。ピン単位の採用や部分採用は行いません。
理由とピンには個別上限に加えてJSONリクエスト全体の8192-byte上限があり、画面で残量を確認できます。

Deferもそのセッションの判断を完了します。同じ判断の編集・再開はできません。
pending reviewはサーバープロセス内に限られ、再起動後の再開には対応していません。

v1.4.0以降では、`annotations`とその`pins`配列の各要素はJSON objectでなければなりません。不正な形のピンrequestはpending reviewを消費する前に拒否されるため、正しい形式へ直して通常どおり判断できます。v1.6.0以降では、判断request全体もJSON objectでなければなりません。保存済みのextensionが未対応または不正な形なら、ピンだけを利用不可として表示し、検証済みの判断履歴は読めるままにします。

## 3. 完了した記録を読み返す

完了画面では生成メモ、判断理由、ピンをそれぞれ確認できます。**非公開の記録を保存（JSON）**は、操作時に既存の認証付きsession detailを改めて読み、検証済みのcomplete response
`{"state":"complete","report":{...}}`をそのまま保存します。pending／incompleteではこの操作を表示せず、再取得した記録の検証に失敗した場合はfileを出力しません。存在する場合、Human Decisionの理由、`generation_note`、annotation／pin、internal ID、source lineageを含む非公開の記録になります。public bundleやrepository backupではなく、CLIのJSON documentと互換・交換可能な形式でもありません。共有前に内容と共有先を確認してください。CLIでは次を実行します。

```sh
synapse creator-report /path/to/repo session-1
```

v1.4.0以降では、生成メモは`generation_note_tool="..."`のように1項目1行で表示されます。
有効なピンは`decision_pins_private=<件数>`の後に、1件1行のタブ区切り（role、x、y、引用符付きのメモ）で表示されます。
v1.3.0までは、生成メモは`generation_note_user_declared`、ピンは`decision_pins_private`の各1行に、Rustの内部表記で表示されます。
未対応・不正なピン形式は`decision_pins=unavailable`と表示し、判断履歴の検証とは分けて扱います。
通常のCore archive／restoreは、これらのprivateメモと画像への対応を保持します。

## 4. 同じ参照画像で次の候補を試す

Adopt／Reject／Deferのいずれかで完了した画面から「この記録から次の案を試す」を開きます。
派生元とOriginal／Currentを確認し、新しいセッション名、表示名、新しい候補画像1点を指定して作成します。
元の生成メモや判断理由はコピーされません。新しいProposalについて通常のHuman reviewを行います。

再利用するのは同じproject内で検証したOriginal／Currentのexact bytesです。
Adopt済みでも元AI outputはCurrentになりません。再利用は新しい撮影・観測や同一人物／物理対象の証明ではありません。
新しいセッションは別のidentity・Refs・reviewを持ち、元の判断は変えません。
派生元の固定した履歴は新しい画面とCreator report APIで確認でき、archive／restore後も検証されます。
別projectからの再利用には対応していません。

### 次の制作段階・複数の候補

採用した結果に加筆して次の段階へ進む場合は、新しく撮影・書き出した画像をCurrentとして、通常の3画像取り込み
または`synapse inbox put`で新しいセッションを作ります。v1.0では、前のセッションとのつながりは記録されません
（v1.x以降に対応予定。[#178](https://github.com/howlrs/synapsegit/issues/178)）。

一度に複数の候補を作った場合は、候補ごとにセッションを作り（同じOriginal／Currentなら「この記録から次の案を試す」、
AIエージェントなら候補ごとの`synapse inbox put`）、1件ずつ判断します。1つのreviewで複数の候補から選ぶ機能はありません。

### 複数の候補を並べて見比べる

![合成した壁画のOriginalとCurrent、2件のAI outputを同じ大きさで並べた比較画面](./assets/synapse-local/candidate-comparison.png)

_v1.6.0で、チュートリアルの合成画像を使って撮影しました。2件目の候補は、この撮影のために色を変えた複製です。_

v1.6.0以降では、同じOriginal／Currentを記録した別のセッションがあると、セッション画面に
「同じOriginal／Currentの候補N件を並べて比較」が表示されます。開くと、共通のOriginal／Currentと各候補のAI outputを
同じ大きさで1つの一覧に並べて見比べられます。判断は各セッション名から開いた画面で、通常どおり採用・不採用・保留を記録します。
この画面は表示だけで、記録を変えず、候補を自動で選ばず、位置合わせや差分解析も行いません。
どのセッションを並べるかはセッション一覧の概要から選んでおり、検証していません。画像は、それぞれのセッションの記録を確認してから読み込みます。
開いたセッションと比べるのはセッション一覧に入る最大200件で、表示は開いたセッションを先頭に最大6件です。
それより多く見つかった場合、リンクは「（N件中6件を表示）」と示し、画面の下にほかのセッション名を示します。

## 物理作品を写真で記録する

絵画などの物理作品は、提案する工程ごとに1件を作ります。Originalは作業前の基準写真、
Currentはその工程の開始前の写真、AI outputは工程地図です。制作者が塗った結果の写真を
AI outputへ昇格させません。撮影した結果は、次の工程のCurrentにできます。`adopt`は供給した
提案bytesを変更せず選んだ記録であり、地図どおりの物理的な作業、結果、変更済みoutput、物理変化を証明しません。

各工程の区切りで全体を正面から撮り、距離と照明をそろえます。記録前にEXIF Orientationを画像へ反映し、
GPSを除いた別copyを使い、元写真はprivateに保管します。スマホの自動補正や光で見かけの明度は変わります。
SynapseGitが確かめるのは記録したbyte identityで、見た目の比較や物理変化ではありません。区切りの写真が
ない場合は近い前のCurrentを使い、生成メモのintentへ近似であることを書きます。工程間の連続性はまだ
session間に記録されません（[#178](https://github.com/howlrs/synapsegit/issues/178)）。

[星月夜の上塗り事例](./examples/starry-night/README.ja.md)はv1.0.0の開発者本人の具体例で、
独立参加者の研究や顧客成果ではありません。

## 5. 公開用文章を準備する

[![プロンプト・判断理由・画像メモを含む手元の制作記録と、別に書くタイトル・作品の説明・制作者表記を分ける](./assets/private-public-notes.ja.png)](./assets/private-public-notes.ja.png)

_公開用の文章を別に用意する仕組みの説明です。制作メモは自動転記されず、文章の作成と外部共有も別の操作です。_

プロジェクト画面の「公開用の制作ノートを作る」から、**通常の3画像取り込みで作成した完了セッション**を選びます。
文章を空欄から入力・確認し、`presentation.toml`をダウンロードします。
privateメモは自動転記されません。文章の出力、bundle生成、外部共有は別の操作です。
詳しい手順は[公開用の制作ノート](presentation_sidecar.md)を参照してください。

| 操作 | 通常セッション | 参照画像を再利用した派生セッション |
|---|---|---|
| 生成メモ・ピン・Human Decision・完了画面 | 対応 | 対応 |
| 通常のCore archive／restore | 対応 | privateな派生元履歴を含めて対応 |
| 公開用`presentation.toml`のフォーム出力 | completeのみ対応 | 公開形式v1では拒否 |
| `synapse present export`の公開bundle | completeを出力 | 公開形式v1では拒否 |

公開形式v1は画像の再利用を表せないため、派生Currentを新しい現況と誤表示しないよう拒否します。
completeな派生セッションを含む全件exportも失敗し、bundle出力先は作成されません。
同じprojectの通常セッションは`--session`で選択してexportできます。既存v1 bundleの検証は継続できます。
派生セッションの公開には、再利用の意味を保持する新しい公開形式が必要です。

## 記録が壊れたときに元へ戻す

`synapse fsck`や画面が整合性の問題を報告すると、SynapseGitは新しい記録も、そのrepositoryのsession表示も止めます。壊れた可能性のある記録を、正しいものとして見せないためです。保存先の不具合や同期ソフトの競合が原因になり得ます。

壊れたデータの正しい写しがあれば、そのデータだけを元に戻せます。

1. `synapse serve`など、repositoryを使っているものを止める。同期ソフトも止める。
2. `synapse fsck REPO`を実行し、`issue:`の行で壊れた範囲を確認する。
3. 写しを`--from`で指定して`synapse repair`を実行する。`--from`は複数指定でき、次の3種類を指定できる。

    ```bash
    synapse repair REPO --from ./archives/2026-11-01      # synapse exportで作ったarchive
    synapse repair REPO --from /Volumes/backup/REPO       # repositoryのコピー
    synapse repair REPO --from ./images/original.png      # 取り込んだときの元ファイル
    ```

4. `repaired=<戻した件数> remaining=<残った件数>`を確認する。`remaining=0`で終了コードが0なら、元どおり使える。

使われるのは、内容のハッシュが記録と完全に一致するデータだけです。編集し直した画像や再書き出しした画像は別のデータなので、使われません。判断、理由、履歴、Refは変わらず、新しい記録も作りません。壊れていたファイルは消さず、`cas/quarantine/`へ移します。Tombstoneで削除を記録したデータは戻しません。指定した写しの中の削除の記録も確認し、見つかればそのデータを戻さず`warning:`で知らせます。その削除が事実なら、CLI referenceの`repair`の手順で削除の記録を加えてください。壊れた記録（Record）に写しがないと、それが削除の記録である可能性を排除できないので何も戻しません。`warning:`が出たら、その記録の写しを指定してください。削除の記録がrepositoryから跡形もなく失われ、指定した写しにもない場合は、SynapseGitはそれを検出できず、そのデータを戻すことがあります。

正しい写しがなければ戻せません。`refs.sqlite3`が壊れた場合も`repair`の対象外で、archiveから新しいrepositoryへ`synapse restore`します。いずれに備えても、節目ごとに`synapse export`でarchiveを別の場所へ保存してください。

## exportがrepositoryを使用中と報告したとき

`synapse present export`は、repositoryのRef database（`refs.sqlite3`）をどのSynapseGit processも開いていないときだけ読みます。開いている間、SQLiteはその隣に`refs.sqlite3-wal`と`refs.sqlite3-shm`、または`refs.sqlite3-journal`を置き、exportは`read_only_source_busy`で止まります。これらのファイルには、レビュー中の提案など、まだ`refs.sqlite3`へ入っていないcommit済みの変更が含まれることがあります。手で削除しないでください。

1. repositoryのdatabaseを使うプログラムをすべて止めてから、exportをやり直す。`synapse serve`や読むだけのコマンドを含むSynapseGit process、SQLiteのツール、serverを再起動しうるservice managerが対象になる。LinuxとmacOSでは、Ctrl-C、SIGTERM、SIGHUP（ターミナルを閉じる）のどれでも`synapse serve`は正常に閉じる。処理中のリクエストは最大10秒待つ。2回目のCtrl-C、SIGTERM、SIGHUPでその待ちは終わるが、すでに始まったrepositoryの処理は必ず最後まで終える。判断待ちだったレビューは、提案を保存したまま未完了として残り、serverはその件数を表示する。再起動後に各セッションを開き、「この提案を新しいセッションでレビューする」を選ぶ（[中断した提案・保留した提案を改めて判断する](#中断した提案保留した提案を改めて判断する)）。
2. それらのプログラムがどれも動いていないのにファイルが残っていたら、由来を確かめる。続けてよいのは、このrepository自身のSynapseGit processが`kill -9`、クラッシュ、停電で突然止まった場合だけ。
3. ここから終えるまで、このコピー、`fsck`、手順5で戻す作業のあいだも、手順1のプログラムをすべて止めたままにする。`refs.sqlite3`と、すべての`refs.sqlite3-*`ファイルを一緒に安全な場所へコピーする。
4. `synapse fsck <repo>`を一度実行する。repositoryを通常どおり開いて閉じるので、SQLiteがcommit済みの変更を`refs.sqlite3`へ移すか、`refs.sqlite3-journal`に残った未完了の変更を取り消して、ファイルを削除する。`fsck`はrepositoryを作らないので、pathを打ち間違えても`repository_not_found`で止まる。
5. 結果を次の順に確かめる。`fsck`が失敗するか`issues=0`を表示しなければ、そこで止め、repositoryに対して他に何も実行しない。`issues=0`のときだけ`synapse creator-list <repo>`を実行する。期待どおりのセッションが表示されること。判断待ちだったレビューは未完了（incomplete）として表示される。そうでなければ、そこで止める。

   どちらかの確認で止めたら、保存したファイルを戻す。まず、いまrepositoryにある`refs.sqlite3`とすべての`refs.sqlite3-*`ファイルを削除する。次に、手順3で保存した`refs.sqlite3`と`refs.sqlite3-*`ファイルを、移動ではなくコピーで戻す。保存したコピーはそのまま残り、古いdatabaseの隣に新しいファイルも残らない。そのうえで`synapse export`のarchiveから新しいrepositoryへ`synapse restore`で復元するか、助けを求める。この場合、`fsck`が示す`synapse repair`のヒントは当てはまらない。
6. exportをやり直す。

手作業でrepositoryをコピー・復元したときのファイル（別のコピーから持ってきた`refs.sqlite3-wal`など）なら、`fsck`を実行しないでください。SQLiteはそのファイルをエラーなしにこのdatabaseへ適用し、Refを置き換えてしまいます。代わりに、[記録が壊れたときに元へ戻す](#記録が壊れたときに元へ戻す)の壊れた`refs.sqlite3`と同じく、`synapse export`のarchiveから新しいrepositoryへ`synapse restore`します。

## 保存契約と関連資料

- [生成メモの保存契約](../spec/application/creator-generation-note/v1/README.md)
- [判断ピンの保存契約](../spec/application/creator-decision-pins/v1/README.md)
- [派生元の保存契約](../spec/application/creator-source/v1/README.md)
- [3画像を引き継ぐ再レビューの保存契約](../spec/application/creator-reuse-source/v1/README.md)
- [CLIとerror code](cli_reference.md)
- [実装状況と未対応範囲](project_status.md)

## 中断した提案・保留した提案を改めて判断する

再起動後の未完了セッションは元の判断を再開できません。ただしProposalと3画像を検証できる場合は、画面で画像を確認・ダウンロードし、Proposalに記録された生成メモも確認したうえで、「この提案を新しいセッションでレビューする」を選べます。確認画面で新しいセッション名を入力すると、Original／Current／AI outputを引き継いだ新しいレビューが始まります。

`Defer`で完了したセッションでは「保留した提案を改めて判断する」を選べます。確認画面と新しいレビュー画面では、元の生成メモ、Defer理由、画像上のメモを「参照のみ」として確認できます。新しい判断にはコピーされません。どちらの場合も元のRefと判断は変更せず、確認後に元のheadが変われば作成を拒否します。固定した元の記録を読めないときは、画面がその旨を表示します。

通常のarchive export／restoreはこの関係を保持します。公開形式v1と公開用文章フォームはこのprivateな来歴を表せないため、再レビューしたセッション、またはそれを含む全件exportを拒否します。今回確認したpre-reuse v0.8.1 binaryではarchive restore、fsck、`creator-report`は成功しますが、`creator-report`の出力にはこの関係を表示しません。この版の`creator-report`とlocalhost applicationで固定した来歴を検証・表示してください。古いbinaryは再利用した履歴に対する公開形式v1の拒否も保証しないため、公開前には現在のtoolを使います。
