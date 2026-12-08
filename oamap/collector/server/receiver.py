#!/usr/bin/env python3
"""OAMap collector receiver: takes the scans the routers upload, shows them.

    OAMAP_VIEW_PASSWORD=... python3 receiver.py --port 8470 --data ./data \
        --collectors ./collectors.txt [--cert fullchain.pem --key privkey.pem]

POST /upload    from collectors; Authorization: Bearer <token of that collector>
GET  /          client list            (basic auth, any user, OAMAP_VIEW_PASSWORD)
GET  /c/<id>    devices of one client  (same)
GET  /c/<id>.json  last scan as JSON   (same)

collectors.txt lines come from provision.sh: "<id>\t<token>\t<client>\t<date>".
Python standard library only.
"""
import argparse
import base64
import hmac
import html
import json
import os
import re
import ssl
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

MAX_BODY = 8 * 1024 * 1024
KEEP_HISTORY = 200
ID_RE = re.compile(r"^[A-Za-z0-9-]{1,64}$")
KIND_KO = {
    "pc-windows": "윈도우 PC",
    "printer": "프린터",
    "camera": "카메라/NVR",
    "file-share": "파일공유/NAS",
    "network": "네트워크 장비",
    "linux": "리눅스/기타 서버",
    "unknown": "미확인",
}


def load_collectors(path):
    out = {}
    with open(path, encoding="utf-8") as f:
        for line in f:
            parts = line.rstrip("\n").split("\t")
            if len(parts) >= 3 and ID_RE.match(parts[0]):
                out[parts[0]] = {"token": parts[1], "client": parts[2]}
    return out


def device_key(d):
    return d.get("mac") if d.get("mac") and not d.get("mac_random") else d.get("ip")


class Handler(BaseHTTPRequestHandler):
    server_version = "oamap-receiver"

    def log_message(self, fmt, *args):
        print("%s %s" % (self.address_string(), fmt % args), flush=True)

    def send(self, code, body, ctype="text/html; charset=utf-8", extra=None):
        data = body.encode("utf-8") if isinstance(body, str) else body
        self.send_response(code)
        self.send_header("Content-Type", ctype)
        self.send_header("Content-Length", str(len(data)))
        self.send_header("Cache-Control", "no-store")
        for k, v in (extra or {}).items():
            self.send_header(k, v)
        self.end_headers()
        self.wfile.write(data)

    # ---- upload ----
    def do_POST(self):
        if self.path != "/upload":
            return self.send(404, "not found", "text/plain")
        try:
            length = int(self.headers.get("Content-Length", "0"))
        except ValueError:
            return self.send(400, "bad length", "text/plain")
        if length <= 0 or length > MAX_BODY:
            return self.send(413, "too large", "text/plain")
        body = self.rfile.read(length)
        try:
            scan = json.loads(body)
            cid = scan["collector_id"]
        except (ValueError, KeyError, TypeError):
            return self.send(400, "bad json", "text/plain")
        known = load_collectors(self.server.collectors).get(cid) if isinstance(cid, str) else None
        auth = self.headers.get("Authorization", "")
        token = auth[7:] if auth.startswith("Bearer ") else ""
        if not known or not hmac.compare_digest(token.encode(), known["token"].encode()):
            return self.send(403, "forbidden", "text/plain")
        d = os.path.join(self.server.data, cid)
        os.makedirs(d, exist_ok=True)
        prev_path = os.path.join(d, "latest.json")
        prev = None
        if os.path.exists(prev_path):
            with open(prev_path, encoding="utf-8") as f:
                prev = json.load(f)
        seen = set(device_key(x) for x in (prev or {}).get("devices", []))
        for dev in scan.get("devices", []):
            dev["new"] = prev is not None and device_key(dev) not in seen
        scan["received"] = int(time.time())
        text = json.dumps(scan, ensure_ascii=False)
        with open(os.path.join(d, time.strftime("%Y%m%d-%H%M%S") + ".json"), "w", encoding="utf-8") as f:
            f.write(text)
        tmp = prev_path + ".tmp"
        with open(tmp, "w", encoding="utf-8") as f:
            f.write(text)
        os.replace(tmp, prev_path)
        history = sorted(n for n in os.listdir(d) if n[:1].isdigit())
        for n in history[:-KEEP_HISTORY]:
            os.remove(os.path.join(d, n))
        self.send(200, "ok", "text/plain")

    # ---- viewing ----
    def authorized(self):
        auth = self.headers.get("Authorization", "")
        if auth.startswith("Basic "):
            try:
                _, _, pw = base64.b64decode(auth[6:]).decode("utf-8").partition(":")
            except ValueError:
                return False
            return hmac.compare_digest(pw.encode(), self.server.view_password.encode())
        return False

    def do_GET(self):
        if not self.authorized():
            return self.send(401, "login required", "text/plain",
                             {"WWW-Authenticate": 'Basic realm="OAMap collectors"'})
        if self.path == "/":
            return self.send(200, self.index())
        m = re.match(r"^/c/([A-Za-z0-9-]{1,64})(\.json)?$", self.path)
        if not m:
            return self.send(404, "not found", "text/plain")
        p = os.path.join(self.server.data, m.group(1), "latest.json")
        if not os.path.exists(p):
            return self.send(404, "no scan yet", "text/plain")
        with open(p, encoding="utf-8") as f:
            scan = json.load(f)
        if m.group(2):
            return self.send(200, json.dumps(scan, ensure_ascii=False), "application/json; charset=utf-8")
        return self.send(200, self.client_page(scan))

    def page(self, title, body):
        return ("<!doctype html><meta charset=utf-8><meta name=viewport content='width=device-width,initial-scale=1'>"
                "<title>%s</title><style>body{font-family:system-ui,sans-serif;margin:1rem;color:#222}"
                "table{border-collapse:collapse;width:100%%;font-size:14px}td,th{border-bottom:1px solid #ddd;"
                "padding:6px;text-align:left;vertical-align:top}th{background:#f4f4f4}.new{color:#b00;font-weight:600}"
                ".old{color:#b00}small{color:#666}</style><h1>%s</h1>%s") % (html.escape(title), html.escape(title), body)

    def index(self):
        rows = []
        now = time.time()
        for cid, c in sorted(load_collectors(self.server.collectors).items(), key=lambda kv: kv[1]["client"]):
            p = os.path.join(self.server.data, cid, "latest.json")
            if os.path.exists(p):
                with open(p, encoding="utf-8") as f:
                    s = json.load(f)
                age = now - s.get("received", 0)
                last = time.strftime("%Y-%m-%d %H:%M", time.localtime(s.get("received", 0)))
                state = "<span class=old>연락 없음</span>" if age > 3 * 3600 else "정상"
                n = len(s.get("devices", []))
                new = sum(1 for d in s.get("devices", []) if d.get("new"))
                ver = s.get("version", "")
            else:
                last, state, n, new, ver = "-", "아직 수신 없음", 0, 0, ""
            rows.append("<tr><td><a href='/c/%s'>%s</a></td><td>%s</td><td>%s</td><td>%d%s</td><td>%s</td><td><small>%s</small></td></tr>" % (
                html.escape(cid), html.escape(c["client"]), state, last, n,
                " <span class=new>(+%d 새 장비)</span>" % new if new else "", html.escape(ver), html.escape(cid)))
        return self.page("OAMap 수집기", "<table><tr><th>거래처</th><th>상태</th><th>마지막 수신</th><th>장비 수</th><th>버전</th><th>ID</th></tr>%s</table>" % "".join(rows))

    def client_page(self, s):
        def cell(*vals):
            return "<br>".join(html.escape(str(v)) for v in vals if v)
        rows = []
        for d in s.get("devices", []):
            name = d.get("netbios_name") or d.get("dns_name") or d.get("snmp_name") or ""
            rows.append("<tr><td>%s%s</td><td>%s</td><td>%s</td><td>%s</td><td>%s</td><td>%s</td></tr>" % (
                html.escape(d.get("ip", "")), " <span class=new>새 장비</span>" if d.get("new") else "",
                cell(d.get("mac"), "(임의 MAC)" if d.get("mac_random") else ""),
                html.escape(KIND_KO.get(d.get("kind"), d.get("kind", ""))) + (" · RustDesk" if d.get("rustdesk") else ""),
                cell(name, d.get("workgroup")),
                cell(d.get("snmp_descr"), d.get("http_title"), d.get("http_server")),
                html.escape(", ".join(str(p) for p in d.get("open_ports", [])))))
        lan = s.get("lan", {})
        head = "<p>%s · 수신 %s · 망 %s · 수집기 %s</p><p><a href='/'>← 목록</a></p>" % (
            html.escape(s.get("collector_id", "")),
            time.strftime("%Y-%m-%d %H:%M", time.localtime(s.get("received", 0))),
            html.escape(", ".join(lan.get("subnets", []))), html.escape(s.get("version", "")))
        return self.page(s.get("client_name", ""), head + "<table><tr><th>IP</th><th>MAC</th><th>종류</th><th>이름</th><th>정보</th><th>열린 포트</th></tr>%s</table>" % "".join(rows))


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--host", default="0.0.0.0")
    ap.add_argument("--port", type=int, default=8470)
    ap.add_argument("--data", default="data")
    ap.add_argument("--collectors", default="collectors.txt")
    ap.add_argument("--cert")
    ap.add_argument("--key")
    a = ap.parse_args()
    pw = os.environ.get("OAMAP_VIEW_PASSWORD", "")
    if len(pw) < 8:
        raise SystemExit("set OAMAP_VIEW_PASSWORD (8+ characters)")
    load_collectors(a.collectors)
    srv = ThreadingHTTPServer((a.host, a.port), Handler)
    srv.data, srv.collectors, srv.view_password = a.data, a.collectors, pw
    if a.cert:
        ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        ctx.load_cert_chain(a.cert, a.key)
        srv.socket = ctx.wrap_socket(srv.socket, server_side=True)
    print("listening on %s:%d" % (a.host, a.port), flush=True)
    srv.serve_forever()


if __name__ == "__main__":
    main()
