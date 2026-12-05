"""Exercise the official Unreal recipes on existing synthetic Store applications."""
import hashlib
import json
import shutil
import sqlite3
import uuid
from urllib.parse import urlencode


def adoption(repo, upstream, instance, origin, api, headers, etag, password):
    def publish(channel):
        shutil.copytree(repo / "store" / channel, upstream, dirs_exist_ok=True)
        return api("POST", "/admin/store/refresh")["generation"]

    def create(route, body):
        headers["Idempotency-Key"] = str(uuid.uuid4())
        try:
            return api("POST", route, body)["id"]
        finally:
            del headers["Idempotency-Key"]

    assert publish("v2") == 3
    apps = []
    with sqlite3.connect(instance / "db/catalog.sqlite") as db:
        for suffix, version in [
            ("unreal-tournament-goty", "v469e"),
            ("unreal-tournament-2004-ece", "3374-rc3"),
            ("unreal-gold", "v227k_15"),
        ]:
            product = "org.oldunreal." + suffix
            recipe = json.loads((repo / "store/v5/recipes" / (product + ".json")).read_bytes())
            manifest = recipe["userData"]
            app = create("/apps", {"name": product})
            releases = []
            windows = next(b["platform"] for b in recipe["builds"] if b["platform"].startswith("windows/"))
            for platform, build in [("linux/x86_64", version), ("linux/x86_64", "other"), (windows, version)]:
                releases.append(create(f"/apps/{app}/releases", {"buildPlatform": platform, "version": build}))
            db.execute("UPDATE apps SET state='Published', visibility='Public' WHERE id=?", (app,))
            db.execute("UPDATE releases SET state='Published' WHERE app_id=?", (app,))
            db.execute("INSERT INTO store_products(source,id,app) VALUES(?,?,?)", (origin, product, app))
            db.commit()
            url = f"/apps/{app}/declarations"
            headers["If-Match"] = etag(url)
            api("PUT", url, {"data": {"fixture": {"preserve": True}}})
            del headers["If-Match"]
            apps.append((app, releases, manifest, api("GET", f"/apps/{app}/releases"), api("GET", f"/apps/{app}")))
    base = "/me/user-data/apps/"
    # Reconstruct generation 6 from the three unchanged builds and Linux locations.
    shutil.copytree(repo / "store/v5", upstream, dirs_exist_ok=True)
    index_path = upstream / "catalog.json"
    index = json.loads(index_path.read_bytes())
    for entry in index["recipes"]:
        path = upstream / "recipes" / (entry["id"] + ".json")
        old = json.loads(path.read_bytes())
        old["revision"] = 5
        del old["userData"]["groups"][0]["sources"][0]["locations"]["windows"]
        path.write_text(json.dumps(old, ensure_ascii=False, indent=2) + "\n")
        entry["sha256"] = hashlib.sha256(path.read_bytes()).hexdigest()
    index_path.write_text(json.dumps(dict(index, generation=6)))
    assert api("POST", "/admin/store/refresh")["generation"] == 6
    device = api("POST", "/auth/device-sessions", {
        "username": "admin", "password": password,
        "device": {"deviceId": str(uuid.uuid4()), "name": "Fixture", "clientType": "test", "platform": "Linux"},
    })

    def snapshot(app, release, group, source):
        env = dict(releaseId=release, targetPlatform="linux/x86_64", hostPlatform="linux/x86_64", runtime="native")
        route = base + app
        plan, = api("GET", route + "/declaration?" + urlencode(env))["groups"]
        key = {"ladder": "UTMenu.SlotWindow/Saves[0]", "campaign": "Save1.usa", "profile": "SP_Test.uvx"}[group]
        content = b"synthetic"
        entry = dict(source=source, key=key, size=len(content), sha256=hashlib.sha256(content).hexdigest())
        endpoint = route + "/groups/" + group + "/formats/data"
        upload = api("POST", endpoint + "/uploads", {
            "env": env, "scopeDigest": plan["scopeDigest"], "baseRevision": None,
            "inventory": [entry], "deleted": [],
        }, device["token"])
        path = endpoint + "/uploads/" + upload["uploadId"]
        if upload["missing"]:
            api("PUT", path + "/entries/0", content, device["token"])
        revision = api("POST", path + "/commit", device_token=device["token"])["revisionId"]
        return endpoint, revision

    histories = {}
    previous = {}
    for app, releases, manifest, _, _ in apps:
        group, = manifest["groups"]
        histories[app] = snapshot(app, releases[0], group["id"], group["sources"][0]["id"])
        previous[app] = api("GET", f"/apps/{app}/declarations")
    api("PUT", base + apps[0][0] + "/policy", {"enabled": False})
    assert publish("v5") == 7
    assert api("GET", "/capabilities")["userDataPolicyVersion"] == 1
    saved = {}
    for app, releases, manifest, inventory, metadata in apps:
        url = f"/apps/{app}/declarations"
        assert api("GET", url) == previous[app]
        proposal = api("GET", f"/admin/store/apps/{app}/user-data")
        assert proposal["userData"] == manifest and proposal["recipeRevision"] == 6
        request = {"recipeRevision": 6, "appRevision": previous[app]["revisionId"]}
        action = f"/admin/store/{proposal['recipeId']}/user-data"
        accepted = api("POST", action, request)
        assert api("POST", action, request) == accepted
        doc = api("GET", url)
        assert doc["data"]["appDepot"]["userData"] == manifest
        assert doc["data"]["fixture"] == {"preserve": True}
        saved[url] = doc
        assert api("GET", f"/apps/{app}/releases") == inventory
        assert api("GET", f"/apps/{app}") == metadata
        def groups(release, host="linux%2Fx86_64", runtime="native"):
            return api("GET", f"{base}{app}/declaration?releaseId={release}&targetPlatform={host}&hostPlatform={host}&runtime={runtime}")["groups"]
        assert groups(releases[1])
        windows = next(r["buildPlatform"] for r in inventory["items"] if r["id"] == releases[2])
        win, = groups(releases[2], windows)
        group, = manifest["groups"]
        source, = group["sources"]
        linux_root, linux_path, windows_path = {
            "ladder": ("gameHome", ".utpg/System/User.ini", "System/User.ini"),
            "profile": ("gameHome", ".ut2004/Saves", "Saves"),
            "campaign": ("install", "Save", "Save"),
        }[group["id"]]
        assert source["locations"] == {
            "linux": {"root": linux_root, "path": linux_path},
            "windows": {"root": "install", "path": windows_path},
        }
        mapped, = win["binding"]["sources"]
        assert win["groupId"] == group["id"] and mapped["id"] == source["id"]
        assert {k: mapped[k] for k in ("root", "path")} == source["locations"]["windows"]
        assert groups(releases[0])[0]["binding"]["sources"] == groups(releases[1])[0]["binding"]["sources"]
        plan, = groups(releases[0])
        assert plan["binding"]["status"] == "approved" and plan["scopeDigest"]
        if app == apps[0][0]:
            assert not plan["enabled"] and plan["policyState"] == "disabledByUser"
            api("PUT", base + app + "/policy", {"enabled": True})
            plan, = groups(releases[0])
        assert plan["enabled"] and plan["policyState"] == "enabledByDefault"
        win, = groups(releases[2], windows)
        assert win["enabled"] and win["policyState"] == "enabledByDefault"
        endpoint, revision = histories[app]
        assert api("GET", endpoint + "/head")["head"]["id"] == revision
    assert api("POST", "/admin/store/refresh")["generation"] == 7
    assert not api("GET", "/admin/store/observations")
    assert all(api("GET", url) == doc for url, doc in saved.items())
    # Exercise review of a customized scope and the revision-bound admin action.
    app = apps[1][0]
    url = f"/apps/{app}/declarations"
    custom = json.loads(json.dumps(saved[url]["data"]))
    custom["appDepot"]["userData"]["groups"][0]["title"] = "Local label"
    headers["If-Match"] = etag(url)
    api("PUT", url, {"data": custom})
    del headers["If-Match"]
    before = api("GET", url)
    api("POST", "/admin/store/refresh")
    assert api("GET", url) == before
    proposal = api("GET", f"/admin/store/apps/{app}/user-data")
    request = {"recipeRevision": proposal["recipeRevision"], "appRevision": before["revisionId"]}
    action = f"/admin/store/{proposal['recipeId']}/user-data"
    accepted = api("POST", action, request)
    assert api("POST", action, request) == accepted
    saved[url] = api("GET", url)
    assert saved[url]["data"]["appDepot"]["userData"] == apps[1][2]
    assert saved[url]["data"]["fixture"] == {"preserve": True}
    with sqlite3.connect(instance / "db/catalog.sqlite") as db:
        assert db.execute("SELECT count(*) FROM save_group_optouts").fetchone() == (0,)
    return saved
