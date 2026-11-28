"""Exercise a disposable production-mode account through a loopback TLS proxy."""
import concurrent.futures
import contextlib
import statistics
import uuid
import http.client
import http.server
import json
import os
from pathlib import Path
import socket
import sqlite3
import ssl
import subprocess
import sys
import tempfile
import threading
import time

BINARY = Path(sys.argv[1]).resolve()


class Proxy(http.server.BaseHTTPRequestHandler):
    def forward(self):
        conn = http.client.HTTPConnection("127.0.0.1", self.server.upstream, timeout=10)
        headers = dict(self.headers)
        headers.update({"X-Forwarded-Host": self.headers["Host"], "X-Forwarded-Proto": "https",
                        "X-Forwarded-For": self.client_address[0]})
        conn.request(self.command, self.path, self.rfile.read(int(headers.get("Content-Length", 0))), headers)
        reply = conn.getresponse()
        self.send_response(reply.status)
        for name, value in reply.getheaders():
            if name.lower() not in {"connection", "transfer-encoding"}:
                self.send_header(name, value)
        self.end_headers()
        self.wfile.write(reply.read())
        conn.close()

    do_GET = do_POST = do_PATCH = do_DELETE = forward

    def log_message(self, *args):
        pass


def run(root):
    cert, key = root / "public.pem", root / "private.pem"
    subprocess.run(["openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "1",
                    "-subj", "/CN=localhost", "-addext", "subjectAltName=DNS:localhost",
                    "-keyout", key, "-out", cert], check=True, stderr=subprocess.DEVNULL)
    proxy = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Proxy)
    tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    tls.load_cert_chain(cert, key)
    proxy.socket = tls.wrap_socket(proxy.socket, server_side=True)
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        proxy.upstream = sock.getsockname()[1]
    threading.Thread(target=proxy.serve_forever, daemon=True).start()
    origin = "https://localhost:" + str(proxy.server_port)
    context = ssl.create_default_context(cafile=cert)
    data = root / "library"
    assets = root / "assets"
    assets.mkdir()
    (assets / "index.html").write_text("fixture")
    env = {**os.environ, "APP_DEPOT_BIND": f"127.0.0.1:{proxy.upstream}", "APP_DEPOT_DATA_ROOT": str(data),
           "APP_DEPOT_TRUSTED_PROXY_PEERS": "127.0.0.1", "APP_DEPOT_ASSETS": str(assets)}

    @contextlib.contextmanager
    def server():
        proc = subprocess.Popen([BINARY, "serve", "--mode", "production"], env=env,
                                stdout=subprocess.PIPE, text=True)
        try:
            for _ in range(200):
                if proc.poll() is not None:
                    raise RuntimeError("isolated server exited")
                try:
                    with socket.create_connection(("127.0.0.1", proxy.upstream), timeout=.1):
                        break
                except OSError:
                    time.sleep(.05)
            yield proc
        finally:
            proc.terminate()
            proc.wait(timeout=10)
            proc.stdout.close()

    def request(method, path, payload=None, headers=None, expected=200):
        conn = http.client.HTTPSConnection("localhost", proxy.server_port, context=context, timeout=15)
        conn.request(method, "/api/v1" + path, json.dumps(payload) if payload is not None else None,
                     {"Origin": origin, "Content-Type": "application/json", **(headers or {})})
        reply = conn.getresponse()
        body = reply.read()
        result_headers = dict((k.lower(), v) for k, v in reply.getheaders())
        conn.close()
        assert reply.status in (expected if isinstance(expected, tuple) else (expected,)), (method, path, reply.status, expected)
        result_headers["status"]=reply.status
        return (json.loads(body) if body else {}), result_headers

    password = "🔑" * 8
    short = password[:-1]
    def login(name, secret):
        info, headers = request("POST", "/auth/sessions", {"username": name, "password": secret})
        assert all(flag in headers["set-cookie"] for flag in ["Secure", "HttpOnly", "SameSite=Lax"])
        return {"Cookie": headers["set-cookie"].split(";")[0], "X-CSRF-Token": info["csrfToken"]}

    try:
        with server() as proc:
            for line in proc.stdout:
                event = json.loads(line)
                if event.get("event") == "initial_setup":
                    break
            request("POST", "/setup", {"username":"admin","password":short,"token":event["token"]},expected=403)
            request("POST", "/setup", {"username": "admin", "password": password, "token": event["token"]}, expected=201)
            admin = login("ADMIN", password)
            me, _ = request("GET", "/me", headers=admin)
            server_id = me["serverId"]
            account_id = me["userId"]
            capabilities,_=request("GET","/capabilities")
            assert capabilities["serverId"]==server_id
            assert capabilities["anonymousReadEnabled"] is False
            request("POST","/users",{"username":"alice","password":short},{**admin,"Idempotency-Key":"short"},400)
            for name in ["publisher", "alice", "bob"]:
                request("POST", "/users", {"username": name, "password": password, "publishPermission": name=="publisher"},
                        {**admin, "Idempotency-Key": name}, 201)
            alice = login("Alice", password)
            bob = login("bob", password)
            a, _ = request("GET", "/me", headers=alice)
            request("GET", "/users", headers=bob, expected=403)
            request("PATCH", "/me/profile", {"displayName": "Алиса"}, {"Cookie": alice["Cookie"]}, 403)
            request("PATCH", "/me/profile", {"displayName": "Алиса"}, alice, 204)
            target = "/users/" + a["userId"]
            _, headers = request("GET", target, headers=admin)
            request("PATCH",target,{"username":"BOB"},{**admin,"If-Match":headers["etag"]},409)
            request("PATCH",target,{"username":"Alice-New"},{**admin,"If-Match":headers["etag"]})
            renamed, _ = request("GET", "/me", headers=alice)
            assert renamed["userId"] == a["userId"] and renamed["displayName"] == "Алиса"
            request("POST","/me/password",{"currentPassword":password,"newPassword":short},alice,400)
            request("POST", "/me/password", {"currentPassword":password,"newPassword":"a" * 8},alice,204)
            request("GET","/me",headers=alice,expected=401)
            request("POST",target+"/password",{"newPassword":short},admin,400)
            request("POST",target+"/password",{"newPassword":password},admin,204)
            another = login("ALICE-NEW", password)
            request("DELETE","/me/sessions",headers=another,expected=204)
            request("GET","/me",headers=another,expected=401)
            # Exercise both interactive devices and the legacy automation token.
            new_device = {"username":"Alice-New","password":password,"device":{
                "deviceId":str(uuid.uuid4()),"name":"Synthetic Desktop","platform":"Linux","clientType":"desktop"}}
            expired,_=request("POST","/auth/device-sessions",new_device)
            with sqlite3.connect(data/"db/catalog.sqlite") as db:
                db.execute("update device_sessions set last_seen=unixepoch()-15552001 where id=?",(expired["sessionId"],))
            request("GET","/me",headers={"Authorization":"Bearer "+expired["token"]},expected=401)
            old_browser=login("publisher",password)
            old_identity,_=request("GET","/me",headers=old_browser)
            with sqlite3.connect(data/"db/catalog.sqlite") as db:
                db.execute("update browser_sessions set expires_at=unixepoch()-1 where session_id=?",(old_identity["session"]["id"],))
            request("GET","/me",headers=old_browser,expected=401)
            first,_=request("POST","/auth/device-sessions",new_device)
            new_device["device"]["deviceId"]=str(uuid.uuid4())
            second,_=request("POST","/auth/device-sessions",new_device)
            first_auth={"Authorization":"Bearer "+first["token"]}
            second_auth={"Authorization":"Bearer "+second["token"]}
            info,_=request("GET","/me",headers=first_auth)
            assert info["session"]["kind"]=="device" and info["session"]["id"]==first["sessionId"]
            request("DELETE","/me/sessions/"+first["sessionId"],headers=first_auth,expected=204)
            request("GET","/me",headers=first_auth,expected=401)
            request("GET","/me",headers=second_auth)
            _,headers=request("GET",target,headers=admin)
            request("PATCH",target,{"enabled":False},{**admin,"If-Match":headers["etag"]})
            request("GET","/me",headers=second_auth,expected=401)
            _,headers=request("GET",target,headers=admin)
            request("PATCH",target,{"enabled":True},{**admin,"If-Match":headers["etag"]})
            request("GET","/me",headers=second_auth,expected=401)
            _,headers=request("GET",target,headers=admin)
            request("DELETE",target,{"confirmUsername":"wrong"},{**admin,"If-Match":headers["etag"]},400)
            request("DELETE",target,{"confirmUsername":"Alice-New"},{**admin,"If-Match":headers["etag"]},204)
            request("GET",target,headers=admin,expected=404)
            for attempt in range(9):
                request("POST","/auth/sessions",{"username":"unknown","password":password},
                        expected=401 if attempt<8 else 429)
            _, headers=request("GET","/users/"+account_id,headers=admin)
            def demote(_):
                request("PATCH","/users/"+account_id,{"serverAdmin":False},{**admin,"If-Match":headers["etag"]},409)
            with concurrent.futures.ThreadPoolExecutor(2) as pool:
                list(pool.map(demote, range(2)))
            helper,_=request("POST","/users",{"username":"helper","password":password},{**admin,"Idempotency-Key":"helper"},201)
            helper_path="/users/"+helper["id"]
            _,h=request("GET",helper_path,headers=admin)
            request("PATCH",helper_path,{"serverAdmin":True},{**admin,"If-Match":h["etag"]})
            helper_session=login("helper",password)
            targets=[("/users/"+account_id,admin),(helper_path,helper_session)]
            candidates=[]
            for path,session in targets:
                _,h=request("GET",path,headers=session)
                candidates.append((path,{**session,"If-Match":h["etag"]}))
            def remove_role(candidate):
                path,headers=candidate
                return request("PATCH",path,{"serverAdmin":False},headers,(200,409))[1]["status"]
            with concurrent.futures.ThreadPoolExecutor(2) as pool:
                statuses=list(pool.map(remove_role,candidates))
            assert sorted(statuses)==[200,409]
            if statuses[0]==200:
                path="/users/"+account_id
                _,h=request("GET",path,headers=helper_session)
                request("PATCH",path,{"serverAdmin":True},{**helper_session,"If-Match":h["etag"]})
        secret_file=root/"reset"
        secret_file.touch(mode=0o600)
        secret_file.write_text(short + "\n")
        recovery = [BINARY,"recover-admin","--data-root",data,"--username","admin","--password-file",secret_file]
        assert subprocess.run(recovery).returncode != 0
        secret_file.write_text(password + "\n")
        subprocess.run(recovery,check=True)
        secret_file.unlink()
        with server():
            request("GET","/me",headers=admin,expected=401)
            recovered=login("admin",password)
            identity,_=request("GET","/me",headers=recovered)
            assert (identity["userId"],identity["serverId"])==(account_id,server_id)
            request("GET","/me",headers=bob)
            durations=[]
            for _ in range(5):
                start=time.perf_counter()
                login("publisher",password)
                durations.append((time.perf_counter()-start)*1000)
            print(f"Five real TLS password logins: median {statistics.median(durations):.1f} ms")

        with sqlite3.connect(data/"db/catalog.sqlite") as db:
            assert db.execute("pragma integrity_check").fetchone()==("ok",)
            assert db.execute("select count(*) from security_events where event='administrator_recovery'").fetchone()==(1,)
    finally:
        proxy.shutdown()
        proxy.server_close()


with tempfile.TemporaryDirectory() as temp:
    run(Path(temp))
print("HTTPS proxy, account lifecycle, concurrent last-admin protection, recovery and restart passed")

# Exercise the released schema and pre-existing CreateUser records before migration.
migrations = Path(__file__).resolve().parents[3] / "infrastructure/migrations"
with sqlite3.connect(":memory:") as db:
    for migration in sorted(migrations.glob("*.sql")):
        if migration.name.startswith("0016"):
            break
        db.executescript(migration.read_text())
    for name in ["Legacy","legacy"]:
        db.execute("insert into users(id,username,password_hash,server_admin,publish_permission) values(?,?,?,1,1)",
                   (name,name,"synthetic-verifier"))
    db.execute("insert into idempotency_bindings(principal_id,action,key,input_hash,result_id,result_json,created_at) values('Legacy','CreateUser','retry','old-weak-fingerprint','legacy','{}',1)")
    db.executescript(migration.read_text())
    assert db.execute("select count(*) from users where username_key is null").fetchone()==(2,)
    assert db.execute("select input_hash from idempotency_bindings").fetchone()==("retired-before-m16",)
    assert db.execute("select count(*) from users").fetchone()==(2,)
print("Legacy account identities preserved and historical CreateUser fingerprints retired")
