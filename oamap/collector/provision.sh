#!/usr/bin/env bash
# OAMap collector: set up one router in the office before it ships.
#
#   ./provision.sh <router-ip> "<client name>"
#   e.g. ./provision.sh 192.168.8.1 "한빛상사"
#
# Needs: the router's WAN plugged into the office network (internet), this PC on
# its LAN port, root SSH on the router, and in provision.env (not committed):
#   OAMAP_UPLOAD_URL=https://<our server>/upload
# One ssh session does everything (one password prompt). The new collector's
# ID and token are appended to collectors.txt next to this script: copy that line
# to the receiver's collectors.txt on the server.
set -euo pipefail

HERE="$(cd "$(dirname "$0")" && pwd)"
ROUTER="${1:?usage: provision.sh <router-ip> <client name>}"
CLIENT="${2:?usage: provision.sh <router-ip> <client name>}"
[ -f "$HERE/provision.env" ] && . "$HERE/provision.env"
UPLOAD_URL="${OAMAP_UPLOAD_URL:?set OAMAP_UPLOAD_URL in provision.env}"

case "$UPLOAD_URL" in https://*) ;; *) echo "OAMAP_UPLOAD_URL must be https://" >&2; exit 1 ;; esac
case "$CLIENT" in *[\"\'\\$\`]*) echo "client name may not contain quotes, \\, \$ or \`" >&2; exit 1 ;; esac
if ! grep -q '^untrusted comment:' "$HERE/release.pub" 2>/dev/null || grep -q REPLACE "$HERE/release.pub"; then
	echo "release.pub is not set up yet - see README.md (signing key)" >&2
	exit 1
fi

ID="c-$(date +%y%m%d)-$(od -An -N3 -tx1 /dev/urandom | tr -d ' \n')"
TOKEN="$(od -An -N24 -tx1 /dev/urandom | tr -d ' \n')"
SCAN_MIN=$((RANDOM % 60))
UPD_MIN=$((RANDOM % 60))
UPD_HOUR=$((3 + RANDOM % 3))

remote_script() {
	cat <<EOF
set -e
mkdir -p /etc/oamap-collector
chmod 700 /etc/oamap-collector
umask 077
cat > /etc/oamap-collector/collector.conf <<'CONF_END'
COLLECTOR_ID=$ID
CLIENT_NAME="$CLIENT"
UPLOAD_URL=$UPLOAD_URL
UPLOAD_TOKEN=$TOKEN
SNMP_COMMUNITY=public
# Other subnets of the client to scan too, e.g. EXTRA_SUBNETS=192.168.10.0/24
EXTRA_SUBNETS=
CONF_END
umask 022
cat > /etc/oamap-collector/release.pub <<'KEY_END'
$(cat "$HERE/release.pub")
KEY_END
cat > /usr/bin/oamap-collector-update <<'UPD_END'
$(cat "$HERE/router/oamap-collector-update")
UPD_END
chmod 755 /usr/bin/oamap-collector-update
rm -f /etc/oamap-collector/release
command -v curl >/dev/null && [ -s /etc/ssl/certs/ca-certificates.crt ] || { opkg update && opkg install curl ca-bundle; }
command -v usign >/dev/null || { echo "usign missing on this router"; exit 1; }
uci set system.@system[0].hostname='oamap-$ID'
uci commit system
touch /etc/crontabs/root
sed -i '/oamap-collector/d' /etc/crontabs/root
echo '$SCAN_MIN * * * * /usr/bin/oamap-collector run >/dev/null 2>&1' >> /etc/crontabs/root
echo '$UPD_MIN $UPD_HOUR * * * /usr/bin/oamap-collector-update >/dev/null 2>&1' >> /etc/crontabs/root
sed -i '/oamap-collector/d' /etc/rc.local
sed -i 's#^exit 0#(sleep 180; /usr/bin/oamap-collector-update; /usr/bin/oamap-collector run) >/dev/null 2>\&1 \&\nexit 0#' /etc/rc.local
grep -q oamap-collector /etc/rc.local || echo '(sleep 180; /usr/bin/oamap-collector-update; /usr/bin/oamap-collector run) >/dev/null 2>&1 &' >> /etc/rc.local
/etc/init.d/cron enable
/etc/init.d/cron restart
/usr/bin/oamap-collector-update
/usr/bin/oamap-collector self-test
EOF
}

echo "== $CLIENT -> $ID (router $ROUTER)"
# A fresh router at the same address every time: do not pin its host key.
remote_script | ssh -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null "root@$ROUTER" sh -s

printf '%s\t%s\t%s\t%s\n' "$ID" "$TOKEN" "$CLIENT" "$(date +%F)" >> "$HERE/collectors.txt"
chmod 600 "$HERE/collectors.txt"
cat <<EOF

== done. Label for the box:
   OAMap 수집기   $CLIENT
   ID: $ID
== Line added to collectors.txt (copy it to the server's collectors.txt):
   $ID  <token>  $CLIENT
At the client: plug the router's WAN port into their network and power it on.
EOF
