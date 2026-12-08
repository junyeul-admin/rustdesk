# OAMap 수집기 (공유기형)

거래처 네트워크에 공유기 한 대를 꽂아 두면 그 망의 장비(PC, 프린터, 카메라, NAS, 네트워크 장비)를
매시간 찾아 사무실 서버로 보냅니다. 거래처 PC에는 아무것도 설치하지 않습니다.
세팅은 사무실에서 끝내고 출고하며, 출고 뒤 업데이트는 자동입니다.

```
[거래처 망] ── 랜선 ── (WAN) [OAMap 수집기 공유기] ── 인터넷 ── [사무실 서버: receiver.py] ── 브라우저
```

## 공유기가 알아내는 것

| 방법 | 얻는 정보 |
|---|---|
| ARP + TCP 포트 확인 | 살아 있는 장비, MAC, 열린 포트 (방화벽을 켠 PC도 ARP로 잡힘) |
| NetBIOS (UDP 137) | 윈도우 PC·NAS 이름, 작업 그룹 |
| mDNS / 거래처 공유기 DNS 역조회 | 맥, 리눅스, 프린터, DHCP에 등록된 이름 |
| SNMP v2c (`public`) | 프린터·스위치·NAS 모델명과 이름 |
| HTTP | 카메라·NAS·프린터 관리 화면의 제목과 서버 이름 |

종류는 `윈도우 PC / 프린터 / 카메라·NVR / 파일공유·NAS / 네트워크 장비 / 리눅스 / 미확인`으로 분류합니다.
RustDesk(21118 포트)가 깔린 PC는 따로 표시합니다. 직전 수집에 없던 장비는 서버 화면에 **새 장비**로 표시됩니다.

거래처에서 보고 고칠 수 있는 정보만 읽고, 장비 설정은 바꾸지 않습니다.
다만 거래처 망을 스캔하는 일이므로 **거래처 동의를 받고** 설치하세요.

## 준비물

- **공유기:** OpenWrt 기반이고 CPU가 arm64, armv7, x86_64 중 하나인 장비.
  추천은 **GL.iNet GL-MT3000 (Beryl AX)**입니다. OpenWrt 기본 탑재, arm64, WAN·LAN 포트가 있고 USB-C 전원이라 작습니다.
  같은 회사의 GL-MT6000 등도 됩니다.
  ipTIME이나 통신사 공유기는 프로그램을 넣을 수 없어 쓸 수 없습니다.
- **사무실 서버:** 인터넷에서 HTTPS로 접속되는 리눅스 서버 한 대. 지금 쓰는 ID 서버에 함께 올려도 됩니다.

## 처음 한 번만: 서명 키 만들기

업데이트 파일이 우리 것인지 공유기가 확인할 때 쓰는 키입니다.

```sh
sudo apt-get install signify-openbsd
signify-openbsd -G -n -p release.pub -s release.sec -c "OAMap collector"
```

1. `release.pub` 내용으로 이 폴더의 `release.pub`를 바꾸고 커밋합니다.
2. `release.sec` 내용 전체를 GitHub 저장소 → Settings → Secrets → Actions에 `OAMAP_COLLECTOR_SIGN_KEY`로 넣습니다.
3. `release.sec` 파일은 안전한 곳에 따로 보관하고, **절대 커밋하지 않습니다.**

## 업데이트 배포 (지금 앱 업데이트와 같은 흐름)

1. `Cargo.toml`의 `version`을 올리고(예: `0.1.0` → `0.1.1`) 기본 브랜치에 push합니다.
2. GitHub Actions `OAMap collector`가 테스트하고, 3종(arm64, armv7, x86_64) 실행 파일을 빌드해 서명한 뒤
   `collector-v0.1.1` Release로 올립니다.
3. 현장 공유기들은 매일 새벽 3~5시 사이(공유기마다 시각이 다름)와 재부팅 3분 뒤에 Release를 확인합니다.
   서명이 맞고 자체 점검을 통과할 때만 설치합니다. 업데이트 스크립트도 같은 방식으로 스스로 업데이트됩니다.
4. 서명이 틀리면 설치하지 않습니다. 이전 버전은 `/usr/bin/oamap-collector.prev`에 남아 있어,
   공유기에서 `oamap-collector-update rollback`으로 되돌릴 수 있습니다.

## 사무실 서버 띄우기

```sh
cd server
OAMAP_VIEW_PASSWORD='보기용 비밀번호' python3 receiver.py --port 8470 \
    --data ./data --collectors ./collectors.txt --cert fullchain.pem --key privkey.pem
```

- 파이썬 표준 라이브러리만 씁니다.
- 이미 nginx나 Caddy가 있으면 `--cert/--key` 없이 띄우고 그 뒤에 두어도 됩니다.
- 브라우저로 `https://서버/`에 접속하면 비밀번호를 묻습니다(사용자 이름은 아무거나). 거래처 목록, 마지막 수신 시각, 장비 수가 나오고,
  3시간 넘게 연락이 없으면 **연락 없음**으로 표시됩니다. 거래처를 누르면 장비 표가 나옵니다.
- `collectors.txt`의 각 줄이 공유기 한 대이고, 공유기마다 토큰이 다릅니다.
  줄을 지우면 그 공유기에서 오는 수신이 즉시 막힙니다.

## 공유기 한 대 세팅 (사무실에서)

1. 이 폴더에 `provision.env`를 만듭니다(커밋되지 않음).
   ```
   OAMAP_UPLOAD_URL=https://서버주소:8470/upload
   ```
2. 새 공유기의 WAN 포트를 사무실 인터넷에, 노트북을 공유기 LAN 포트(또는 와이파이)에 연결합니다.
   GL.iNet은 처음 `http://192.168.8.1`에서 관리자 비밀번호를 정하면 그 비밀번호로 SSH(root)가 됩니다.
3. 실행합니다.
   ```sh
   ./provision.sh 192.168.8.1 "한빛상사"
   ```
   비밀번호를 한 번 묻고 다음을 모두 처리합니다.
   - 설정 파일과 서명 공개키를 넣습니다.
   - 최신 수집기를 내려받아 서명을 확인합니다.
   - 매시간 수집, 매일 업데이트, 부팅 시 실행을 등록합니다.
   - 공유기 이름을 `oamap-<ID>`로 바꿉니다.
4. 화면에 나온 라벨(거래처 이름, ID)을 공유기에 붙입니다.
5. `collectors.txt`에 새로 추가된 줄을 서버의 `collectors.txt`에 붙여 넣습니다.

**거래처에서 할 일:** 공유기 WAN 포트에 거래처 랜선을 꽂고 전원을 켜면 끝입니다.
3분쯤 뒤 첫 수집이 서버에 올라옵니다.

거래처 망이 여러 대역이면(예: 층별 `192.168.10.0/24`) 공유기의 `/etc/oamap-collector/collector.conf`에서
`EXTRA_SUBNETS=192.168.10.0/24`를 채웁니다. 한 대역은 최대 /22(1022대)까지만 스캔하며, 더 넓은 망은 공유기 주소 주변 /22만 봅니다.

## 파일

| 파일 | 위치 | 하는 일 |
|---|---|---|
| `src/` | 공유기 `/usr/bin/oamap-collector` | 수집기 본체 (Rust, 외부 크레이트 없음, 약 400KB) |
| `router/oamap-collector-update` | 공유기 `/usr/bin/oamap-collector-update` | 자동 업데이트 |
| `provision.sh` | 사무실 노트북 | 공유기 세팅 |
| `server/receiver.py` | 사무실 서버 | 수신과 화면 |
| `.github/workflows/oamap-collector.yml` | GitHub | 테스트, 빌드, 서명, Release |

공유기에서 직접 확인하는 명령:
- `oamap-collector self-test`: 설정과 네트워크 확인
- `oamap-collector scan`: 지금 스캔해서 화면에 출력
- `logread -e oamap`: 업데이트 기록
