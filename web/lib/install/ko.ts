// Installation wizard. Same rules as messages/ko.ts. `p_…` words a code of /api/install.
export const ko = {
  title: 'CCTV 설치', step: '단계', steps: '설치 단계', step_n: '{total}단계 중 {n}단계',
  step_landing: '시작', step_license: '사용권', step_data: '데이터 폴더', step_database: '데이터베이스 폴더', step_admin: '관리자', step_done: '설치',
  back: '이전', next: '다음', start: '시작', checking: '확인하는 중', loading: '불러오는 중', retry: '다시 시도', copy: '복사', copied: '복사했습니다', recheck: '다시 확인',
  waiting_service: '설치 서비스의 응답을 기다리고 있습니다. 재시작 중이라면 곧 이어집니다.',

  product: 'CCTV 녹화 및 출입 기록', product_about: '카메라 영상을 녹화하고, 드나드는 사람을 알아보고 기록합니다. 영상과 얼굴 정보는 이 컴퓨터를 떠나지 않습니다.',
  mode: '설치 방식', mode_new: '새로 설치', mode_new_about: '빈 데이터베이스와 새 관리자 계정으로 시작합니다.', mode_existing: '기존 데이터로 재설치', mode_existing_about: '가져온 녹화 디스크나 데이터베이스를 그대로 이어서 씁니다.',
  token: '설치 토큰', token_where: '이 컴퓨터의 터미널에서 아래 명령으로 볼 수 있습니다. 설치가 끝날 때까지 쓸 수 있습니다.',
  parts: '설치되는 것', part_haproxy: '접속 주소를 하나로 묶는 웹 서버', part_web: '관제 화면', part_api: '녹화, 인식, API 서버', part_db: '기록 데이터베이스', running: '실행 중', at_install: '설치할 때 시작', host: '설치할 컴퓨터', host_checks: '컴퓨터 점검',
  blocked: '빨간 항목을 해결한 뒤 다시 확인하세요.', fix: '해결 명령',
  check_docker: 'Docker', check_space: '프로그램 공간', check_earlier: '이전 설치', check_camera: '카메라', check_encoder: '영상 인코더', check_memory: '메모리', check_systemd: 'systemd', check_packages: '필요한 패키지', check_build: '프로그램 파일',

  license_about: '이 프로그램은 MIT 사용권으로 배포됩니다. 전문을 읽고 동의해야 설치할 수 있습니다.', license_agree: '사용권 내용을 읽었으며 동의합니다', license_text: '사용권 전문',

  data_about: '녹화 파일과 출입 사진을 저장할 폴더입니다. 용량이 큰 디스크를 고르세요.', database_about: 'PostgreSQL이 출입 기록과 설정을 저장할 폴더입니다. 내장 SSD를 권장합니다.',
  disks: '디스크', folders: '폴더', location: '현재 위치', parent: '상위 폴더', no_folders: '안에 폴더가 없습니다', new_folder: '새 폴더', new_folder_in: '{path} 안에 만들 이름', create: '추가', planned: '설치할 때 만들어질 폴더입니다', system_folder: '시스템 폴더',
  path: '경로', path_go: '이동', chosen: '선택한 폴더', will_create: '새로 만듦', exists: '있는 폴더 사용', disk: '디스크', free_of: '{total} 중 {free} 남음', free: '{size} 남음', fits: '보관 가능 기간', fits_days: '24시간 녹화 기준 약 {n}일', space: '남은 공간', write_test: '쓰기 시험', write_ok: '통과', write_bad: '실패', folder_ok: '이 폴더를 쓸 수 있습니다',
  kind_ssd: 'SSD', kind_hdd: '하드 디스크', kind_removable: 'USB/이동식', kind_network: '네트워크', kind_memory: '메모리', kind_unknown: '알 수 없음',

  admin_about: '관제 화면에 처음 로그인할 계정입니다. 비밀번호는 저장하기 전에 해시로 바뀌며 원문은 어디에도 남지 않습니다.', username: '사용자 이름', password: '비밀번호', password_set: '비밀번호 정하기', password_change: '비밀번호 다시 정하기', password_ready: '정했습니다', password_missing: '아직 정하지 않았습니다', password_new: '새 비밀번호', password_again: '비밀번호 확인', password_length: '{min}자 이상 (현재 {n}자)', password_differs: '두 비밀번호가 다릅니다', password_show: '비밀번호 표시', apply: '적용',
  plan: '설치 순서', install: '설치', install_start: '설치 시작', confirm: '이대로 설치할까요?', confirm_about: '지금까지는 이 컴퓨터에서 아무것도 바뀌지 않았습니다. 시작하면 아래 내용으로 설치합니다.', cancel: '취소', address: '접속 주소', timezone: '시간대', runs_as: '실행 사용자', kind: '설치 형태', kind_compose: 'Docker Compose', kind_systemd: 'systemd 서비스',

  act_directories: '폴더 준비', act_config: '설정 파일 생성', act_images: '프로그램 이미지 빌드', act_database: '데이터베이스 시작', act_admin: '관리자 계정 생성', act_server: 'API 서버 시작', act_health: '동작 확인',
  about_directories: '고른 폴더를 만들고 쓸 수 있게 합니다', about_config: '이 컴퓨터에 맞는 설정을 씁니다', about_images: '처음에는 10분 넘게 걸릴 수 있습니다', about_database: '고른 폴더에서 PostgreSQL을 시작합니다', about_admin: '계정과 저장 위치를 등록합니다', about_server: '녹화와 API 서버를 시작합니다', about_health: '관제 화면 주소가 응답하는지 봅니다',
  state_waiting: '대기', state_running: '진행 중', state_failed: '실패', state_done: '완료', log: '진행 기록', log_empty: '출력이 나오면 여기에 표시됩니다', installing: '설치하는 중입니다. 이 창을 닫아도 계속 진행됩니다.', failed: '설치가 멈췄습니다. 원인을 해결하고 다시 시도하면 멈춘 곳부터 이어집니다.', change_choices: '선택 바꾸기', progress: '진행 상황', done: '설치가 끝났습니다',
  key: '복구 키', key_about: '다른 컴퓨터로 옮기거나 디스크를 잃었을 때 얼굴 정보와 2단계 인증을 되살리는 유일한 열쇠입니다. 이 컴퓨터가 아닌 곳에 보관하세요.', key_download: '파일로 받기', key_file: 'cctv-복구-키.txt', key_stored: '복구 키를 안전한 곳에 보관했습니다', key_lost: '설치 서비스가 재시작되어 복구 키를 여기에 표시할 수 없습니다. 로그인한 뒤 시스템 화면에서 확인하세요.', key_first: '복구 키를 보관했다고 표시해야 콘솔을 열 수 있습니다',
  files: '파일 위치', f_data: '녹화와 사진', f_database: '데이터베이스', f_config: '설정 파일', f_secrets: '암호화 키', f_secrets_docker: 'Docker 볼륨 {name}', commands: '관리 명령', commands_in: '{path} 에서 실행', c_start: '시작', c_stop: '중지', c_update: '업데이트', c_logs: '기록 보기',
  next_steps: '다음에 할 일', n_camera: '로그인하면 카메라를 고르는 화면이 열립니다.', n_totp: '시스템 > 계정 보안에서 2단계 인증을 켜는 것을 권장합니다.', n_remote: '이 주소는 이 컴퓨터에서만 열립니다. 다른 기기에서 보려면 Tailscale 같은 HTTPS 주소를 연결하세요.', open_console: '콘솔 열기', closing: '설치 서비스를 정리하는 중',

  p_invalid_token: '설치 토큰이 맞지 않습니다.', p_throttled: '시도가 너무 많습니다. {seconds}초 뒤에 다시 시도하세요.', p_token_needed: '설치 토큰을 다시 입력하세요.', p_network: '인터넷이나 서버에 연결할 수 없습니다. 네트워크를 확인하세요.', p_wrong_origin: '이 주소로는 설치할 수 없습니다. localhost 주소로 여세요.', p_disk_silent: '디스크가 응답하지 않습니다. 연결을 확인하세요.', p_no_answer: 'API 서버가 응답하지 않습니다.', p_internal: '설치 프로그램 오류입니다: {message}',
  p_docker_ok: 'Docker {version}', p_docker_unreachable: 'Docker에 연결할 수 없습니다.', p_docker_rootless: 'rootless Docker에서는 카메라를 쓸 수 없습니다. 일반 Docker로 실행하세요.',
  p_space_ok: '{free} 남음', p_space_little: '{free} 남음. 이미지를 빌드하기에 빠듯합니다.', p_space_none: '{free} 남음. {path} 에 {needed} 이상이 필요합니다.', p_space_unknown: '남은 공간을 읽을 수 없습니다.',
  p_earlier_none: '없음', p_earlier_key: '이전 설치의 암호화 키가 남아 있어 그대로 씁니다.', p_earlier_systemd: 'systemd로 설치된 CCTV가 있습니다. 카메라를 함께 쓸 수 없으니 먼저 제거하세요. 녹화는 지워지지 않습니다.', p_earlier_compose: '다른 폴더에서 설치한 CCTV({project})가 실행 중입니다. 먼저 중지하세요.',
  p_camera_ok: '{names}', p_camera_none: '연결된 카메라가 없습니다. 설치한 뒤에 연결해도 됩니다.', p_encoder_ok: '하드웨어 인코더 사용 가능 ({driver})', p_encoder_none: '하드웨어 인코더가 없어 프로세서로 인코딩합니다. 부하가 커집니다.', p_memory_ok: '{total}', p_memory_little: '{total}. 빌드와 인식에 부족할 수 있습니다.',
  p_systemd_ok: '사용 가능', p_packages_ok: '모두 설치됨', p_packages_missing: '{names} 패키지가 필요합니다.', p_build_ok: '준비됨', p_build_missing: '빌드된 프로그램이 없습니다. 일반 사용자로 먼저 빌드하세요.',
  p_invalid_path: '/ 로 시작하는 전체 경로를 쓰세요. .. 는 쓸 수 없습니다.', p_broken_link: '끊어진 링크가 경로에 있습니다.', p_not_directory: '폴더가 아니라 파일입니다.', p_no_access: '이 폴더를 읽을 수 없습니다.', p_not_found: '없는 폴더입니다.', p_system_directory: '시스템이 쓰는 폴더입니다. 그 안에 전용 폴더를 만들거나 다른 곳을 고르세요.', p_home_directory: 'systemd 서비스는 홈 폴더를 쓸 수 없습니다.', p_program_directory: '프로그램 소스가 있는 폴더({path})와 겹칩니다.', p_nested: '데이터 폴더와 데이터베이스 폴더는 같거나 서로의 안에 있을 수 없습니다.', p_characters: '영문, 숫자와 . _ : + @ - 만 쓸 수 있습니다.',
  p_not_writable: '{path} 에 쓸 수 없습니다. 읽기 전용이거나 디스크에 문제가 있습니다.', p_foreign_owner: '{user} 사용자의 폴더라 쓸 수 없습니다. 안에 새 폴더를 만들거나 다른 곳을 고르세요.', p_not_empty: '비어 있지 않습니다. 빈 폴더나 새 폴더를 고르세요.', p_other_type: '다른 설치 형태로 만든 데이터베이스입니다.', p_postgres_version: 'PostgreSQL {found} 데이터베이스입니다. 이 프로그램은 {needed} 버전을 씁니다.', p_database_found: '이전 데이터베이스가 있습니다. 지우지 않고 그대로 씁니다.', p_footage_found: '이전 설치의 녹화가 있는 폴더입니다. 이어서 쓰려면 기존 데이터로 재설치하세요.', p_other_files: '다른 파일이 {count}개 있습니다. 건드리지 않습니다.',
  p_in_memory: '메모리에 있는 폴더라 재시작하면 모두 사라집니다.', p_no_owners: '{fs} 파일 시스템에는 데이터베이스를 둘 수 없습니다.', p_limited_disk: '{fs} 파일 시스템입니다. 파일 권한이 지켜지지 않습니다.', p_network_disk: '네트워크 디스크입니다. 연결이 끊기면 저장이 멈춥니다.', p_removable_disk: '이동식 디스크입니다. 빼면 저장이 멈춥니다.', p_slow_disk: '하드 디스크입니다. 데이터베이스는 SSD가 훨씬 빠릅니다.', p_system_disk: '운영 체제와 같은 디스크입니다. 가능하면 따로 둔 디스크를 쓰세요.', p_no_space: '{free} 남음. {needed} 이상이 필요합니다.', p_little_space: '{free}만 남아 있습니다.',
  p_invalid_name: '1자 이상 64자 이하로 쓰세요.', p_weak_password: '비밀번호는 {min}자 이상이어야 합니다.', p_password_needed: '비밀번호를 다시 입력하세요.', p_incomplete: '앞 단계를 먼저 끝내세요.', p_not_licensed: '사용권에 동의해야 합니다.', p_running: '이미 설치하는 중입니다.', p_not_finished: '설치가 아직 끝나지 않았습니다.',
  p_interrupted: '설치 서비스가 재시작되어 중단되었습니다. 다시 시도하면 이어집니다.', p_disk_full: '디스크가 가득 찼습니다. 공간을 비우고 다시 시도하세요.', p_port_in_use: '필요한 포트를 다른 프로그램이 쓰고 있습니다.', p_mount_missing: '고른 폴더가 사라졌습니다. 디스크 연결을 확인하세요.', p_command_failed: '명령이 실패했습니다. 진행 기록을 확인하세요.', p_database_failed: '데이터베이스가 시작되지 않았습니다. 진행 기록을 확인하세요.', p_database_kept: '이전 데이터베이스를 그대로 씁니다.', p_admin_kept: '이미 관리자가 있어 그대로 두었습니다. 기존 계정으로 로그인하세요.',
} as const;
