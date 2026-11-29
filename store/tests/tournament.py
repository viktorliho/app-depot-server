"""Exercise the published tournament recipes on existing synthetic Store Apps."""
import json
import shutil
import sqlite3
import uuid


def adoption(repo, upstream, instance, origin, api, headers, etag):
    def publish(channel):
        shutil.copytree(repo / "store" / channel, upstream, dirs_exist_ok=True)
        return api("POST", "/admin/store/refresh")["generation"]

    def create(route, body):
        headers["Idempotency-Key"] = str(uuid.uuid4())
        try:
            return api("POST", route, body)["id"]
        finally:
            del headers["Idempotency-Key"]

    assert publish("v3") == 4
    apps = []
    with sqlite3.connect(instance / "db/catalog.sqlite") as db:
        for suffix, version in [("goty", "v469e"), ("2004-ece", "3374-rc3")]:
            product = "org.oldunreal.unreal-tournament-" + suffix
            recipe = json.loads((repo / "store/v4/recipes" / (product + ".json")).read_bytes())
            previous = json.loads((upstream / "recipes" / (product + ".json")).read_bytes())
            manifest = recipe.pop("userData")
            assert recipe.pop("revision") == previous.pop("revision") + 1 and recipe == previous
            app = create("/apps", {"name": product})
            releases = []
            for platform, build in [("linux/x86_64", version), ("linux/x86_64", "other"), ("windows/x86_64", version)]:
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
    api("PUT", base + apps[0][0] + "/policy", {"enabled": False})
    assert publish("v4") == 5
    assert api("GET", "/capabilities")["userDataPolicyVersion"] == 1
    saved = {}
    for app, releases, manifest, inventory, metadata in apps:
        url = f"/apps/{app}/declarations"
        doc = api("GET", url)
        assert doc["data"]["appDepot"]["userData"] == manifest
        assert doc["data"]["fixture"] == {"preserve": True}
        saved[url] = doc
        assert api("GET", f"/apps/{app}/releases") == inventory
        assert api("GET", f"/apps/{app}") == metadata
        def groups(release, host="linux%2Fx86_64", runtime="native"):
            return api("GET", f"{base}{app}/declaration?releaseId={release}&hostPlatform={host}&runtime={runtime}")["groups"]
        assert not groups(releases[1]) and not groups(releases[2])
        assert not groups(releases[0], "linux%2Faarch64") and not groups(releases[0], runtime="proton")
        plan, = groups(releases[0])
        assert plan["binding"]["status"] == "approved" and plan["scopeDigest"]
        if app == apps[0][0]:
            assert not plan["enabled"] and plan["policyState"] == "disabledByUser"
            api("PUT", base + app + "/policy", {"enabled": True})
            plan, = groups(releases[0])
        assert plan["enabled"] and plan["policyState"] == "enabledByDefault"
    assert api("POST", "/admin/store/refresh")["generation"] == 5
    assert not api("GET", "/admin/store/observations")
    assert all(api("GET", url) == doc for url, doc in saved.items())
    # Exercise review of a customized scope and the revision-bound admin action.
    app = apps[1][0]
    url = f"/apps/{app}/declarations"
    custom = json.loads(json.dumps(saved[url]["data"]))
    custom["appDepot"]["userData"]["groups"][0]["recommended"] = False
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
        assert db.execute("SELECT count(*) FROM save_grants").fetchone() == (0,)
    return saved
