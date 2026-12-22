import type { ko } from './ko';

export const ja: { [K in keyof typeof ko]: string } = {
  title: 'CCTV インストール', step: 'ステップ', steps: 'インストールの手順', step_n: 'ステップ {n}/{total}',
  step_landing: '開始', step_license: 'ライセンス', step_data: 'データフォルダー', step_database: 'データベースフォルダー', step_admin: '管理者', step_done: 'インストール',
  back: '戻る', next: '次へ', start: '開始', checking: '確認しています', loading: '読み込み中', retry: '再試行', copy: 'コピー', copied: 'コピーしました', recheck: '再確認',
  waiting_service: 'インストールサービスの応答を待っています。再起動中であれば、まもなく続行します。',

  product: 'CCTV 録画・入退室記録', product_about: 'カメラ映像を録画し、出入りする人を識別して記録します。映像と顔情報がこのコンピューターの外に出ることはありません。',
  mode: 'インストール方法', mode_new: '新規インストール', mode_new_about: '空のデータベースと新しい管理者アカウントで始めます。', mode_existing: '既存データで再インストール', mode_existing_about: '持ち込んだ録画ディスクやデータベースを引き続き使います。',
  token: 'インストールトークン', token_where: 'このコンピューターのターミナルで次のコマンドを実行すると表示されます。インストール完了まで有効です。',
  parts: 'インストールされるもの', part_haproxy: 'アクセス先を一つにまとめる Web サーバー', part_web: '監視コンソール', part_api: '録画・認識・API サーバー', part_db: '記録用データベース', running: '実行中', at_install: 'インストール時に開始', host: 'このコンピューター', host_checks: 'コンピューターの確認',
  blocked: '赤い項目を解決してから再確認してください。', fix: '解決するコマンド',
  check_docker: 'Docker', check_space: 'プログラム用の空き容量', check_earlier: '以前のインストール', check_camera: 'カメラ', check_encoder: '映像エンコーダー', check_memory: 'メモリー', check_systemd: 'systemd', check_packages: '必要なパッケージ', check_build: 'プログラムファイル',

  license_about: 'このプログラムは MIT ライセンスで配布されています。全文を読み、同意するとインストールできます。', license_agree: 'ライセンスの内容を読み、同意します', license_text: 'ライセンス全文',

  data_about: '録画ファイルと入退室時の写真を保存するフォルダーです。容量の大きいディスクを選んでください。', database_about: 'PostgreSQL が入退室記録と設定を保存するフォルダーです。内蔵 SSD を推奨します。',
  disks: 'ディスク', folders: 'フォルダー', location: '現在の場所', parent: '上のフォルダー', no_folders: '中にフォルダーはありません', new_folder: '新しいフォルダー', new_folder_in: '{path} に作るフォルダーの名前', create: '追加', planned: 'インストール時に作成されるフォルダーです', system_folder: 'システムフォルダー',
  path: 'パス', path_go: '移動', chosen: '選択したフォルダー', will_create: '新しく作成', exists: '既存のフォルダーを使用', disk: 'ディスク', free_of: '{total} 中 {free} 空き', free: '{size} 空き', fits: '保存できる期間', fits_days: '24 時間録画で約 {n} 日', space: '空き容量', write_test: '書き込みテスト', write_ok: '合格', write_bad: '失敗', folder_ok: 'このフォルダーを使用できます',
  kind_ssd: 'SSD', kind_hdd: 'ハードディスク', kind_removable: 'USB/リムーバブル', kind_network: 'ネットワーク', kind_memory: 'メモリー', kind_unknown: '不明',

  admin_about: 'コンソールに最初にサインインするアカウントです。パスワードは保存前にハッシュ化され、元の文字列はどこにも残りません。', username: 'ユーザー名', password: 'パスワード', password_set: 'パスワードを設定', password_change: 'パスワードを設定し直す', password_ready: '設定済み', password_missing: '未設定', password_new: '新しいパスワード', password_again: 'パスワードの確認', password_length: '{min} 文字以上 (現在 {n} 文字)', password_differs: 'パスワードが一致しません', password_show: 'パスワードを表示', apply: '適用',
  plan: 'インストールの流れ', install: 'インストール', install_start: 'インストール開始', confirm: 'この内容でインストールしますか?', confirm_about: 'ここまで、このコンピューターには何も変更を加えていません。開始すると次の内容でインストールします。', cancel: 'キャンセル', address: 'アクセス先', timezone: 'タイムゾーン', runs_as: '実行ユーザー', kind: 'インストール形式', kind_compose: 'Docker Compose', kind_systemd: 'systemd サービス',

  act_directories: 'フォルダーの準備', act_config: '設定ファイルの作成', act_images: 'プログラムイメージのビルド', act_database: 'データベースの開始', act_admin: '管理者アカウントの作成', act_server: 'API サーバーの開始', act_health: '動作確認',
  about_directories: '選んだフォルダーを作成し、使えるようにします', about_config: 'このコンピューターに合わせて書き込みます', about_images: '初回は 10 分以上かかることがあります', about_database: '選んだフォルダーで PostgreSQL を開始します', about_admin: 'アカウントと保存場所を登録します', about_server: '録画と API サーバーを開始します', about_health: 'コンソールのアドレスが応答するか確かめます',
  state_waiting: '待機', state_running: '実行中', state_failed: '失敗', state_done: '完了', log: '実行記録', log_empty: '出力があるとここに表示されます', installing: 'インストールしています。このウィンドウを閉じても続行します。', failed: 'インストールが止まりました。原因を解決して再試行すると、止まったところから続けます。', change_choices: '選択を変更', progress: '進行状況', done: 'インストールが完了しました',
  key: '復旧キー', key_about: '別のコンピューターへの移行やディスクの喪失のとき、顔情報と 2 段階認証を復元できる唯一の鍵です。このコンピューター以外の場所に保管してください。', key_download: 'ファイルに保存', key_file: 'cctv-復旧キー.txt', key_stored: '復旧キーを安全な場所に保管しました', key_lost: 'インストールサービスが再起動したため、復旧キーをここに表示できません。サインイン後にシステム画面で確認してください。', key_first: '復旧キーを保管したことを確認するとコンソールを開けます',
  files: 'ファイルの場所', f_data: '録画と写真', f_database: 'データベース', f_config: '設定ファイル', f_secrets: '暗号化キー', f_secrets_docker: 'Docker ボリューム {name}', commands: '管理コマンド', commands_in: '{path} で実行', c_start: '開始', c_stop: '停止', c_update: '更新', c_logs: 'ログを表示',
  next_steps: '次にすること', n_camera: 'サインインすると、カメラを選ぶ画面が開きます。', n_totp: 'システム > アカウントのセキュリティで 2 段階認証を有効にすることをお勧めします。', n_remote: 'このアドレスはこのコンピューターでのみ開けます。他の端末から見るには、Tailscale などの HTTPS アドレスを接続してください。', open_console: 'コンソールを開く', closing: 'インストールサービスを片付けています',

  p_invalid_token: 'インストールトークンが違います。', p_throttled: '試行回数が多すぎます。{seconds} 秒後にもう一度お試しください。', p_token_needed: 'インストールトークンをもう一度入力してください。', p_network: 'インターネットまたはサーバーに接続できません。ネットワークを確認してください。', p_wrong_origin: 'このアドレスではインストールできません。localhost で開いてください。', p_disk_silent: 'ディスクが応答しません。接続を確認してください。', p_no_answer: 'API サーバーが応答しません。', p_internal: 'インストーラーのエラーです: {message}',
  p_docker_ok: 'Docker {version}', p_docker_unreachable: 'Docker に接続できません。', p_docker_rootless: 'rootless Docker ではカメラを使えません。通常の Docker を使ってください。',
  p_space_ok: '{free} 空き', p_space_little: '{free} 空き。イメージのビルドにはぎりぎりです。', p_space_none: '{free} 空き。{path} に {needed} 以上必要です。', p_space_unknown: '空き容量を読み取れません。',
  p_earlier_none: 'なし', p_earlier_key: '以前のインストールの暗号化キーが残っているため、そのまま使います。', p_earlier_systemd: 'systemd でインストールされた CCTV があります。カメラを共用できないため、先に削除してください。録画は消えません。', p_earlier_compose: '別のフォルダーからインストールした CCTV ({project}) が実行中です。先に停止してください。',
  p_camera_ok: '{names}', p_camera_none: 'カメラが接続されていません。インストール後に接続してもかまいません。', p_encoder_ok: 'ハードウェアエンコーダーを使用可能 ({driver})', p_encoder_none: 'ハードウェアエンコーダーがないため、プロセッサーでエンコードします。負荷が高くなります。', p_memory_ok: '{total}', p_memory_little: '{total}。ビルドと認識には足りない可能性があります。',
  p_systemd_ok: '使用可能', p_packages_ok: 'すべてインストール済み', p_packages_missing: '{names} パッケージが必要です。', p_build_ok: '準備済み', p_build_missing: 'プログラムがビルドされていません。先に一般ユーザーでビルドしてください。',
  p_invalid_path: '/ で始まる完全なパスを入力してください。.. は使えません。', p_broken_link: 'パスにリンク切れがあります。', p_not_directory: 'フォルダーではなくファイルです。', p_no_access: 'このフォルダーを読み取れません。', p_not_found: 'フォルダーがありません。', p_system_directory: 'システムが使うフォルダーです。中に専用のフォルダーを作るか、別の場所を選んでください。', p_home_directory: 'systemd サービスはホームフォルダーを使えません。', p_program_directory: 'プログラムのソースがあるフォルダー ({path}) と重なっています。', p_nested: 'データフォルダーとデータベースフォルダーを同じ場所や互いの中に置くことはできません。', p_characters: '英数字と . _ : + @ - のみ使えます。',
  p_not_writable: '{path} に書き込めません。読み取り専用か、ディスクに問題があります。', p_foreign_owner: '{user} ユーザーのフォルダーのため書き込めません。中に新しいフォルダーを作るか、別の場所を選んでください。', p_not_empty: '空ではありません。空のフォルダーか新しいフォルダーを選んでください。', p_other_type: '別のインストール形式で作られたデータベースです。', p_postgres_version: 'PostgreSQL {found} のデータベースです。このプログラムはバージョン {needed} を使います。', p_database_found: '以前のデータベースがあります。消さずにそのまま使います。', p_footage_found: '以前のインストールの録画があるフォルダーです。続けて使うには、既存データで再インストールしてください。', p_other_files: 'ほかのファイルが {count} 個あります。変更しません。',
  p_in_memory: 'メモリー上のフォルダーのため、再起動するとすべて消えます。', p_no_owners: '{fs} ファイルシステムにはデータベースを置けません。', p_limited_disk: '{fs} ファイルシステムです。ファイルの権限が保たれません。', p_network_disk: 'ネットワークディスクです。接続が切れると保存が止まります。', p_removable_disk: 'リムーバブルディスクです。取り外すと保存が止まります。', p_slow_disk: 'ハードディスクです。データベースは SSD のほうがはるかに高速です。', p_system_disk: 'OS と同じディスクです。できれば別のディスクを使ってください。', p_no_space: '{free} 空き。{needed} 以上必要です。', p_little_space: '空きは {free} だけです。',
  p_invalid_name: '1 文字以上 64 文字以下で入力してください。', p_weak_password: 'パスワードは {min} 文字以上にしてください。', p_password_needed: 'パスワードをもう一度入力してください。', p_incomplete: '前のステップを先に終えてください。', p_not_licensed: 'ライセンスへの同意が必要です。', p_running: 'すでにインストール中です。', p_not_finished: 'インストールはまだ終わっていません。',
  p_interrupted: 'インストールサービスの再起動で中断しました。再試行すると続行します。', p_disk_full: 'ディスクがいっぱいです。空きを作って再試行してください。', p_port_in_use: '必要なポートをほかのプログラムが使っています。', p_mount_missing: '選んだフォルダーが見つかりません。ディスクの接続を確認してください。', p_command_failed: 'コマンドが失敗しました。実行記録を確認してください。', p_database_failed: 'データベースが開始しませんでした。実行記録を確認してください。', p_database_kept: '以前のデータベースをそのまま使います。', p_admin_kept: 'すでに管理者がいるため、そのままにしました。既存のアカウントでサインインしてください。',
};
