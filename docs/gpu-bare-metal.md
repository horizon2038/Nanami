# Intel 内蔵 GPU で Debian を試す

最初の検証対象は [Core i3-8100 の UHD Graphics 630](https://www.intel.com/content/www/us/en/products/sku/126688/intel-core-i38100-processor-6m-cache-3-60-ghz/specifications.html)
（Coffee Lake、8086:3e91 または 8086:3e92）。Nanami を UEFI で起動し、Alter/Linux
上で Debian 13 amd64 のプログラムを動かす。[i3-8100T の実機記録](gpu-surf.md)
では、v0.12.0 で 8086:3e91 の描画・計算と Native Venus の画素照合が成功した。
続く WebKit と SuperTuxKart の確保失敗は別途検証中。
[検証記録](gpu-linux-kvm.md) の Intel N150 は、Linux ホストが GPU を管理する
VirtIO 経由の測定で、ここで試す Nanami の Intel ドライバーとは経路が異なる。

## ビルド

サブモジュールを含む Nanami のソース、通常のビルド環境、Python 3.11 以降、
Docker、curl を用意し、リポジトリ直下で実行する。macOS / Apple Silicon と
Linux / x86_64 で同じコマンドを使う。出力先は x86_64 UEFI。

```sh
./thirdparty/debian/build.py disk
(cd out/debian && shasum -a 256 -c SHA256SUMS)
```

実機用のディスクは `out/debian/nanami-debian.img`。Intel 用の Mesa、
Venus と Debian 13 を組み込む。起動時に PCI 機器を調べてドライバーを選ぶ。
VirtIO-GPU の仮想マシンと、描画用 GPU がない環境でも同じディスクを使える。
初回はコンパイルに時間がかかる。Debian の構成を変えて新規作成するときは
`--output out/debian-2` など別の出力先を指定する。

Nanami のコードだけを変更した場合は、VM を停止し、イメージをアンマウントして
`./thirdparty/debian/build.py update` を実行する。Alter/Linux だけなら
`./thirdparty/debian/build.py update --app alter-linux` でよい。
初回に `--output` を指定した場合は同じディレクトリを指定する。ホストに
`e2fsprogs` が必要（macOS では `brew install e2fsprogs`）。
Debian のパッケージや設定を保持したまま手元の `.img` を更新する。
書き込み済みの USB メモリには反映されない。チェックサムも必要なら
`--checksum` を付ける。
詳細は [Debian のビルド手順](../thirdparty/debian/README.md#build-a-disk) を参照。
GitHub Releases の標準イメージに Debian と Intel の Vulkan ドライバーは含まれない。

### ディスク容量の指定

`--size-mib` で Debian を含む ext2 ルート領域を MiB 単位で指定する。
既定値は 2048（2 GiB）。今回の Debian 13 と Xfce では、
初期状態の空きが既定値で約 1.12 GiB、4096 で約 3.11 GiB だった。
追加するパッケージやユーザーデータの分も含めて選ぶ。
4 GiB にする例では、初回ビルドと同じ環境で次のコマンドを実行する。

```sh
./thirdparty/debian/build.py disk --size-mib 4096 --output out/debian-4g
```

出力は `out/debian-4g/nanami-debian.img`。イメージ全体のサイズには、
先頭の 1 MiB、EFI の 64 MiB、末尾の GPT 33 セクター分が加わる。
4 GiB のルート領域なら、例えば 8 GB の USB メモリを用意する。
書き込み先の空き領域に合わせて自動拡張する機能はない。
`--output` は新しい出力先を指定する。既存ディスク内のデータは移行されない。
起動後は Debian の端末で `df -h /`、KiB 単位なら `df -k /` で残りを確認できる。
Nanami と Debian でこの空き容量を共有する。

## 起動前

- 中身を消してよい専用 USB メモリを使う。書き込み先の機種名と容量を確認し、
  イメージ全体をディスクに書く。起動後もこの媒体上の ext2 に書き込む。
  既存 OS のディスクは作業対象外。重要なデータを持つ機器は試験前に外す。
- x86-64 UEFI で、マザーボード側の映像出力にモニターを 1 台接続する。
  Intel 内蔵 GPU が起動時の画面を担当する構成を推奨する。検証中の
  ドライバーは GT リセットと DMA を行う。画面消失や停止の可能性がある。
- 対応判定には PCI ID、リビジョン、ヒューズ、ファームウェアが設定した
  表示面、割り込みと描画エンジンの状態を使う。複数の有効な表示パイプ、
  スケーリング、圧縮など、安全に引き継げない状態では表示の引き継ぎを断る。
- この試験版では Broadwell、Skylake、Kaby Lake 系、Coffee Lake 系の計 104 個の
  PCI ID を描画候補とする。各 ID の確認範囲はホスト上でのドライバー選択と
  コマンド生成まで。画面の引き継ぎと描画エンジンは別に判定する。Gen9 で
  専用カーソル領域と帯域設定を再利用できない場合、ポインターは CPU で描く。
  カーソルの表示だけでは Vulkan の動作を判定できない。

## Nanami の端末で確認する

```sh
nanami-info display --gpu
alter --gpu-vulkan
```

`native GPU passed draw and compute verification`、実機に対応する PCI ID、
ゼロより大きい `Verified pixels` を確認する。続いて `Vulkan PASS via GPU service
(integrated GPU)`、同じ PCI ID、Vulkan driver ID 6、検証ピクセル数と表示回数、
正の `Local GPU batches completed` を確認する。この値は直前の
`alter --gpu-vulkan` 自身が完了させたバッチ数。`GPU engine … ns over … timed batches`
が表示された場合は時間と計測数も記録する。
`fill` と `copy` は 2D の機能。これらだけでは Vulkan の成否を判断できない。
`forwarded via Venus` は転送先を持つ仮想デバイスを示す。
`disabled`、`unavailable`、`failed`、`lost` の場合は成功として扱わない。

実機で `GPU batches completed X / submitted Y` が表示されたら、Debian を
起動する前の値を記録する。起動時のエンジン試験だけでも値は増える。
割り込み利用時は `Confirmed interrupt completions`、ポーリング利用時は
`GPU completion by polling` と表示される。`Last GPU queue error` が
あればその行も記録する。

新しいイメージでは `Render buffers (KiB)` も表示する。`live` は現在使用中、
`peak` は起動からの最大使用量、`reserved` は再利用待ちと隔離中を含む確保量、
`budget` は割り当て上限。対象は描画用のバッファーで、表示面やページテーブルは
含まない。Debian を起動する前と、アプリをすべて閉じて Nanami に戻った後で
`live` を比較する。別プロセスが共有中のメモリは最後の利用者が解放するまで残る。

ブラウザの利用中に `vkAllocateMemory` が失敗したら、直前のログを確認する。

- `[intel-graphics] Vulkan heap full` は Mesa がヒープ上限に達したときに出る。
  ページ境界に丸めた要求量 `bytes` と残りの容量 `limit - used` を比較する。
  この段階で拒否された要求はドライバーに届かない。
- `[intel-graphics] BO allocation failed` はドライバーで確保できなかったときに出る。
  `idle_pages` は再利用できる合計、`largest_idle_pages` はその中で最大の単一の
  空き領域を 4 KiB 単位で示す。例えば 42,840,132 バイトには 10,460 ページ必要になる。

単一の空き領域に収まらないと、ドライバーは予算の範囲で Alpha に新規確保を
依頼する。予備分を含めた確保ができず、未確保の応答が返った場合は必要量だけで
一度再試行する。予算や物理メモリの制約で新規確保できなければ、
ドライバーの仮想アドレスが連続する複数の空き領域を調べる。
描画用バッファーは、物理アドレスやフレームの登録枠が離れていても、
Alpha が各領域の所有権とマッピングを確認できれば GPU 上で連結できる。
使用中のページや仮想アドレスの隙間をまたぐことはできない。
[実機ログを使った再利用試験](gpu-surf.md)も参照。

`disk` の既定値は `NANAMI_INTEL_RCS_PROBE=auto`。初回投入前に
割り込み経路を確認する。MSI がない場合や、共有されている割り込み制御を
有効にすると表示装置などの割り込みまで届く場合は、回数と時間に上限を設けて
GPU の完了をポーリングする。どちらも GPU の実行結果を検査する。
`msi` は割り込み必須、`1` はポーリング指定。割り込みの設定失敗や実行中に
失われた割り込みを、ポーリングで成功扱いにすることはない。

長いシェーダーの実行中は、投入したコンテキストが引き続き RCS で実行中で、
停止要求・アドレス障害・エンジンエラーがない場合だけ待機を延長する。
MSI の受信は 250 ms ごとに状態を確認し、最大 2 秒待つ。ポーリング指定では
1 ms のスリープを 200 回ごとに見直し、最大 2,000 回までとする。
割り込み後のコンテキスト保存待ちと 2D 転送は従来どおり最大 200 回。
完了には同じ ID のコンテキスト保存、フェンス値の一致、アイドル状態の
すべてが必要になる。

### Honoka の合成を確認する

Nanami の端末で次のコマンドを実行し、ウィンドウを動かした後にもう一度実行する。

```sh
nanami-info display --profile vulkan
```

`Vulkan composition completed` のタイル数と画素数が増えれば、Honoka が
その間に Vulkan で画面を合成したことが分かる。この値には Debian アプリの
描画処理は含まれない。実機でハードウェア描画を判定するときは、上記の
PCI ID と実行結果、後述のアプリごとの GPU 時間を併せて確認する。

F11 で不透明な Debian ウィンドウが画面全体を覆い、表示モードと KMS の
解像度と行幅が一致すると、Honoka は対応する表示装置で KMS の完成画像を
直接表示できる。最初の切り替え要求が受理されると、シリアルログに
`[honoka] fullscreen stream queued 1920x1080` とカーソルの方式が出る。
この間は Honoka の合成タイル数が増えないことがある。実際の切り替え回数は
表示プロファイルの `latched` で確認する。

表示中と切り替え待ちの画像は完了通知まで保持する。ソフトウェアカーソルの
場合は全体を更新する画像にだけポインターを描き、部分更新で読み戻す際には
カーソルを取り除いた画像を使う。ウィンドウを重ねる、半透明にする、
F11 で戻るなどの操作では通常の合成に戻る。表示用の画像を 4 枚確保できない
場合も、通常の 3 枚の画像を使った合成で続行する。比較時には Honoka の
ビルド時に `NANAMI_HONOKA_STREAM_SCANOUT=0` を指定してこの経路を無効にできる。

### モニターの確認

`nanami-info display --monitor` が使える版では、画面を切り替えずに
端子、パイプ、EDID の読み取り状況を確認できる。`EDID` の一覧はモニターが
通知した公称値で、次のページは表示された `--monitor 0 10` などの引数で読める。
`measured refresh` は実測値、`Selectable` は現在の映像出力設定で変更できる候補。
モード変更機能をビルド時に有効にしない限り、候補は表示されない。
`Connector information unavailable` は表示担当のドライバーから端子情報を
取得できないことを示す。GPU の計算処理の成否は別途確認する。

Intel の直接表示で `queued flip=true` のとき、対応するドライバーと
Honoka は次の画面切替までの時間を µs 単位で受け渡す。旧版との組み合わせ
では ms 単位になる。いずれもハードウェアが表示面の切替を確認してから
旧バッファーを再利用する。画面の更新頻度はモニターの設定に従う。

## Debian で描画結果を検査する

Nanami の端末で次を実行する。

```sh
negoto run -b /alter/linux/debian d
```

Debian の bash で次を実行する。完了後に表示される
`GPU report /tmp/nanami-gpu.…` が結果の保存先。途中で失敗した場合も
最初に表示されたパスに途中までのログが残る。

```sh
nanami-gpu-check --local
exit
```

内部で `vk-check venus-intel`、`gl-check venus-intel` を順番に実行する。
それぞれ 64 フレームを描画し、読み戻した結果を検査する。
`--local` はアプリごとに同じ DRM クライアントの描画時間が増えたことも検査する。
両方に `Local DRM driver=virtio_gpu client=… render-ns=…` が出て、
`render-ns` が正であることを確認する。Alter/Linux がアプリに公開する DRM 名は
Intel の実機でも `virtio_gpu` になる。表示される時間はそのクライアントの
GPU コンテキストで計測した値。Honoka や別アプリの描画時間は含めない。
`This DRM client reports no local GPU time` や `No matching DRM client` が
出た場合は未確認としてログを残す。古いイメージで `--local` が使えない場合も
通常の画素検査だけで実機動作を認定しない。
`PASS triangle+compute backend=venus-intel` と `PASS Zink backend=venus-intel`、
Intel デバイス名を記録する。Debian アプリから見える Vulkan ドライバーは Venus。
この構成では実機側の Mesa ANV は Nanami の Intel サーバーの中にある。
`llvmpipe` や `lavapipe` が選択された結果はハードウェア描画に数えない。

デバイス上の処理時間も測るには `nanami-gpu-check --local --timestamp` を使う。
通常の検査に加え、描画、読み戻し用コピー、計算処理を挟む二つの時刻を毎回取得し、
時刻と画素を照合する。`PASS timestamp` の `bits`、`period-ns`、`frames`、
`mean-ns`、`min-ns`、`max-ns` を記録する。ソフトウェア実装でも時刻を
返せるため、上記のローカル描画時間と PCI ID の確認も必要になる。
古いイメージで `--timestamp` が使えない場合は `--local` だけで試せる。

コマンド記録の待ち時間も比較する場合は Debian のシェルで
`nanami-gpu-check --record` を使う。4 バイトから 256 KiB までの更新と
リセットを検査し、続けて 8 KiB の更新を 512 回実行する。
`PASS sustained` の `record-ns` は平均記録時間、`finish-ns` は入力の消去、
投入と完了待ちを合わせた平均時間、`max-record-ns` は最長記録時間。
いずれもアプリから見た経過時間で、GPU 単体の実行時間は含まれる区間が異なる。

Nanami に戻ったら、ほかの描画アプリを停止した状態で
`nanami-info display --gpu` をもう一度実行する。完了数 X と投入数 Y が
両方とも増え、処理終了時に一致することを確認する。割り込み利用時は
確認済みの割り込み完了数も比較する。カウンターは GPU 全体の値なので、
各アプリの読み戻し結果と合わせて判断する。

計測対応ビルドでは、ローカル時計を利用できると `Queue retirement` に
平均時間、計測件数 (`timed`)、追加のスリープを要した件数 (`needed sleep`)
が表示される。割り込みがコンテキスト保存より先に届いた場合、受信後の最初の
未完了判定から最長 100 µs、最大 512 回ポーリングし、まだ処理中なら
1 ms 単位のスリープに移る。動画再生の前後でこの2件の増分を比較すると、
計測できたバッチのうちスリープを要した割合が分かる。
`Total measured queue time` の増分を計測件数の増分で割ると、試験中の
1 バッチあたりの平均時間を ns で求められる。計測件数の増分と完了件数の
増分が等しく、かつ正の場合に比較する。投入からコンテキスト保存、
フェンスとアイドルの確認までの時間で、割り込み配送や CPU の待ち時間も含む。
この表示のないビルドでも、完了件数と描画結果は検査できる。

対応する Gen9 機では `GPU clock (MHz)` も確認する。最初の描画バッチの
完了時と以後 32 件ごとに GPU の動作周波数を読み、起動時の描画検査を
含めて最終値、平均、最高値、有効な標本数を表示する。`min` と `rated` は
ハードウェアの公称範囲、`request` は最後に読んだソフトウェアの要求値
（0 は指定なし）。再生前後で標本数が増えても平均と最高値が下限付近に
留まる場合、GPU のクロック制御も調べる。完了時の標本から、描画中の
平均周波数や電力制限の有無までは判定できない。表示には記録済みの
標本を使うので、待機中に要求値が戻っても最後の標本は変わらない。

Coffee Lake では起動時の RCS と Mesa の読み戻し試験後に、ローカル時計と
周波数範囲を検証できると `RCS demand frequency` が出る。40 ms 以内に
複数のバッチが完了すると、[ソフトウェアの周波数要求](https://github.com/torvalds/linux/blob/v6.12/drivers/gpu/drm/i915/gt/intel_rps.c#L749-L769)
に公称上限の RP0 を指定する。最後の完了から 40 ms 後に元の要求に戻す。
既存の要求が RP0 以上の場合や、待機に必要なタイマーを設定できない場合は
要求を上げない。電力・温度の制限や割り込み設定は変更しない。
実効周波数はハードウェアが決める。比較するときはビルド時に
`NANAMI_INTEL_RPS=0` を指定して元の要求を維持する。

周波数の換算は Linux v6.12 の [i915 の処理](https://github.com/torvalds/linux/blob/v6.12/drivers/gpu/drm/i915/gt/intel_rps.c#L1053-L1084)、
[GT のレジスター](https://github.com/torvalds/linux/blob/v6.12/drivers/gpu/drm/i915/gt/intel_gt_regs.h#L697-L722)、
[能力値の位置](https://github.com/torvalds/linux/blob/v6.12/drivers/gpu/drm/i915/intel_mchbar_regs.h#L192)
を参照。Broadwell ではこの計測を行わない。

### 転送速度を比較する

転送検査を含むビルドで `nanami-gpu-check --local --transfer` を実行する。
`PASS timeline` は 256 KiB のコピーを 1 回または 4 回送るごとに完了を待つ。
`PASS transfer` は待つ間隔を 4 回に固定し、API 呼出し 1 回にまとめる
投入数を 1 または 4 に変える。各条件を往復とも 16 MiB ずつ計測し、
読み戻した全バイトを比較する。各検査で同じ DRM クライアントの
GPU 時間が増えたことも確認する。記録、転送、タイムスタンプの検査は
`--local --record --transfer --timestamp` のように組み合わせられる。

`Effective MiB/s` の `up` と `down` は投入と完了待ちを含む実効速度で、
ウォームアップ、パターン作成、比較の時間を除く。内蔵 GPU はメイン
メモリを共有するため、この値から PCIe や専用メモリの帯域は求められない。
古いビルドで `--transfer` が使えない場合はこの検査を省く。

### タイムラインセマフォを試す

最新版の検査コマンドでは `nanami-gpu-check --timeline` で通常の検査に加え、
CPU からの通知を待つ描画を試せる。単独では `vk-check venus-intel future`
を使う。通知前にフェンスが未完了であること、通知後に 64 ビットの値が一致し、
描画と計算の結果が正しいことを確かめる。初回を含めた 65 回の成功時には
`PASS wait before signal points=65 final=8589934657` と表示される。

### プロセス間の共有も試す

Debian の端末で `nanami-gpu-check --local --sharing` を実行する。通常の検査に続けて
2 プロセスが 256 KiB のバッファーを共有する。最初の `external-map` は CPU
による読み書きと共有元解放後の参照を検査する。次の `external` では両側が
GPU から交互に書き込み、相手側で全内容を照合する。両方の成功と GPU の
完了数増加を確認する。`external` では `peer=exporter` と `peer=importer`
の両方で `Local DRM` の `render-ns` が正になる必要がある。CPU による
`external-map` ではこの表示は出ない。

### プロセス間の同期を試す

Debian の端末で `nanami-gpu-check --local --sync` を実行する。Intel 直接経路では
Alter/Linux が同期ファイルを管理する。最初の `external-queue` は、未完了の
フェンスの受け渡し、通知後の復帰、バイナリセマフォの一時インポートを調べる。
この段階のバッファー書き込みは CPU で行う。続く `external-sync` と
`external-fence` は実際に GPU で共有バッファーを書き換え、相手側で検査する。
最後の 2 試験ではそれぞれ両プロセスの描画時間を確認し、GPU の完了数増加も
合わせて判断する。直接経路の実機では未検証。
VirtIO で比較する場合はコンテキスト別の完了通知が必要で、対応のない構成では
明示的に失敗する。通常の検査や `--sharing` はこの機能を要求しない。

共有か同期の検査に `--profile` を付けると、各プロセスで 16 回ずつ測った
平均時間がナノ秒で記録される。CPU によるコマンド記録と読み戻しの照合、
相手からの受信、GPU への投入、完了待ちを分けて確認できる。両プロセスは
同時に動くので、双方の値を加算しない。通常の往復時間はオプションを
外して再測定する。

## Xfce

Nanami に戻ってからデスクトップ用プロファイルを起動する。

```sh
negoto run -b /alter/linux/debian-desktop --resolution 1280x720 x
```

Xfce のパネルと背景が表示されたら Ctrl+Alt+T で端末を開き、
`nanami-gpu-check --local --x11` を実行する。Vulkan と Zink のそれぞれで
`X11 window pixels checked=65280 mismatches=0 black=0` を確認する。
この検査は X サーバーが持つウィンドウから三角形の境界以外を読み戻す。
個別に同じ検査をする場合は `export NANAMI_CHECK_X11=1` の後に
`vk-check venus-intel x11` と `gl-check venus-intel x11` を実行する。
緑の三角形が左上、赤い背景が右下に見えることを両方のウィンドウで確かめる。
約 5 秒間の表示中はウィンドウを覆ったりサイズを変えたりしない。
GLX 対応版では `nanami-gpu-check --local --glx` を使うと Vulkan、
Zink/EGL、Zink/GLX の順に 3 枚を検査する。個別の GLX 検査には
`NANAMI_CHECK_X11=1 gl-check venus-intel glx` を使う。続けて Xfce の
端末から Debian の標準アプリも試せる。

```sh
vulkaninfo --summary
glxinfo -B
timeout 16 glxgears
vkcube --c 100
```

歯車と立方体が回転することを確認する。歯車は 16 秒で止めるため、
`timeout` の終了値は 124 になる。ドライバー名に Venus が含まれる場合は
背後の描画先も確認する。`direct rendering: Yes` は X11 の GLX の状態で、
物理 GPU 上での実行を保証しない。上の `--local` 検査と
`nanami-info display --gpu` の増分を合わせて記録する。

ログアウト後は Nanami のシェルをクリックしてから次のコマンドを入力する。
このプロファイルの対象は Vulkan と Zink を使うアプリ。Xorg の表示転送、
Xfwm と Nanami のデスクトップ全体の合成には CPU の処理が残る。
同じ rootfs 上での実行を終えてから別のプロファイルに切り替える。

## 実機で YouTube の 1080p60 再生を測る

ブラウザー、音声と計測用スクリプトを含むディスクをビルドする。出力先は
未使用のディレクトリを選ぶ。

```sh
./thirdparty/debian/build.py disk --builder docker --with-browsers --with-audio --output out/debian-video
```

`out/debian-video/nanami-debian.img` で起動し、Nanami のシェルで
`nanami-info display --monitor` を実行する。1920×1080、60 Hz の画面を使い、
`measured refresh` が表示されればその実測値も記録する。比較用に最初の
`--gpu` の出力を残す。転送や表示待ちにかかる時間も調べる場合は、Debian を
起動する前に `nanami-info display --profile start` を実行する。通常の
再生速度と画面の切り替え回数は、プロファイルを開始せずに計測できる。

```text
nanami-info display --gpu
negoto run -b /alter/linux/debian-desktop-user --resolution 1920x1080 desktop
```

Xfce が起動したら F11 で全画面にする。表示倍率を 100% にして
Ctrl+Alt+T で端末を開き、一般ユーザー（`id -u` が `1000`）で実行する。

Chromium の起動を切り分けるには、通信なしで次の検査を実行できる。
同じ一時プロファイルで 3 回起動し、毎回 WebGL 1 と 2 の画素を確認してから
終了する。各回の `Nanami-WebGL-Passed` と `"exitCode": 0` を確認する。
起動中に GPU プロセスが入れ替わった場合や、Vulkan または GPU 合成が
無効になった場合は検査に失敗する。

```sh
nanami-youtube-check --webgl-only --launches 3
```

動画の平均 50 fps と、表示面が毎秒平均 50 回切り替わることを検査する。

```sh
nanami-youtube-check --replays 3 --min-fps 50 --min-latched-fps 50
```

通信できる環境で、同意画面が出たら操作する。Chromium が番号付きの動画を
一度再生してから、全画面・等速で 3 回測定する。測定中はウィンドウを覆わない。

`summary` は起動ごとに 3 回分のフレーム数と再生時間をそれぞれ合計して
平均を求める。`--min-fps` は `nonDroppedFps`、`--min-latched-fps` は
`display.latchedPerSecond` の丸める前の値で判定する。後者は画面全体の
切り替え回数で、1 回でも物理カウンターが取得できないと検査に失敗する。
どちらの指定でも、GPU プロセスの再起動、Vulkan や GPU 合成の無効化、
既知のソフトウェアレンダラーへの切り替えを検出すると失敗する。

通信の影響を切り分けるには、1920×1080、60 fps、30 秒、1800 フレームの
ローカル動画も同じ方法で測定できる。以下はテスト用の無音の VP9 動画を作り、
物理カウンターがない環境でもブラウザ側の平均を確認する例。

```sh
ffmpeg -f lavfi -i testsrc2=size=1920x1080:rate=60:duration=30 \
  -f lavfi -i anullsrc=r=48000:cl=stereo:d=30 \
  -c:v libvpx-vp9 -b:v 6M -deadline realtime -cpu-used 7 -c:a libopus /tmp/clip.webm
nanami-youtube-check --local-video /tmp/clip.webm --replays 3 --min-fps 50
```

Xorg の DRI3 経路を比較する場合は、同じ端末で次の 2 コマンドも実行する。
最初の検査は全画面の切り替えと通常描画への復帰を繰り返す。次の検査は
Chromium で Xorg への画像転送方式だけを変更する。どちらも Vulkan を使う。

```sh
vk-check venus-intel dri3-flip
NANAMI_X11_DRI3=false nanami-youtube-check --replays 3
```

起動を繰り返すと失敗する場合は、次のコマンドで一時プロファイルを共有して
Chromium を 3 回起動する。毎回ウォームアップ後に 1 回再生し、終了を確認してから
次を起動する。失敗した回で止まる。

```sh
nanami-youtube-check --launches 3 --replays 1
```

- `launch` ごとに、起動から最初のバージョン応答までの `devToolsReadyMs` と
  終了時の `exitCode` を確認する。正常終了は 0、シグナル終了は負の値になる。
  同じ起動回の再生前後で `gpuPids` が変わったら、GPU プロセスのログも確認する。
- `renderer`、`compositor`、`vulkan` を再生の前後で見比べる。
  `players` の `kResolution` と `kVideoDecoderName` も記録する。
  Vulkan で合成しながら CPU でデコードすることがある。
- 各回の `total` は 1800。コマ落ちは `dropped`、再生待ちは `waits` で分かる。
  `nonDroppedFps` は `total` から `dropped` を引き、再生要求から終了までの
  秒数で割った値で、開始時の待ち時間も含む。`callbackGapsOver50Ms` は
  連続する映像コールバックの間隔が 50 ms を超えた回数。
- `submissions.fps` は最初と最後に観測した [映像の合成要求](https://wicg.github.io/video-rvfc/#dom-videoframecallbackmetadata-presentedframes)
  の間で求めた毎秒の要求数。`unobserved` はコールバックを受け取れなかった
  途中の要求数。`gapsOver50Ms` は連続した要求を両方観測できた場合に限り、
  50 ms を超えた間隔を数える。実際に画面に出た枚数は別途確認する。
- `display.kmsCommits` は Xorg などが Honoka に渡した画像の数。
  そのうちレンダラーが提供したバッファを KMS の表示元として使った回数が
  `display.renderBufferCommits`。全画面でこの値が増えれば、Xorg の画面
  バッファへのコピーを省けている。ウィンドウが重なったときや転送方式を
  切り替えたときは、Vulkan 描画中でも 0 になり得る。デコード方式と
  物理画面への表示回数は別途確認する。
  `display.windowMs` は再生コマンドの送受信を含む計測時間。
  対応する Intel ドライバーでは、同じ区間の画面更新回数
  `pipeRefreshes`、表示面の切り替えを確認した回数 `latched`、そのうち
  直前の切り替えから 1 更新後だった回数 `consecutive` も表示する。
  画面全体が対象なので、動画以外の描画も含む。同じ画像が続く間も
  `pipeRefreshes` は増える。計測中にモード変更やプロファイルの再開始が
  あれば、該当する回の画面全体の値は省略する。
- 起動ごとに結果が大きく変わる場合は `clocksource` も比較する。
  `tsc`、`hpet`、`timer-server` で時刻の取得経路が変わる。

終了後に Xfce からログアウトし、Nanami のシェルで `nanami-info display --gpu`
を再実行する。プロファイルを開始した場合は次のコマンドで計測を止める。

```text
nanami-info display --profile stop
```

Intel の `Latch intervals` は表示面の切り替えを確認した間隔を示す。
`consecutive` は 1 更新で次の切り替えを確認できた回数、`longest` は
最長間隔を画面の更新回数で表した値。起動やログアウト、静止中の時間も含み、
同じ絵が続く場合もある。画面に届いた動画の枚数は、再生中の番号を
[別途記録して照合する](../tests/alter-linux/README.md#youtube-replay-on-a-full-hd-desktop)。

## GPU を使えない場合も Debian を試す

`/dev/dri/renderD128` がない環境でも、同じ起動コマンドを使える。
Debian は通常の設定に戻り、Xfce は仮想 KMS を使う。ファームウェア画面を
引き継いだ場合は `fb-server` が表示を担当する。Honoka も起動時に描画サービスの
状態を照会し、表示専用なら CPU で合成する。表示できても GPU での
描画成功には数えない。デバイスの公開後に起きた実行エラーや画素不一致は、
そのまま失敗として扱う。

コンソールからは `exit`、Xfce からはログアウトで戻る。

GPU がないときに CPU 描画を確認するには、Debian のコンソールで次を実行する。

```sh
test ! -c /dev/dri/renderD128
vk-check lvp
LIBGL_ALWAYS_SOFTWARE=1 MESA_LOADER_DRIVER_OVERRIDE=zink GALLIUM_DRIVER=zink gl-check lvp
```

Vulkan のデバイス種別が CPU の `4`、ドライバーが `llvmpipe` であることと、
Vulkan と Zink の画素検査を確認する。ソフトウェア描画の結果として記録する。

v0.12.1 公開後の `main` で作成した統合ディスクでは、GPU がない場合も
Xfce で GLX を利用できる。Ctrl+Alt+T で端末を開き、環境変数を変更せずに試す。

```sh
glxinfo -B
timeout 16 glxgears
vkcube --c 180
```

`OpenGL renderer string` が `llvmpipe` で、`Accelerated: no` と表示されることを
確認する。歯車は 16 秒で終了する。立方体は `type: Cpu` で 180 フレーム表示される。
v0.12.1 タグから作成したディスクでは、描画ノードがないと GLX が無効になり、
`glxgears` は RGB visual を取得できず終了する。

## 失敗した場合

`nanami-info display --gpu` で停止した処理を確認する。
ドライバーが起動を辞退してファームウェア画面に戻った場合は
`Display probe stopped at`、GPU サービスの起動後は
`GPU startup stopped at` に続く項目を見る。
候補が見つからず PCI ID の表示もなければ `pci-info -n` の出力も残す。
画面が出ない場合や起動報告の前に停止した場合にはシリアルログが必要になる。

`DMA remapping check` で停止したときは `pci-info -nn -v` の表示コントローラー欄を
確認する。VT-d が報告されても `translation=false protected=false` なら DMA の
事前検査は通る。どちらかが `true` の場合は GPU 用の DMA アドレス空間を
設定する機能が必要になるため、このドライバーでは描画を開始しない。
`interrupt-remapping=true` の場合、自動選択では直接 MSI を使わずに完了を確認する。
`No DMA remapping unit reported` は対象のユニットが報告されていない状態、
`DMA remapping status unknown` は報告や読み出しに問題があって判定できない状態を
表す。後者では GPU の初期化を中止する。設定を変更せずに診断結果を保存する。

| 画面の表示 | 確認している処理 |
| --- | --- |
| `display driver launch`、`display device discovery` | ドライバーのプロセス起動とデバイス検出 |
| `DMA remapping check` | 対象の PCI デバイスに適用される DMA 変換と保護領域の状態 |
| `PCI layout and graphics memory`、`register and page table mapping` | 起動時の PCI 設定、レジスターと GPU ページテーブルのマップ |
| `firmware display check` | ファームウェアが使う画面とフレームカウンターの確認 |
| `scanout setup`、`service registration` | 画面バッファーの準備とサービス公開 |
| `GPU forcewake`、`engine inventory` | GPU の起動応答、エンジン構成とヒューズの整合性 |
| `firmware engine idle check` | ファームウェアのコマンド実行が停止済みかの確認 |
| `GPU reset`、`GPU clock policy`、`display progress after reset` | リセット応答、クロック設定、その後の画面更新 |
| `GPU address space reservation` | 既存の表示を保ったまま使える GPU アドレス範囲の確保 |
| `command engine ownership` | エンジン構成の確認、起動時の所有権の移行とリセット |
| `GPU topology` | 有効なスライス、サブスライス、実行ユニットの読み取り |
| `PCI bus mastering`、`GPU memory cache policy` | PCI 設定、メモリ属性の確認 |
| `render queue setup`、`blitter retirement` | 描画キューの準備、コピーエンジンの停止確認 |
| `render engine workarounds`、`batch register permissions` | 世代・リビジョン別の設定、Mesa の命令が使用できるレジスターの設定 |
| `memory object cache policy` | 描画エンジンと L3 のキャッシュ設定の書き込み、読み戻し |
| `render context allocation`、`render context mapping` | GPU ページ表・コンテキストのメモリ確保、GGTT への割り当て |
| `hardware status page`、`context status pointer` | 完了状態の書き込み先、完了記録の初期位置 |
| `execution list mode`、`command parser enable` | 命令の投入方式、コマンドパーサーの停止解除 |
| `command and completion probe` | コマンド書き込み、割り込み、実行完了の確認 |
| `GPU memory check failed in batch` | 起動時のメモリ書き込み試験。先頭と末尾の値、隣接部分、内側の保持を個別に確認 |
| `driver startup`、`Venus service startup` | Mesa ドライバー、描画サービスの初期化 |
| `Vulkan probe step` | 描画検査で停止した手順と戻り値。手順 10 では一致した画素数も表示 |

リセットが必要になった場合は `Before reset attempt` 以下の 3 行も記録する。
`waits` は待機に成功した回数。`fence` は完了値の一致、`saved` は対象の
コンテキスト保存完了、`idle` はエンジンの待機状態を観測できたかを表す。
`Address fault` はアドレス変換の障害、`engine error` はエンジンのエラー、
`unreadable` は状態を読み取れなかった可能性を示す。これらはリセットを
試す直前の記録。後から完了値が見えてもその処理は成功扱いにしない。

画面が使える場合は最初に失敗したコマンドと `nanami-info display --gpu` の
画面全体を保存する。シリアル出力が取れる場合は起動から失敗直後までの
`intel-graphics`、`alter.gpu`、`native.venus` を含むログを保存する。
CPU 型番、PCI ID、映像出力と解像度、起動媒体、イメージの SHA-256 があると
引き継ぎ段階と描画段階のどちらで停止したかを区別できる。
