"""Loopback device protocol acceptance. Only synthetic library and account data."""
import concurrent.futures
import contextlib
import hashlib
import http.client
import json
import os
from pathlib import Path
import shutil
import socket
import sqlite3
import subprocess
import sys
import tempfile
import threading
import time
import uuid

import ini_properties as ini_adapter

BINARY = Path(sys.argv[1]).resolve()
def consume(stream):
    for _ in stream:
        pass

def unique():
    return str(uuid.uuid4())

def run(root):
    data = root / "library"
    assets = root / "assets"
    assets.mkdir()
    (assets / "index.html").write_text("fixture")
    if os.environ.get("CLOUD_BROWSER"):
        assets=Path(__file__).resolve().parents[4]/"web/dist"
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        port = sock.getsockname()[1]
    origin = f"http://127.0.0.1:{port}"
    def req(method, path, auth=None, body=None, status=200, extra=None, raw=False):
        conn = http.client.HTTPConnection("127.0.0.1",port,timeout=20)
        binary = isinstance(body,bytes)
        payload = body if binary or body is None else json.dumps(body).encode()
        conn.request(method,"/api/v1"+path,payload,{"Origin":origin,"Content-Type":"application/octet-stream" if binary else "application/json",**(auth or {}),**(extra or {})})
        reply = conn.getresponse()
        result = reply.read()
        h = {k.lower():v for k,v in reply.getheaders()}
        conn.close()
        assert reply.status == status,(method,path,reply.status,status,result[:160])
        return (result if raw else json.loads(result) if result else None),h
    @contextlib.contextmanager
    def server(directory):
        p=subprocess.Popen([BINARY,"serve","--mode","production"],env={**os.environ,"APP_DEPOT_BIND":f"127.0.0.1:{port}","APP_DEPOT_DATA_ROOT":str(directory),"APP_DEPOT_ASSETS":str(assets)},stdout=subprocess.PIPE,text=True)
        try:
            for _ in range(200):
                try:req("GET","/health/ready");break
                except (OSError,AssertionError):time.sleep(.05)
            else:raise RuntimeError("server not ready")
            if directory!=data:
                threading.Thread(target=lambda: consume(p.stdout),daemon=True).start()
            yield p
        finally:p.terminate();p.wait(timeout=10);p.stdout.close()
    password="synthetic private data test"
    def device(name):
        result,_=req("POST","/auth/device-sessions",body={"username":name,"password":password,"device":{"deviceId":unique(),"name":"Test handheld","clientType":"test","platform":"Linux"}})
        return {"Authorization":"Bearer "+result["token"]}
    with server(data) as p:
        for line in p.stdout:
            event=json.loads(line)
            if event.get("event")=="initial_setup":break
        threading.Thread(target=lambda: consume(p.stdout),daemon=True).start()
        req("POST","/setup",body={"username":"root","password":password,"token":event["token"]},status=201)
        admin=device("root")
        server_id=req("GET","/me",admin)[0]["serverId"]
        accounts={}
        for name in ["alice","bob"]:
            accounts[name]=req("POST","/users",admin,{"username":name,"password":password},201,{"Idempotency-Key":unique()})[0]["id"]
        a=device("alice");a2=device("alice");bob=device("bob")
        group={"id":"progress","title":"Campaign","category":"progress","sources":[{"id":"slots","type":"directory","locations":{"linux":{"root":"install","path":"Save"}},"depth":0,"include":["Save{digits}.usa"],"exclude":[]}]}
        manifest={"version":2,"groups":[group,{"id":"controls","title":"Controls","category":"controls","sources":[{"id":"input","type":"iniProperties/1","locations":{"linux":{"root":"install","path":"Config/User.ini"}},"encoding":"utf8-bom-optional","case":"ascii-insensitive","properties":[{"section":"Input","key":"Space","allowedValues":["Jump","Use"]}]}]}]}
        for title in ["Secondary","Synthetic"]:
            app=req("POST","/apps",admin,{"name":title},201,{"Idempotency-Key":unique()})[0]["id"]
            rel=req("POST",f"/apps/{app}/releases",admin,{"buildPlatform":"linux/x86_64","version":"1"},201,{"Idempotency-Key":unique()})[0]["id"]
        # Fixture publication only. All save operations below use the normal HTTP API.
        db=sqlite3.connect(data/"db/catalog.sqlite")
        db.execute("update releases set state='Published' where id=?",(rel,))
        db.execute("update apps set state='Published',visibility='Public' where id=?",(app,))
        db.commit()
        decl=f"/apps/{app}/declarations"
        def write_manifest(m,status=200):
            req("PUT",decl,admin,{"data":{"appDepot":{"userData":m}}},status,{"If-Match":req("GET",decl,admin)[1]["etag"]})
        windows={**group,"sources":[{"id":"saves","locations":{"windows":{"root":"winDocuments","path":"Fixture/Saves"}},"type":"directory","depth":0,"include":["slot{digits}.osg"],"exclude":[]}]}
        write_manifest({"version":2,"groups":[windows]})
        for metadata, platforms, expected in [
            ("windows/x86_64",None,True),("linux/x86_64",None,False),
            (None,["windows/x86_64"],True),(None,None,True),
            (None,["windows/x86_64","linux/x86_64"],True),
            ("windows/x86_64",["linux/x86_64"],False),
        ]:
            payload={"version":"v1.0 GOG"}
            if metadata: payload["buildPlatform"]=metadata
            testrel=req("POST",f"/apps/{app}/releases",admin,payload,201,{"Idempotency-Key":unique()})[0]["id"]
            doc=f"/releases/{testrel}/declarations"
            if platforms is not None:
                req("PUT",doc,admin,{"data":{"appDepot":{"platforms":platforms}}},200,{"If-Match":req("GET",doc,admin)[1]["etag"]})
            db.execute("update releases set state='Published' where id=?",(testrel,))
            db.commit()
            route=f"/me/user-data/apps/{app}/declaration?releaseId={testrel}"
            def discover(host,runtime):
                return req("GET",route+f"&targetPlatform=windows/x86_64&hostPlatform={host}&runtime={runtime}",a)[0]["groups"]
            result=discover("linux%2Fx86_64","proton")
            assert bool(result)==expected
            if expected:
                assert result[0]["groupId"]=="progress" and result[0]["binding"]["id"]=="windows"
                assert discover("windows%2Fx86_64","native")[0]["scopeDigest"] == result[0]["scopeDigest"]
        invalid={**windows,"sources":[{**windows["sources"][0],"locations":{"linux":{"root":"winDocuments","path":"Fixture/Saves"}}}]}
        write_manifest({"version":2,"groups":[invalid]},422)
        gold=json.loads((Path(__file__).resolve().parents[4]/"store/v5/recipes/org.oldunreal.unreal-gold.json").read_text())["userData"]
        write_manifest(gold)
        assert req("GET",f"/me/user-data/apps/{app}/declaration?releaseId={rel}&targetPlatform=linux/x86_64&hostPlatform=linux%2Fx86_64&runtime=native",a)[0]["groups"]
        supported=req("POST",f"/apps/{app}/releases",admin,{"buildPlatform":"linux/x86_64","version":"v227k_15"},201,{"Idempotency-Key":unique()})[0]["id"]
        matching=req("GET",f"/me/user-data/apps/{app}/declaration?releaseId={supported}&targetPlatform=linux/x86_64&hostPlatform=linux%2Fx86_64&runtime=native",admin)[0]["groups"]
        assert len(matching)==1 and matching[0]["enabled"] and matching[0]["binding"]["status"]=="approved"
        write_manifest(manifest)
        base=f"/me/user-data/apps/{app}"
        env={"targetPlatform":"linux/x86_64","releaseId":rel,"hostPlatform":"linux/x86_64","runtime":"native"}
        discovery=base+f"/declaration?releaseId={rel}&targetPlatform=linux/x86_64&hostPlatform=linux%2Fx86_64&runtime=native"
        plans=req("GET",discovery,a)[0]["groups"]
        assert len(plans)==2 and plans[0]["enabled"]
        rel_doc=f"/releases/{rel}/declarations"
        def refine(overrides,status=200):
            req("PUT",rel_doc,admin,{"data":{"appDepot":{"userDataOverrides":overrides}}},status,{"If-Match":req("GET",rel_doc,admin)[1]["etag"]})
        refine([],422)
        plans=req("GET",discovery,a)[0]["groups"]
        endpoint=base+"/groups/progress/formats/data"
        pref=base+"/groups/progress/preferences/linux"
        approval={"env":env,"scopeDigest":plans[0]["scopeDigest"],"enabled":True}
        session,headers=req("POST","/auth/sessions",body={"username":"alice","password":password})
        browser={"Cookie":headers["set-cookie"].split(";")[0],"X-CSRF-Token":session["csrfToken"]}
        pat={"Authorization":"Bearer "+req("PUT","/me/token",a)[0]["token"]}
        req("GET",discovery,pat,status=403)
        req("PUT",base+"/policy",pat,{"enabled":False},403)
        req("GET",discovery,status=401)
        for policy in ["/admin/user-data/policy",f"/admin/user-data/apps/{app}/policy"]:
            req("PUT",policy,bob,{"enabled":False},403)
            req("PUT",policy,admin,{"enabled":False})
            assert req("GET",discovery,bob)[0]["groups"][0]["policyState"]=="disabledByAdministrator"
            req("PUT",policy,admin,{"enabled":True})
        req("PUT",base+"/policy",bob,{"enabled":False},204)
        assert req("GET",discovery,bob)[0]["groups"][0]["policyState"]=="disabledByUser"
        assert req("GET",discovery,a)[0]["groups"][0]["enabled"]
        req("PUT",base+"/policy",bob,{"enabled":True},204)
        assert plans[1]["policyState"]=="enabledByDefault"
        assert req("GET",discovery,bob)[0]["groups"][0]["policyState"]=="enabledByDefault"
        req("GET",endpoint+"/head",status=401)
        def prepare(actor,content,parent,deleted=None,path=endpoint,index=0,name="Save1.usa",status=200):
            inv=[] if content is None else [{"source":"slots" if index==0 else "input","key":name,"size":len(content),"sha256":hashlib.sha256(content).hexdigest()}]
            body={"env":env,"scopeDigest":plans[index]["scopeDigest"],"baseRevision":parent,"inventory":inv,"deleted":deleted or []}
            h={"Idempotency-Key":unique()}
            result=req("POST",path+"/uploads",actor,body,status,h)[0]
            if status==200:assert result==req("POST",path+"/uploads",actor,body,status,h)[0]
            return result
        def put(actor,id,content,path=endpoint,status=204):
            req("PUT",path+"/uploads/"+id+"/entries/0",actor,content,status)
        def commit(actor,id,status,path=endpoint):
            return req("POST",path+"/uploads/"+id+"/commit",actor,status=status)[0]
        marker=b"synthetic-private-progress-never-export"
        prepare(a,marker,None,name="../secret",status=400)
        up=prepare(a,marker,None)
        assert up["missing"]==[0]
        commit(a,up["uploadId"],409);put(bob,up["uploadId"],marker,status=404)
        put(a,up["uploadId"],b"bad",status=400)
        put(a,up["uploadId"],marker)
        first=commit(a,up["uploadId"],201)["revisionId"]
        assert commit(a,up["uploadId"],201)["revisionId"]==first
        loc=endpoint+"/revisions/"+first+"/entries/0/content"
        assert req("GET",loc,a,raw=True)[0]==marker
        # A live upload cannot outlast an administrative or personal suspension.
        for route in ["/admin/user-data/policy",f"/admin/user-data/apps/{app}/policy",base+"/policy"]:
            personal=route==base+"/policy"
            actor=a if personal else admin
            pending=prepare(a,b"staged",first)["uploadId"]
            put(a,pending,b"staged")
            req("PUT",route,actor,{"enabled":False},204 if personal else 200)
            commit(a,pending,404)
            prepare(a,marker,first,status=409)
            req("GET",loc,a,status=409)
            assert req("GET",loc,browser,raw=True)[0]==marker
            req("PUT",route,actor,{"enabled":True},204 if personal else 200)
            commit(a,pending,404)
            assert req("GET",loc,a,raw=True)[0]==marker
        partial=prepare(a,b"abandoned-body",first)["uploadId"]
        put(a,partial,b"abandoned-body")
        db.execute("update save_uploads set expires=0 where id=?",(partial,))
        db.commit()
        for stranger in [admin,bob]:req("GET",loc,stranger,status=404)
        req("PUT",pref,bob,approval,204)
        assert prepare(bob,marker,None)["missing"]==[0]
        # Simulate other admitted uploads occupying the remaining global reservation.
        # A byte-identical snapshot needs zero new bytes and must still succeed.
        db.execute("update save_uploads set reserved=? where result is null",(4*1024**3-len(marker),))
        db.commit()
        prepare(a,b"new bytes beyond quota",first,status=507)
        unchanged=prepare(a,marker,first)
        assert db.execute("select count(*) from save_blobs where digest=?",(hashlib.sha256(b"abandoned-body").hexdigest(),)).fetchone()==(0,)
        assert unchanged["missing"]==[] and commit(a,unchanged["uploadId"],200)["revisionId"]==first
        db.execute("update save_uploads set reserved=? where result is null",(len(marker),))
        db.commit()
        jobs=[]
        for actor,payload in [(a,b"device A"),(a2,b"device B")]:
            u=prepare(actor,payload,first)["uploadId"];put(actor,u,payload);jobs.append((actor,u))
        prepare(a,b"quota",first,status=507)
        def race(job):
            actor,u=job
            conn=http.client.HTTPConnection("127.0.0.1",port)
            conn.request("POST","/api/v1"+endpoint+"/uploads/"+u+"/commit",headers=actor)
            r=conn.getresponse();out=(r.status,json.loads(r.read()));conn.close();return out
        with concurrent.futures.ThreadPoolExecutor(2) as pool:results=sorted(pool.map(race,jobs),key=lambda r:r[0])
        assert [v[0] for v in results]==[201,409]
        head=results[0][1]["revisionId"]; alternative=results[1][1]["revisionId"]
        def decide(source,expected,action,status=200):
            q={"sourceRevision":source,"expectedHead":expected,"action":action};h={"Idempotency-Key":unique()}
            res=req("POST",endpoint+"/decisions",a,q,status,h)[0]
            if status==200:assert res==req("POST",endpoint+"/decisions",a,q,status,h)[0]
            return res
        decide(alternative,first,"useAlternative",409)
        head=decide(alternative,head,"useAlternative")["revisionId"]
        head=decide(first,head,"restore")["revisionId"]
        prepare(a,None,head,status=400)
        empty=prepare(a,None,head,[{"source":"slots","key":"Save1.usa"}])
        commit(a,empty["uploadId"],201)
        ini=base+"/groups/controls/formats/data"
        req("PUT",base+"/groups/controls/preferences/linux",a,{**approval,"scopeDigest":plans[1]["scopeDigest"]},204)
        local=b"\xef\xbb\xbf[Input]\r\n; note\r\nSpace=Jump\r\n[Graphics]\r\nWidth=1920\r\n"
        transfer=ini_adapter.read(local,"input","space","ascii-insensitive")
        assert transfer==b"Jump"
        u=prepare(a,transfer,None,path=ini,index=1,name="Input/Space")["uploadId"]
        put(a,u,b"Jump",ini);ini_rev=commit(a,u,201,ini)["revisionId"]
        downloaded=req("GET",ini+"/revisions/"+ini_rev+"/entries/0/content",a,raw=True)[0]
        destination=local.replace(b"Jump",b"Use").replace(b"1920",b"1280")
        assert ini_adapter.replace(destination,"Input","Space",downloaded)==local.replace(b"1920",b"1280")
        assert ini_adapter.replace(local,"Input","Space",None)==local.replace(b"Space=Jump\r\n",b"")
        for ambiguous in [local+b"[Input]\nSpace=Jump",local.replace(b"Space=",b"Space=Run\r\nSpace=")]:
            try:ini_adapter.read(ambiguous,"Input","Space")
            except ValueError:pass
            else:raise AssertionError("accepted ambiguous INI")
        req("PUT",pref,a,{**approval,"enabled":False},204);prepare(a,b"x",None,status=409)
        req("GET",loc,a,raw=True)
        req("PUT",pref,a,approval,204)
        group["sources"][0]["depth"]=1
        write_manifest(manifest)
        prepare(a,b"x",None,status=409)
        assert req("GET",discovery,a)[0]["groups"][0]["enabled"] is True
        if os.environ.get("CLOUD_BROWSER"):
            subprocess.run(["node",str(assets.parent/"tests/cloud-browser.mjs"),origin,app,rel],env={**os.environ,"CLOUD_FIXTURE_PASSWORD":password},check=True)
        req("PUT",base+"/policy",bob,{"enabled":False},204)
        # A Portal download includes a usable SQLite library, but no private rows or free-page remnants.
        op=req("POST","/backups",admin,status=202,extra={"Idempotency-Key":unique()})[0]
        for _ in range(200):
            op=req("GET","/operations/"+op["id"],admin)[0]
            if op["status"]=="Completed":break
            assert op["status"]!="Failed",op
            time.sleep(.05)
        bpath="/backups/"+op["backupId"];members=req("GET",bpath,admin)[0]["members"]
        for m in members:
            payload=req("GET",bpath+"/entries/"+m["entryId"],admin,raw=True)[0]
            assert marker not in payload and first.encode() not in payload
            if m["kind"]=="SqliteSnapshot":
                out=root/"portal.sqlite";out.write_bytes(payload)
                with sqlite3.connect(out) as copy:
                    for (table,) in copy.execute("select name from sqlite_master where type='table' and name like 'save_%'"):
                        assert copy.execute("select count(*) from "+table).fetchone()==(0,)
        assert db.execute("pragma integrity_check").fetchone()==("ok",)
        # Use fresh device sessions, a fresh App and one unscoped Windows release.
        # These are genuine Server transfers with simulated client environments.
        portable_app=req("POST","/apps",admin,{"name":"Portable progress"},201,{"Idempotency-Key":unique()})[0]["id"]
        portable_release=req("POST",f"/apps/{portable_app}/releases",admin,{"version":"v1.0 GOG"},201,{"Idempotency-Key":unique()})[0]["id"]
        portable_group={**windows,"sources":[{**windows["sources"][0],"locations":{"windows":{"root":"winDocuments","path":"Fixture/Saves"},"linux":{"root":"install","path":"Save"}}}]}
        for doc,value in [(f"/apps/{portable_app}/declarations",{"userData":{"version":2,"groups":[portable_group]}}),
                          (f"/releases/{portable_release}/declarations",{"platforms":["windows/x86_64"]})]:
            req("PUT",doc,admin,{"data":{"appDepot":value}},200,{"If-Match":req("GET",doc,admin)[1]["etag"]})
        db.execute("update apps set state='Published',visibility='Public' where id=?",(portable_app,))
        db.execute("update releases set state='Published' where id=?",(portable_release,))
        db.commit()
        route=f"/me/user-data/apps/{portable_app}"
        devices=[]
        for runtime in ("native","proton","wine","proton"):
            auth=device("alice")
            host="windows/x86_64" if runtime=="native" else "linux/x86_64"
            portable_env={"targetPlatform":"windows/x86_64","hostPlatform":host,"runtime":runtime,"releaseId":portable_release}
            plan,=req("GET",route+f"/declaration?releaseId={portable_release}&targetPlatform=windows/x86_64&hostPlatform={host}&runtime={runtime}",auth)[0]["groups"]
            assert plan["policyState"]=="enabledByDefault"
            assert plan["binding"]["formatId"]=="data" and plan["groupId"]=="progress"
            devices.append((auth,portable_env,plan["scopeDigest"]))
        linux_release=req("POST",f"/apps/{portable_app}/releases",admin,{"version":"2","buildPlatform":"linux/x86_64"},201,{"Idempotency-Key":unique()})[0]["id"]
        db.execute("update releases set state='Published' where id=?",(linux_release,))
        db.commit()
        auth=a2
        linux_env={"targetPlatform":"linux/x86_64","releaseId":linux_release,"hostPlatform":"linux/x86_64","runtime":"native"}
        plan,=req("GET",route+f"/declaration?releaseId={linux_release}&targetPlatform=linux/x86_64&hostPlatform=linux/x86_64&runtime=native",auth)[0]["groups"]
        assert plan["binding"]["sources"][0]["path"]=="Save"
        original_revision=req("GET",f"/apps/{portable_app}/declarations",admin)[0]["revisionId"]
        for content in (b"release artifact one", b"replacement artifact"):
            artifact="adtree:v1:sha256:"+hashlib.sha256(content).hexdigest()
            db.execute("INSERT INTO artifacts(id,kind,size) VALUES(?,'Tree',0)",(artifact,))
            db.execute("DELETE FROM associations WHERE release_id=?",(linux_release,))
            db.execute("INSERT INTO associations(id,release_id,artifact_id) VALUES(?,?,?)",(unique(),linux_release,artifact))
            db.commit()
            effective,=req("GET",route+f"/declaration?releaseId={linux_release}&targetPlatform=linux/x86_64&hostPlatform=linux/x86_64&runtime=native",auth)[0]["groups"]
            assert effective["scopeDigest"]==plan["scopeDigest"] and effective["appRevision"]==original_revision

        devices.append((auth,linux_env,plan["scopeDigest"]))
        stream=route+"/groups/progress/formats/data"
        parent=None
        for source,(auth,portable_env,scope) in enumerate(devices):
            for destination,(reader,_,_) in enumerate(devices):
                if source==destination:continue
                content=f"synthetic checkpoint {source}/{destination}".encode()
                entry={"source":"saves","key":"slot1.osg","size":len(content),"sha256":hashlib.sha256(content).hexdigest()}
                request={"env":portable_env,"scopeDigest":scope,"baseRevision":parent,"inventory":[entry],"deleted":[]}
                up=req("POST",stream+"/uploads",auth,request,extra={"Idempotency-Key":unique()})[0]["uploadId"]
                req("PUT",stream+"/uploads/"+up+"/entries/0",auth,content,204)
                parent=req("POST",stream+"/uploads/"+up+"/commit",auth,status=201)[0]["revisionId"]
                assert req("GET",stream+"/head",reader)[0]["head"]["id"]==parent
                assert req("GET",stream+f"/revisions/{parent}/entries/0/content",reader,raw=True)[0]==content
        assert req("GET",stream+"/head",bob)[0]["head"] is None
        db.close()
    # Host-only full copy while stopped; run the independent copy on loopback.
    backup_manifest=next((data/"backups").rglob("manifest.json"))
    refusal=subprocess.run([BINARY,"restore","--backup-dir",backup_manifest.parent,"--data-root",data,"--replace"],capture_output=True)
    assert refusal.returncode!=0 and b"PrivateDataPresent" in refusal.stderr,refusal.stderr
    restored=root/"restored";shutil.copytree(data,restored)
    with server(restored):
        assert req("GET","/me",a)[0]["serverId"]==server_id
        assert req("GET",loc,a,raw=True)[0]==marker
        assert req("GET",ini+"/head",a)[0]["head"]["id"]==ini_rev
        req("GET",loc,bob,status=409)
        assert req("GET",discovery,bob)[0]["personalAppEnabled"] is False
        account_path="/users/"+accounts["alice"]
        def account_change(method,payload,status=200):
            etag=req("GET",account_path,admin)[1]["etag"]
            req(method,account_path,admin,payload,status,{"If-Match":etag})
        account_change("DELETE",{"confirmUsername":"alice"},409)
        account_change("PATCH",{"enabled":False})
        req("GET",loc,a,status=401)
        account_change("PATCH",{"enabled":True})
        req("GET",loc,a,status=401)
        a=device("alice")
        assert req("GET",loc,a,raw=True)[0]==marker
        current=req("GET",endpoint+"/head",a)[0]["head"]["id"]
        req("DELETE",endpoint+"/data",a,{"expectedHead":current,"confirmGroup":"progress"},204)
        assert req("GET",endpoint+"/head",a)[0]=={"head":None}
        req("GET",loc,a,status=404)
        plans=req("GET",discovery,a)[0]["groups"]
        req("PUT",pref,a,{**approval,"scopeDigest":plans[0]["scopeDigest"]},204)
        def publish(payload,parent,status=201):
            pending=prepare(a,payload,parent)["uploadId"]
            put(a,pending,payload)
            return commit(a,pending,status)["revisionId"]
        common=publish(b"common",None)
        competing=publish(b"current",common)
        conflict=publish(b"alternative",common,409)
        latest=competing
        for n in range(32):
            latest=publish(f"revision {n}".encode(),latest)
        retained={v["id"] for v in req("GET",endpoint+"/revisions",a)[0]["items"]}
        assert {common,competing,conflict,latest}<=retained
        assert len(retained)<=33
        assert decide(conflict,latest,"keepHead")["revisionId"]==latest
        req("GET",endpoint+"/revisions/"+common,a,status=404)
        assert req("GET",endpoint+"/head",a)[0]["head"]["id"]==latest
        source=group["sources"][0]
        source.update(depth=0,exclude=["Save9.usa"])
        write_manifest(manifest)
        assert req("GET",discovery,admin)[0]["groups"][0]["policyState"]=="enabledByDefault"
        source["exclude"]=[]
        write_manifest(manifest)
        assert req("GET",discovery,admin)[0]["groups"][0]["policyState"]=="enabledByDefault"
    print("Cloud Saves HTTP isolation, consent, file/INI, conflict, restore, deletion and backup passed")

if __name__=="__main__":
    with tempfile.TemporaryDirectory() as tmp:run(Path(tmp))
